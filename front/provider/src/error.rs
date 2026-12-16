//! The one error the fronts see, with the text they show: no front writes an error message of
//! its own, so both say the same.

// See views.rs: values only go out, and cannot fail to serialise.
#![cfg_attr(target_arch = "wasm32", allow(deprecated))]

use django_orm_bridge::StoreError;
use serde::{Deserialize, Serialize};

/// What went wrong, as far as a screen must tell it apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(target_arch = "wasm32", derive(tsify::Tsify))]
pub enum ErrorKind {
    /// The service was not reached, or is too busy to answer: nothing was changed; try again.
    Unavailable,
    /// The session is over (logged out elsewhere, expired, password changed): log in again.
    Unauthorized,
    /// A refused login.
    InvalidCredentials,
    /// A refused sign-in with Google, Apple or Facebook.
    SignInRefused,
    /// Too many login attempts: wait `retry_after_secs`.
    RateLimited,
    /// The row is not there (any more), or not this user's to see.
    NotFound,
    /// The service refused the value (a title too long, say); `message` says why.
    Refused,
    /// A fault of the app or the service; `detail` is for a bug report.
    Internal,
    /// The answer belongs to a session that is over (the user logged out, or another logged in,
    /// while the service answered) and was dropped. It says nothing about the session there is
    /// now: **ignore it** (no notice, no logout, the kept token stays).
    Superseded,
}

/// An error of the provider. `message` is written for the person using the app.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(target_arch = "wasm32", derive(tsify::Tsify))]
#[cfg_attr(target_arch = "wasm32", tsify(into_wasm_abi))]
pub struct ProviderError {
    pub kind: ErrorKind,
    pub message: String,
    /// For [`ErrorKind::RateLimited`] and a busy service: when to try again.
    pub retry_after_secs: Option<u32>,
    /// Technical text for a log or a bug report; never a password or a token.
    pub detail: String,
}

impl ProviderError {
    pub fn new(kind: ErrorKind, detail: impl Into<String>) -> ProviderError {
        ProviderError {
            kind,
            message: kind.default_message().to_owned(),
            retry_after_secs: None,
            detail: detail.into(),
        }
    }

    /// The service's own words (a validation message), shown as they are.
    pub fn refused(message: impl Into<String>) -> ProviderError {
        let message = message.into();
        ProviderError {
            kind: ErrorKind::Refused,
            detail: message.clone(),
            message,
            retry_after_secs: None,
        }
    }

    pub fn retry_after(mut self, secs: Option<u32>) -> ProviderError {
        self.retry_after_secs = secs;
        if let (ErrorKind::RateLimited, Some(secs)) = (self.kind, secs) {
            self.message = format!("Too many attempts. Try again in {}.", wait_text(secs));
        }
        self
    }
}

fn wait_text(secs: u32) -> String {
    match secs {
        0..=1 => "a second".to_owned(),
        2..=89 => format!("{secs} seconds"),
        _ => format!("{} minutes", secs.div_ceil(60)),
    }
}

impl ErrorKind {
    fn default_message(self) -> &'static str {
        match self {
            ErrorKind::Unavailable => {
                "Can't reach the server. Nothing was changed; check your connection and try again."
            }
            ErrorKind::Unauthorized => "Your session has ended. Please sign in again.",
            ErrorKind::InvalidCredentials => "That username and password don't match.",
            ErrorKind::SignInRefused => "The sign-in was refused. Please try again.",
            ErrorKind::RateLimited => "Too many attempts. Try again in a few minutes.",
            ErrorKind::NotFound => {
                "This is no longer here. It may have been deleted on another device."
            }
            ErrorKind::Refused => "The server refused this change.",
            ErrorKind::Internal => "Something went wrong. Please try again.",
            // not for a screen: the fronts drop this kind
            ErrorKind::Superseded => "This was asked in an earlier session.",
        }
    }
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ProviderError {}

/// A store's error as the fronts see it. Unreachable (`Unavailable`) stays apart from refused
/// (`Refused`, `Conflict`, `ForeignKey`, `Stale`); what only a bug gives is `Internal`.
impl From<StoreError> for ProviderError {
    fn from(error: StoreError) -> ProviderError {
        let detail = error.to_string();
        match error {
            StoreError::DoesNotExist { .. } => ProviderError::new(ErrorKind::NotFound, detail),
            // a write the service may have carried out: never "nothing was changed"
            StoreError::Unavailable(why) if why == crate::remote::WRITE_NOT_ANSWERED => {
                ProviderError {
                    message: "The connection was lost before the server answered. This change \
                              may or may not have been saved: look again before repeating it."
                        .to_owned(),
                    ..ProviderError::new(ErrorKind::Unavailable, detail)
                }
            }
            // asked faster than the service lets one connection: nothing was done
            StoreError::Unavailable(why) if why == crate::remote::TOO_MANY_REQUESTS => {
                ProviderError {
                    message: "Too many requests at once. Try again in a moment.".to_owned(),
                    ..ProviderError::new(ErrorKind::RateLimited, detail)
                }
            }
            StoreError::Unavailable(_) => ProviderError::new(ErrorKind::Unavailable, detail),
            StoreError::Refused(message)
            | StoreError::Conflict(message)
            | StoreError::ForeignKey(message) => ProviderError::refused(message),
            StoreError::Stale { .. } => ProviderError {
                message: "This was changed on another device. Refresh and try again.".to_owned(),
                ..ProviderError::new(ErrorKind::Refused, detail)
            },
            // NotCached, Backend, Query, MultipleObjectsReturned, and what later versions add
            _ => ProviderError::new(ErrorKind::Internal, detail),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreachable_is_told_apart_from_refused() {
        let offline = ProviderError::from(StoreError::Unavailable("connection refused".into()));
        assert_eq!(offline.kind, ErrorKind::Unavailable);
        assert!(offline.message.contains("Can't reach the server"));
        let refused = ProviderError::from(StoreError::Refused("title: 1 to 200 characters".into()));
        assert_eq!(refused.kind, ErrorKind::Refused);
        assert_eq!(refused.message, "title: 1 to 200 characters");
    }

    #[test]
    fn a_missing_row_and_a_bug_have_their_own_kinds() {
        let gone = ProviderError::from(StoreError::DoesNotExist {
            model: "todos.Todo".into(),
        });
        assert_eq!(gone.kind, ErrorKind::NotFound);
        let bug = ProviderError::from(StoreError::NotCached {
            model: "auth.User".into(),
            what: "every row".into(),
        });
        assert_eq!(bug.kind, ErrorKind::Internal);
        // the technical text is kept for a report, not shown
        assert!(bug.detail.contains("auth.User"));
        assert!(!bug.message.contains("auth.User"));
    }

    #[test]
    fn a_rate_limit_says_how_long_to_wait() {
        let e = ProviderError::new(ErrorKind::RateLimited, "rate_limited").retry_after(Some(42));
        assert_eq!(e.message, "Too many attempts. Try again in 42 seconds.");
        let e = ProviderError::new(ErrorKind::RateLimited, "rate_limited").retry_after(Some(300));
        assert_eq!(e.message, "Too many attempts. Try again in 5 minutes.");
    }
}
