//! What the app does with the data, written once, against the generated models and whatever
//! store is given: `MemoryStore` in the tests here, the service behind [`crate::source`] in the
//! fronts, the bridge's remote store later. Nothing here knows a URL, and no value of a decorated
//! member is computed here: each is read from the generated member.

use django_orm_bridge::{Store, StoreError};
use family_todo_models::families::family::{self, FamilyLike};
use family_todo_models::todos::todo;
use family_todo_models::todos::todo_list::{self, TodoListLike};

use crate::views::{Family, InvitationState, Todo, TodoList};

/// The families the store shows, in `Family.Meta.ordering`. They are "mine" because the service
/// gives a user only their own: a store that replaces today's must keep that scoping.
pub async fn families<S: Store>(store: &S) -> Result<Vec<Family>, StoreError> {
    family::Model::objects(store)
        .to_vec()
        .await?
        .iter()
        .map(Family::of)
        .collect()
}

/// The lists of a family in `TodoList.Meta.ordering`, each with its `open_count`.
pub async fn lists<S: Store>(store: &S, family_id: i64) -> Result<Vec<TodoList>, StoreError> {
    let family = get::<family::Model, S>(store, family_id).await?;
    let lists = family.lists(store).to_vec().await?;
    let counts = todo_list::expressions::OPEN_COUNT
        .values(store, lists.iter().map(|l| l.id).collect())
        .await?;
    lists
        .iter()
        .map(|list| {
            let open_count = counts
                .iter()
                .find(|(pk, _)| *pk == list.id)
                .map(|(_, count)| *count)
                .ok_or_else(|| StoreError::NotCached {
                    model: "todos.TodoList".to_owned(),
                    what: format!("open_count of {}", list.id),
                })?;
            TodoList::of(list, open_count)
        })
        .collect()
}

/// The todos of a list in `Todo.Meta.ordering` (open first, then by due date).
pub async fn todos<S: Store>(store: &S, list_id: i64) -> Result<Vec<Todo>, StoreError> {
    let list = get::<todo_list::Model, S>(store, list_id).await?;
    list.todos(store)
        .to_vec()
        .await?
        .iter()
        .map(Todo::of)
        .collect()
}

/// `Todo.objects.create(list=..., title=...)`: everything else is Django's default.
pub async fn add_todo<S: Store>(store: &S, list_id: i64, title: &str) -> Result<Todo, StoreError> {
    let new = todo::New {
        id: None,
        list_id,
        title: title.to_owned(),
        done: None,
        due: None,
        assigned_to_id: None,
        created_by_id: None,
        created: None,
        updated: None,
    };
    Todo::of(&todo::Model::objects(store).create(new).await?)
}

/// `todo.done = done; todo.save(update_fields=["done"])`.
pub async fn set_todo_done<S: Store>(
    store: &S,
    todo_id: i64,
    done: bool,
) -> Result<Todo, StoreError> {
    let changes = todo::Changes {
        done: Some(done),
        ..Default::default()
    };
    Todo::of(&store.update::<todo::Model>(todo_id, changes).await?)
}

/// `todo.title = title; todo.save(update_fields=["title"])`.
pub async fn rename_todo<S: Store>(
    store: &S,
    todo_id: i64,
    title: &str,
) -> Result<Todo, StoreError> {
    let changes = todo::Changes {
        title: Some(title.to_owned()),
        ..Default::default()
    };
    Todo::of(&store.update::<todo::Model>(todo_id, changes).await?)
}

/// `todo.delete()`. A todo that is gone already is `DoesNotExist`.
pub async fn delete_todo<S: Store>(store: &S, todo_id: i64) -> Result<(), StoreError> {
    get::<todo::Model, S>(store, todo_id)
        .await?
        .delete(store)
        .await?;
    Ok(())
}

/// The invitations of a family the store holds, in `Invitation.Meta.ordering` (newest first),
/// each with `Invitation.is_open(now)` and the user name of who joined with it (`joined`: by
/// the invitation's key, as the service names them; a user is no row of the store).
pub async fn invitations<S: Store>(
    store: &S,
    family_id: i64,
    now: django_orm_bridge::types::DateTime,
    joined: &[(i64, String)],
) -> Result<Vec<InvitationState>, StoreError> {
    let family = get::<family::Model, S>(store, family_id).await?;
    family
        .invitations(store)
        .to_vec()
        .await?
        .iter()
        .map(|row| {
            let by = joined.iter().find(|(id, _)| *id == row.id);
            InvitationState::of(row, now, by.map(|(_, name)| name.clone()))
        })
        .collect()
}

/// `Model.objects.get(pk=...)`.
async fn get<M: django_orm_bridge::BridgeModel, S: Store>(
    store: &S,
    pk: M::Pk,
) -> Result<M, StoreError> {
    store
        .get::<M>(pk)
        .await?
        .ok_or_else(|| StoreError::DoesNotExist {
            model: M::LABEL.to_owned(),
        })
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

    #[tokio::test]
    async fn invitations_of_a_family_come_newest_first_with_is_open_at_the_time_given() {
        let at = |text: &str| chrono::DateTime::parse_from_rfc3339(text).unwrap();
        let joined = [(50, "gran".to_owned())];
        let found = invitations(&store(), 1, at("2026-12-15T10:00:00+00:00"), &joined)
            .await
            .unwrap();
        let shown: Vec<(i64, bool, bool, Option<&str>)> = found
            .iter()
            .map(|i| {
                (
                    i.invitation.id,
                    i.invitation.is_pending,
                    i.is_open,
                    i.accepted_by.as_deref(),
                )
            })
            .collect();
        // 51 was revoked; 50 is pending and, at that time, open
        assert_eq!(
            shown,
            [(51, false, false, None), (50, true, true, Some("gran"))]
        );
        // a week later the pending one has expired: pending still, open no more
        let later = invitations(&store(), 1, at("2026-12-22T10:00:00+00:00"), &[])
            .await
            .unwrap();
        assert_eq!(
            (later[1].invitation.is_pending, later[1].is_open),
            (true, false)
        );
    }

    #[tokio::test]
    async fn families_come_by_name() {
        let names: Vec<String> = families(&store())
            .await
            .unwrap()
            .into_iter()
            .map(|f| f.name)
            .collect();
        assert_eq!(names, ["Demo family", "Zoo"]);
    }

    #[tokio::test]
    async fn lists_of_a_family_come_in_djangos_order_with_the_stores_open_count() {
        let found = lists(&store(), 1).await.unwrap();
        let shown: Vec<(&str, i64)> = found
            .iter()
            .map(|l| (l.title.as_str(), l.open_count))
            .collect();
        // the store's value (3), not a count of the rows held
        assert_eq!(shown, [("Chores", 1), ("Groceries", 3)]);
    }

    #[tokio::test]
    async fn a_list_without_a_cached_open_count_is_an_error_never_a_guess() {
        let store = store();
        store
            .load_json("todos.TodoList", [list_json(13, 1, "New")])
            .unwrap();
        let error = lists(&store, 1).await.unwrap_err();
        assert!(matches!(error, StoreError::NotCached { .. }), "{error:?}");
    }

    #[tokio::test]
    async fn todos_come_in_djangos_order_with_the_generated_label() {
        let found = todos(&store(), 10).await.unwrap();
        let labels: Vec<&str> = found.iter().map(|t| t.label.as_str()).collect();
        // Todo.Meta.ordering: done, due (NULLs last), created, id
        assert_eq!(
            labels,
            [
                "Due first",
                "Due later",
                "No date, older",
                "✓ Done long ago"
            ]
        );
    }

    #[tokio::test]
    async fn a_missing_family_or_list_does_not_exist() {
        let store = store();
        for error in [
            lists(&store, 99).await.unwrap_err(),
            todos(&store, 99).await.unwrap_err(),
        ] {
            assert!(
                matches!(error, StoreError::DoesNotExist { .. }),
                "{error:?}"
            );
        }
    }

    #[tokio::test]
    async fn completing_and_renaming_change_the_row_and_its_label() {
        let store = store();
        let done = set_todo_done(&store, 103, true).await.unwrap();
        assert_eq!((done.done, done.label.as_str()), (true, "✓ Due first"));
        let renamed = rename_todo(&store, 103, "Eggs").await.unwrap();
        assert_eq!(renamed.label, "✓ Eggs");
        // a done todo sorts after the open ones (and, with a date, before the done one without)
        let ids: Vec<i64> = todos(&store, 10)
            .await
            .unwrap()
            .iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(ids, [102, 101, 103, 100]);
        let reopened = set_todo_done(&store, 103, false).await.unwrap();
        assert_eq!(reopened.label, "Eggs");
    }

    #[tokio::test]
    async fn deleting_removes_the_todo_and_a_second_delete_does_not_exist() {
        let store = store();
        delete_todo(&store, 104).await.unwrap();
        assert!(todos(&store, 11).await.unwrap().is_empty());
        let error = delete_todo(&store, 104).await.unwrap_err();
        assert!(
            matches!(error, StoreError::DoesNotExist { .. }),
            "{error:?}"
        );
    }

    /// `add_todo` leaves the defaults to the store: the in-memory one has none and refuses, the
    /// service applies Django's (proved through the service's store in `source`).
    #[tokio::test]
    async fn adding_leaves_the_defaults_to_the_store() {
        let error = add_todo(&store(), 10, "Milk").await.unwrap_err();
        assert!(matches!(error, StoreError::Refused(_)), "{error:?}");
    }
}
