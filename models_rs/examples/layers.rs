//! The demo check's Rust side (`make demo-check`): reads the rows Django wrote through both stores
//! and prints, as one JSON object on stdout, what the generated models make of them. The demo check
//! (`scripts/demo.py`) compares it with Django's values on the same rows.
//!
//! - `SeaOrmStore` on `DATABASE_URL` (the database Django migrated and seeded);
//! - `MemoryStore` filled from `BRIDGE_ROWS_FILE` (`manage.py orm_bridge parity --rows`).
//!
//! Per store: every model's rows in their JSON form, the `@shared` members of every todo (the
//! title rule's `cleaned_title` and `title_problem` of every list too) and the `@expression`
//! member `open_count` of every list. `MemoryStore` does not compute an
//! `@expression` member (it holds the values loaded into it, by design): it is given
//! `SeaOrmStore`'s values, and the check compares a filter and an ordering on the member instead.
//! For every row that carries a secret, whether the secret was read and whether it shows in the
//! JSON form or in `Debug`. The secrets themselves are never printed.
//!
//! `cargo run --example layers --features seaorm`

use std::collections::BTreeMap;

use django_orm_bridge::{BridgeModel, MemoryStore, SeaOrmStore, Store};
use family_todo_models as models;
use models::accounts::auth_token;
use models::auth::user;
use models::todos::todo::{self, TodoShared};
use models::todos::todo_list::{self, TodoListLike, TodoListShared};
use serde_json::{Value, json};

type Error = Box<dyn std::error::Error>;

#[tokio::main]
async fn main() -> Result<(), Error> {
    let rows_file = std::env::var("BRIDGE_ROWS_FILE").map_err(|_| "set BRIDGE_ROWS_FILE")?;
    let entries: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(&rows_file)?)?;
    let db = sea_orm::Database::connect(std::env::var("DATABASE_URL")?).await?;
    django_orm_bridge::ensure_schema(&db, &models::SCHEMA_VERSION).await?;
    let sea = SeaOrmStore::new(db);

    let memory = MemoryStore::new(models::registry());
    memory.load_parity_rows(&entries)?;
    memory.mark_all_complete()?;

    // MemoryStore holds the values of an @expression member it is given: SeaOrmStore's.
    let lists = todo_list::Model::objects(&sea).to_vec().await?;
    let counts = todo_list::expressions::OPEN_COUNT
        .values(&sea, lists.iter().map(|l| l.id).collect())
        .await?;
    memory.load_expression_values::<todo_list::Model>(
        "open_count",
        counts.iter().map(|(pk, v)| (*pk, json!(v))),
    )?;

    let out = json!({
        "seaorm": store_view(&sea).await?,
        "memory": store_view(&memory).await?,
        "secrets": secrets(&sea).await?,
    });
    println!("{out}");
    Ok(())
}

/// What one store gives: every model's rows (JSON form, in the model's ordering), the members.
async fn store_view<S: Store>(store: &S) -> Result<Value, Error> {
    let mut rows = BTreeMap::new();
    rows.insert(user::Model::LABEL, rows_of::<user::Model, S>(store).await?);
    rows.insert(
        auth_token::Model::LABEL,
        rows_of::<auth_token::Model, S>(store).await?,
    );
    rows.insert(
        models::families::family::Model::LABEL,
        rows_of::<models::families::family::Model, S>(store).await?,
    );
    rows.insert(
        models::families::membership::Model::LABEL,
        rows_of::<models::families::membership::Model, S>(store).await?,
    );
    rows.insert(
        todo_list::Model::LABEL,
        rows_of::<todo_list::Model, S>(store).await?,
    );
    rows.insert(todo::Model::LABEL, rows_of::<todo::Model, S>(store).await?);

    let mut todos = BTreeMap::new();
    for t in todo::Model::objects(store).to_vec().await? {
        todos.insert(
            t.id.to_string(),
            json!({
                "label": t.label(),
                "is_assigned": t.is_assigned(),
                "cleaned_title": t.cleaned_title(),
                "title_problem": t.title_problem(),
            }),
        );
    }
    let mut lists = BTreeMap::new();
    for l in todo_list::Model::objects(store).to_vec().await? {
        lists.insert(
            l.id.to_string(),
            json!({
                "open_count": l.open_count(store).await?,
                "cleaned_title": l.cleaned_title(),
                "title_problem": l.title_problem(),
            }),
        );
    }
    // A filter and an ordering on the @expression member, answered by the store.
    let open = todo_list::Model::objects(store)
        .filter(todo_list::expressions::OPEN_COUNT.gt(0))
        .order_by([
            todo_list::expressions::OPEN_COUNT.desc(),
            todo_list::fields::ID.asc(),
        ])
        .to_vec()
        .await?;
    Ok(json!({
        "rows": rows,
        "todos": todos,
        "lists": lists,
        "lists_with_open_todos": open.iter().map(|l| l.id).collect::<Vec<_>>(),
    }))
}

async fn rows_of<M, S>(store: &S) -> Result<Vec<Value>, Error>
where
    M: BridgeModel + serde::Serialize + ObjectsOf,
    S: Store,
{
    let rows = M::objects_of(store).await?;
    Ok(rows
        .iter()
        .map(serde_json::to_value)
        .collect::<Result<_, _>>()?)
}

/// `Model::objects(store)`, for every model alike.
trait ObjectsOf: Sized {
    async fn objects_of<S: Store>(store: &S) -> Result<Vec<Self>, Error>;
}

macro_rules! objects_of {
    ($($m:path),*) => {$(
        impl ObjectsOf for $m {
            async fn objects_of<S: Store>(store: &S) -> Result<Vec<Self>, Error> {
                Ok(<$m>::objects(store).to_vec().await?)
            }
        }
    )*};
}

objects_of!(
    user::Model,
    auth_token::Model,
    models::families::family::Model,
    models::families::membership::Model,
    todo_list::Model,
    todo::Model
);

/// Every secret of the rows SeaOrmStore reads: read (Some), absent from the JSON form, `<secret>`
/// in `Debug`. Only booleans leave this function.
async fn secrets(store: &SeaOrmStore) -> Result<Value, Error> {
    let mut found = Vec::new();
    for u in user::Model::objects(store).to_vec().await? {
        found.push(secret_view(
            "auth.User",
            u.id.into(),
            "password",
            u.password.as_deref(),
            &u,
        )?);
    }
    for t in auth_token::Model::objects(store).to_vec().await? {
        found.push(secret_view(
            "accounts.AuthToken",
            t.id,
            "token_hash",
            t.token_hash.as_deref(),
            &t,
        )?);
        found.push(secret_view(
            "accounts.AuthToken",
            t.id,
            "password_fingerprint",
            t.password_fingerprint.as_deref(),
            &t,
        )?);
    }
    Ok(Value::Array(found))
}

fn secret_view<M: serde::Serialize + std::fmt::Debug>(
    model: &str,
    pk: i64,
    field: &str,
    secret: Option<&str>,
    row: &M,
) -> Result<Value, Error> {
    let json = serde_json::to_string(row)?;
    let value: Value = serde_json::from_str(&json)?;
    let debug = format!("{row:?}");
    let shows = |text: &str| secret.is_some_and(|s| !s.is_empty() && text.contains(s));
    Ok(json!({
        "model": model,
        "pk": pk,
        "field": field,
        "read": secret.is_some_and(|s| !s.is_empty()),
        "in_json": value.get(field).is_some() || shows(&json),
        "in_debug": shows(&debug),
        "debug_marked": debug.contains(&format!("{field}: <secret>")),
    }))
}
