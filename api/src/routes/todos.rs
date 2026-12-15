//! `POST /lists/{id}/todos`, `PATCH`/`DELETE /todos/{id}`.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use chrono::NaiveDate;
use django_orm_bridge::Store;
use family_todo_models::todos::todo::{self, TodoLike};
use serde::Deserialize;

use super::{ApiJson, ApiPath, present};
use crate::error::ApiError;
use crate::{AppState, auth::AuthUser, policy};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewTodo {
    pub title: String,
    #[serde(default)]
    pub due: Option<NaiveDate>,
    #[serde(default)]
    pub assigned_to_id: Option<i32>,
}

/// The fields a client may change; absent ones stay, `null` clears `due` or `assigned_to_id`
/// and is refused for `title` and `done` (NOT NULL in Django).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TodoPatch {
    #[serde(default, deserialize_with = "present")]
    pub title: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    pub done: Option<Option<bool>>,
    #[serde(default, deserialize_with = "present")]
    pub due: Option<Option<NaiveDate>>,
    #[serde(default, deserialize_with = "present")]
    pub assigned_to_id: Option<Option<i32>>,
}

pub async fn create(
    State(state): State<AppState>,
    auth: AuthUser,
    ApiPath(list_id): ApiPath<i64>,
    ApiJson(body): ApiJson<NewTodo>,
) -> Result<(StatusCode, Json<todo::Model>), ApiError> {
    let store = &*state.store;
    let list = policy::list(store, &auth.user, list_id).await?;
    let title = super::title("title", &body.title)?;
    let due = body.due.map(super::due).transpose()?;
    if let Some(user_id) = body.assigned_to_id {
        policy::require_member(store, list.family_id, user_id).await?;
    }
    let made = todo::Model::objects(store)
        .create(todo::New {
            id: None,
            list_id: list.id,
            title,
            done: None,
            due,
            assigned_to_id: body.assigned_to_id,
            created_by_id: Some(auth.user.id),
            created: None,
            updated: None,
        })
        .await?;
    Ok((StatusCode::CREATED, Json(made)))
}

pub async fn update(
    State(state): State<AppState>,
    auth: AuthUser,
    ApiPath(todo_id): ApiPath<i64>,
    ApiJson(body): ApiJson<TodoPatch>,
) -> Result<Json<todo::Model>, ApiError> {
    let store = &*state.store;
    let found = policy::todo(store, &auth.user, todo_id).await?;
    if let Some(Some(user_id)) = body.assigned_to_id {
        let list = found.list(store).await?;
        policy::require_member(store, list.family_id, user_id).await?;
    }
    let changes = todo::Changes {
        title: match body.title {
            None => None,
            Some(None) => return Err(ApiError::Validation("title: may not be null".into())),
            Some(Some(t)) => Some(super::title("title", &t)?),
        },
        done: match body.done {
            None => None,
            Some(None) => return Err(ApiError::Validation("done: may not be null".into())),
            Some(done) => done,
        },
        due: body
            .due
            .map(|d| d.map(super::due).transpose())
            .transpose()?,
        assigned_to_id: body.assigned_to_id,
        ..Default::default()
    };
    // Django's save(update_fields=...): only these columns, and `updated` (auto_now) set.
    let saved = store.update::<todo::Model>(found.id, changes).await?;
    Ok(Json(saved))
}

pub async fn destroy(
    State(state): State<AppState>,
    auth: AuthUser,
    ApiPath(todo_id): ApiPath<i64>,
) -> Result<StatusCode, ApiError> {
    let store = &*state.store;
    let found = policy::todo(store, &auth.user, todo_id).await?;
    found.delete(store).await?;
    Ok(StatusCode::NO_CONTENT)
}
