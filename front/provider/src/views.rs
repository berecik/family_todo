//! What crosses to the fronts: one plain struct per model shown, the row in the models' JSON form
//! (dates and times as the text Django writes) with the values of its decorated members.
//!
//! **Hand-written per model, and it should not be**: the generated `Model` cannot cross by itself
//! (the binding generators need their derives on the type, and a member is a method, not data).
//! Every struct here repeats a model's fields; `tests::a_view_is_its_model_and_its_members` fails
//! when one drifts from its model. django_orm_bridge 0.6 (`dart` / `typescript` targets) is meant
//! to generate these.

// tsify deprecates `into_wasm_abi` for `Ts<T>` in the signatures: its conversion panics instead
// of returning an error. These structs only go out (no `from_wasm_abi`), and plain fields cannot
// fail to serialise; `Ts<T>` would need a second, web-only `impl Provider`.
#![cfg_attr(target_arch = "wasm32", allow(deprecated))]

use django_orm_bridge::StoreError;
use family_todo_models::families::family;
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

    use django_orm_bridge::BridgeModel;
    use serde_json::json;

    use super::*;

    /// The keys of the view's JSON form are the model's fields and the members named: a field
    /// added to the Django model (and regenerated) fails here until the view has it.
    fn assert_view_is<M: BridgeModel, V: Serialize>(view: &V, members: &[&str]) {
        let json = serde_json::to_value(view).unwrap();
        let keys: BTreeSet<&str> = json
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let expected: BTreeSet<&str> = M::FIELDS
            .iter()
            .map(|f| f.name)
            .chain(M::EXPRESSIONS.iter().map(|e| e.name))
            .chain(members.iter().copied())
            .collect();
        assert_eq!(keys, expected, "{}", M::LABEL);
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
        let family: family::Model =
            serde_json::from_value(json!({"id": 1, "name": "Demo"})).unwrap();
        assert_view_is::<family::Model, _>(&Family::of(&family).unwrap(), &[]);
        let list: todo_list::Model = serde_json::from_value(json!({
            "id": 3, "family_id": 1, "title": "Groceries", "created_by_id": null,
            "created": "2026-12-14T20:23:07+00:00",
        }))
        .unwrap();
        assert_view_is::<todo_list::Model, _>(&TodoList::of(&list, 2).unwrap(), &[]);
        assert_view_is::<todo::Model, _>(
            &Todo::of(&todo_row(false, None)).unwrap(),
            &["label", "is_assigned"],
        );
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
