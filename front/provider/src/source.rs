//! **TEMPORARY, until django_orm_bridge 0.5** (`RemoteStore` and the service's `serve` over
//! WebSocket): where the rows come from today.
//!
//! [`AppStore`] is a [`Store`], so everything in [`crate::app`] runs on it unchanged. It holds a
//! `MemoryStore` and fills it from the JSON the service's first API answers (`/me`,
//! `/families/{id}/lists`, `/lists/{id}`) through ONE generic loader ([`load`]); a write goes to
//! the service's endpoint for the model ([`ROUTES`]) and the row it answers is put in the
//! memory.
//!
//! **The contract of this file, for whatever replaces it in 0.5.** Nothing else in the crate
//! names an endpoint of the data or the memory, so the swap is this one file as long as the new
//! `AppStore` keeps what `inner` uses of it (a wrapper around `RemoteStore`, not a type alias):
//!
//! 1. `AppStore::new(api)`: built on the session's [`Api`] (its token and its generation);
//! 2. `start(token) -> generation`: another session begins (`None`: logged out) and every row
//!    of the one before is forgotten at once;
//! 3. `start_if(generation, token)`: the same, only if the session is still that one;
//! 4. `end_if_refused() -> bool`: whether the service refused the CURRENT session's token (and
//!    if so, the session is ended);
//! 5. `sync() -> SessionUser`: the user the token belongs to, with the store ready to answer
//!    (for a remote store: who am I, nothing to load);
//!
//! and `impl Store`, with the rule below about sessions, and the service's scoping: a store
//! shows a user only their own families, which is why `app::families` may list "all" of them.
//! The stand-in service of the tests (`testing.rs`) speaks today's HTTP API and is rewritten
//! with this file; `provider_tests.rs` keeps its cases.
//!
//! What it does not do, and the remote store will: a user or a membership as a row (the service
//! answers users as `id` and names only, which is no whole row, so `auth.User` and
//! `families.Membership` stay unheld and answer `NotCached`); one round trip instead of one per
//! list on [`AppStore::sync`]; changes made by others without a `sync`.
//!
//! Invitations and sign-in are not data access and stay endpoints of their own in 0.5 too
//! (docs/product-design.md): [`AppStore::people`], [`AppStore::invite`], [`AppStore::revoke`]
//! and [`AppStore::accept`] call them, under the same rule about sessions, and put the rows they
//! answer in the memory, where `app` reads them through the generated model.
//!
//! **Sessions do not leak into each other.** Every change of the token ([`AppStore::start`])
//! starts a new generation and empties the memory at once, under one lock. An operation that
//! awaits the service holds the generation, token and memory it began with (`Held`) and checks
//! the generation after every await: a `sync`, a write or a re-read that is answered after a
//! logout, or after another user's login, is dropped. The remote store must keep this rule.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use django_orm_bridge::{BridgeModel, Deleted, MemoryStore, ModelMeta, Query, Store, StoreError};
use serde_json::{Map, Value};

use crate::http::{Api, Failure, FailureKind, Method, Transport};
use crate::views::SessionUser;

/// The store the fronts' provider runs on.
pub struct AppStore<T> {
    api: Arc<Api<T>>,
    memory: RwLock<Arc<MemoryStore>>,
    /// The generation of the session whose token the service refused (401), 0 for none.
    /// `StoreError` has no variant for "not authenticated" (a finding for 0.5), so it is kept
    /// here for the provider to ask.
    refused_generation: AtomicU64,
}

/// What one operation holds of the session it began in: its generation, its token and its
/// memory. **Everything that awaits the service works on this, never on the store's current
/// state**: when the answer comes, the user may have logged out, or another may have logged in.
/// The operation then finds its generation over ([`AppStore::still`]): it returns no row, and
/// whatever it wrote went to a memory no session reads any more.
struct Held {
    generation: u64,
    token: Option<String>,
    memory: Arc<MemoryStore>,
}

fn session_over() -> StoreError {
    refused("the session has ended".to_owned())
}

/// The models whose every reachable row a `sync` loads; the others answer `NotCached`.
/// `families.Invitation` is held too, and filled per family by [`AppStore::people`]: an
/// organiser's rows, read when their screen is opened.
/// `accounts.OutgoingEmail` is held as what a user may see of it: no row (the memory's delete
/// of an invitation asks for the rows that go with it).
const HELD: &[&str] = &[
    "families.Family",
    "todos.TodoList",
    "todos.Todo",
    "families.Invitation",
    "accounts.OutgoingEmail",
];

/// What the service says of a family's people beyond the rows: the members as it shows users
/// (no whole rows, see above), whether the user is an organiser, and the user names of those
/// who joined by an invitation, by the invitation's key. The invitations themselves are rows of
/// the memory, read through the generated model.
pub struct People {
    pub members: Vec<Value>,
    pub organiser: bool,
    pub joined: Vec<(i64, String)>,
}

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

fn empty() -> MemoryStore {
    MemoryStore::new(family_todo_models::registry())
}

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
            memory: RwLock::new(Arc::new(empty())),
            refused_generation: AtomicU64::new(0),
        }
    }

    /// The session as it is now, for one operation.
    fn held(&self) -> Held {
        // under the memory's lock, which `start` holds while it changes the token: the three
        // belong to one session
        let memory = self.memory.read().unwrap_or_else(|e| e.into_inner());
        Held {
            generation: self.api.generation(),
            token: self.api.token(),
            memory: memory.clone(),
        }
    }

    /// Whether `held`'s session is still the store's.
    fn still(&self, held: &Held) -> Result<(), StoreError> {
        if self.api.generation() == held.generation {
            Ok(())
        } else {
            Err(session_over())
        }
    }

    /// Starts another session: the token changes (None: logged out) and every row is forgotten
    /// at once, together. Its generation.
    pub fn start(&self, token: Option<String>) -> u64 {
        let mut memory = self.memory.write().unwrap_or_else(|e| e.into_inner());
        *memory = Arc::new(empty());
        self.api.set_token(token)
    }

    /// [`AppStore::start`], if the session is still the one of `generation`; whether it was.
    pub fn start_if(&self, generation: u64, token: Option<String>) -> Option<u64> {
        let mut memory = self.memory.write().unwrap_or_else(|e| e.into_inner());
        if self.api.generation() != generation {
            return None;
        }
        *memory = Arc::new(empty());
        Some(self.api.set_token(token))
    }

    /// The rows of a model the store holds now.
    #[cfg(test)]
    pub(crate) fn held_json(&self, label: &str) -> Vec<Value> {
        self.held().memory.rows_json(label).unwrap()
    }

    /// When the service refused the token of the session that is still the store's: ends it
    /// (no token, no rows) and says so.
    pub fn end_if_refused(&self) -> bool {
        let refused = self.refused_generation.load(Ordering::SeqCst);
        refused != 0 && self.start_if(refused, None).is_some()
    }

    fn failed(&self, failure: Failure, label: &str, held: &Held) -> StoreError {
        match failure.kind {
            FailureKind::Unreachable | FailureKind::Busy | FailureKind::RateLimited => {
                StoreError::Unavailable(failure.message)
            }
            FailureKind::NotFound => StoreError::DoesNotExist {
                model: label.to_owned(),
            },
            FailureKind::Refused | FailureKind::Forbidden => refused(failure.message),
            // not an answer to a request with a token
            FailureKind::SignInRefused => StoreError::Backend(failure.message),
            FailureKind::Unauthorized | FailureKind::InvalidCredentials => {
                self.refused_generation
                    .store(held.generation, Ordering::SeqCst);
                session_over()
            }
            FailureKind::Unexpected => StoreError::Backend(failure.message),
        }
    }

    /// One request of `held`'s session, with its token. An answer that comes when the session
    /// is over is dropped, whatever it says (a 401 for the old token is not the new session's).
    async fn call(
        &self,
        held: &Held,
        method: Method,
        path: &str,
        body: Option<Value>,
        label: &str,
    ) -> Result<Value, StoreError> {
        let answer = self
            .api
            .call_as(held.token.clone(), method, path, body)
            .await;
        self.still(held)?;
        Ok(answer
            .map_err(|f| self.failed(f, label, held))?
            .unwrap_or(Value::Null))
    }

    /// Reads everything the user may see into a fresh memory and swaps it in: their families,
    /// each family's lists with `open_count`, each list's todos. The user the token belongs to.
    pub async fn sync(&self) -> Result<SessionUser, StoreError> {
        let held = self.held();
        let fresh = empty();
        let me = self
            .call(&held, Method::Get, "/me", None, "auth.User")
            .await?;
        let user: SessionUser = serde_json::from_value(me["user"].clone())
            .map_err(|_| StoreError::Backend("/me: the user does not read".to_owned()))?;
        for family in load(&fresh, "families.Family", &items(&me["families"], "/me")?)? {
            let path = format!("/families/{}/lists", in_path(&family["id"]));
            let lists = self
                .call(&held, Method::Get, &path, None, "families.Family")
                .await?;
            for list in load(&fresh, "todos.TodoList", &items(&lists, &path)?)? {
                let path = format!("/lists/{}", in_path(&list["id"]));
                let detail = self
                    .call(&held, Method::Get, &path, None, "todos.TodoList")
                    .await?;
                load(&fresh, "todos.Todo", &items(&detail["todos"], &path)?)?;
            }
        }
        for label in HELD {
            fresh.mark_complete_label(label)?;
        }
        // The swap and the check are one step (the lock `start` takes): rows read for a session
        // that is over are never put in.
        let mut memory = self.memory.write().unwrap_or_else(|e| e.into_inner());
        self.still(&held)?;
        *memory = Arc::new(fresh);
        Ok(user)
    }

    /// The people of a family: `/me` for its members and whether the user is an organiser, and,
    /// for an organiser, the family's invitations, put in the memory in place of those it held.
    pub async fn people(&self, family_id: i64) -> Result<People, StoreError> {
        let held = self.held();
        let me = self
            .call(&held, Method::Get, "/me", None, "families.Family")
            .await?;
        let family = items(&me["families"], "/me")?
            .into_iter()
            .find(|f| f["id"] == family_id)
            .ok_or_else(|| StoreError::DoesNotExist {
                model: "families.Family".to_owned(),
            })?;
        let organiser = family["organiser"] == true;
        let mut joined = Vec::new();
        if organiser {
            let rows = self.read_invitations(&held, family_id).await?;
            for row in &rows {
                if let (Some(id), Some(name)) =
                    (row["id"].as_i64(), row["accepted_by"]["username"].as_str())
                {
                    joined.push((id, name.to_owned()));
                }
            }
        }
        self.still(&held)?;
        Ok(People {
            members: items(&family["members"], "/me")?,
            organiser,
            joined,
        })
    }

    /// The family's invitations from the service into `held`'s memory, replacing the ones held.
    async fn read_invitations(
        &self,
        held: &Held,
        family_id: i64,
    ) -> Result<Vec<Value>, StoreError> {
        use family_todo_models::families::invitation;
        let path = format!("/families/{family_id}/invitations");
        let answered = self
            .call(held, Method::Get, &path, None, "families.Family")
            .await?;
        let answered = items(&answered, &path)?;
        let memory = &held.memory;
        load(memory, "families.Invitation", &answered)?;
        // invitations of the family that the service no longer has (deleted in Django's admin)
        for gone in memory
            .rows_json("families.Invitation")?
            .iter()
            .filter(|row| {
                row["family_id"] == family_id && !answered.iter().any(|a| a["id"] == row["id"])
            })
        {
            if let Some(pk) = gone["id"].as_i64() {
                memory.delete::<invitation::Model>(pk).await?;
            }
        }
        Ok(answered)
    }

    /// `POST /families/{id}/invitations`: the service makes the invitation (its token, its
    /// expiry) and queues its email; the row it answers is put in the memory. Not
    /// `objects.create`: a client has no token hash and no expiry to give.
    pub async fn invite(
        &self,
        family_id: i64,
        email: &str,
        role: Option<&str>,
    ) -> Result<(), StoreError> {
        let held = self.held();
        let mut body = Map::new();
        body.insert("email".to_owned(), email.into());
        if let Some(role) = role {
            body.insert("role".to_owned(), role.into());
        }
        let path = format!("/families/{family_id}/invitations");
        let answered = self
            .call(
                &held,
                Method::Post,
                &path,
                Some(Value::Object(body)),
                "families.Family",
            )
            .await?;
        load(&held.memory, "families.Invitation", &[answered])?;
        self.still(&held)
    }

    /// `DELETE /families/{id}/invitations/{invitation_id}`: the link stops working. The row
    /// stays (revoked), so this is no `delete()`.
    pub async fn revoke(&self, family_id: i64, invitation_id: i64) -> Result<(), StoreError> {
        let held = self.held();
        let path = format!("/families/{family_id}/invitations/{invitation_id}");
        self.call(&held, Method::Delete, &path, None, "families.Invitation")
            .await?;
        self.still(&held)
    }

    /// `POST /invitations/preview`: what the link of this token offers (the family's name, who
    /// invited), without using it. The token goes into the request and nowhere else.
    pub async fn preview(&self, link_token: &str) -> Result<Value, StoreError> {
        let held = self.held();
        let body = serde_json::json!({"token": link_token});
        self.call(
            &held,
            Method::Post,
            "/invitations/preview",
            Some(body),
            "families.Invitation",
        )
        .await
    }

    /// `POST /families/{id}/leave`: the user is no longer a member of the family. Its rows
    /// leave the memory with the next [`AppStore::sync`].
    pub async fn leave(&self, family_id: i64) -> Result<(), StoreError> {
        let held = self.held();
        let path = format!("/families/{family_id}/leave");
        self.call(&held, Method::Post, &path, None, "families.Family")
            .await?;
        self.still(&held)
    }

    /// `POST /invitations/accept`: the user joins the family of the link whose token this is.
    /// The service's answer; the rows follow with the next [`AppStore::sync`]. The token goes
    /// into the request and nowhere else.
    pub async fn accept(&self, link_token: &str) -> Result<Value, StoreError> {
        let held = self.held();
        let body = serde_json::json!({"token": link_token});
        self.call(
            &held,
            Method::Post,
            "/invitations/accept",
            Some(body),
            "families.Invitation",
        )
        .await
    }

    /// After a write to a todo: the list again, for the database's `open_count` (never counted
    /// here) and for todos others changed. The write itself is done and answered; when this
    /// read fails the count stays as it was until the next `sync`, rather than failing a write
    /// that happened. It writes into `held`'s memory only: after a logout that is no one's.
    async fn reread_list(&self, held: &Held, list_id: &Value) {
        let path = format!("/lists/{}", in_path(list_id));
        let read = self.call(held, Method::Get, &path, None, "todos.TodoList");
        let Ok(detail) = read.await else {
            return;
        };
        let memory = &held.memory;
        let Ok(answered) = items(&detail["todos"], &path) else {
            return;
        };
        if load(memory, "todos.TodoList", std::slice::from_ref(&detail)).is_err() {
            return;
        }
        let Ok(todos) = load(memory, "todos.Todo", &answered) else {
            return;
        };
        // todos of the list that the service no longer has
        let rows = memory.rows_json("todos.Todo").unwrap_or_default();
        for gone in rows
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

/// The reads are answered from the memory of the session they began in.
impl<T: Transport> Store for AppStore<T> {
    async fn get<M: BridgeModel>(&self, pk: M::Pk) -> Result<Option<M>, StoreError> {
        self.held().memory.get::<M>(pk).await
    }

    async fn list<M: BridgeModel>(&self, query: Query<M>) -> Result<Vec<M>, StoreError> {
        self.held().memory.list(query).await
    }

    async fn count<M: BridgeModel>(&self, query: Query<M>) -> Result<u64, StoreError> {
        self.held().memory.count(query).await
    }

    async fn expression_values<M: BridgeModel>(
        &self,
        name: &str,
        pks: Vec<M::Pk>,
    ) -> Result<Vec<(M::Pk, Value)>, StoreError> {
        self.held().memory.expression_values::<M>(name, pks).await
    }

    /// `objects.create`: the service applies Django's defaults and answers the row.
    async fn insert<M: BridgeModel>(&self, new: M::New) -> Result<M, StoreError> {
        let held = self.held();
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
        let body = Some(body(M::LABEL, given, taken)?);
        let answered = self
            .call(&held, Method::Post, &path, body, M::LABEL)
            .await?;
        let mut rows = load(&held.memory, M::LABEL, &[answered])?;
        let row = rows.pop().unwrap_or(Value::Null);
        if let Some(field) = route.list_field {
            self.reread_list(&held, &row[field]).await;
        }
        self.still(&held)?;
        read(row)
    }

    /// `save(update_fields=...)`: the service sets `auto_now` and answers the row.
    async fn update<M: BridgeModel>(
        &self,
        pk: M::Pk,
        changes: M::Changes,
    ) -> Result<M, StoreError> {
        let held = self.held();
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
        let memory = &held.memory;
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
        let body = Some(body(M::LABEL, given, taken)?);
        let answered = match self.call(&held, Method::Patch, &path, body, M::LABEL).await {
            Ok(answered) => answered,
            Err(gone @ StoreError::DoesNotExist { .. }) => {
                // deleted elsewhere: the memory no longer shows it either
                let _ = memory.delete::<M>(pk).await;
                return Err(gone);
            }
            Err(other) => return Err(other),
        };
        let mut rows = load(memory, M::LABEL, &[answered])?;
        let row = rows.pop().unwrap_or(Value::Null);
        if let Some(field) = route.list_field {
            self.reread_list(&held, &row[field]).await;
        }
        self.still(&held)?;
        read(row)
    }

    /// `delete()`: the service deletes as Django does; the memory follows with the same rules.
    async fn delete<M: BridgeModel>(&self, pk: M::Pk) -> Result<Deleted, StoreError> {
        let held = self.held();
        let route = route::<M>()?;
        let before = route.delete.ok_or_else(|| {
            refused(format!(
                "{}: the service has no endpoint to delete it",
                M::LABEL
            ))
        })?;
        let memory = &held.memory;
        let row = match memory.get::<M>(pk.clone()).await? {
            Some(row) => json(&row, M::LABEL)?,
            None => Value::Null,
        };
        let path = format!("{before}{}", in_path(&json(&pk, M::LABEL)?));
        match self
            .call(&held, Method::Delete, &path, None, M::LABEL)
            .await
        {
            // gone already (deleted elsewhere): nothing was deleted, as the contract says
            Ok(_) | Err(StoreError::DoesNotExist { .. }) => {}
            Err(other) => return Err(other),
        }
        let deleted = memory.delete::<M>(pk).await?;
        if let Some(field) = route.list_field.filter(|_| !row.is_null()) {
            self.reread_list(&held, &row[field]).await;
        }
        self.still(&held)?;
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
