//! `GET /ws`: the data API. The models generated from the Django models, served to the fronts by
//! the bridge's `serve_with` under the policy ([`crate::policy::data`]); a front holds a
//! `RemoteStore` on the other end (docs/design.md, "The data API").
//!
//! **The upgrade is the library's contract with the fronts**, kept by django_orm_bridge's
//! `remote::axum::DataUpgrade` (the `new-layer rust-api` scaffold uses the same): the token on
//! the upgrade request, never in the URL (a native front's `Authorization: Bearer`, a browser's
//! token subprotocol entry; the header wins); the data API's subprotocol selected, never the
//! token's entry; a refused token 401 for a native front and, for a page, an accepted upgrade
//! closed with 4401; one connection too many of a user 429 / 4429; a token that could not be
//! checked (the database is away) 503 / 1013, which the fronts take as "keep the session"; a
//! refused page closed before anything of it is read, at most
//! `remote::axum::REFUSALS_AT_ONCE` such refusals at once. The service gives it its check
//! ([`check`], which reads the token's hash, never the token) and its caller ([`Session`]). An
//! `Origin` is not checked: the caller is the token a page must hold, not a cookie the browser
//! attaches by itself. (A proxy in front of the service sees a page's token in
//! `Sec-WebSocket-Protocol`: use `wss://`, and do not let the proxy log that header.)
//!
//! **A session that ends, ends the connection.** [`Session`] is the connection's
//! `remote::Caller`: before every request it checks the token again (deleted by a logout,
//! expired, its user deactivated, the password changed: the connection is closed with 4401) and
//! reads the caller's families (the policy's [`Member`]: an accepted invitation or a family left
//! holds for that very request), in ONE statement ([`check`]); a check that cannot be made
//! refuses that request `unavailable` and keeps the connection. A connection is also closed when
//! its token expires, whether it asks anything or not (`Caller::ended`).
//!
//! **What one user and one connection may take** ([`crate::config::DataLimits`]): a user has at
//! most so many connections open (the bridge's `Connections`); `serve` closes a connection that
//! asks nothing for a while (1000 `idle`; a front opens another at its next call) and refuses
//! the requests of one that asks faster than a person does (`rate_limited`, with the time to
//! wait; the connection stays). Every frame counts; one over the rate is never carried out, and
//! when it has no id to be answered under, the connection is closed (1008).

use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use django_orm_bridge::remote::axum::Accepted;
pub use django_orm_bridge::remote::axum::Unchecked;
use django_orm_bridge::remote::close::SESSION_ENDED;
use django_orm_bridge::remote::transport::Transport;
use django_orm_bridge::remote::{
    Caller, Ending, ErrorEvent, Limits, ServeError, Verdict, serve_with,
};
use django_orm_bridge::types::DateTime;
use django_orm_bridge::{BridgeModel, StoreError};
use family_todo_models::accounts::auth_token;
use family_todo_models::auth::user;
use family_todo_models::families::invitation;
use family_todo_models::families::membership::{self, MembershipShared};
use family_todo_models::remote::Models;
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};
use serde_json::Value;
use tokio::time::Instant;

use crate::AppState;
use crate::auth::{self, token};
use crate::error::{ApiError, store_error_kind};
use crate::policy::{Member, MemberFamily, Ruled};

/// What a request of an open connection is answered while its session cannot be checked.
pub const UNCHECKED: &str = "the session could not be checked: try again";

pub async fn ws(
    State(state): State<AppState>,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    let limits = state.config.data.served;
    let checked_by = state.clone();
    // the check of the token, and what the connection is served with: its hash, never the token
    let check = |token: String| async move {
        if !token::looks_like_token(&token) {
            return Ok(None);
        }
        let token_hash = token::token_hash(&token);
        match check(&checked_by, &token_hash).await {
            Ok(checked) => Ok(checked.map(|checked| (checked, token_hash))),
            Err(Unchecked) => {
                // the database's error is not logged: it can quote the statement and the hash
                tracing::warn!("a data connection refused: its session could not be checked");
                Err(Unchecked)
            }
        }
    };
    let served = state.clone();
    let serve = move |accepted: Accepted<(Checked, String)>| async move {
        let (checked, token_hash) = accepted.caller;
        let user_id = checked.member.user;
        let session = Session::new(served.clone(), token_hash, checked.expires);
        let served = serve_connection(&served, accepted.transport, &session, limits);
        // The reason is the protocol's (a limit, a handshake, a session ended), never a row or
        // a token. It may quote what the client sent (the schema text of its hello):
        // `ServeError` prints such text with control characters escaped and cut short.
        match served.await {
            Ok(()) => tracing::debug!(user_id, "a data connection ended"),
            // The WebSocket itself failed: told by the error's kind, in the service's words (its
            // text can be what the front sent). A front that is gone without a close frame (a
            // closed laptop, a lost network) is no event of the service.
            Err(ServeError::Transport(error)) => {
                if let Some(code) = error.violation_code() {
                    tracing::info!(
                        user_id,
                        code,
                        "a data connection ended: the front broke the WebSocket protocol"
                    );
                } else if !error.is_disconnect() {
                    tracing::info!(user_id, "a data connection ended: the connection failed");
                }
            }
            Err(error) => tracing::info!(user_id, %error, "a data connection ended"),
        }
    };
    // the library's contract of the upgrade (django_orm_bridge's `remote::axum::DataUpgrade`):
    // where the token is read, the subprotocol, 401/4401, 429/4429, 503/1013; the place among
    // the user's connections is held until the connection ends, however it ends
    let an_upgrade = ws.is_ok();
    let answer = state
        .data_upgrade
        .upgrade(
            &headers,
            ws,
            check,
            &state.data_connections,
            |(checked, _): &(Checked, String)| checked.member.user,
            &limits,
            serve,
        )
        .await;
    // a refusal is the library's status, with the error body of every route
    match answer.status() {
        StatusCode::UNAUTHORIZED => ApiError::Unauthorized.into_response(),
        StatusCode::TOO_MANY_REQUESTS => ApiError::TooManyConnections.into_response(),
        StatusCode::SERVICE_UNAVAILABLE => ApiError::SessionUnchecked.into_response(),
        _ if !an_upgrade => ApiError::Validation(
            "GET /ws is a WebSocket: ask for it with an upgrade request".into(),
        )
        .into_response(),
        _ => answer,
    }
}

/// One connection of the data API, served to `caller` (the service gives [`Session`]): the
/// models, under the policy, on the service's store as the data API serves it ([`Ruled`]).
pub async fn serve_connection<T: Transport>(
    state: &AppState,
    transport: T,
    caller: &impl Caller<Member>,
    limits: Limits,
) -> Result<(), ServeError> {
    serve_with(
        transport,
        &Ruled::new(&*state.store),
        &Models,
        &*state.data,
        caller,
        limits,
    )
    .await
}

/// The caller of one connection of the data API: [`check`] asked again before each request,
/// and the end of the connection when the token expires.
pub struct Session {
    state: AppState,
    token_hash: String,
    /// When the token expires, as the last check read it.
    expires: Mutex<Instant>,
}

impl Session {
    fn new(state: AppState, token_hash: String, expires: DateTime) -> Session {
        Session {
            state,
            token_hash,
            expires: Mutex::new(deadline(expires)),
        }
    }

    fn expires(&self) -> Instant {
        *self.expires.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// How a connection whose session ended is closed: 4401, which the fronts answer by signing in
/// again.
fn session_ended() -> Ending {
    Ending {
        code: SESSION_ENDED,
        reason: "session ended".to_owned(),
    }
}

impl Caller<Member> for Session {
    async fn before_request(&self, _id: u64) -> Verdict<Member> {
        match check(&self.state, &self.token_hash).await {
            Ok(Some(checked)) => {
                *self.expires.lock().unwrap_or_else(|e| e.into_inner()) = deadline(checked.expires);
                Verdict::Go(Arc::new(checked.member))
            }
            Ok(None) => Verdict::End(session_ended()),
            // not checked: this request is not carried out, and the session stands
            Err(Unchecked) => {
                tracing::warn!("a data request refused: its session could not be checked");
                Verdict::Refuse(StoreError::Unavailable(UNCHECKED.to_owned()))
            }
        }
    }

    /// The token's expiry, also while the connection asks nothing.
    async fn ended(&self) -> Ending {
        loop {
            let at = self.expires();
            tokio::time::sleep_until(at).await;
            if self.expires() <= Instant::now() {
                break;
            }
        }
        tracing::info!("a data connection ended: its token expired");
        session_ended()
    }
}

/// When a token that expires at `expires` does, on the clock a connection sleeps by.
fn deadline(expires: DateTime) -> Instant {
    let left = (expires - Utc::now().fixed_offset())
        .to_std()
        .unwrap_or_default();
    Instant::now() + left
}

/// What a connection learns each time it checks.
struct Checked {
    member: Member,
    expires: DateTime,
}

/// The session of the token whose SHA-256 is `token_hash`, as it is NOW, and the caller the
/// policy rules for: what [`auth::session`] checks (the token's row, its expiry, that the user
/// is active, that the token was issued under the user's current password; any refusal is
/// `Ok(None)`) and what the policy's [`Member`] is (the user's families, who is in them, who joined one they organise by an invitation), in ONE statement, because a connection
/// asks before every request it carries out. Nothing of the answer is kept for the next request.
/// `Err(Unchecked)` when that could not be found out: never `Ok(None)` for a check that failed,
/// or a database away for a second would sign every user out.
///
/// The tables are named by the generated models' metadata; the conditions are the same code as
/// the extractor's ([`auth::valid`]), on the same columns. `last_used` is written as there, at
/// most once a minute.
async fn check(state: &AppState, token_hash: &str) -> Result<Option<Checked>, Unchecked> {
    let sql = format!(
        "SELECT t.id AS token_id, t.expires, t.last_used, t.password_fingerprint, \
                u.id AS user_id, u.is_active, u.password, \
                COALESCE((SELECT json_agg(json_build_object( \
                    'id', m.family_id, 'role', m.role, \
                    'members', (SELECT json_agg(o.user_id) FROM {memberships} o \
                                 WHERE o.family_id = m.family_id), \
                    'joined', (SELECT json_agg(i.accepted_by_id) FROM {invitations} i \
                                WHERE i.family_id = m.family_id AND i.accepted_by_id IS NOT NULL))) \
                  FROM {memberships} m WHERE m.user_id = u.id), '[]'::json) AS families \
           FROM {tokens} t JOIN {users} u ON u.id = t.user_id \
          WHERE t.token_hash = $1",
        tokens = auth_token::Model::META.table,
        users = user::Model::META.table,
        memberships = membership::Model::META.table,
        invitations = invitation::Model::META.table,
    );
    let statement =
        Statement::from_sql_and_values(DatabaseBackend::Postgres, sql, [token_hash.into()]);
    let unread = |_: sea_orm::DbErr| {
        tracing::error!("the session's row does not read");
        Unchecked
    };
    let Some(row) = state
        .store
        .connection()
        .query_one(statement)
        .await
        .map_err(|_| {
            tracing::error!("the session could not be read");
            Unchecked
        })?
    else {
        return Ok(None);
    };
    let token_id: i64 = row.try_get("", "token_id").map_err(unread)?;
    let user_id: i32 = row.try_get("", "user_id").map_err(unread)?;
    let expires: DateTime = row.try_get("", "expires").map_err(unread)?;
    let last_used: Option<DateTime> = row.try_get("", "last_used").map_err(unread)?;
    let fingerprint: String = row.try_get("", "password_fingerprint").map_err(unread)?;
    let active: bool = row.try_get("", "is_active").map_err(unread)?;
    let password: String = row.try_get("", "password").map_err(unread)?;
    let families: Value = row.try_get("", "families").map_err(unread)?;

    let now = Utc::now().fixed_offset();
    let held = auth::Held {
        token_id,
        user_id,
        expires,
        active,
        password_fingerprint: &fingerprint,
        stored_password: &password,
    };
    if auth::valid(&held, now).is_err() {
        return Ok(None);
    }
    if last_used.is_none_or(|used| now - used >= auth::LAST_USED_RESOLUTION) {
        auth_token::Model::objects(&*state.store)
            .filter(auth_token::fields::ID.exact(token_id))
            .update(auth_token::Changes {
                last_used: Some(Some(now)),
                ..Default::default()
            })
            .await
            .map_err(|error| {
                tracing::error!(
                    kind = store_error_kind(&error),
                    "the session's last use could not be written"
                );
                Unchecked
            })?;
    }

    let ids = |value: &Value| -> Vec<i64> {
        let ids = value.as_array().into_iter().flatten();
        ids.filter_map(Value::as_i64).collect()
    };
    let users = |value: &Value| -> Vec<i32> {
        let ids = ids(value).into_iter();
        ids.filter_map(|id| i32::try_from(id).ok()).collect()
    };
    let mut member = Member {
        user: user_id,
        ..Member::default()
    };
    for family in families.as_array().into_iter().flatten() {
        let (Some(id), Some(role)) = (family["id"].as_i64(), family["role"].as_str()) else {
            tracing::error!("the session's row does not read");
            return Err(Unchecked);
        };
        // the generated member says who organises, as everywhere
        let mine = membership::Model {
            id: 0,
            family_id: id,
            user_id,
            role: role.to_owned(),
        };
        let organiser = mine.is_organiser();
        if organiser {
            member.joined_by_invitation.extend(users(&family["joined"]));
        }
        member.families.push(MemberFamily {
            id,
            organiser,
            members: users(&family["members"]),
        });
    }
    Ok(Some(Checked { member, expires }))
}

/// The operator's hook of the data API (`Limits::on_error`): every error of a request, before it
/// is reduced for the wire, logged by its kind and its numbers only. Never its text: a store's
/// error can quote a statement and the values of a row.
pub fn log_store_error(event: &ErrorEvent<'_>) {
    let kind = store_error_kind(event.error);
    match event.error {
        StoreError::Backend(_) => tracing::error!(
            connection = event.connection,
            request = event.request,
            kind,
            "a data request failed"
        ),
        _ => tracing::debug!(
            connection = event.connection,
            request = event.request,
            kind,
            "a data request was refused"
        ),
    }
}
