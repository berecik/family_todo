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
//! ([`crate::data`]). What a change may make of a todo is the policy's too: an update rule on
//! the stored row, and an after rule (`update_after`) on the row as written.
//!
//! **The endpoints that are not data** (invitations, leaving a family) ask the functions below:
//! an organiser of a family is a member whose role is `parent` ([`organised_family`]); another
//! member is answered 403, and somebody outside the family 404 as for everything else.
//!
//! For lists and todos a child has the same rights as a parent: any member may add, change,
//! complete and delete them. The functions are generic over the store, so the same rules run on
//! any store of the bridge.

use std::sync::{Arc, RwLock, RwLockReadGuard};

use django_orm_bridge::Store;
use django_orm_bridge::query::{Joined, Q};
use django_orm_bridge::remote::Policy;
use family_todo_models::auth::user;
use family_todo_models::families::{family, invitation, membership};
use family_todo_models::todos::todo;
use family_todo_models::todos::todo_list;

use crate::error::ApiError;

/// One family of a [`Caller`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallerFamily {
    pub id: i64,
    /// `Membership.is_organiser` of the caller's own membership (the generated member).
    pub organiser: bool,
    /// The users who are members of it, the caller included.
    pub members: Vec<i32>,
    /// Its lists: which family a stored todo is in, for the rule of what a change may make of it.
    pub lists: Vec<i64>,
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

/// Assigned to nobody, to a member of `family`, or to `kept`.
fn assigned_within(family: &CallerFamily, kept: Option<i32>) -> Q<todo::Model> {
    let may_have = family.members.iter().copied().chain(kept);
    todo::fields::ASSIGNED_TO_ID.isnull(true) | todo::fields::ASSIGNED_TO_ID.is_in(may_have)
}

/// What a todo must be when it is INSERTED: in a list of one of the caller's families, and
/// assigned to nobody or to a member of THAT family. Family by family, because a user of two
/// families may not assign a todo of one to a member of the other. Nobody's family: no todo to
/// insert.
fn inserted_todos(session: &Session) -> Option<Q<todo::Model, Joined>> {
    let caller = session.caller();
    caller
        .families
        .iter()
        .map(|f| {
            todo::fields::LIST.via(todo_list::fields::FAMILY_ID.exact(f.id))
                & assigned_within(f, None)
        })
        .reduce(|any, one| any | one)
}

/// What a CHANGE may make of the todo `before` (the stored row), asked of the row as written
/// (`update_after`): it stays in its list or moves to another list of the SAME family (a user of
/// two families could otherwise carry it over, and who it is assigned to, who made it and who
/// reads it would go stray), and it is assigned to nobody, to a member of that family, or to the
/// assignee it has: the assignee it has may stay, member or not, whatever else changes.
///
/// A rule about a change cannot be the update rule itself: that one is asked of the stored row
/// too, so "assigned to a member" would freeze a todo whose assignee is no member (made where
/// nothing looked, or left by a membership that ended before the database unassigned): it could
/// then not be completed, renamed or even unassigned. The update rule is therefore the read
/// rule, and this one says what the write may leave. Its refusal is the bridge's own,
/// `todos.Todo: not allowed`, and it holds for every update (`update`, `save`, `update_where`).
///
/// The family of `before` and its lists are those the caller's check read before this request
/// (a condition of the bridge crosses one relation, so "the family of the stored list" is not
/// one): a list made since by another connection is in none of them, and the todo then stays in
/// its list.
fn written_todos(session: &Session, before: &todo::Model) -> Option<Q<todo::Model>> {
    let caller = session.caller();
    let family = caller
        .families
        .iter()
        .find(|f| f.lists.contains(&before.list_id));
    let (lists, members) = match family {
        Some(family) => (family.lists.clone(), family.members.clone()),
        None => (vec![before.list_id], Vec::new()),
    };
    let may_have = members.into_iter().chain(before.assigned_to_id);
    Some(
        todo::fields::LIST_ID.is_in(lists)
            & (todo::fields::ASSIGNED_TO_ID.isnull(true)
                | todo::fields::ASSIGNED_TO_ID.is_in(may_have)),
    )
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
/// | `todos.Todo` | of those lists | into them; `created_by` is the caller; assigned to a member of the list's family or nobody | any of them; as written: a NEW assignee is a member of its family, and it moves only between lists of one family ([`written_todos`]) | yes |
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
        // the stored row: any todo of the caller's families, also one whose assignee has left
        .update::<todo::Model, _>(own_todos)
        // the row as written: in the same family, assigned to nobody, a member or as it was
        .update_after::<todo::Model, _>(written_todos)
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
