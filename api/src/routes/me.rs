//! `GET /me`: the user, and the families they are a member of, with their role there and the
//! other members' names.

use std::collections::HashMap;

use axum::Json;
use axum::extract::State;
use family_todo_models::auth::user::{self, UserLike};
use family_todo_models::families::{family, membership};
use serde::Serialize;

use super::UserOut;
use crate::AppState;
use crate::auth::AuthUser;
use crate::error::ApiError;

#[derive(Serialize)]
pub struct MeOut {
    pub user: UserOut,
    pub families: Vec<FamilyOut>,
}

/// A family in its model's JSON form (`id`, `name`), with the user's role and the members.
#[derive(Serialize)]
pub struct FamilyOut {
    #[serde(flatten)]
    pub family: family::Model,
    pub role: String,
    /// Whether the user is an organiser of this family: may invite (`policy::ORGANISER_ROLE`).
    /// Said here, so no front repeats the rule.
    pub organiser: bool,
    pub members: Vec<MemberOut>,
}

#[derive(Serialize)]
pub struct MemberOut {
    #[serde(flatten)]
    pub user: UserOut,
    pub role: String,
}

pub async fn me(State(state): State<AppState>, auth: AuthUser) -> Result<Json<MeOut>, ApiError> {
    let store = &*state.store;
    // user.memberships, then the families and everyone in them
    let mine = auth.user.memberships(store).to_vec().await?;
    let family_ids: Vec<i64> = mine.iter().map(|m| m.family_id).collect();
    let families = family::Model::objects(store)
        .filter(family::fields::ID.is_in(family_ids.iter().copied())) // Family.Meta.ordering: name, id
        .to_vec()
        .await?;
    let memberships = membership::Model::objects(store)
        .filter(membership::fields::FAMILY_ID.is_in(family_ids.iter().copied()))
        .to_vec()
        .await?;
    let users: HashMap<i32, user::Model> = user::Model::objects(store)
        .filter(user::fields::ID.is_in(memberships.iter().map(|m| m.user_id)))
        .to_vec()
        .await?
        .into_iter()
        .map(|u| (u.id, u))
        .collect();

    let families = families
        .into_iter()
        .map(|family| {
            let role = mine
                .iter()
                .find(|m| m.family_id == family.id)
                .map(|m| m.role.clone())
                .unwrap_or_default();
            let mut members: Vec<MemberOut> = memberships
                .iter()
                .filter(|m| m.family_id == family.id)
                .filter_map(|m| {
                    users.get(&m.user_id).map(|u| MemberOut {
                        user: UserOut::from(u),
                        role: m.role.clone(),
                    })
                })
                .collect();
            members.sort_by(|a, b| a.user.username.cmp(&b.user.username));
            FamilyOut {
                family,
                organiser: role == crate::policy::ORGANISER_ROLE,
                role,
                members,
            }
        })
        .collect();
    Ok(Json(MeOut {
        user: UserOut::from(&auth.user),
        families,
    }))
}
