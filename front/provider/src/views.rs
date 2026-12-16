//! What crosses to the fronts: one plain struct per model shown, the row in the models' JSON form
//! (dates and times as the text Django writes) with the values of its decorated members.
//!
//! **Hand-written per model, and it should not be**: the generated `Model` cannot cross by itself
//! (the binding generators need their derives on the type, and a member is a method, not data).
//! Every struct here repeats a model's fields; `tests::a_view_is_its_model_and_its_members` fails
//! when one drifts from its model: a field or a decorated member (read from Django's export,
//! `contract/models.json`) added or removed, or a type that no longer holds the model's values. django_orm_bridge 0.6 (`dart` / `typescript` targets) is meant
//! to generate these.

// tsify deprecates `into_wasm_abi` for `Ts<T>` in the signatures: its conversion panics instead
// of returning an error. These structs only go out (no `from_wasm_abi`), and plain fields cannot
// fail to serialise; `Ts<T>` would need a second, web-only `impl Provider`.
#![cfg_attr(target_arch = "wasm32", allow(deprecated))]

use django_orm_bridge::StoreError;
use family_todo_models::families::family;
use family_todo_models::families::invitation::{self, InvitationShared, custom::InvitationOpen};
use family_todo_models::todos::todo::{self, TodoShared};
use family_todo_models::todos::todo_list;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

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
    /// families.Family.
    pub struct Family {
        pub id: i64,
        pub name: String,
    }
}

view! {
    /// todos.TodoList, with `open_count` (its `@expression` member: the todos not done).
    pub struct TodoList {
        pub id: i64,
        pub family_id: i64,
        pub title: String,
        pub created_by_id: Option<i32>,
        pub created: String,
        pub open_count: i64,
    }
}

view! {
    /// todos.Todo, with `label` and `is_assigned` (its `@shared` members).
    pub struct Todo {
        pub id: i64,
        pub list_id: i64,
        pub title: String,
        pub done: bool,
        pub due: Option<String>,
        pub assigned_to_id: Option<i32>,
        pub created_by_id: Option<i32>,
        pub created: String,
        pub updated: String,
        pub label: String,
        pub is_assigned: bool,
    }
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
    /// families.Invitation, with `is_pending` (its `@shared` member). Never the token's hash:
    /// a secret field is not in a row's JSON form.
    pub struct Invitation {
        pub id: i64,
        pub family_id: i64,
        pub email: String,
        pub role: String,
        pub invited_by_id: Option<i32>,
        pub created: String,
        pub expires: String,
        pub accepted_by_id: Option<i32>,
        pub accepted_at: Option<String>,
        pub revoked_at: Option<String>,
        pub is_pending: bool,
    }
}

view! {
    /// An invitation on the organiser's screen: the row, whether it can still be accepted now
    /// (`Invitation.is_open(now)`, which takes the clock and so is no member of the row), and
    /// the user name of who joined with it.
    pub struct InvitationState {
        pub invitation: Invitation,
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

/// A row in its JSON form with its members' values added, read as the view: no field is copied
/// by hand, so a view cannot show another value than its model holds.
fn view<M: Serialize, V: DeserializeOwned>(
    label: &str,
    row: &M,
    members: impl IntoIterator<Item = (&'static str, Value)>,
) -> Result<V, StoreError> {
    let unreadable = |_| StoreError::Backend(format!("{label}: the row does not read as its view"));
    let mut json = serde_json::to_value(row).map_err(unreadable)?;
    if let Value::Object(map) = &mut json {
        map.extend(members.into_iter().map(|(k, v)| (k.to_owned(), v)));
    }
    serde_json::from_value(json).map_err(unreadable)
}

impl Family {
    pub fn of(row: &family::Model) -> Result<Family, StoreError> {
        view("families.Family", row, [])
    }
}

impl TodoList {
    /// `open_count` is the store's value of the member (the database's, never counted here).
    pub fn of(row: &todo_list::Model, open_count: i64) -> Result<TodoList, StoreError> {
        view("todos.TodoList", row, [("open_count", open_count.into())])
    }
}

impl Invitation {
    /// `is_pending` is the generated member, run on the row.
    pub fn of(row: &invitation::Model) -> Result<Invitation, StoreError> {
        view(
            "families.Invitation",
            row,
            [("is_pending", row.is_pending().into())],
        )
    }
}

impl InvitationState {
    /// `is_open` is `Invitation.is_open(now)` (models_rs's custom file), on the generated member.
    pub fn of(
        row: &invitation::Model,
        now: django_orm_bridge::types::DateTime,
        accepted_by: Option<String>,
    ) -> Result<InvitationState, StoreError> {
        let is_open = row.is_open(now);
        let status = match (&accepted_by, row.accepted_at, row.revoked_at) {
            (Some(name), _, _) => format!("Joined: {name}"),
            (None, Some(_), _) => "Joined".to_owned(),
            (None, None, Some(_)) => "Revoked".to_owned(),
            (None, None, None) if is_open => "Open".to_owned(),
            (None, None, None) => "Expired".to_owned(),
        };
        Ok(InvitationState {
            invitation: Invitation::of(row)?,
            is_open,
            accepted_by,
            status,
        })
    }
}

impl Todo {
    /// `label` and `is_assigned` are the generated members, run on the row.
    pub fn of(row: &todo::Model) -> Result<Todo, StoreError> {
        let members = [
            ("label", row.label().into()),
            ("is_assigned", row.is_assigned().into()),
        ];
        view("todos.Todo", row, members)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use django_orm_bridge::{BridgeModel, FieldKind};
    use serde_json::{Map, json};

    use super::*;

    /// What Django's export says of the models (`make bridge` writes it): the one list of a
    /// model's `@shared` and `@expression` members with their types. The Rust metadata has the
    /// `@expression` members only.
    const CONTRACT: &str = include_str!("../../../contract/models.json");

    /// `(name, the Python type it returns)` of every decorated member of the model.
    fn members(label: &str) -> Vec<(String, String)> {
        let contract: Value = serde_json::from_str(CONTRACT).unwrap();
        let models = contract["models"].as_array().unwrap();
        let model = models
            .iter()
            .find(|m| {
                format!(
                    "{}.{}",
                    m["app"].as_str().unwrap(),
                    m["name"].as_str().unwrap()
                ) == label
            })
            .unwrap_or_else(|| panic!("{label} is not in contract/models.json"));
        let text = |v: &Value| v.as_str().unwrap().to_owned();
        let members = model["members"].as_array().unwrap();
        members
            .iter()
            .map(|m| (text(&m["name"]), text(&m["returns"])))
            .collect()
    }

    /// A row of the model in its JSON form with the widest value of every field (the largest
    /// integer its width holds), or `null` in every nullable field.
    fn widest<M: BridgeModel>(nulls: bool) -> Map<String, Value> {
        let value = |kind: FieldKind| match kind {
            FieldKind::Int { bits: 16 } => json!(i16::MAX),
            FieldKind::Int { bits: 32 } => json!(i32::MAX),
            FieldKind::Int { bits: 64 } => json!(i64::MAX),
            FieldKind::Bool => json!(true),
            FieldKind::Text => json!("text"),
            FieldKind::Date => json!("2026-12-24"),
            FieldKind::DateTime => json!("2026-12-14T20:23:07.038225+00:00"),
            other => panic!(
                "{}: no sample for {other:?} yet: add one here, and the field to the view",
                M::LABEL
            ),
        };
        let field = |f: &django_orm_bridge::FieldMeta| {
            let value = if nulls && f.nullable {
                Value::Null
            } else {
                value(f.kind)
            };
            (f.name.to_owned(), value)
        };
        M::FIELDS.iter().filter(|f| !f.secret).map(field).collect()
    }

    /// The view is exactly its model: the JSON of a widest row with a value for every decorated
    /// member reads as the view and is written back the same. It fails when Django's model (once
    /// regenerated) has a field or a `@shared` / `@expression` member the view lacks, when the
    /// view has one the model lacks, and when a field or member holds more than the view's type
    /// (an `i64` key in an `i32`, a text in a number, a `null` in a field that is not optional).
    ///
    /// What it cannot see: a view type WIDER than the model's (`i64` for a 32-bit field, an
    /// `Option` for a field that is never null). Such a view still shows every value right.
    fn assert_view_is<M: BridgeModel, V: Serialize + DeserializeOwned>() {
        for nulls in [false, true] {
            let mut row = widest::<M>(nulls);
            for (name, returns) in members(M::LABEL) {
                let value = match returns.as_str() {
                    "str" => json!("member"),
                    "bool" => json!(true),
                    "int" => json!(i64::MAX),
                    "float" => json!(0.5),
                    other => panic!(
                        "{}.{name}: no sample for a member returning {other} yet",
                        M::LABEL
                    ),
                };
                assert!(
                    row.insert(name.clone(), value).is_none(),
                    "{}.{name} is a field too",
                    M::LABEL
                );
            }
            let row = Value::Object(row);
            let view: V = serde_json::from_value(row.clone()).unwrap_or_else(|e| {
                panic!("{}: the view does not read its model's row: {e}", M::LABEL)
            });
            assert_eq!(serde_json::to_value(&view).unwrap(), row, "{}", M::LABEL);
        }
    }

    fn keys<V: Serialize>(view: &V) -> BTreeSet<String> {
        let json = serde_json::to_value(view).unwrap();
        json.as_object().unwrap().keys().cloned().collect()
    }

    /// `of` gives every decorated member Django's model has: none is left to a default.
    fn assert_of_attaches_every_member<M: BridgeModel, V: Serialize>(view: &V) {
        let expected: BTreeSet<String> = M::FIELDS
            .iter()
            .map(|f| f.name.to_owned())
            .chain(members(M::LABEL).into_iter().map(|(name, _)| name))
            .collect();
        assert_eq!(keys(view), expected, "{}", M::LABEL);
    }

    fn todo_row(done: bool, assigned: Option<i32>) -> todo::Model {
        serde_json::from_value(json!({
            "id": 7, "list_id": 3, "title": "Milk", "done": done, "due": "2026-12-24",
            "assigned_to_id": assigned, "created_by_id": 1,
            "created": "2026-12-14T20:23:07.038225+00:00", "updated": "2026-12-15T08:00:00+00:00",
        }))
        .unwrap()
    }

    #[test]
    fn a_view_is_its_model_and_its_members() {
        assert_view_is::<family::Model, Family>();
        assert_view_is::<todo_list::Model, TodoList>();
        assert_view_is::<todo::Model, Todo>();
        assert_view_is::<invitation::Model, Invitation>();

        let family: family::Model =
            serde_json::from_value(json!({"id": 1, "name": "Demo"})).unwrap();
        assert_of_attaches_every_member::<family::Model, _>(&Family::of(&family).unwrap());
        let list: todo_list::Model = serde_json::from_value(json!({
            "id": 3, "family_id": 1, "title": "Groceries", "created_by_id": null,
            "created": "2026-12-14T20:23:07+00:00",
        }))
        .unwrap();
        assert_of_attaches_every_member::<todo_list::Model, _>(&TodoList::of(&list, 2).unwrap());
        assert_of_attaches_every_member::<todo::Model, _>(
            &Todo::of(&todo_row(false, None)).unwrap(),
        );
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
        assert_of_attaches_every_member::<invitation::Model, _>(&{
            // the model's fields but the secret one, which no JSON form has
            let mut keys = serde_json::to_value(&view.invitation).unwrap();
            keys["token_hash"] = json!("left out of every row");
            keys
        });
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

    /// The drift test itself: it must refuse a view that lacks a member, and one too narrow.
    #[test]
    fn the_drift_test_sees_a_missing_member_and_a_narrower_type() {
        #[derive(Serialize, Deserialize)]
        struct WithoutIsAssigned {
            id: i64,
            list_id: i64,
            title: String,
            done: bool,
            due: Option<String>,
            assigned_to_id: Option<i32>,
            created_by_id: Option<i32>,
            created: String,
            updated: String,
            label: String,
        }
        #[derive(Serialize, Deserialize)]
        struct NarrowKey {
            id: i32,
            name: String,
        }
        #[derive(Serialize, Deserialize)]
        struct NotNullable {
            id: i64,
            family_id: i64,
            title: String,
            created_by_id: i32,
            created: String,
            open_count: i64,
        }
        let fails = |check: fn()| std::panic::catch_unwind(check).is_err();
        assert!(fails(assert_view_is::<todo::Model, WithoutIsAssigned>));
        assert!(fails(assert_view_is::<family::Model, NarrowKey>));
        assert!(fails(assert_view_is::<todo_list::Model, NotNullable>));
    }

    #[test]
    fn a_todo_view_carries_the_generated_members_and_djangos_date_texts() {
        let open = Todo::of(&todo_row(false, None)).unwrap();
        assert_eq!((open.label.as_str(), open.is_assigned), ("Milk", false));
        let done = Todo::of(&todo_row(true, Some(4))).unwrap();
        assert_eq!((done.label.as_str(), done.is_assigned), ("✓ Milk", true));
        assert_eq!(done.due.as_deref(), Some("2026-12-24"));
        assert_eq!(done.created, "2026-12-14T20:23:07.038225+00:00");
    }
}
