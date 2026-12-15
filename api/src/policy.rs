//! Who may reach what: the one place that decides it (docs/design.md, "Who may do what").
//!
//! A user reaches only the families they are a member of, and lists and todos only through those
//! families. Anything else answers 404, exactly as a missing row does, so the API does not reveal
//! what exists elsewhere. A user id that a client sends (`assigned_to_id`) must belong to a member
//! of the same family, else 422.
//!
//! For lists and todos a child has the same rights as a parent: any member may add, change,
//! complete and delete them. Invitations are the organisers' alone: an organiser of a family is a
//! member whose role is `parent` ([`organised_family`]); another member is answered 403, and
//! somebody outside the family 404 as for everything else. The role is stored by Django and
//! returned by `/me`.
//!
//! The functions are generic over the store, so the same rules run on any store of the bridge.

use django_orm_bridge::Store;
use family_todo_models::auth::user;
use family_todo_models::families::{family, membership};
use family_todo_models::todos::todo;
use family_todo_models::todos::todo_list;

use crate::error::ApiError;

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

/// The list `list_id`, if it belongs to one of `user`'s families; else `NotFound`.
pub async fn list<S: Store>(
    store: &S,
    user: &user::Model,
    list_id: i64,
) -> Result<todo_list::Model, ApiError> {
    let ids = family_ids(store, user).await?;
    todo_list::Model::objects(store)
        .filter(todo_list::fields::ID.exact(list_id) & todo_list::fields::FAMILY_ID.is_in(ids))
        .first()
        .await?
        .ok_or(ApiError::NotFound)
}

/// The todo `todo_id`, if its list belongs to one of `user`'s families; else `NotFound`.
pub async fn todo<S: Store>(
    store: &S,
    user: &user::Model,
    todo_id: i64,
) -> Result<todo::Model, ApiError> {
    let ids = family_ids(store, user).await?;
    todo::Model::objects(store)
        .filter(
            todo::fields::ID.exact(todo_id)
                & todo::fields::LIST.via(todo_list::fields::FAMILY_ID.is_in(ids)),
        )
        .first()
        .await?
        .ok_or(ApiError::NotFound)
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

/// Whether `user_id` is a member of `family_id`.
pub async fn is_member<S: Store>(
    store: &S,
    family_id: i64,
    user_id: i32,
) -> Result<bool, ApiError> {
    Ok(membership::Model::objects(store)
        .filter(
            membership::fields::FAMILY_ID.exact(family_id)
                & membership::fields::USER_ID.exact(user_id),
        )
        .exists()
        .await?)
}

/// Refuses (422) a user id a client sent that is not a member of `family_id`.
pub async fn require_member<S: Store>(
    store: &S,
    family_id: i64,
    user_id: i32,
) -> Result<(), ApiError> {
    if is_member(store, family_id, user_id).await? {
        Ok(())
    } else {
        Err(ApiError::NotAMember(
            "assigned_to_id is not a member of this family",
        ))
    }
}
