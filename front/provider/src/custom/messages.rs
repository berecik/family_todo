// Created once by django_orm_bridge. This file is yours; it is never overwritten.

//! The texts Family Todo shows for an error where it wants its own; `None` leaves the default
//! English text of the error's kind (`src/generated/error.rs`). No front writes an error
//! message of its own: both show these.

use django_orm_bridge::StoreError;

/// What the service refused in words written for people (a validation message, a rule of the
/// policy), and the texts of 0.5's provider where the default says less.
pub fn message(error: &StoreError) -> Option<String> {
    match error {
        StoreError::Refused(words)
        | StoreError::Conflict(words)
        | StoreError::ForeignKey(words) => Some(words.clone()),
        StoreError::DoesNotExist { .. } => {
            Some("This is no longer here. It may have been deleted on another device.".to_owned())
        }
        StoreError::Stale { .. } => {
            Some("This was changed on another device. Refresh and try again.".to_owned())
        }
        _ => None,
    }
}

/// The failures of Family Todo's own functions (`src/custom/app.rs`), by their code.
pub fn app_message(code: &str) -> Option<String> {
    let text = match code {
        crate::account::INVALID_CREDENTIALS => "That username and password don't match.",
        crate::account::SIGN_IN_REFUSED => "The sign-in was refused. Please try again.",
        crate::account::NOT_THE_OFFER_SHOWN => {
            "This invitation is no longer the one shown. Open its link again."
        }
        _ => return None,
    };
    Some(text.to_owned())
}
