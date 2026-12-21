// Created once by django_orm_bridge. This file is yours; it is never overwritten.

//! The texts Family Todo shows for an error where it wants its own; `None` leaves the default
//! English text of the error's kind (`src/generated/error.rs`). No front writes an error
//! message of its own: both show these.

use django_orm_bridge::StoreError;

/// What the policy of the data API refuses is said for people: never the bridge's text
/// (`todos.Todo: not allowed`, `todos.Todo.list: not allowed`), which names a model.
pub const NOT_ALLOWED: &str =
    "This can't be done here: it is not in one of your families, or not yours to change.";

/// A write that met another one (a deadlock, a unique constraint): done again, it may pass.
pub const CONFLICT: &str = "Someone changed this at the same time. Please try again.";

/// A write that names something that is gone.
pub const FOREIGN_KEY: &str =
    "This refers to something that is no longer there. Please refresh and try again.";

/// What the service refused in words written for people (Django's validation messages), the
/// policy's refusals in a sentence of their own, and the texts of 0.5's provider where the
/// default says less.
pub fn message(error: &StoreError) -> Option<String> {
    match error {
        StoreError::Refused(words) if a_policy_refusal(words) => Some(NOT_ALLOWED.to_owned()),
        StoreError::Refused(words) => Some(words.clone()),
        // the library's text for these names requests and constraints: it stays in the error's
        // `detail`, for the log
        StoreError::Conflict(_) => Some(CONFLICT.to_owned()),
        StoreError::ForeignKey(_) => Some(FOREIGN_KEY.to_owned()),
        StoreError::DoesNotExist { .. } => {
            Some("This is no longer here. It may have been deleted on another device.".to_owned())
        }
        StoreError::Stale { .. } => {
            Some("This was changed on another device. Refresh and try again.".to_owned())
        }
        _ => None,
    }
}

/// Whether `words` is the bridge's refusal by the policy: `<app>.<Model>: not allowed`, or
/// `<app>.<Model>.<field>: not allowed` (a label of letters, digits, `_` and dots).
fn a_policy_refusal(words: &str) -> bool {
    words.strip_suffix(": not allowed").is_some_and(|label| {
        label.contains('.')
            && label
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Review of Task 19 (M5): a person never reads a model's label; Django's own messages pass.
    #[test]
    fn a_policy_refusal_is_said_for_people() {
        for bridge in [
            "todos.Todo: not allowed",
            "todos.Todo.assigned_to: not allowed",
        ] {
            let error = StoreError::Refused(bridge.to_owned());
            assert_eq!(message(&error).as_deref(), Some(NOT_ALLOWED), "{bridge}");
        }
        let django = "title: 1 to 200 characters, not counting spaces at the ends";
        let error = StoreError::Refused(django.to_owned());
        assert_eq!(message(&error).as_deref(), Some(django));
        let sentence = "That is not allowed: ask an organiser.";
        let error = StoreError::Refused(sentence.to_owned());
        assert_eq!(message(&error).as_deref(), Some(sentence));
    }

    /// Review of Task 20 (Minor 1): the library's technical sentences for a conflict and a
    /// foreign key are not for people; they stay in the error's `detail`, for the log.
    #[test]
    fn a_conflict_and_a_foreign_key_are_said_for_people() {
        let technical = "request 17: the database refused the write as a conflict, a unique \
                         constraint or a deadlock to retry (the server's message is left out)";
        for error in [
            StoreError::Conflict(technical.to_owned()),
            StoreError::ForeignKey(technical.to_owned()),
        ] {
            let shown = crate::ProviderError::from(error);
            assert!(!shown.message.contains("request 17"), "{}", shown.message);
            assert!(!shown.message.contains("database"), "{}", shown.message);
            assert_eq!(
                shown.detail.as_deref().map(|d| d.contains("request 17")),
                Some(true)
            );
        }
        assert_eq!(
            message(&StoreError::Conflict("x".to_owned())).as_deref(),
            Some(CONFLICT)
        );
        assert_eq!(
            message(&StoreError::ForeignKey("x".to_owned())).as_deref(),
            Some(FOREIGN_KEY)
        );
    }
}
