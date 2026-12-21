//! Who may reach what: the one place that decides it (docs/design.md, "Who may do what").
//!
//! A user reaches only the families they are a member of, and lists and todos only through those
//! families. Anything else is answered exactly as a missing row is, so the service does not
//! reveal what exists elsewhere.
//!
//! **The data** (the models, through the bridge's data API, `GET /ws`) is ruled by [`data`], the
//! bridge's `Policy`: it allows nothing by default, and every line of it names what a member may
//! do. It is evaluated for a [`Member`], what the service knows about the user of a connection
//! (their families, who is in them), read again before every request the connection carries
//! out ([`crate::data`]). What a write may make of a todo (it stays in its family; a new
//! assignee is a member of it) is not a condition of the policy: it is asked inside the write's
//! unit, of the database as it is then ([`Ruled`], the store the data API serves), never of
//! what the check read before the request.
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

fn not_allowed(label: &str) -> StoreError {
    // the bridge's own refusal, word for word: a refused change tells no more than it does
    StoreError::Refused(format!("{label}: not allowed"))
}

/// The store the data API serves: the service's store, which refuses, inside the unit of the
/// write, what a todo may not become and the policy cannot say safely (its conditions are
/// built from the check before the request, and the families may change in between: an admin
/// moves a list, a member leaves):
///
/// - **a todo moved into a list of another family** (a user of both families could carry it
///   over; who it is assigned to, who made it and who reads it would go stray). Between lists
///   of one family it moves;
/// - **a NEW assignee who is no member of the todo's family** (insert, update, save,
///   `update_where`). The assignee a todo has may stay, member or not, whatever else changes
///   (a todo whose assignee left is still the family's to complete, rename and unassign).
///
/// Both read the database inside the write's own transaction, locked (`select_for_update`): the
/// two lists in the order of their keys, then the membership. A list moved to another family
/// meanwhile is seen as moved, a membership that ended meanwhile as ended, and a move or a
/// leave that comes later waits for the write (a leave then unassigns, as the database does for
/// every leave: `todos.0005`). The refusal is the policy's own (`todos.Todo: not allowed`), also
/// for a list that does not exist. A todo that is not found is left to the bridge, which answers
/// for it as for a missing one. Everything else goes to the store as it is.
pub struct Ruled<'a, S> {
    store: &'a S,
}

/// What a write of a todo names: its list, and its assignee (`Some(None)`: set to nobody).
#[derive(Clone, Copy, Default)]
struct TodoWrite {
    list_id: Option<i64>,
    assigned_to_id: Option<Option<i32>>,
}

impl TodoWrite {
    /// From a write in its JSON form (`Changes`, `New`, or a whole row).
    fn of(written: &Value) -> TodoWrite {
        TodoWrite {
            list_id: written.get("list_id").and_then(Value::as_i64),
            assigned_to_id: written
                .get("assigned_to_id")
                .map(|user| user.as_i64().and_then(|user| i32::try_from(user).ok())),
        }
    }

    fn concerns_the_rule(&self) -> bool {
        self.list_id.is_some() || matches!(self.assigned_to_id, Some(Some(_)))
    }
}

impl<'a, S: Store> Ruled<'a, S> {
    pub fn new(store: &'a S) -> Ruled<'a, S> {
        Ruled { store }
    }

    /// The families of the lists `ids`, read locked in the order of their keys.
    async fn families_of(&self, ids: &[i64]) -> Result<Vec<(i64, i64)>, StoreError> {
        let lists = self
            .store
            .list(
                Query::<todo_list::Model>::all()
                    .filter(todo_list::fields::ID.is_in(ids.iter().copied()))?
                    .order_by([todo_list::fields::ID.asc()])?
                    .select_for_update(),
            )
            .await?;
        Ok(lists.iter().map(|l| (l.id, l.family_id)).collect())
    }

    /// Refused when `user` is no member of `family` now; the membership is read locked, so it
    /// cannot end before the write is committed.
    async fn a_member(&self, family: i64, user: i32) -> Result<(), StoreError> {
        let memberships = self
            .store
            .list(
                Query::<membership::Model>::all()
                    .filter(
                        membership::fields::FAMILY_ID.exact(family)
                            & membership::fields::USER_ID.exact(user),
                    )?
                    .select_for_update(),
            )
            .await?;
        if memberships.is_empty() {
            return Err(not_allowed(todo::Model::LABEL));
        }
        Ok(())
    }

    /// A new todo: its assignee, if it has one, is a member of its list's family.
    async fn inserted(&self, write: TodoWrite) -> Result<(), StoreError> {
        let (Some(list_id), Some(Some(user))) = (write.list_id, write.assigned_to_id) else {
            return Ok(());
        };
        match self.families_of(&[list_id]).await?.first() {
            Some((_, family)) => self.a_member(*family, user).await,
            // no such list: the bridge and the database answer for it
            None => Ok(()),
        }
    }

    /// A change of the todo `pk`: it stays in its family, and an assignee it did not have is a
    /// member of that family.
    async fn changed(&self, pk: Option<i64>, write: TodoWrite) -> Result<(), StoreError> {
        if !write.concerns_the_rule() {
            return Ok(());
        }
        let Some(pk) = pk else { return Ok(()) };
        let Some(stored) = self.store.get::<todo::Model>(pk).await? else {
            return Ok(());
        };
        let target = write.list_id.unwrap_or(stored.list_id);
        let mut ids = vec![stored.list_id, target];
        ids.dedup();
        let families = self.families_of(&ids).await?;
        let family = |id: i64| families.iter().find(|(l, _)| *l == id).map(|(_, f)| *f);
        let Some(from) = family(stored.list_id) else {
            return Ok(());
        };
        // a list that is none is no list of the todo's family either
        if family(target) != Some(from) {
            return Err(not_allowed(todo::Model::LABEL));
        }
        match write.assigned_to_id {
            Some(Some(user)) if Some(user) != stored.assigned_to_id => {
                self.a_member(from, user).await
            }
            _ => Ok(()),
        }
    }
}

impl<S: Store> Ruled<'_, S> {
    /// A change of many todos at once (`stored`: each one's key, list and assignee), checked as
    /// [`Ruled::changed`] checks one. What is ordered here: all their lists (and the target) in
    /// ONE locked read in the order of their keys, then the new assignee's memberships of those
    /// families in one locked read in the order of the families. What is not: the todo rows
    /// themselves, which the caller has locked before this in the order of the client's query,
    /// so two bulk writes over the same todos in different orders can still deadlock (the
    /// database aborts one, nothing wrong is written, and the person is told to try again).
    async fn bulk_changed(
        &self,
        stored: &[(i64, i64, Option<i32>)],
        write: TodoWrite,
    ) -> Result<(), StoreError> {
        let mut ids: Vec<i64> = stored.iter().map(|(_, list, _)| *list).collect();
        ids.extend(write.list_id);
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            return Ok(());
        }
        let families = self.families_of(&ids).await?;
        let family = |id: i64| families.iter().find(|(l, _)| *l == id).map(|(_, f)| *f);
        let mut asked = Vec::new();
        for (_, list, assignee) in stored {
            let Some(from) = family(*list) else { continue };
            let target = write.list_id.unwrap_or(*list);
            // a list that is none is no list of the todo's family either
            if family(target) != Some(from) {
                return Err(not_allowed(todo::Model::LABEL));
            }
            if let Some(Some(user)) = write.assigned_to_id
                && Some(user) != *assignee
            {
                asked.push(from);
            }
        }
        let Some(Some(user)) = write.assigned_to_id else {
            return Ok(());
        };
        asked.sort_unstable();
        asked.dedup();
        if asked.is_empty() {
            return Ok(());
        }
        let memberships = self
            .store
            .list(
                Query::<membership::Model>::all()
                    .filter(
                        membership::fields::FAMILY_ID.is_in(asked.iter().copied())
                            & membership::fields::USER_ID.exact(user),
                    )?
                    .order_by([membership::fields::FAMILY_ID.asc()])?
                    .select_for_update(),
            )
            .await?;
        if asked
            .iter()
            .all(|family| memberships.iter().any(|m| m.family_id == *family))
        {
            Ok(())
        } else {
            Err(not_allowed(todo::Model::LABEL))
        }
    }
}

/// What the bulk check reads of each locked todo: its key, its list and its assignee. A row
/// whose keys do not read is refused, never written unchecked.
fn bulk_rows(rows: &[Value]) -> Result<Vec<(i64, i64, Option<i32>)>, StoreError> {
    rows.iter()
        .map(|row| {
            let assignee = match row.get("assigned_to_id") {
                Some(Value::Null) => Some(None),
                Some(other) => other.as_i64().and_then(|u| i32::try_from(u).ok()).map(Some),
                None => None,
            };
            match (row["id"].as_i64(), row["list_id"].as_i64(), assignee) {
                (Some(id), Some(list), Some(assignee)) => Ok((id, list, assignee)),
                _ => Err(not_allowed(todo::Model::LABEL)),
            }
        })
        .collect()
}

/// The rows whose keys are `pks`, and no other.
fn by_keys<M: BridgeModel>(pks: Vec<M::Pk>) -> Result<Query<M>, StoreError> {
    let keys = pks.iter().map(json).collect::<Vec<_>>();
    let raw = serde_json::json!({
        "filter": {"lookup": {"field": M::PK, "op": "in", "value": keys}},
    });
    serde_json::from_value(raw).map_err(|e| StoreError::Backend(format!("{}: {e}", M::LABEL)))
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
        if M::LABEL == todo::Model::LABEL {
            self.inserted(TodoWrite::of(&json(&new))).await?;
        }
        self.store.insert::<M>(new).await
    }

    async fn update<M: BridgeModel>(
        &self,
        pk: M::Pk,
        changes: M::Changes,
    ) -> Result<M, StoreError> {
        if M::LABEL == todo::Model::LABEL {
            self.changed(json(&pk).as_i64(), TodoWrite::of(&json(&changes)))
                .await?;
        }
        self.store.update::<M>(pk, changes).await
    }

    async fn save<M: BridgeModel>(&self, row: M) -> Result<M, StoreError> {
        if M::LABEL == todo::Model::LABEL {
            let written = json(&row);
            self.changed(written["id"].as_i64(), TodoWrite::of(&written))
                .await?;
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
            let write = TodoWrite::of(&json(&changes));
            if write.concerns_the_rule() {
                // the rows taken locked, in the order of the client's query (not ordered by key),
                // all checked at once, and ONLY those written: a row that matches the query only
                // after this list is not this call's
                let rows = self.store.list(query.select_for_update()).await?;
                let stored = bulk_rows(&rows.iter().map(json).collect::<Vec<_>>())?;
                self.bulk_changed(&stored, write).await?;
                let checked = rows.iter().map(BridgeModel::pk).collect();
                return self
                    .store
                    .update_where(by_keys::<M>(checked)?, changes)
                    .await;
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
/// | `todos.Todo` | of those lists | into them; `created_by` is the caller; assigned to a member of the list's family or nobody (also asked in the unit: [`Ruled`]) | any of them; a NEW assignee is a member of its family, and it moves only between lists of one family, both asked inside the write's unit ([`Ruled`]) | yes |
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
        // the stored row: any todo of the caller's families, also one whose assignee has left;
        // what the write may make of it (its family, a new assignee) is `Ruled`'s, in the unit
        .update::<todo::Model, _>(own_todos)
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

    /// Review of Task 20 (Minor 6): a row whose keys do not read is refused, never written
    /// unchecked.
    #[test]
    fn a_bulk_row_whose_keys_do_not_read_is_refused() {
        let good = serde_json::json!({"id": 5, "list_id": 10, "assigned_to_id": 3});
        let none = serde_json::json!({"id": 6, "list_id": 10, "assigned_to_id": null});
        assert_eq!(
            bulk_rows(&[good.clone(), none]).unwrap(),
            vec![(5, 10, Some(3)), (6, 10, None)]
        );
        for bad in [
            serde_json::json!({"id": "5", "list_id": 10, "assigned_to_id": null}),
            serde_json::json!({"id": 5, "list_id": null, "assigned_to_id": null}),
            serde_json::json!({"id": 5, "list_id": 10}),
            serde_json::json!({"id": 5, "list_id": 10, "assigned_to_id": "x"}),
            serde_json::json!({"id": 5, "list_id": 10, "assigned_to_id": 9_999_999_999_i64}),
        ] {
            let refused = bulk_rows(&[good.clone(), bad.clone()]);
            assert!(
                matches!(refused, Err(StoreError::Refused(_))),
                "{bad}: {refused:?}"
            );
        }
    }
}
