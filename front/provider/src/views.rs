//! What crosses to the fronts and is no model's row: who is signed in, a family's people, an
//! invitation's offer and its outcome, the sign-in's configuration. The rows of the models are
//! the generated views (`crate::generated::views`): nothing here repeats a model's fields.

// tsify deprecates `into_wasm_abi` for `Ts<T>` in the signatures: its conversion panics instead
// of returning an error. These structs only go out (no `from_wasm_abi`), and plain fields cannot
// fail to serialise.
#![cfg_attr(target_arch = "wasm32", allow(deprecated))]

use family_todo_models::families::invitation::{self, custom::InvitationOpen};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::generated::error::ProviderError;
use crate::generated::views::InvitationView;

/// The view derives: serde for the JSON form, and on the web tsify, which writes the TypeScript
/// type and carries the value (64-bit keys as `bigint`, the exact type).
macro_rules! view {
    ($(#[$meta:meta])* pub struct $name:ident { $($body:tt)* }) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
        #[cfg_attr(target_arch = "wasm32", derive(tsify::Tsify))]
        #[cfg_attr(
            target_arch = "wasm32",
            tsify(into_wasm_abi, large_number_types_as_bigints)
        )]
        pub struct $name { $($body)* }
    };
}

view! {
    /// The user who is logged in, as the service shows a user: never more of `auth.User`.
    pub struct SessionUser {
        pub id: i32,
        pub username: String,
        pub first_name: String,
        pub last_name: String,
    }
}

view! {
    /// An invitation on the organiser's screen: the row, whether it can still be accepted now
    /// (`Invitation.is_open(now)`, which takes the clock and so is no member of the row), and
    /// the user name of who joined with it.
    pub struct InvitationState {
        pub invitation: InvitationView,
        pub is_open: bool,
        pub accepted_by: Option<String>,
        /// What became of it, in words to show: "Open", "Joined: gran", "Revoked", "Expired".
        pub status: String,
    }
}

view! {
    /// A member of a family, as the service shows a user, with their role there.
    pub struct Member {
        pub id: i32,
        pub username: String,
        pub first_name: String,
        pub last_name: String,
        pub role: String,
    }
}

view! {
    /// The screen "Members and invitations" of a family. `can_invite` is the service's word on
    /// whether the user is an organiser; the invitations are an organiser's to see, and empty
    /// for anybody else.
    pub struct FamilyPeople {
        pub members: Vec<Member>,
        pub can_invite: bool,
        pub invitations: Vec<InvitationState>,
    }
}

view! {
    /// What an invitation link offers, before anybody joins: the family, who invited (when the
    /// name is fit to show), and the question to ask, ready to show. The person answers it with
    /// `accept_invitation` or `decline_invitation`.
    pub struct InvitationOffer {
        /// Names this offer, and nothing else (it is not the link's token): give it back to
        /// `accept_invitation`, which joins only the family that was shown under it.
        pub offer_id: String,
        pub family_name: String,
        pub invited_by: Option<String>,
        pub question: String,
    }
}

view! {
    /// The family an invitation link led into, with the sentence to show.
    pub struct Joined {
        pub family_id: i64,
        pub family_name: String,
        pub role: String,
        pub already_member: bool,
        pub message: String,
    }
}

view! {
    /// Which providers the service can sign somebody in with (`GET /auth/config`), and the
    /// public ids their SDKs need. `not_configured` names the others, to say so on the sign-in
    /// screen; with none configured (`any_configured` false) the screen shows the password login
    /// of the demo users. `test_client_id` is only ever set by a test build of the service.
    pub struct SignInConfig {
        pub google_configured: bool,
        pub google_web_client_id: Option<String>,
        pub google_ios_client_id: Option<String>,
        pub apple_configured: bool,
        pub apple_services_id: Option<String>,
        pub apple_bundle_id: Option<String>,
        pub facebook_configured: bool,
        pub facebook_app_id: Option<String>,
        pub test_client_id: Option<String>,
        /// Whether to show a password form: only a development service lets every user log in
        /// with a password (the demo's users). Elsewhere it is staff's alone, and no form is shown.
        pub password_login: bool,
        pub any_configured: bool,
        pub not_configured: Vec<String>,
    }
}

impl SignInConfig {
    /// Reads the service's answer; `None` when it is not one.
    pub fn of(answer: &Value) -> Option<SignInConfig> {
        let on = |provider: &str| answer[provider]["configured"].as_bool();
        let id = |provider: &str, key: &str| answer[provider][key].as_str().map(str::to_owned);
        let (google, apple, facebook) = (on("google")?, on("apple")?, on("facebook")?);
        let test = on("test").unwrap_or(false);
        let named = [("Google", google), ("Apple", apple), ("Facebook", facebook)];
        Some(SignInConfig {
            google_configured: google,
            google_web_client_id: id("google", "web_client_id"),
            google_ios_client_id: id("google", "ios_client_id"),
            apple_configured: apple,
            apple_services_id: id("apple", "services_id"),
            apple_bundle_id: id("apple", "bundle_id"),
            facebook_configured: facebook,
            facebook_app_id: id("facebook", "app_id"),
            test_client_id: id("test", "client_id").filter(|_| test),
            password_login: answer["password_login"].as_bool().unwrap_or(false),
            any_configured: google || apple || facebook || test,
            not_configured: named
                .iter()
                .filter(|(_, configured)| !configured)
                .map(|(name, _)| (*name).to_owned())
                .collect(),
        })
    }
}

impl InvitationOffer {
    /// Reads the service's answer to a previewed invitation, as the offer `offer_id`.
    pub fn of(answer: &Value, offer_id: &str) -> Option<InvitationOffer> {
        let family_name = answer["family_name"].as_str()?.to_owned();
        let invited_by = answer["invited_by"].as_str().map(str::to_owned);
        let question = match &invited_by {
            Some(name) => format!("Join the family {family_name}? {name} invited you."),
            None => format!("Join the family {family_name}? Someone in this family invited you."),
        };
        Some(InvitationOffer {
            offer_id: offer_id.to_owned(),
            family_name,
            invited_by,
            question,
        })
    }
}

impl Joined {
    /// Reads the service's answer to an accepted invitation.
    pub fn of(answer: &Value) -> Option<Joined> {
        let family_name = answer["family"]["name"].as_str()?.to_owned();
        let already_member = answer["already_member"].as_bool()?;
        Some(Joined {
            family_id: answer["family"]["id"].as_i64()?,
            role: answer["role"].as_str()?.to_owned(),
            message: if already_member {
                format!("You are already a member of {family_name}.")
            } else {
                format!("You are now a member of {family_name}.")
            },
            family_name,
            already_member,
        })
    }
}

impl InvitationState {
    /// `is_open` is `Invitation.is_open(now)` (models_rs's custom file), on the generated member.
    pub fn of(
        row: &invitation::Model,
        now: django_orm_bridge::types::DateTime,
        accepted_by: Option<String>,
    ) -> Result<InvitationState, ProviderError> {
        let is_open = row.is_open(now);
        let status = match (&accepted_by, row.accepted_at, row.revoked_at) {
            (Some(name), _, _) => format!("Joined: {name}"),
            (None, Some(_), _) => "Joined".to_owned(),
            (None, None, Some(_)) => "Revoked".to_owned(),
            (None, None, None) if is_open => "Open".to_owned(),
            (None, None, None) => "Expired".to_owned(),
        };
        Ok(InvitationState {
            invitation: InvitationView::of(row)?,
            is_open,
            accepted_by,
            status,
        })
    }
}

#[cfg(test)]
mod tests {
    use family_todo_models::todos::todo;
    use serde_json::json;

    use super::*;
    use crate::generated::views::TodoView;

    fn todo_row(done: bool, assigned: Option<i32>) -> todo::Model {
        serde_json::from_value(json!({
            "id": 7, "list_id": 3, "title": "Milk", "done": done, "due": "2026-12-24",
            "assigned_to_id": assigned, "created_by_id": 1,
            "created": "2026-12-14T20:23:07.038225+00:00", "updated": "2026-12-15T08:00:00+00:00",
        }))
        .unwrap()
    }

    fn invitation_row(
        expires: &str,
        accepted: Option<&str>,
        revoked: Option<&str>,
    ) -> invitation::Model {
        serde_json::from_value(json!({
            "id": 5, "family_id": 1, "email": "gran@example.org", "role": "child", "invited_by_id": 1,
            "created": "2026-12-14T20:23:07+00:00", "expires": expires,
            "accepted_by_id": accepted.map(|_| 4), "accepted_at": accepted, "revoked_at": revoked,
        }))
        .unwrap()
    }

    #[test]
    fn an_invitation_view_has_the_members_and_never_the_hash() {
        let at = |text: &str| chrono::DateTime::parse_from_rfc3339(text).unwrap();
        let now = at("2026-12-15T12:00:00+00:00");
        let open = invitation_row("2026-12-21T20:23:07+00:00", None, None);
        let view = InvitationState::of(&open, now, None).unwrap();
        assert!(view.is_open && view.invitation.is_pending);
        assert_eq!(view.status, "Open");
        assert!(!serde_json::to_string(&view).unwrap().contains("token_hash"));
        // the end is exclusive, as Django's
        assert!(
            !InvitationState::of(&open, at("2026-12-21T20:23:07+00:00"), None)
                .unwrap()
                .is_open
        );
        let used = invitation_row(
            "2026-12-21T20:23:07+00:00",
            Some("2026-12-15T08:00:00+00:00"),
            None,
        );
        let view = InvitationState::of(&used, now, Some("gran".into())).unwrap();
        assert!(!view.is_open && !view.invitation.is_pending);
        assert_eq!(view.status, "Joined: gran");
        assert_eq!(
            InvitationState::of(&used, now, None).unwrap().status,
            "Joined"
        );
        let revoked = invitation_row(
            "2026-12-21T20:23:07+00:00",
            None,
            Some("2026-12-15T08:00:00+00:00"),
        );
        let view = InvitationState::of(&revoked, now, None).unwrap();
        assert_eq!((view.is_open, view.status.as_str()), (false, "Revoked"));
    }

    #[test]
    fn the_sign_in_config_names_what_is_not_configured() {
        let answer = json!({
            "google": {"configured": true, "web_client_id": "web", "ios_client_id": null},
            "apple": {"configured": false, "services_id": null, "bundle_id": null},
            "facebook": {"configured": true, "app_id": "123"},
        });
        let config = SignInConfig::of(&answer).unwrap();
        assert_eq!(config.not_configured, ["Apple"]);
        assert_eq!(
            (config.facebook_app_id.as_deref(), config.test_client_id),
            (Some("123"), None)
        );
        assert!(SignInConfig::of(&json!({"google": {}})).is_none());
        // a password form only where the service says every user may log in with one
        assert!(!config.password_login);
        let mut demo = answer.clone();
        demo["password_login"] = json!(true);
        assert!(SignInConfig::of(&demo).unwrap().password_login);
        let offer =
            InvitationOffer::of(&json!({"family_name": "Smiths", "invited_by": "Anna"}), "7")
                .unwrap();
        assert_eq!(offer.offer_id, "7");
        assert_eq!(offer.question, "Join the family Smiths? Anna invited you.");
        let offer = InvitationOffer::of(&json!({"family_name": "Smiths", "invited_by": null}), "8")
            .unwrap();
        assert_eq!(
            offer.question,
            "Join the family Smiths? Someone in this family invited you."
        );
        // the test provider counts only where a test build of the service says it is configured
        let mut test = answer.clone();
        test["test"] = json!({"configured": true, "client_id": "tests"});
        assert_eq!(
            SignInConfig::of(&test).unwrap().test_client_id.as_deref(),
            Some("tests")
        );
    }

    /// The generated view of a todo: its members and Django's date texts.
    #[test]
    fn a_todo_view_carries_the_generated_members_and_djangos_date_texts() {
        let open = TodoView::of(&todo_row(false, None)).unwrap();
        assert_eq!((open.label.as_str(), open.is_assigned), ("Milk", false));
        let done = TodoView::of(&todo_row(true, Some(4))).unwrap();
        assert_eq!((done.label.as_str(), done.is_assigned), ("✓ Milk", true));
        assert_eq!(done.due.as_deref(), Some("2026-12-24"));
        assert_eq!(done.created, "2026-12-14T20:23:07.038225+00:00");
    }
}
