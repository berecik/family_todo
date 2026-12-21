//! What the app does with the data beyond a model's own operations (which are generated:
//! `crate::generated::data`), written once, against the generated models and whatever store is
//! given: the session's store of the service, or rows in memory. Nothing here knows a URL, and
//! no value of a decorated member is computed here: each is read from the generated member.

// See views.rs: values only go out, and cannot fail to serialise.
#![cfg_attr(target_arch = "wasm32", allow(deprecated))]

use django_orm_bridge::Store;
use family_todo_models::auth::user;
use family_todo_models::families::family::{self, FamilyLike};
use family_todo_models::families::membership::MembershipShared;
use family_todo_models::todos::todo::{self, TodoShared};
use serde::{Deserialize, Serialize};

use crate::generated::error::{ErrorKind, ProviderError};
use crate::views::{FamilyPeople, InvitationState, Member};

/// What Django's rule says of a title somebody typed (`backend/todos/titles.py`): the title as
/// it is stored (`cleaned_title`), and why it cannot be (`title_problem` of that title), in
/// words to show. Both are the generated `@shared` members of `Todo`, asked of a row with the
/// typed title, exactly as Django's `clean()` asks them: nothing of the rule is written here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(target_arch = "wasm32", derive(tsify::Tsify))]
#[cfg_attr(target_arch = "wasm32", tsify(into_wasm_abi))]
pub struct TitleCheck {
    pub cleaned: String,
    pub problem: Option<String>,
}

/// A todo with nothing but `title`: what the generated members are asked of.
fn titled(title: String) -> todo::Model {
    todo::Model {
        id: 0,
        list_id: 0,
        title,
        done: false,
        due: None,
        assigned_to_id: None,
        created_by_id: None,
        created: Default::default(),
        updated: Default::default(),
    }
}

/// Django's rule of a todo's title, of what somebody typed ([`TitleCheck`]).
pub fn todo_title(typed: &str) -> TitleCheck {
    let cleaned = titled(typed.to_owned()).cleaned_title();
    let problem = titled(cleaned.clone()).title_problem();
    TitleCheck { cleaned, problem }
}

/// The title to store for what somebody typed, or its problem as a refusal in words to show,
/// before anything is sent (the database refuses the same, in no words).
pub fn title(typed: &str) -> Result<String, ProviderError> {
    let check = todo_title(typed);
    match check.problem {
        None => Ok(check.cleaned),
        Some(problem) => {
            Err(ProviderError::new(ErrorKind::Refused, problem.clone()).with_message(problem))
        }
    }
}

/// The screen "Members and invitations" of a family: who is in it (`family.memberships`, each
/// with the user's names), whether the user `me` is an organiser (`Membership.is_organiser`, the
/// generated member), and, an organiser's alone, the family's invitations in
/// `Invitation.Meta.ordering` (newest first), each with `Invitation.is_open(now)` and the user
/// name of who joined with it. A family the store does not show is `DoesNotExist`.
pub async fn people<S: Store>(
    store: &S,
    family_id: i64,
    me: i32,
    now: django_orm_bridge::types::DateTime,
) -> Result<FamilyPeople, ProviderError> {
    let family = get::<family::Model, S>(store, family_id).await?;
    let memberships = family.memberships(store).to_vec().await?;
    let can_invite = memberships
        .iter()
        .any(|m| m.user_id == me && m.is_organiser());
    let invitations = if can_invite {
        family.invitations(store).to_vec().await?
    } else {
        Vec::new()
    };
    // one query for every user named: the members, and who joined by an invitation
    let named = memberships
        .iter()
        .map(|m| m.user_id)
        .chain(invitations.iter().filter_map(|i| i.accepted_by_id));
    let users = user::Model::objects(store)
        .filter(user::fields::ID.is_in(named))
        .to_vec()
        .await?;
    let user = |id: i32| users.iter().find(|u| u.id == id);
    let mut members: Vec<Member> = memberships
        .iter()
        .filter_map(|m| {
            user(m.user_id).map(|u| Member {
                id: u.id,
                username: u.username.clone(),
                first_name: u.first_name.clone(),
                last_name: u.last_name.clone(),
                role: m.role.clone(),
            })
        })
        .collect();
    // by user name: a store orders by the model's own fields, not by a related model's
    members.sort_by(|a, b| a.username.cmp(&b.username));
    let invitations = invitations
        .iter()
        .map(|row| {
            let by = row.accepted_by_id.and_then(user);
            InvitationState::of(row, now, by.map(|u| u.username.clone()))
        })
        .collect::<Result<_, ProviderError>>()?;
    Ok(FamilyPeople {
        members,
        can_invite,
        invitations,
    })
}

/// `Model.objects.get(pk=...)`.
async fn get<M: django_orm_bridge::BridgeModel, S: Store>(
    store: &S,
    pk: M::Pk,
) -> Result<M, ProviderError> {
    Ok(store
        .get::<M>(pk)
        .await?
        .ok_or_else(|| django_orm_bridge::StoreError::DoesNotExist {
            model: M::LABEL.to_owned(),
        })?)
}

#[cfg(test)]
mod tests {
    use django_orm_bridge::MemoryStore;
    use serde_json::{Value, json};

    use super::*;

    fn todo_json(
        id: i64,
        list_id: i64,
        title: &str,
        done: bool,
        due: Option<&str>,
        created: &str,
    ) -> Value {
        json!({
            "id": id, "list_id": list_id, "title": title, "done": done, "due": due,
            "assigned_to_id": null, "created_by_id": null,
            "created": created, "updated": created,
        })
    }

    fn list_json(id: i64, family_id: i64, title: &str) -> Value {
        json!({
            "id": id, "family_id": family_id, "title": title, "created_by_id": null,
            "created": "2026-12-01T10:00:00+00:00",
        })
    }

    /// Two families, lists out of order, todos that only `Meta.ordering` puts right.
    fn store() -> MemoryStore {
        let store = MemoryStore::new(family_todo_models::registry());
        let families = [
            json!({"id": 2, "name": "Zoo"}),
            json!({"id": 1, "name": "Demo family"}),
        ];
        store.load_json("families.Family", families).unwrap();
        let lists = [
            list_json(10, 1, "Groceries"),
            list_json(11, 1, "Chores"),
            list_json(12, 2, "Animals"),
        ];
        store.load_json("todos.TodoList", lists).unwrap();
        let todos = [
            todo_json(
                100,
                10,
                "Done long ago",
                true,
                None,
                "2026-12-01T10:00:00+00:00",
            ),
            todo_json(
                101,
                10,
                "No date, older",
                false,
                None,
                "2026-12-02T10:00:00+00:00",
            ),
            todo_json(
                102,
                10,
                "Due later",
                false,
                Some("2026-12-24"),
                "2026-12-03T10:00:00+00:00",
            ),
            todo_json(
                103,
                10,
                "Due first",
                false,
                Some("2026-12-20"),
                "2026-12-04T10:00:00+00:00",
            ),
            todo_json(104, 11, "Trash", false, None, "2026-12-05T10:00:00+00:00"),
        ];
        store.load_json("todos.Todo", todos).unwrap();
        store
            .load_expression_json(
                "todos.TodoList",
                "open_count",
                [
                    (json!(10), json!(3)),
                    (json!(11), json!(1)),
                    (json!(12), json!(0)),
                ],
            )
            .unwrap();
        let invitation = |id: i64, family_id: i64, created: &str, revoked: Option<&str>| {
            json!({
                "id": id, "family_id": family_id, "email": format!("guest{id}@example.org"),
                "role": "child", "invited_by_id": null, "created": created,
                "expires": "2026-12-20T10:00:00+00:00", "accepted_by_id": null,
                "accepted_at": null, "revoked_at": revoked,
            })
        };
        let invitations = [
            invitation(50, 1, "2026-12-13T10:00:00+00:00", None),
            invitation(
                51,
                1,
                "2026-12-14T10:00:00+00:00",
                Some("2026-12-14T11:00:00+00:00"),
            ),
            invitation(52, 2, "2026-12-14T10:00:00+00:00", None),
        ];
        store.load_json("families.Invitation", invitations).unwrap();
        for label in [
            "families.Family",
            "todos.TodoList",
            "todos.Todo",
            "families.Invitation",
        ] {
            store.mark_complete_label(label).unwrap();
        }
        store
    }

    /// The people of a family, from rows alone: the members by user name with their role,
    /// whether `me` is an organiser, and an organiser's invitations.
    #[tokio::test]
    async fn the_people_of_a_family_are_its_memberships_users_and_an_organisers_invitations() {
        let store = store();
        let user = |id: i32, name: &str| json!({"id": id, "username": name, "first_name": name.to_uppercase(), "last_name": ""});
        let users = [
            user(1, "mom"),
            user(2, "kid"),
            user(3, "gran"),
            user(4, "zoo"),
        ];
        store.load_json("auth.User", users).unwrap();
        let memberships = [
            json!({"id": 1, "family_id": 1, "user_id": 1, "role": "parent"}),
            json!({"id": 2, "family_id": 1, "user_id": 2, "role": "child"}),
            json!({"id": 3, "family_id": 2, "user_id": 4, "role": "parent"}),
        ];
        store.load_json("families.Membership", memberships).unwrap();
        // gran (3) joined by invitation 50 and has left since
        store
            .load_json(
                "families.Invitation",
                [json!({
                    "id": 50, "family_id": 1, "email": "guest50@example.org", "role": "child",
                    "invited_by_id": null, "created": "2026-12-13T10:00:00+00:00",
                    "expires": "2026-12-20T10:00:00+00:00", "accepted_by_id": 3,
                    "accepted_at": "2026-12-13T12:00:00+00:00", "revoked_at": null,
                })],
            )
            .unwrap();
        for label in ["auth.User", "families.Membership"] {
            store.mark_complete_label(label).unwrap();
        }
        let at = |text: &str| chrono::DateTime::parse_from_rfc3339(text).unwrap();
        let now = at("2026-12-15T10:00:00+00:00");

        let seen = people(&store, 1, 1, now).await.unwrap();
        let members: Vec<(&str, &str)> = seen
            .members
            .iter()
            .map(|m| (m.username.as_str(), m.role.as_str()))
            .collect();
        assert_eq!(
            members,
            [("kid", "child"), ("mom", "parent")],
            "by user name"
        );
        assert!(seen.can_invite);
        let shown: Vec<(i64, bool, bool, &str)> = seen
            .invitations
            .iter()
            .map(|i| {
                (
                    i.invitation.id,
                    i.invitation.is_pending,
                    i.is_open,
                    i.status.as_str(),
                )
            })
            .collect();
        // newest first: 51 was revoked; 50 was accepted, by gran
        assert_eq!(
            shown,
            [
                (51, false, false, "Revoked"),
                (50, false, false, "Joined: gran")
            ]
        );
        // a child sees the members, and no invitation
        let seen = people(&store, 1, 2, now).await.unwrap();
        assert_eq!((seen.members.len(), seen.can_invite), (2, false));
        assert!(seen.invitations.is_empty());
        // a family the store does not show
        let error = people(&store, 99, 1, now).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::NotFound, "{error:?}");
    }

    /// `is_open` is asked at the time given: a pending invitation is open until it expires.
    #[tokio::test]
    async fn an_invitation_is_open_until_it_expires() {
        let store = store();
        store
            .load_json(
                "auth.User",
                [json!({"id": 4, "username": "zoo", "first_name": "", "last_name": ""})],
            )
            .unwrap();
        store
            .load_json(
                "families.Membership",
                [json!({"id": 3, "family_id": 2, "user_id": 4, "role": "parent"})],
            )
            .unwrap();
        for label in ["auth.User", "families.Membership"] {
            store.mark_complete_label(label).unwrap();
        }
        let at = |text: &str| chrono::DateTime::parse_from_rfc3339(text).unwrap();
        let open = people(&store, 2, 4, at("2026-12-15T10:00:00+00:00"))
            .await
            .unwrap();
        let state = &open.invitations[0];
        assert_eq!(
            (
                state.invitation.is_pending,
                state.is_open,
                state.status.as_str()
            ),
            (true, true, "Open")
        );
        // a week later it has expired: pending still, open no more
        let later = people(&store, 2, 4, at("2026-12-22T10:00:00+00:00"))
            .await
            .unwrap();
        let state = &later.invitations[0];
        assert_eq!(
            (
                state.invitation.is_pending,
                state.is_open,
                state.status.as_str()
            ),
            (true, false, "Expired")
        );
    }

    /// What somebody typed is asked of Django's rule through the generated members: trimmed,
    /// and what the database would refuse refused here, in its words.
    #[test]
    fn a_title_is_the_generated_members_answer_to_what_was_typed() {
        assert_eq!(title("  Eggs ").unwrap(), "Eggs");
        for (bad, words) in [
            ("", "title: 1 to 200 characters"),
            ("   ", "title: 1 to 200 characters"),
            (&*"x".repeat(201), "title: 1 to 200 characters"),
            ("a\u{0}b", "title: control characters"),
            ("a\nb", "title: control characters"),
        ] {
            let error = title(bad).unwrap_err();
            assert_eq!(error.kind, ErrorKind::Refused, "{bad:?}");
            assert!(error.message.starts_with(words), "{bad:?}: {error:?}");
            assert_eq!(
                todo_title(bad).problem.as_deref(),
                Some(error.message.as_str())
            );
        }
        assert_eq!(title(&"é".repeat(200)).unwrap().chars().count(), 200);
        // the rule is Django's (todos/titles.py): a no-break space at an end is a space, and a
        // title of zero-width characters shows nothing (the review's C16 and C17)
        assert_eq!(title("\u{a0}Eggs\u{a0}").unwrap(), "Eggs");
        for unseen in ["\u{200b}", "\u{a0}", " \u{feff}\u{200d} "] {
            let error = title(unseen).unwrap_err();
            assert!(
                error.message.starts_with("title: 1 to 200 characters"),
                "{unseen:?}: {error:?}"
            );
        }
        let check = todo_title(" Milk ");
        assert_eq!((check.cleaned.as_str(), check.problem), ("Milk", None));
    }
}
