//! The user of a verified identity: found by provider and uid in allauth's table, or created
//! together with that row, in one transaction.
//!
//! **Never by email.** A provider's email decides nothing: an account an attacker made at a
//! provider with somebody's address is a new user here, not that somebody. The email is copied
//! to the new user as contact data only.
//!
//! allauth's tables are not in the bridge export (they hold the providers' tokens and the apps'
//! secrets), so `socialaccount_socialaccount` is read and written here with plain SQL, three
//! columns of it: `provider`, `uid`, `user_id` (and its timestamps). The API tests read the rows
//! back through allauth's own model, which fails if the table changes.
//!
//! A user created here has an unusable password, as Django's `set_unusable_password` writes it:
//! the password login refuses them, and their tokens stay bound to that stored value.

use django_orm_bridge::StoreError;
use family_todo_models::auth::user;
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};

use super::identity::Identity;
use super::token;
use crate::AppState;
use crate::error::ApiError;

async fn linked_user<C: ConnectionTrait>(
    db: &C,
    identity: &Identity,
) -> Result<Option<i32>, ApiError> {
    let row = db
        .query_one(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT user_id FROM socialaccount_socialaccount WHERE provider = $1 AND uid = $2",
            [
                identity.provider.as_str().into(),
                identity.uid.as_str().into(),
            ],
        ))
        .await
        .map_err(sql_failed)?;
    row.map(|row| row.try_get::<i32>("", "user_id"))
        .transpose()
        .map_err(sql_failed)
}

/// Logged by its kind only: the database's text may quote a row.
fn sql_failed(_: sea_orm::DbErr) -> ApiError {
    tracing::error!("a statement on socialaccount_socialaccount failed");
    ApiError::Internal
}

/// Django's unusable password: `!` and 40 random characters. No password hashes to it.
fn unusable_password() -> String {
    format!("!{}", token::random_hex(20))
}

/// The user of `identity`: the one linked to it, or a new one linked to it now. An inactive user
/// is refused as any bad token is.
pub async fn user_for(state: &AppState, identity: &Identity) -> Result<user::Model, ApiError> {
    let store = &*state.store;
    let user_id = match linked_user(store.connection(), identity).await? {
        Some(user_id) => user_id,
        None => match create(state, identity).await {
            Ok(user_id) => user_id,
            // Two first sign-ins of one identity at once: the other one made the row.
            Err(StoreError::Conflict(_)) => linked_user(store.connection(), identity)
                .await?
                .ok_or(ApiError::Internal)?,
            Err(other) => return Err(other.into()),
        },
    };
    let user = user::Model::objects(store)
        .filter(user::fields::ID.exact(user_id))
        .first()
        .await?
        .ok_or(ApiError::Internal)?;
    if !super::active(&user)? {
        tracing::info!(user_id, "sign-in refused: inactive user");
        return Err(ApiError::ProviderRefused);
    }
    // allauth's `last_login` of the identity; a failure here is no reason to refuse.
    let _ = store
        .connection()
        .execute(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "UPDATE socialaccount_socialaccount SET last_login = now() WHERE provider = $1 AND uid = $2",
            [identity.provider.as_str().into(), identity.uid.as_str().into()],
        ))
        .await;
    Ok(user)
}

/// A new user and its identity row, both or neither.
async fn create(state: &AppState, identity: &Identity) -> Result<i32, StoreError> {
    let tx = state.store.begin().await?;
    let user = user::Model::objects(&tx)
        .create(user::New {
            id: None,
            password: unusable_password(),
            last_login: None,
            is_superuser: Some(false),
            // Not from the provider's data: a name nobody else can have taken or can predict.
            username: format!("{}_{}", identity.provider.as_str(), token::random_hex(8)),
            first_name: identity.first_name.clone(),
            last_name: identity.last_name.clone(),
            email: identity.email.clone().unwrap_or_default(),
            is_staff: Some(false),
            is_active: Some(true),
            date_joined: None,
        })
        .await?;
    tx.connection()
        .execute(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO socialaccount_socialaccount (provider, uid, user_id, last_login, date_joined, extra_data) \
             VALUES ($1, $2, $3, now(), now(), '{}')",
            [
                identity.provider.as_str().into(),
                identity.uid.as_str().into(),
                user.id.into(),
            ],
        ))
        .await
        .map_err(django_orm_bridge::db_error)?;
    tx.commit().await?;
    tracing::info!(
        user_id = user.id,
        provider = identity.provider.as_str(),
        "user created at first sign-in"
    );
    Ok(user.id)
}
