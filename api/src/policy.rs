//! Who may reach what: the one place that decides it (docs/design.md, "Who may do what").
//!
//! A user reaches only the families they are a member of, and lists and todos only through those
//! families. Anything else is answered exactly as a missing row is, so the service does not
//! reveal what exists elsewhere.
//!
//! **The data** (the models, through the bridge's data API, `GET /ws`) is ruled by [`data`], the
//! bridge's `Policy`: it allows nothing by default, and every line of it names what a member may
//! do. It is evaluated for a [`Member`], what the service knows about the user of a connection
//! (their families, who is in them, their lists), read again before every request the connection
//! carries out ([`crate::data`]). What a change may make of a todo is the policy's too: an
//! update rule on the stored row, and an after rule (`update_after`) on the row as written; but
//! whether a todo stays in its family when it moves to another list is asked of the lists as
//! they are inside the write's unit ([`Ruled`], the store the data API serves), never of the
//! lists the check read before the request.
//!
//! **The endpoints that are not data** (invitations, leaving a family) ask the functions below:
//! an organiser of a family is a member whose role is `parent` ([`organised_family`]); another
//! member is answered 403, and somebody outside the family 404 as for everything else.
//!
//! For lists and todos a child has the same rights as a parent: any member may add, change,
//! complete and delete them. The functions are generic over the store, so the same rules run on
//! any store of the bridge.

use django_orm_bridge::query::{Joined, Q};
use django_orm_bridge::remote::Policy;
use django_orm_bridge::{AtomicUnit, BridgeModel, Deleted, Query, Store, StoreError};
use family_todo_models::auth::user;
use family_todo_models::families::{family, invitation, membership};
use family_todo_models::todos::todo;
use family_todo_models::todos::todo_list;

use serde_json::Value;

use crate::error::ApiError;

/// One family of a [`Member`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberFamily {
    pub id: i64,
    /// `Membership.is_organiser` of the caller's own membership (the generated member).
    pub organiser: bool,
    /// The users who are members of it, the caller included.
    pub members: Vec<i32>,
    /// Its lists: which family a stored todo is in, for the rule of what a change may make of it.
    pub lists: Vec<i64>,
}

/// The caller of the data API as the policy reads it: read from `Membership` (and, for an
/// organiser, from the family's invitations) with its session, before every request
/// (`crate::data::Session`, the bridge's `remote::Caller`). Never from what a client sends.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Member {
    pub user: i32,
    pub families: Vec<MemberFamily>,
    /// Who joined a family the caller organises by one of its invitations: an organiser sees
    /// the name on the invitation, also after that person left.
    pub joined_by_invitation: Vec<i32>,
}

impl Member {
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

/// The lists of the caller's families.
fn own_lists(m: &Member) -> Option<Q<todo_list::Model>> {
    Some(todo_list::fields::FAMILY_ID.is_in(m.family_ids()))
}

/// The todos of the lists of the caller's families.
fn own_todos(m: &Member) -> Option<Q<todo::Model, Joined>> {
    Some(todo::fields::LIST.via(todo_list::fields::FAMILY_ID.is_in(m.family_ids())))
}

/// Assigned to nobody, to a member of `family`, or to `kept`.
fn assigned_within(family: &MemberFamily, kept: Option<i32>) -> Q<todo::Model> {
    let may_have = family.members.iter().copied().chain(kept);
    todo::fields::ASSIGNED_TO_ID.isnull(true) | todo::fields::ASSIGNED_TO_ID.is_in(may_have)
}

/// What a todo must be when it is INSERTED: in a list of one of the caller's families, and
/// assigned to nobody or to a member of THAT family. Family by family, because a user of two
/// families may not assign a todo of one to a member of the other. Nobody's family: no todo to
/// insert.
fn inserted_todos(m: &Member) -> Option<Q<todo::Model, Joined>> {
    m.families
        .iter()
        .map(|f| {
            todo::fields::LIST.via(todo_list::fields::FAMILY_ID.exact(f.id))
                & assigned_within(f, None)
        })
        .reduce(|any, one| any | one)
}

/// What a CHANGE may make of the todo `before` (the stored row), asked of the row as written
/// (`update_after`): it is assigned to nobody, to a member of its family, or to the assignee it
/// has: the assignee it has may stay, member or not, whatever else changes.
///
/// A rule about a change cannot be the update rule itself: that one is asked of the stored row
/// too, so "assigned to a member" would freeze a todo whose assignee is no member (made where
/// nothing looked, or left by a membership that ended before the database unassigned): it could
/// then not be completed, renamed or even unassigned. The update rule is therefore the read
/// rule, and this one says what the write may leave. Its refusal is the bridge's own,
/// `todos.Todo: not allowed`, and it holds for every update (`update`, `save`, `update_where`).
///
/// The family of `before` is the one whose lists the caller's check read before this request
/// held its list (a condition of the bridge crosses one relation, so "the family of the stored
/// list" is not one). Whether the todo moves into another family's list is not this rule's: it
/// is [`Ruled`]'s, inside the write's unit.
fn written_todos(m: &Member, before: &todo::Model) -> Option<Q<todo::Model>> {
    let members = m
        .families
        .iter()
        .find(|f| f.lists.contains(&before.list_id))
        .map(|family| family.members.clone())
        .unwrap_or_default();
    let may_have = members.into_iter().chain(before.assigned_to_id);
    Some(todo::fields::ASSIGNED_TO_ID.isnull(true) | todo::fields::ASSIGNED_TO_ID.is_in(may_have))
}

fn not_allowed(label: &str) -> StoreError {
    // the bridge's own refusal, word for word: a refused change tells no more than it does
    StoreError::Refused(format!("{label}: not allowed"))
}

/// The store the data API serves: the service's store, which refuses one thing the policy
/// cannot say safely, inside the unit of the write: **a todo moved into a list of another
/// family** (a user of both families could carry it over, an admin could have moved the list
/// since the caller's check: who it is assigned to, who made it and who reads it would go
/// stray). Between lists of one family it moves.
///
/// The stored list and the new one are read locked (`select_for_update`, in the order of their
/// keys) in the write's own transaction, so a list moved to another family meanwhile is seen
/// as moved, and one moved later waits for the write. The refusal is the policy's own
/// (`todos.Todo: not allowed`), also for a list that does not exist. A todo that is not found
/// is left to the bridge. Everything else goes to the store as it is.
pub struct Ruled<'a, S> {
    store: &'a S,
}

impl<'a, S: Store> Ruled<'a, S> {
    pub fn new(store: &'a S) -> Ruled<'a, S> {
        Ruled { store }
    }

    /// Refused when the todo `pk`, written with `list_id`, would leave its family.
    async fn stays_in_its_family(&self, pk: Option<i64>, list_id: i64) -> Result<(), StoreError> {
        let Some(pk) = pk else { return Ok(()) };
        let Some(stored) = self.store.get::<todo::Model>(pk).await? else {
            return Ok(());
        };
        if stored.list_id == list_id {
            return Ok(());
        }
        let lists = self
            .store
            .list(
                Query::<todo_list::Model>::all()
                    .filter(todo_list::fields::ID.is_in([stored.list_id, list_id]))?
                    .order_by([todo_list::fields::ID.asc()])?
                    .select_for_update(),
            )
            .await?;
        let family = |id: i64| lists.iter().find(|l| l.id == id).map(|l| l.family_id);
        // a list that is none is no list of the todo's family either
        match family(stored.list_id) {
            Some(from) if family(list_id) != Some(from) => Err(not_allowed(todo::Model::LABEL)),
            _ => Ok(()),
        }
    }
}

/// The list a write of a todo names, in its JSON form (`Changes`, or a whole row).
fn named_list(written: &Value) -> Option<i64> {
    written.get("list_id").and_then(Value::as_i64)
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
        if M::LABEL == todo::Model::LABEL
            && let Some(list_id) = named_list(&json(&changes))
        {
            self.stays_in_its_family(json(&pk).as_i64(), list_id)
                .await?;
        }
        self.store.update::<M>(pk, changes).await
    }

    async fn save<M: BridgeModel>(&self, row: M) -> Result<M, StoreError> {
        if M::LABEL == todo::Model::LABEL {
            let written = json(&row);
            if let Some(list_id) = named_list(&written) {
                self.stays_in_its_family(written["id"].as_i64(), list_id)
                    .await?;
            }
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
        if M::LABEL == todo::Model::LABEL
            && let Some(list_id) = named_list(&json(&changes))
        {
            for row in self.store.list(query.clone()).await? {
                self.stays_in_its_family(json(&row)["id"].as_i64(), list_id)
                    .await?;
            }
        }
        self.store.update_where(query, changes).await
    }

    async fn delete_where<M: BridgeModel>(&self, query: Query<M>) -> Result<Deleted, StoreError> {
        self.store.delete_where(query).await
    }

    /// The unit runs on the store's unit, ruled as this one.
    async fn atomic<U: AtomicUnit>(&self, unit: U) -> Result<U::Output, StoreError> {
        self.store.atomic(RuledUnit { unit }).await
    }
}

struct RuledUnit<U> {
    unit: U,
}

impl<U: AtomicUnit> AtomicUnit for RuledUnit<U> {
    type Output = U::Output;

    async fn run<S: Store>(self, store: &S) -> Result<U::Output, StoreError> {
        self.unit.run(&Ruled::new(store)).await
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
/// | `todos.Todo` | of those lists | into them; `created_by` is the caller; assigned to a member of the list's family or nobody | any of them; as written: a NEW assignee is a member of its family ([`written_todos`]), and it moves only between lists of one family, asked inside the write's unit ([`Ruled`]) | yes |
/// | `accounts.AuthToken`, `accounts.OutgoingEmail` | not served | | | |
///
/// `TodoList.open_count` (the `@expression` member) may be read, filtered and ordered by: it
/// counts the todos of a list the caller reads anyway. `created` and `updated` are the
/// database's. Of a user only the id and the names leave the service: the other columns are
/// secret fields, marked in Django's settings, and `last_login` is left out at export. What a
/// title and a due date may be is the database's rule (Django's check constraints), for every
/// writer.
pub fn data() -> Policy<Member> {
    Policy::deny_all()
        .read::<family::Model, _>(|m: &Member| Some(family::fields::ID.is_in(m.family_ids())))
        .read::<membership::Model, _>(|m: &Member| {
            Some(membership::fields::FAMILY_ID.is_in(m.family_ids()))
        })
        .read::<user::Model, _>(|m: &Member| Some(user::fields::ID.is_in(m.shown_users())))
        .read::<invitation::Model, _>(|m: &Member| {
            Some(invitation::fields::FAMILY_ID.is_in(m.organised()))
        })
        .read::<todo_list::Model, _>(own_lists)
        .insert::<todo_list::Model, _>(own_lists)
        .delete::<todo_list::Model, _>(own_lists)
        .expression::<todo_list::Model>("open_count")
        .set_on_insert(todo_list::fields::CREATED_BY_ID, |m: &Member| Some(m.user))
        .readonly_fields::<todo_list::Model>(["created"])
        .read::<todo::Model, _>(own_todos)
        .insert::<todo::Model, _>(inserted_todos)
        // the stored row: any todo of the caller's families, also one whose assignee has left
        .update::<todo::Model, _>(own_todos)
        // the row as written: assigned to nobody, a member or as it was (its family: `Ruled`)
        .update_after::<todo::Model, _>(written_todos)
        .delete::<todo::Model, _>(own_todos)
        .set_on_insert(todo::fields::CREATED_BY_ID, |m: &Member| Some(m.user))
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

#[cfg(test)]
mod tests {
    use family_todo_models::remote::Models;

    use super::*;

    /// What `main.rs` asks at the start: the models can be served under the policy.
    #[test]
    fn the_policy_can_be_served_with_the_models() {
        data().check_served(&Models).unwrap();
    }
}
