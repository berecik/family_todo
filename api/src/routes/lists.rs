//! `GET`/`POST /families/{id}/lists`, `GET`/`DELETE /lists/{id}`.

use std::collections::HashMap;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use django_orm_bridge::{Store, StoreError};
use family_todo_models::families::family::FamilyLike;
use family_todo_models::todos::todo;
use family_todo_models::todos::todo_list::{self, TodoListLike};
use serde::{Deserialize, Serialize};

use super::{ApiJson, ApiPath};
use crate::error::ApiError;
use crate::{AppState, auth::AuthUser, policy};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewList {
    pub title: String,
}

/// A list in its model's JSON form, with `open_count` (the `@expression` member: todos not done).
#[derive(Serialize)]
pub struct ListOut {
    #[serde(flatten)]
    pub list: todo_list::Model,
    pub open_count: i64,
}

/// A list with its todos, each in the model's JSON form, in `Todo.Meta.ordering`.
#[derive(Serialize)]
pub struct ListDetail {
    #[serde(flatten)]
    pub list: ListOut,
    pub todos: Vec<todo::Model>,
}

pub async fn index(
    State(state): State<AppState>,
    auth: AuthUser,
    ApiPath(family_id): ApiPath<i64>,
) -> Result<Json<Vec<ListOut>>, ApiError> {
    let store = &*state.store;
    let family = policy::family(store, &auth.user, family_id).await?;
    let lists = family.lists(store).to_vec().await?; // TodoList.Meta.ordering: title, id
    Ok(Json(with_open_counts(store, lists).await?))
}

pub async fn create(
    State(state): State<AppState>,
    auth: AuthUser,
    ApiPath(family_id): ApiPath<i64>,
    ApiJson(body): ApiJson<NewList>,
) -> Result<(StatusCode, Json<ListOut>), ApiError> {
    let store = &*state.store;
    let family = policy::family(store, &auth.user, family_id).await?;
    let list = todo_list::Model::objects(store)
        .create(todo_list::New {
            id: None,
            family_id: family.id,
            title: super::title("title", &body.title)?,
            created_by_id: Some(auth.user.id),
            created: None,
        })
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(ListOut {
            list,
            open_count: 0,
        }),
    ))
}

pub async fn show(
    State(state): State<AppState>,
    auth: AuthUser,
    ApiPath(list_id): ApiPath<i64>,
) -> Result<Json<ListDetail>, ApiError> {
    let store = &*state.store;
    let list = policy::list(store, &auth.user, list_id).await?;
    let todos = list.todos(store).to_vec().await?; // Todo.Meta.ordering: done, due, created, id
    let list = with_open_counts(store, vec![list])
        .await?
        .pop()
        .ok_or(ApiError::NotFound)?;
    Ok(Json(ListDetail { list, todos }))
}

/// Deletes the list and, as Django's `on_delete=CASCADE` says, its todos.
pub async fn destroy(
    State(state): State<AppState>,
    auth: AuthUser,
    ApiPath(list_id): ApiPath<i64>,
) -> Result<StatusCode, ApiError> {
    let store = &*state.store;
    let list = policy::list(store, &auth.user, list_id).await?;
    list.delete(store).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The lists with the database's value of `TodoList.open_count`.
async fn with_open_counts<S: Store>(
    store: &S,
    lists: Vec<todo_list::Model>,
) -> Result<Vec<ListOut>, ApiError> {
    let name = todo_list::expressions::OPEN_COUNT.name;
    let counts: HashMap<i64, i64> = store
        .expression_values::<todo_list::Model>(name, lists.iter().map(|l| l.id).collect())
        .await?
        .into_iter()
        .map(|(pk, value)| {
            value
                .as_i64()
                .map(|n| (pk, n))
                .ok_or_else(|| StoreError::Backend(format!("{name} is not an integer")))
        })
        .collect::<Result<_, _>>()?;
    Ok(lists
        .into_iter()
        .map(|list| {
            let open_count = counts.get(&list.id).copied().unwrap_or(0);
            ListOut { list, open_count }
        })
        .collect())
}
