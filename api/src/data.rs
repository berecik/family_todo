//! `GET /ws`: the data API. The models generated from the Django models, served to the fronts by
//! the bridge's `serve` under the policy ([`crate::policy::data`]); a front holds a
//! `RemoteStore` on the other end (docs/design.md, "The data API").
//!
//! **The token travels on the upgrade request, never in the URL**, and is checked there exactly
//! as on every other request ([`crate::auth::session`]); a refused one is the same 401, before
//! any WebSocket exists:
//!
//! - `Authorization: Bearer <token>`, as every request: what a native client sends (the Flutter
//!   app's provider);
//! - or, because a browser's `WebSocket` sets no header, in the `Sec-WebSocket-Protocol` list:
//!   the client offers [`PROTOCOL`] and `family-todo.token.<token>`. The service takes the
//!   first and never echoes the second. A token is base64url, which a protocol name may hold.
//!
//! An `Origin` is not checked: the caller is the token a page must hold, not a cookie the
//! browser attaches by itself, so another site's page has nothing to connect with.
//!
//! **A session that ends, ends the connection.** [`Session`] is the connection's
//! `remote::Caller` (`serve_with`): before every request it checks the token again (deleted by a
//! logout, expired, its user deactivated, the password changed: the connection is closed with
//! 4401) and reads the caller's families (the policy's [`Member`]: an accepted invitation or a
//! family left holds for that very request), in ONE statement ([`check`]); a check that cannot
//! be made refuses that request `unavailable` and keeps the connection. A connection is also
//! closed when its token expires, whether it asks anything or not (`Caller::ended`).
//!
//! **What one user and one connection may take** ([`crate::config::DataLimits`]): a user has at
//! most so many connections open (the bridge's `Connections`: the next upgrade is refused, 429);
//! `serve` closes a connection that asks nothing for a while (1000 `idle`; a front opens another
//! at its next call) and refuses the requests of one that asks faster than a person does
//! (`rate_limited`, with the time to wait; the connection stays). Every frame counts; one over
//! the rate is never carried out, and when it has no id to be answered under, the connection is
//! closed (1008).

use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::extract::ws::{
    CloseFrame, Message, WebSocket, WebSocketUpgrade, rejection::WebSocketUpgradeRejection,
};
use axum::http::HeaderMap;
use axum::http::header::{AUTHORIZATION, SEC_WEBSOCKET_PROTOCOL};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use django_orm_bridge::remote::close::SESSION_ENDED;
use django_orm_bridge::remote::transport::{Transport, TransportError};
use django_orm_bridge::remote::{Caller, Ending, ErrorEvent, Verdict, serve_with};
use django_orm_bridge::types::DateTime;
use django_orm_bridge::{BridgeModel, StoreError};
use family_todo_models::accounts::auth_token;
use family_todo_models::auth::user;
use family_todo_models::families::invitation;
use family_todo_models::families::membership::{self, MembershipShared};
use family_todo_models::remote::Models;
use family_todo_models::todos::todo_list;
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};
use serde_json::Value;
use tokio::time::Instant;

use crate::AppState;
use crate::auth::{self, token};
use crate::error::{ApiError, store_error_kind};
use crate::policy::{Member, MemberFamily};

/// The WebSocket subprotocol of the data API.
pub const PROTOCOL: &str = "family-todo.data.v1";
/// Before the token, in the subprotocol a browser offers it as.
pub const TOKEN_PROTOCOL_PREFIX: &str = "family-todo.token.";
/// The close code of a connection that sent a binary frame (RFC 6455: unsupported data).
const UNSUPPORTED_DATA: u16 = 1003;
/// The close code of a connection that sent a message over the WebSocket's limit (RFC 6455).
const MESSAGE_TOO_BIG: u16 = 1009;
/// What a request of an open connection is answered while its session cannot be checked.
pub const UNCHECKED: &str = "the session could not be checked: try again";
/// How long a close waits for the peer's own close frame.
const CLOSE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
/// The token of the upgrade request, if it holds something that can be one.
fn presented(headers: &HeaderMap) -> Option<&str> {
    let bearer = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split_once(' '))
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
        .map(|(_, token)| token.trim());
    let offered = || {
        headers
            .get_all(SEC_WEBSOCKET_PROTOCOL)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .find_map(|protocol| protocol.trim().strip_prefix(TOKEN_PROTOCOL_PREFIX))
    };
    bearer
        .or_else(offered)
        .filter(|t| token::looks_like_token(t))
}

pub async fn ws(
    State(state): State<AppState>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    // the token first: without one, the answer is the 401 of every route, whatever else is asked
    let token_hash = token::token_hash(presented(&headers).ok_or(ApiError::Unauthorized)?);
    let checked = match check(&state, &token_hash).await {
        Ok(Some(checked)) => checked,
        Ok(None) => return Err(ApiError::Unauthorized),
        Err(Unchecked) => return Err(ApiError::Internal),
    };
    let user_id = checked.member.user;
    // counted from here (the bridge's `Connections`): the place is held until the connection
    // ends, however it ends; an upgrade that never completes gives it back when it is dropped
    let open = state.data_connections.open(user_id).ok_or_else(|| {
        tracing::info!(user_id, "a data connection refused: too many are open");
        ApiError::TooManyConnections
    })?;
    let upgrade = upgrade.map_err(|_| {
        ApiError::Validation("GET /ws is a WebSocket: ask for it with an upgrade request".into())
    })?;
    let session = Session::new(state.clone(), token_hash, checked.expires);
    let served = state.config.data.served;
    Ok(upgrade
        .protocols([PROTOCOL])
        .max_message_size(2 * served.message_bytes)
        .on_upgrade(move |socket| async move {
            let _open = open;
            let guarded = Guarded { socket };
            let store = &*state.store;
            match serve_with(guarded, store, &Models, &*state.data, &session, served).await {
                Ok(()) => tracing::debug!(user_id, "a data connection ended"),
                // the reason is the protocol's (a limit, a handshake, a session ended), never a
                // row's value
                Err(error) => tracing::info!(user_id, %error, "a data connection ended"),
            }
        })
        .into_response())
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

/// The check of a session could not be made: the database could not be asked, or its answer
/// did not read. It carries no text on purpose: a database's error can quote the statement and
/// its values, so nothing of it goes into an answer or a log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unchecked;

/// What a connection learns each time it checks.
struct Checked {
    member: Member,
    expires: DateTime,
}

/// The session of the token whose SHA-256 is `token_hash`, as it is NOW, and the caller the
/// policy rules for: what [`auth::session`] checks (the token's row, its expiry, that the user
/// is active, that the token was issued under the user's current password; any refusal is
/// `Ok(None)`) and what the policy's [`Member`] is (the user's families, who is in them, their
/// lists, who joined one they organise by an invitation), in ONE statement, because a connection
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
                    'lists', (SELECT json_agg(l.id) FROM {lists} l \
                               WHERE l.family_id = m.family_id), \
                    'joined', (SELECT json_agg(i.accepted_by_id) FROM {invitations} i \
                                WHERE i.family_id = m.family_id AND i.accepted_by_id IS NOT NULL))) \
                  FROM {memberships} m WHERE m.user_id = u.id), '[]'::json) AS families \
           FROM {tokens} t JOIN {users} u ON u.id = t.user_id \
          WHERE t.token_hash = $1",
        tokens = auth_token::Model::META.table,
        users = user::Model::META.table,
        memberships = membership::Model::META.table,
        lists = todo_list::Model::META.table,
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
            lists: ids(&family["lists"]),
        });
    }
    Ok(Some(Checked { member, expires }))
}

/// axum's WebSocket as the bridge's `Transport`.
struct Guarded {
    socket: WebSocket,
}

impl Transport for Guarded {
    async fn send(&mut self, text: String) -> Result<(), TransportError> {
        let sent = self.socket.send(Message::Text(text.into())).await;
        sent.map_err(|e| TransportError::new(e.to_string()))
    }

    async fn recv(&mut self) -> Result<Option<String>, TransportError> {
        loop {
            return match self.socket.recv().await {
                None | Some(Ok(Message::Close(_))) => Ok(None),
                Some(Ok(Message::Text(text))) => Ok(Some(text.to_string())),
                Some(Ok(Message::Binary(_))) => {
                    self.close_with(UNSUPPORTED_DATA, "a binary message").await;
                    Err(TransportError::new("a binary message"))
                }
                Some(Ok(_)) => continue, // ping, pong
                Some(Err(e)) => {
                    // over the WebSocket's own limit (twice `serve`'s): the peer is told why
                    if e.to_string().contains("too long") {
                        self.close_with(MESSAGE_TOO_BIG, "message too large").await;
                    }
                    Err(TransportError::new(e.to_string()))
                }
            };
        }
    }

    async fn close(&mut self) {
        let _ = self.socket.send(Message::Close(None)).await;
    }

    /// A close frame with the code and the reason (what a client reads back with
    /// `RemoteStore::closed_with`), then the peer's own close, at most [`CLOSE_WAIT`], so that
    /// the connection ends by the closing handshake and not by a reset. `serve` calls it with
    /// its own ends (1000 `idle`, 1008, 1009, and 4401 when the session ended); this connection
    /// with 1003 and 1009.
    async fn close_with(&mut self, code: u16, reason: &str) {
        let reason: String = reason.chars().take(100).collect();
        let frame = CloseFrame {
            code,
            reason: reason.into(),
        };
        if self.socket.send(Message::Close(Some(frame))).await.is_ok() {
            let closed = async { while let Some(Ok(_)) = self.socket.recv().await {} };
            let _ = tokio::time::timeout(CLOSE_WAIT, closed).await;
        }
    }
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
