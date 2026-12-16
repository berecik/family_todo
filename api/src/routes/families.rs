//! `POST /families/{id}/leave`: a member takes themselves out of a family.
//!
//! Joining is by a link somebody else sent; leaving is the person's own, so that a join is
//! theirs to undo. The last organiser (`parent`) of a family cannot leave: nobody could invite
//! any more, and the family's lists would be nobody's to manage.

use axum::extract::State;
use axum::http::StatusCode;
use family_todo_models::families::membership;
use family_todo_models::todos::{todo, todo_list};
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};

use super::ApiPath;
use crate::error::ApiError;
use crate::{AppState, auth::AuthUser, policy};

pub async fn leave(
    State(state): State<AppState>,
    auth: AuthUser,
    ApiPath(family_id): ApiPath<i64>,
) -> Result<StatusCode, ApiError> {
    let store = &*state.store;
    // not a member (or no such family): 404, as everywhere
    policy::family(store, &auth.user, family_id).await?;

    let tx = store.begin().await?;
    // One leave per family at a time: of two organisers leaving at once, the second sees the
    // first gone and stays. A lock of the transaction, on a key of this purpose and the family.
    const LEAVE_LOCK: i32 = 0x6c65_6176; // "leav"
    tx.connection()
        .query_one(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT pg_advisory_xact_lock($1, $2)",
            [LEAVE_LOCK.into(), (family_id as i32).into()],
        ))
        .await
        .map_err(|_| {
            tracing::error!("the lock of a family's leave failed");
            ApiError::Internal
        })?;
    let of_family = membership::fields::FAMILY_ID.exact(family_id);
    let mine = membership::Model::objects(&tx)
        .filter(of_family.clone() & membership::fields::USER_ID.exact(auth.user.id))
        .first()
        .await?
        .ok_or(ApiError::NotFound)?;
    if mine.role == policy::ORGANISER_ROLE {
        let organisers = membership::Model::objects(&tx)
            .filter(of_family & membership::fields::ROLE.exact(policy::ORGANISER_ROLE))
            .count()
            .await?;
        if organisers <= 1 {
            return Err(ApiError::Validation(
                "you are the last organiser of this family and cannot leave it: \
                 invite another parent first, so that somebody can still invite and manage it"
                    .into(),
            ));
        }
    }
    // what was assigned to them in this family is nobody's now (an assignee is a member)
    todo::Model::objects(&tx)
        .filter(
            todo::fields::ASSIGNED_TO_ID.exact(auth.user.id)
                & todo::fields::LIST.via(todo_list::fields::FAMILY_ID.exact(family_id)),
        )
        .update(todo::Changes {
            assigned_to_id: Some(None),
            ..Default::default()
        })
        .await?;
    mine.delete(&tx).await?;
    tx.commit().await?;
    tracing::info!(family_id, user_id = auth.user.id, "left the family");
    Ok(StatusCode::NO_CONTENT)
}
