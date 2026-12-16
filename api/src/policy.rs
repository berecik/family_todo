//! Who may reach what: the one place that decides it (docs/design.md, "Who may do what").
//!
//! A user reaches only the families they are a member of, and lists and todos only through those
//! families. Anything else is answered exactly as a missing row is, so the service does not
//! reveal what exists elsewhere.
//!
//! **The data** (the models, through the bridge's data API, `GET /ws`) is ruled by [`data`], the
//! bridge's `Policy`: it allows nothing by default, and every line of it names what a member may
//! do. It is evaluated for a [`Caller`], what the service knows about the user of a connection
//! (their families, who is in them), read again before every request the connection carries out
//! ([`crate::data`]). What a change may make of a todo, which a condition on the stored row
//! cannot say, is [`Ruled`]: the store the data API serves.
//!
//! **The endpoints that are not data** (invitations, leaving a family) ask the functions below:
//! an organiser of a family is a member whose role is `parent` ([`organised_family`]); another
//! member is answered 403, and somebody outside the family 404 as for everything else.
//!
//! For lists and todos a child has the same rights as a parent: any member may add, change,
//! complete and delete them. The functions are generic over the store, so the same rules run on
//! any store of the bridge.

use std::sync::{Arc, RwLock, RwLockReadGuard};

use django_orm_bridge::query::{Joined, Q};
use django_orm_bridge::remote::Policy;
use django_orm_bridge::{AtomicUnit, BridgeModel, Deleted, Query, Store, StoreError};
use family_todo_models::auth::user;
use family_todo_models::families::{family, invitation, membership};
use family_todo_models::todos::todo;
use family_todo_models::todos::todo_list;
use serde_json::Value;

use crate::error::ApiError;

/// One family of a [`Caller`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallerFamily {
    pub id: i64,
    /// `Membership.is_organiser` of the caller's own membership (the generated member).
    pub organiser: bool,
    /// The users who are members of it, the caller included.
    pub members: Vec<i32>,
}

/// What the policy knows about the user of a connection: read from `Membership` (and, for an
/// organiser, from the family's invitations) by the connection, with its session, before every
/// request (`crate::data`). Never from what a client sends.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Caller {
    pub user: i32,
    pub families: Vec<CallerFamily>,
    /// Who joined a family the caller organises by one of its invitations: an organiser sees
    /// the name on the invitation, also after that person left.
    pub joined_by_invitation: Vec<i32>,
}

impl Caller {
    fn family_ids(&self) -> Vec<i64> {
        self.families.iter().map(|f| f.id).collect()
    }

    fn organised(&self) -> Vec<i64> {
        self.families
            .iter()
            .filter(|f| f.organiser)
            .map(|f| f.id)
            .collect()
    }

    /// The users whose row (id and names: the rest of `auth.User` is secret fields) the caller
    /// may read: themselves, the members of their families, and who joined a family they
    /// organise by an invitation.
    fn shown_users(&self) -> Vec<i32> {
        let mut users = vec![self.user];
        users.extend(self.families.iter().flat_map(|f| f.members.iter().copied()));
        users.extend(self.joined_by_invitation.iter().copied());
        users.sort_unstable();
        users.dedup();
        users
    }
}

/// The caller of one connection of the data API, as the policy reads it for each request. The
/// connection puts a fresh [`Caller`] in before every request it carries out, so a membership
/// that changed (an invitation accepted, a family left, a change in Django's admin) holds for
/// the next request, not for the next connection.
#[derive(Clone, Debug, Default)]
pub struct Session(Arc<RwLock<Caller>>);

impl Session {
    pub fn new(caller: Caller) -> Session {
        Session(Arc::new(RwLock::new(caller)))
    }

    pub fn set(&self, caller: Caller) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = caller;
    }

    fn caller(&self) -> RwLockReadGuard<'_, Caller> {
        self.0.read().unwrap_or_else(|e| e.into_inner())
    }
}

/// The lists of the caller's families.
fn own_lists(session: &Session) -> Option<Q<todo_list::Model>> {
    Some(todo_list::fields::FAMILY_ID.is_in(session.caller().family_ids()))
}

/// The todos of the lists of the caller's families.
fn own_todos(session: &Session) -> Option<Q<todo::Model, Joined>> {
    let families = session.caller().family_ids();
    Some(todo::fields::LIST.via(todo_list::fields::FAMILY_ID.is_in(families)))
}

/// What a todo must be when it is INSERTED: in a list of one of the caller's families, and
/// assigned to nobody or to a member of THAT family. Family by family, because a user of two
/// families may not assign a todo of one to a member of the other. Nobody's family: no todo to
/// insert.
///
/// A change of a todo has the same rule for the assignee it GIVES, and it cannot be a condition
/// here: the bridge checks one condition on the row before and after an update, so "assigned to
/// a member" would also be asked of the stored row, and a todo whose assignee is no member (made
/// where nothing looked, or left by a membership that ended before the database unassigned)
/// could then not be completed, renamed or even unassigned. The update rule is therefore the
/// read rule, and what a change may make of a todo is [`Ruled`]'s to say.
fn inserted_todos(session: &Session) -> Option<Q<todo::Model, Joined>> {
    let caller = session.caller();
    caller
        .families
        .iter()
        .map(|f| {
            todo::fields::LIST.via(todo_list::fields::FAMILY_ID.exact(f.id))
                & (todo::fields::ASSIGNED_TO_ID.isnull(true)
                    | todo::fields::ASSIGNED_TO_ID.is_in(f.members.iter().copied()))
        })
        .reduce(|any, one| any | one)
}

fn not_allowed(label: &str) -> StoreError {
    // the bridge's own refusal, word for word: a refused change tells no more than it does
    StoreError::Refused(format!("{label}: not allowed"))
}

/// The store the data API serves, for one caller: the service's store, which refuses the two
/// things a CHANGE of a todo may not do and a condition on the stored row cannot say
/// ([`inserted_todos`] has why):
///
/// - give the todo an assignee who is no member of its family. The assignee it has may stay,
///   member or not, whatever else changes, and may be sent back unchanged;
/// - move it into a list of another family (a user of both could: who it is assigned to, who
///   made it and who reads it would go stray). Between lists of one family it moves.
///
/// Both are refused as the policy refuses (`todos.Todo: not allowed`), inside the unit of the
/// write. A todo that is not the caller's to read is not looked at: the bridge answers for it as
/// for a missing one. Everything else goes to the store as it is.
pub struct Ruled<'a, S> {
    store: &'a S,
    caller: Session,
}

impl<'a, S: Store> Ruled<'a, S> {
    pub fn new(store: &'a S, caller: Session) -> Ruled<'a, S> {
        Ruled { store, caller }
    }

    async fn family_of(&self, list_id: i64) -> Result<Option<i64>, StoreError> {
        Ok(self
            .store
            .get::<todo_list::Model>(list_id)
            .await?
            .map(|list| list.family_id))
    }

    /// Whether the todo `pk` may get `list_id` and `assigned_to_id` (each: `None` when the
    /// write does not name it).
    async fn todo_change(
        &self,
        pk: &Value,
        list_id: Option<i64>,
        assigned_to_id: Option<Option<i32>>,
    ) -> Result<(), StoreError> {
        let moves = list_id.is_some();
        let assigns = matches!(assigned_to_id, Some(Some(_)));
        let (Some(pk), true) = (pk.as_i64(), moves || assigns) else {
            return Ok(());
        };
        let Some(stored) = self.store.get::<todo::Model>(pk).await? else {
            return Ok(());
        };
        let Some(family) = self.family_of(stored.list_id).await? else {
            return Ok(());
        };
        if !self.caller.caller().family_ids().contains(&family) {
            return Ok(());
        }
        if let Some(list_id) = list_id
            && list_id != stored.list_id
            && self.family_of(list_id).await? != Some(family)
        {
            return Err(not_allowed(todo::Model::LABEL));
        }
        if let Some(Some(user)) = assigned_to_id
            && Some(user) != stored.assigned_to_id
        {
            let member = membership::Model::objects(self.store)
                .filter(
                    membership::fields::FAMILY_ID.exact(family)
                        & membership::fields::USER_ID.exact(user),
                )
                .exists()
                .await?;
            if !member {
                return Err(not_allowed(todo::Model::LABEL));
            }
        }
        Ok(())
    }

    /// [`Ruled::todo_change`] for a write given in its JSON form (`Changes`, or a whole row).
    async fn todo_write(&self, pk: &Value, written: &Value) -> Result<(), StoreError> {
        let list_id = written.get("list_id").and_then(Value::as_i64);
        let assigned_to_id = written
            .get("assigned_to_id")
            .map(|user| user.as_i64().and_then(|user| i32::try_from(user).ok()));
        self.todo_change(pk, list_id, assigned_to_id).await
    }
}

fn json<V: serde::Serialize>(value: &V) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

impl<S: Store> Store for Ruled<'_, S> {
    async fn get<M: BridgeModel>(&self, pk: M::Pk) -> Result<Option<M>, StoreError> {
        self.store.get::<M>(pk).await
    }

    async fn list<M: BridgeModel>(&self, query: Query<M>) -> Result<Vec<M>, StoreError> {
        self.store.list(query).await
    }

    async fn count<M: BridgeModel>(&self, query: Query<M>) -> Result<u64, StoreError> {
        self.store.count(query).await
    }

    async fn insert<M: BridgeModel>(&self, new: M::New) -> Result<M, StoreError> {
        self.store.insert::<M>(new).await
    }

    async fn update<M: BridgeModel>(
        &self,
        pk: M::Pk,
        changes: M::Changes,
    ) -> Result<M, StoreError> {
        if M::LABEL == todo::Model::LABEL {
            self.todo_write(&json(&pk), &json(&changes)).await?;
        }
        self.store.update::<M>(pk, changes).await
    }

    async fn save<M: BridgeModel>(&self, row: M) -> Result<M, StoreError> {
        if M::LABEL == todo::Model::LABEL {
            let row = json(&row);
            self.todo_write(&row["id"], &row).await?;
        }
        self.store.save(row).await
    }

    async fn delete<M: BridgeModel>(&self, pk: M::Pk) -> Result<Deleted, StoreError> {
        self.store.delete::<M>(pk).await
    }

    async fn expression_values<M: BridgeModel>(
        &self,
        name: &str,
        pks: Vec<M::Pk>,
    ) -> Result<Vec<(M::Pk, Value)>, StoreError> {
        self.store.expression_values::<M>(name, pks).await
    }

    async fn update_where<M: BridgeModel>(
        &self,
        query: Query<M>,
        changes: M::Changes,
    ) -> Result<u64, StoreError> {
        if M::LABEL == todo::Model::LABEL {
            let written = json(&changes);
            if written.get("list_id").is_some() || written.get("assigned_to_id").is_some() {
                for row in self.store.list(query.clone()).await? {
                    self.todo_write(&json(&row)["id"], &written).await?;
                }
            }
        }
        self.store.update_where(query, changes).await
    }

    async fn delete_where<M: BridgeModel>(&self, query: Query<M>) -> Result<Deleted, StoreError> {
        self.store.delete_where(query).await
    }

    /// The unit runs on the store's unit, ruled as this one.
    async fn atomic<U: AtomicUnit>(&self, unit: U) -> Result<U::Output, StoreError> {
        let caller = self.caller.clone();
        self.store.atomic(RuledUnit { unit, caller }).await
    }
}

struct RuledUnit<U> {
    unit: U,
    caller: Session,
}

impl<U: AtomicUnit> AtomicUnit for RuledUnit<U> {
    type Output = U::Output;

    async fn run<S: Store>(self, store: &S) -> Result<U::Output, StoreError> {
        self.unit.run(&Ruled::new(store, self.caller)).await
    }
}

/// **The policy of the data API.** Nothing is allowed that no line here names:
///
/// | Model | Read | Insert | Update | Delete |
/// |---|---|---|---|---|
/// | `families.Family` | the caller's families | no | no | no |
/// | `families.Membership` | of the caller's families | no (joining is by invitation) | no | no (leaving is `POST /families/{id}/leave`) |
/// | `auth.User` | the caller, their co-members, who joined by an invitation of a family they organise | no | no | no |
/// | `families.Invitation` | of the families the caller organises | no (the endpoints: they mail, and accept once) | no | no |
/// | `todos.TodoList` | of the caller's families | into them; `created_by` is the caller | no (the app has no such function) | yes, with its todos |
/// | `todos.Todo` | of those lists | into them; `created_by` is the caller; assigned to a member of the list's family or nobody | any of them; a NEW assignee is a member of its family, and it moves only between lists of one family ([`Ruled`]) | yes |
/// | `accounts.AuthToken`, `accounts.OutgoingEmail` | not served | | | |
///
/// `TodoList.open_count` (the `@expression` member) may be read, filtered and ordered by: it
/// counts the todos of a list the caller reads anyway. `created` and `updated` are the
/// database's. Of a user only the id and the names leave the service (and `last_login`): the
/// other columns are secret fields, marked in Django's settings. What a title and a due date
/// may be is the database's rule (Django's check constraints), for every writer.
pub fn data() -> Policy<Session> {
    Policy::deny_all()
        .read::<family::Model, _>(|s: &Session| {
            Some(family::fields::ID.is_in(s.caller().family_ids()))
        })
        .read::<membership::Model, _>(|s: &Session| {
            Some(membership::fields::FAMILY_ID.is_in(s.caller().family_ids()))
        })
        .read::<user::Model, _>(|s: &Session| {
            Some(user::fields::ID.is_in(s.caller().shown_users()))
        })
        .read::<invitation::Model, _>(|s: &Session| {
            Some(invitation::fields::FAMILY_ID.is_in(s.caller().organised()))
        })
        .read::<todo_list::Model, _>(own_lists)
        .insert::<todo_list::Model, _>(own_lists)
        .delete::<todo_list::Model, _>(own_lists)
        .expression::<todo_list::Model>("open_count")
        .set_on_insert(todo_list::fields::CREATED_BY_ID, |s: &Session| {
            Some(s.caller().user)
        })
        .readonly_fields::<todo_list::Model>(["created"])
        .read::<todo::Model, _>(own_todos)
        .insert::<todo::Model, _>(inserted_todos)
        .update::<todo::Model, _>(own_todos)
        .delete::<todo::Model, _>(own_todos)
        .set_on_insert(todo::fields::CREATED_BY_ID, |s: &Session| {
            Some(s.caller().user)
        })
        .readonly_fields::<todo::Model>(["created", "updated"])
}

/// The ids of the families `user` is a member of: the first query of every check below, so an
/// id outside them and an id that does not exist take the same queries and the same answer.
pub async fn family_ids<S: Store>(store: &S, user: &user::Model) -> Result<Vec<i64>, ApiError> {
    Ok(membership::Model::objects(store)
        .filter(membership::fields::USER_ID.exact(user.id))
        .values_list(membership::fields::FAMILY_ID)
        .await?)
}

/// The family `family_id`, if `user` is a member of it; else `NotFound`.
pub async fn family<S: Store>(
    store: &S,
    user: &user::Model,
    family_id: i64,
) -> Result<family::Model, ApiError> {
    if !family_ids(store, user).await?.contains(&family_id) {
        return Err(ApiError::NotFound);
    }
    Ok(family::Model::objects(store)
        .get(family::fields::ID.exact(family_id))
        .await?)
}

/// The role an organiser of a family has (`Membership.Role.PARENT` in Django).
pub const ORGANISER_ROLE: &str = "parent";
/// The roles of `Membership.Role`; `api/tests/api/schema.rs` compares them with Django's.
pub const ROLES: [&str; 2] = ["parent", "child"];

/// The family `family_id`, if `user` is an organiser of it. Not a member: `NotFound`, as for a
/// family that does not exist. A member who is not an organiser: `Forbidden`.
pub async fn organised_family<S: Store>(
    store: &S,
    user: &user::Model,
    family_id: i64,
) -> Result<family::Model, ApiError> {
    let role = membership::Model::objects(store)
        .filter(
            membership::fields::FAMILY_ID.exact(family_id)
                & membership::fields::USER_ID.exact(user.id),
        )
        .values_list(membership::fields::ROLE)
        .await?;
    match role.first().map(String::as_str) {
        None => Err(ApiError::NotFound),
        Some(ORGANISER_ROLE) => Ok(family::Model::objects(store)
            .get(family::fields::ID.exact(family_id))
            .await?),
        Some(_) => Err(ApiError::Forbidden),
    }
}
