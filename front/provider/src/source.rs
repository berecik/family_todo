//! **TEMPORARY, until django_orm_bridge 0.5** (`RemoteStore` and the service's `serve` over
//! WebSocket): where the rows come from today.
//!
//! [`AppStore`] is a [`Store`], so everything in [`crate::app`] runs on it unchanged. It holds a
//! `MemoryStore` and fills it from the JSON the service's first API answers (`/me`,
//! `/families/{id}/lists`, `/lists/{id}`) through ONE generic loader ([`load`]); a write goes to
//! the service's endpoint for the model ([`ROUTES`]) and the row it answers is put in the
//! memory. With 0.5 this file becomes `pub type AppStore = RemoteStore` (plus `sync` and
//! `clear`, which then have nothing to do): nothing else in the crate names an endpoint of the
//! data or the memory.
//!
//! What it does not do, and the remote store will: a user or a membership as a row (the service
//! answers users as `id` and names only, which is no whole row, so `auth.User` and
//! `families.Membership` stay unheld and answer `NotCached`); one round trip instead of one per
//! list on [`AppStore::sync`]; changes made by others without a `sync`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

use django_orm_bridge::{BridgeModel, Deleted, MemoryStore, ModelMeta, Query, Store, StoreError};
use serde_json::{Map, Value};

use crate::http::{Api, Failure, FailureKind, Method, Transport};
use crate::views::SessionUser;

/// The store the fronts' provider runs on.
pub struct AppStore<T> {
    api: Arc<Api<T>>,
    memory: RwLock<Arc<MemoryStore>>,
    /// The service answered 401 to a request of the store. `StoreError` has no variant for
    /// "not authenticated" (a finding for 0.5), so it is kept here for the provider to ask.
    session_ended: AtomicBool,
}

/// The models whose every reachable row a `sync` loads; the others answer `NotCached`.
const HELD: &[&str] = &["families.Family", "todos.TodoList", "todos.Todo"];

/// The service's endpoints for a model's writes, and the fields each takes (api/README.md).
/// Hand-written per model: the remote store needs none of it.
struct Route {
    label: &'static str,
    /// `(the New field that names the parent, the path before it, the path after it, the fields taken)`.
    create: Option<(
        &'static str,
        &'static str,
        &'static str,
        &'static [&'static str],
    )>,
    /// `(the path before the key, the fields taken)`: PATCH.
    update: Option<(&'static str, &'static [&'static str])>,
    /// The path before the key: DELETE.
    delete: Option<&'static str>,
    /// The field naming the list whose `open_count` and order a write of this model changes.
    list_field: Option<&'static str>,
}

const ROUTES: &[Route] = &[
    Route {
        label: "todos.Todo",
        create: Some((
            "list_id",
            "/lists/",
            "/todos",
            &["title", "due", "assigned_to_id"],
        )),
        update: Some(("/todos/", &["title", "done", "due", "assigned_to_id"])),
        delete: Some("/todos/"),
        list_field: Some("list_id"),
    },
    Route {
        label: "todos.TodoList",
        create: Some(("family_id", "/families/", "/lists", &["title"])),
        update: None,
        delete: Some("/lists/"),
        list_field: None,
    },
];

fn refused(text: String) -> StoreError {
    StoreError::Refused(text)
}

fn route<M: BridgeModel>() -> Result<&'static Route, StoreError> {
    ROUTES.iter().find(|r| r.label == M::LABEL).ok_or_else(|| {
        refused(format!(
            "{}: the service has no endpoint to write it",
            M::LABEL
        ))
    })
}

fn meta(label: &str) -> Result<&'static ModelMeta, StoreError> {
    family_todo_models::registry()
        .iter()
        .find(|m| m.label == label)
        .ok_or_else(|| refused(format!("the models have no {label}")))
}

/// THE loader: puts rows the service answered into the memory, whatever the model. Of each JSON
/// object it takes the model's fields (the row) and its `@expression` members (their values, as
/// the database computed them), and leaves the rest (what an endpoint nests in). The rows, as
/// they were put.
fn load(memory: &MemoryStore, label: &str, answered: &[Value]) -> Result<Vec<Value>, StoreError> {
    let meta = meta(label)?;
    let mut rows = Vec::with_capacity(answered.len());
    let mut members: Vec<Vec<(Value, Value)>> = vec![Vec::new(); meta.expressions.len()];
    for value in answered {
        let object = value.as_object().ok_or_else(|| {
            StoreError::Backend(format!("{label}: the service answered no object"))
        })?;
        let row: Map<String, Value> = meta
            .fields
            .iter()
            .filter(|f| !f.secret)
            .filter_map(|f| object.get(f.name).map(|v| (f.name.to_owned(), v.clone())))
            .collect();
        let pk = row.get(meta.pk).cloned().unwrap_or(Value::Null);
        for (held, member) in members.iter_mut().zip(meta.expressions) {
            if let Some(value) = object.get(member.name) {
                held.push((pk.clone(), value.clone()));
            }
        }
        rows.push(Value::Object(row));
    }
    // a row that misses a field refuses the whole load, and nothing is put
    memory.load_json(label, rows.clone())?;
    for (held, member) in members.into_iter().zip(meta.expressions) {
        memory.load_expression_json(label, member.name, held)?;
    }
    Ok(rows)
}

fn items(value: &Value, what: &str) -> Result<Vec<Value>, StoreError> {
    value
        .as_array()
        .cloned()
        .ok_or_else(|| StoreError::Backend(format!("{what}: the service answered no list")))
}

fn read<M: BridgeModel>(row: Value) -> Result<M, StoreError> {
    serde_json::from_value(row).map_err(|_| {
        StoreError::Backend(format!(
            "{}: the service's row does not read as the model",
            M::LABEL
        ))
    })
}

/// The JSON form of a `New`, a `Changes` or a key.
fn json<V: serde::Serialize>(value: &V, label: &str) -> Result<Value, StoreError> {
    serde_json::to_value(value).map_err(|_| StoreError::Backend(format!("{label}: no JSON form")))
}

/// A key as it stands in a path.
fn in_path(key: &Value) -> String {
    match key {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// The fields of `given` as the body of a request, when the endpoint takes each of them.
fn body(label: &str, given: Map<String, Value>, taken: &[&str]) -> Result<Value, StoreError> {
    if let Some(key) = given.keys().find(|k| !taken.contains(&k.as_str())) {
        return Err(refused(format!(
            "{label}: the service does not take `{key}` from a client"
        )));
    }
    Ok(Value::Object(given))
}

impl<T: Transport> AppStore<T> {
    pub fn new(api: Arc<Api<T>>) -> AppStore<T> {
        AppStore {
            api,
            memory: RwLock::new(Arc::new(MemoryStore::new(family_todo_models::registry()))),
            session_ended: AtomicBool::new(false),
        }
    }

    fn memory(&self) -> Arc<MemoryStore> {
        self.memory
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn replace(&self, memory: MemoryStore) {
        *self.memory.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(memory);
    }

    /// Forgets every row (at logout).
    pub fn clear(&self) {
        self.replace(MemoryStore::new(family_todo_models::registry()));
    }

    /// Whether the service refused the token since this was last asked.
    pub fn take_session_ended(&self) -> bool {
        self.session_ended.swap(false, Ordering::Relaxed)
    }

    fn failed(&self, failure: Failure, label: &str) -> StoreError {
        match failure.kind {
            FailureKind::Unreachable | FailureKind::Busy | FailureKind::RateLimited => {
                StoreError::Unavailable(failure.message)
            }
            FailureKind::NotFound => StoreError::DoesNotExist {
                model: label.to_owned(),
            },
            FailureKind::Refused => refused(failure.message),
            FailureKind::Unauthorized | FailureKind::InvalidCredentials => {
                self.session_ended.store(true, Ordering::Relaxed);
                refused("the session has ended".to_owned())
            }
            FailureKind::Unexpected => StoreError::Backend(failure.message),
        }
    }

    async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        label: &str,
    ) -> Result<Value, StoreError> {
        let answer = self
            .api
            .call(method, path, body)
            .await
            .map_err(|f| self.failed(f, label))?;
        Ok(answer.unwrap_or(Value::Null))
    }

    /// Reads everything the user may see into a fresh memory and swaps it in: their families,
    /// each family's lists with `open_count`, each list's todos. The user the token belongs to.
    pub async fn sync(&self) -> Result<SessionUser, StoreError> {
        let fresh = MemoryStore::new(family_todo_models::registry());
        let me = self.call(Method::Get, "/me", None, "auth.User").await?;
        let user: SessionUser = serde_json::from_value(me["user"].clone())
            .map_err(|_| StoreError::Backend("/me: the user does not read".to_owned()))?;
        for family in load(&fresh, "families.Family", &items(&me["families"], "/me")?)? {
            let path = format!("/families/{}/lists", in_path(&family["id"]));
            let lists = self
                .call(Method::Get, &path, None, "families.Family")
                .await?;
            for list in load(&fresh, "todos.TodoList", &items(&lists, &path)?)? {
                let path = format!("/lists/{}", in_path(&list["id"]));
                let detail = self
                    .call(Method::Get, &path, None, "todos.TodoList")
                    .await?;
                load(&fresh, "todos.Todo", &items(&detail["todos"], &path)?)?;
            }
        }
        for label in HELD {
            fresh.mark_complete_label(label)?;
        }
        self.replace(fresh);
        Ok(user)
    }

    /// After a write to a todo: the list again, for the database's `open_count` (never counted
    /// here) and for todos others changed. The write itself is done and answered; when this
    /// read fails the count stays as it was until the next `sync`, rather than failing a write
    /// that happened.
    async fn reread_list(&self, list_id: &Value) {
        let path = format!("/lists/{}", in_path(list_id));
        let Ok(detail) = self.call(Method::Get, &path, None, "todos.TodoList").await else {
            return;
        };
        let memory = self.memory();
        let Ok(answered) = items(&detail["todos"], &path) else {
            return;
        };
        if load(&memory, "todos.TodoList", std::slice::from_ref(&detail)).is_err() {
            return;
        }
        let Ok(todos) = load(&memory, "todos.Todo", &answered) else {
            return;
        };
        // todos of the list that the service no longer has
        let held = memory.rows_json("todos.Todo").unwrap_or_default();
        for gone in held
            .iter()
            .filter(|t| &t["list_id"] == list_id && !todos.iter().any(|a| a["id"] == t["id"]))
        {
            if let Ok(pk) = serde_json::from_value::<i64>(gone["id"].clone()) {
                let _ = memory
                    .delete::<family_todo_models::todos::todo::Model>(pk)
                    .await;
            }
        }
    }
}

impl<T: Transport> Store for AppStore<T> {
    async fn get<M: BridgeModel>(&self, pk: M::Pk) -> Result<Option<M>, StoreError> {
        self.memory().get::<M>(pk).await
    }

    async fn list<M: BridgeModel>(&self, query: Query<M>) -> Result<Vec<M>, StoreError> {
        self.memory().list(query).await
    }

    async fn count<M: BridgeModel>(&self, query: Query<M>) -> Result<u64, StoreError> {
        self.memory().count(query).await
    }

    async fn expression_values<M: BridgeModel>(
        &self,
        name: &str,
        pks: Vec<M::Pk>,
    ) -> Result<Vec<(M::Pk, Value)>, StoreError> {
        self.memory().expression_values::<M>(name, pks).await
    }

    /// `objects.create`: the service applies Django's defaults and answers the row.
    async fn insert<M: BridgeModel>(&self, new: M::New) -> Result<M, StoreError> {
        let route = route::<M>()?;
        let (parent, before, after, taken) = route.create.ok_or_else(|| {
            refused(format!(
                "{}: the service has no endpoint to create it",
                M::LABEL
            ))
        })?;
        let Value::Object(mut given) = json(&new, M::LABEL)? else {
            return Err(StoreError::Backend(format!(
                "{}: New is no object",
                M::LABEL
            )));
        };
        let parent = given.remove(parent).unwrap_or(Value::Null);
        let path = format!("{before}{}{after}", in_path(&parent));
        let answered = self
            .call(
                Method::Post,
                &path,
                Some(body(M::LABEL, given, taken)?),
                M::LABEL,
            )
            .await?;
        let mut rows = load(&self.memory(), M::LABEL, &[answered])?;
        let row = rows.pop().unwrap_or(Value::Null);
        if let Some(field) = route.list_field {
            self.reread_list(&row[field]).await;
        }
        read(row)
    }

    /// `save(update_fields=...)`: the service sets `auto_now` and answers the row.
    async fn update<M: BridgeModel>(
        &self,
        pk: M::Pk,
        changes: M::Changes,
    ) -> Result<M, StoreError> {
        let route = route::<M>()?;
        let (before, taken) = route.update.ok_or_else(|| {
            refused(format!(
                "{}: the service has no endpoint to change it",
                M::LABEL
            ))
        })?;
        let Value::Object(given) = json(&changes, M::LABEL)? else {
            return Err(StoreError::Backend(format!(
                "{}: Changes is no object",
                M::LABEL
            )));
        };
        let memory = self.memory();
        if given.is_empty() {
            // no changes: nothing written
            return memory
                .get::<M>(pk)
                .await?
                .ok_or_else(|| StoreError::DoesNotExist {
                    model: M::LABEL.to_owned(),
                });
        }
        let path = format!("{before}{}", in_path(&json(&pk, M::LABEL)?));
        let answered = match self
            .call(
                Method::Patch,
                &path,
                Some(body(M::LABEL, given, taken)?),
                M::LABEL,
            )
            .await
        {
            Ok(answered) => answered,
            Err(gone @ StoreError::DoesNotExist { .. }) => {
                // deleted elsewhere: the memory no longer shows it either
                let _ = memory.delete::<M>(pk).await;
                return Err(gone);
            }
            Err(other) => return Err(other),
        };
        let mut rows = load(&memory, M::LABEL, &[answered])?;
        let row = rows.pop().unwrap_or(Value::Null);
        if let Some(field) = route.list_field {
            self.reread_list(&row[field]).await;
        }
        read(row)
    }

    /// `delete()`: the service deletes as Django does; the memory follows with the same rules.
    async fn delete<M: BridgeModel>(&self, pk: M::Pk) -> Result<Deleted, StoreError> {
        let route = route::<M>()?;
        let before = route.delete.ok_or_else(|| {
            refused(format!(
                "{}: the service has no endpoint to delete it",
                M::LABEL
            ))
        })?;
        let memory = self.memory();
        let held = match memory.get::<M>(pk.clone()).await? {
            Some(row) => json(&row, M::LABEL)?,
            None => Value::Null,
        };
        let path = format!("{before}{}", in_path(&json(&pk, M::LABEL)?));
        match self.call(Method::Delete, &path, None, M::LABEL).await {
            // gone already (deleted elsewhere): nothing was deleted, as the contract says
            Ok(_) | Err(StoreError::DoesNotExist { .. }) => {}
            Err(other) => return Err(other),
        }
        let deleted = memory.delete::<M>(pk).await?;
        if let Some(field) = route.list_field.filter(|_| !held.is_null()) {
            self.reread_list(&held[field]).await;
        }
        Ok(deleted)
    }

    async fn save<M: BridgeModel>(&self, _row: M) -> Result<M, StoreError> {
        Err(refused(format!(
            "{}: the service takes changes field by field (update), not whole rows",
            M::LABEL
        )))
    }

    async fn update_where<M: BridgeModel>(
        &self,
        _query: Query<M>,
        _changes: M::Changes,
    ) -> Result<u64, StoreError> {
        Err(refused(format!(
            "{}: the service has no bulk update",
            M::LABEL
        )))
    }
}
