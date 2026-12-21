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
//! **A session that ends, ends the connection.** The caller of `serve` is fixed for a
//! connection, so the connection checks again itself, before every request it hands to `serve`
//! ([`Guarded`], [`check`]): the token (deleted by a logout, expired, its user deactivated, the
//! password changed: refused) and the caller's families (the policy's [`Caller`] is read again,
//! so an accepted invitation or a family left holds for that very request). One statement, and
//! never kept from one request to the next. A connection is also closed when its token expires,
//! whether it asks anything or not. Each of these closes with the close code [`SESSION_ENDED`].
//!
//! **What one user and one connection may take** ([`crate::config::DataLimits`]): a user has at
//! most so many connections open (the next upgrade is refused, 429); a connection that asks
//! nothing for a while is closed (a front opens another at its next call); a connection that
//! asks faster than a person does has its requests refused, to retry, and stays. Every frame
//! counts; one over the rate is never handed to `serve`, and when it has no id to be answered
//! under, the connection is closed (1008).

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::extract::ws::{
    CloseFrame, Message, WebSocket, WebSocketUpgrade, rejection::WebSocketUpgradeRejection,
};
use axum::http::HeaderMap;
use axum::http::header::{AUTHORIZATION, SEC_WEBSOCKET_PROTOCOL};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use django_orm_bridge::BridgeModel;
use django_orm_bridge::remote::protocol::{self, WireError};
use django_orm_bridge::remote::transport::{Transport, TransportError};
use django_orm_bridge::remote::{Limits, serve};
use django_orm_bridge::types::DateTime;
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
use crate::config::DataLimits;
use crate::error::ApiError;
use crate::policy::{Caller, CallerFamily, Session};

/// The WebSocket subprotocol of the data API.
pub const PROTOCOL: &str = "family-todo.data.v1";
/// Before the token, in the subprotocol a browser offers it as.
pub const TOKEN_PROTOCOL_PREFIX: &str = "family-todo.token.";
/// The close code of a connection whose session ended (4000 to 4999 are an application's).
pub const SESSION_ENDED: u16 = 4401;
/// The close code of a connection that sent, over its rate, a frame that cannot be answered
/// (RFC 6455: policy violation).
pub const POLICY_VIOLATION: u16 = 1008;
/// The close code of a connection that sent a binary frame (RFC 6455: unsupported data).
const UNSUPPORTED_DATA: u16 = 1003;
/// The close code of a connection that sent a message over the WebSocket's limit (RFC 6455).
const MESSAGE_TOO_BIG: u16 = 1009;
/// How long a close waits for the peer's own close frame.
const CLOSE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
/// What a request over the connection's rate is answered: `unavailable`, the kind a front
/// retries, with these words (the fronts' provider knows them: `front/provider/src/remote.rs`).
pub const TOO_MANY_REQUESTS: &str = "too many requests on this connection: try again in a moment";

/// How many data connections each user has open now.
#[derive(Default)]
pub struct Connections(Mutex<HashMap<i32, usize>>);

impl Connections {
    /// A place for one more connection of `user`, unless they have `most` open.
    fn open(self: &Arc<Self>, user: i32, most: usize) -> Option<Open> {
        let mut open = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let count = open.entry(user).or_insert(0);
        if *count >= most {
            return None;
        }
        *count += 1;
        Some(Open {
            connections: self.clone(),
            user,
        })
    }

    /// How many connections `user` has open.
    pub fn of(&self, user: i32) -> usize {
        let open = self.0.lock().unwrap_or_else(|e| e.into_inner());
        open.get(&user).copied().unwrap_or(0)
    }
}

/// One open connection of a user: counted until it is dropped, however the connection ends.
struct Open {
    connections: Arc<Connections>,
    user: i32,
}

impl Drop for Open {
    fn drop(&mut self) {
        let mut open = self.connections.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = open.get_mut(&self.user) {
            *count -= 1;
            if *count == 0 {
                open.remove(&self.user);
            }
        }
    }
}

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
    let session = auth::session(&state, &token_hash).await?;
    let user_id = session.user.id;
    let limits = state.config.data;
    // counted from here: an upgrade that never completes gives its place back when it is dropped
    let open = state
        .data_connections
        .open(user_id, limits.connections_per_user)
        .ok_or_else(|| {
            tracing::info!(user_id, "a data connection refused: too many are open");
            ApiError::TooManyConnections
        })?;
    let upgrade = upgrade.map_err(|_| {
        ApiError::Validation("GET /ws is a WebSocket: ask for it with an upgrade request".into())
    })?;
    let checked = check(&state, &token_hash).await?;
    let caller = Session::new(checked.caller);
    // 0.6's `Limits::default()` has a rate of its own: the configured one, as the connection's
    let served = Limits::default()
        .idle_timeout(limits.idle_timeout)
        .requests(limits.requests_burst, limits.requests_per_second);
    Ok(upgrade
        .protocols([PROTOCOL])
        .max_message_size(2 * served.message_bytes)
        .on_upgrade(move |socket| async move {
            let _open = open;
            let guarded = Guarded {
                socket,
                state: state.clone(),
                token_hash,
                caller: caller.clone(),
                expires: deadline(checked.expires),
                waiting: None,
                refusals: VecDeque::new(),
                allowance: Allowance::new(limits),
            };
            match serve(
                guarded,
                &*state.store,
                &Models,
                &*state.data,
                caller,
                served,
            )
            .await
            {
                Ok(()) => tracing::debug!(user_id, "a data connection ended"),
                // the reason is the protocol's (a limit, a handshake), never a row's value
                Err(error) => tracing::info!(user_id, %error, "a data connection ended"),
            }
        })
        .into_response())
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
    caller: Caller,
    expires: DateTime,
}

/// The session of the token whose SHA-256 is `token_hash`, as it is NOW, and the caller the
/// policy rules for: what [`auth::session`] checks (the token's row, its expiry, that the user
/// is active, that the token was issued under the user's current password; any refusal is
/// [`ApiError::Unauthorized`]) and what the policy's [`Caller`] is (the user's families, who is
/// in them, who joined one they organise by an invitation), in ONE statement, because a connection
/// asks before every request it carries out. Nothing of the answer is kept for the next request.
///
/// The tables are named by the generated models' metadata; the conditions are the same code as
/// the extractor's ([`auth::valid`]), on the same columns. `last_used` is written as there, at
/// most once a minute.
async fn check(state: &AppState, token_hash: &str) -> Result<Checked, ApiError> {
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
    let unread = || {
        tracing::error!("the session's row does not read");
        ApiError::Internal
    };
    let row = state
        .store
        .connection()
        .query_one(statement)
        .await
        .map_err(|_| {
            tracing::error!("the session could not be read");
            ApiError::Internal
        })?
        .ok_or(ApiError::Unauthorized)?;
    let token_id: i64 = row.try_get("", "token_id").map_err(|_| unread())?;
    let user_id: i32 = row.try_get("", "user_id").map_err(|_| unread())?;
    let expires: DateTime = row.try_get("", "expires").map_err(|_| unread())?;
    let last_used: Option<DateTime> = row.try_get("", "last_used").map_err(|_| unread())?;
    let fingerprint: String = row
        .try_get("", "password_fingerprint")
        .map_err(|_| unread())?;
    let active: bool = row.try_get("", "is_active").map_err(|_| unread())?;
    let password: String = row.try_get("", "password").map_err(|_| unread())?;
    let families: Value = row.try_get("", "families").map_err(|_| unread())?;

    let now = Utc::now().fixed_offset();
    let held = auth::Held {
        token_id,
        user_id,
        expires,
        active,
        password_fingerprint: &fingerprint,
        stored_password: &password,
    };
    auth::valid(&held, now)?;
    if last_used.is_none_or(|used| now - used >= auth::LAST_USED_RESOLUTION) {
        auth_token::Model::objects(&*state.store)
            .filter(auth_token::fields::ID.exact(token_id))
            .update(auth_token::Changes {
                last_used: Some(Some(now)),
                ..Default::default()
            })
            .await?;
    }

    let ids = |value: &Value| -> Vec<i32> {
        let ids = value.as_array().into_iter().flatten();
        ids.filter_map(|id| id.as_i64().and_then(|id| i32::try_from(id).ok()))
            .collect()
    };
    let mut caller = Caller {
        user: user_id,
        ..Caller::default()
    };
    for family in families.as_array().into_iter().flatten() {
        let (Some(id), Some(role)) = (family["id"].as_i64(), family["role"].as_str()) else {
            return Err(unread());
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
            caller.joined_by_invitation.extend(ids(&family["joined"]));
        }
        let lists = family["lists"].as_array().into_iter().flatten();
        caller.families.push(CallerFamily {
            id,
            organiser,
            members: ids(&family["members"]),
            lists: lists.filter_map(Value::as_i64).collect(),
        });
    }
    Ok(Checked { caller, expires })
}

/// The requests a connection may still send: [`DataLimits::requests_burst`] at once, coming
/// back at [`DataLimits::requests_per_second`].
struct Allowance {
    left: f64,
    most: f64,
    per_second: f64,
    at: Instant,
}

impl Allowance {
    fn new(limits: DataLimits) -> Allowance {
        Allowance {
            left: f64::from(limits.requests_burst),
            most: f64::from(limits.requests_burst),
            per_second: f64::from(limits.requests_per_second),
            at: Instant::now(),
        }
    }

    /// Takes one frame of the allowance, if one is left.
    fn take(&mut self) -> bool {
        self.take_at(Instant::now())
    }

    /// [`Allowance::take`] at the moment `now` (the tests give their own moments).
    fn take_at(&mut self, now: Instant) -> bool {
        let back = now.duration_since(self.at).as_secs_f64() * self.per_second;
        self.left = (self.left + back).min(self.most);
        self.at = now;
        if self.left < 1.0 {
            return false;
        }
        self.left -= 1.0;
        true
    }
}

/// axum's WebSocket as the bridge's `Transport`, which lets a request through only while the
/// connection's session stands and its allowance lasts.
struct Guarded {
    socket: WebSocket,
    state: AppState,
    token_hash: String,
    caller: Session,
    /// When the token expires, as the last check read it.
    expires: Instant,
    /// A message read from the socket whose session is being checked. Kept here, so that a
    /// `recv` dropped during the check loses nothing (`serve` drops a pending `recv` to send).
    waiting: Option<String>,
    /// The answers to requests over the allowance, not yet sent. Kept here for the same reason.
    refusals: VecDeque<String>,
    allowance: Allowance,
}

impl Guarded {
    /// Closes as a session that ended is closed, and reads as a connection the peer closed.
    async fn ended(&mut self) -> Result<Option<String>, TransportError> {
        self.waiting = None;
        self.close_with(SESSION_ENDED, "the session has ended")
            .await;
        Ok(None)
    }
}

/// The answer to the request `id` that came over the connection's rate: `unavailable`, in the
/// bridge's own form of a response.
fn refusal(id: u64) -> Option<String> {
    let error = WireError::Unavailable {
        message: TOO_MANY_REQUESTS.to_owned(),
    };
    serde_json::to_string(&protocol::Response {
        id,
        result: Err(error),
    })
    .ok()
}

impl Transport for Guarded {
    async fn send(&mut self, text: String) -> Result<(), TransportError> {
        let sent = self.socket.send(Message::Text(text.into())).await;
        sent.map_err(|e| TransportError::new(e.to_string()))
    }

    async fn recv(&mut self) -> Result<Option<String>, TransportError> {
        while self.waiting.is_none() {
            // an answer of this connection's own first: it stays in the queue until it is sent
            while let Some(answer) = self.refusals.front() {
                let sent = self.socket.send(Message::Text(answer.clone().into())).await;
                sent.map_err(|e| TransportError::new(e.to_string()))?;
                self.refusals.pop_front();
            }
            // cancel-safe: one `recv` of the socket per step, or the token's last moment
            let text = tokio::select! {
                message = self.socket.recv() => match message {
                    None | Some(Ok(Message::Close(_))) => return Ok(None),
                    Some(Ok(Message::Text(text))) => text.to_string(),
                    Some(Ok(Message::Binary(_))) => {
                        self.close_with(UNSUPPORTED_DATA, "a binary message").await;
                        return Err(TransportError::new("a binary message"));
                    }
                    Some(Ok(_)) => continue, // ping, pong
                    Some(Err(e)) => {
                        // over the WebSocket's own limit (twice `serve`'s): the peer is told why
                        if e.to_string().contains("too long") {
                            self.close_with(MESSAGE_TOO_BIG, "message too large").await;
                        }
                        return Err(TransportError::new(e.to_string()));
                    }
                },
                () = tokio::time::sleep_until(self.expires) => {
                    tracing::info!("a data connection ended: its token expired");
                    return self.ended().await;
                }
            };
            // The allowance is taken for EVERY frame, whatever it holds. A frame over it is
            // never handed to `serve`: not checked, not carried out.
            if self.allowance.take() {
                self.waiting = Some(text);
            } else if let Some(answer) = protocol::request_id(&text).and_then(refusal) {
                // the id exactly as `serve` reads it
                // it has an id: answered "try again", and the connection stays
                self.refusals.push_back(answer);
            } else {
                // No id to answer under, so nothing can be said about it on this connection;
                // dropping it silently would leave an honest client waiting for its timeout.
                tracing::info!(
                    "a data connection closed: over its rate with a frame without an id"
                );
                self.close_with(
                    POLICY_VIOLATION,
                    "too many frames, and one without a request id",
                )
                .await;
                return Ok(None);
            }
        }
        match check(&self.state, &self.token_hash).await {
            Ok(checked) => {
                self.caller.set(checked.caller);
                self.expires = deadline(checked.expires);
                Ok(self.waiting.take())
            }
            Err(ApiError::Unauthorized) => self.ended().await,
            // the database did not answer: the request is not carried out unchecked
            Err(_) => Err(TransportError::new("the session could not be checked")),
        }
    }

    async fn close(&mut self) {
        let _ = self.socket.send(Message::Close(None)).await;
    }

    /// A close frame with the code and the reason (what a client reads back with
    /// `RemoteStore::closed_with`), then the peer's own close, at most [`CLOSE_WAIT`], so that
    /// the connection ends by the closing handshake and not by a reset. `serve` calls it with
    /// 1009 after a message over its limit; this connection with [`SESSION_ENDED`],
    /// [`POLICY_VIOLATION`], 1003 and 1009.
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn allowance(burst: u32, per_second: u32) -> (Allowance, Instant) {
        let limits = DataLimits {
            requests_burst: burst,
            requests_per_second: per_second,
            ..DataLimits::default()
        };
        let allowance = Allowance::new(limits);
        let start = allowance.at;
        (allowance, start)
    }

    /// The arithmetic of the rate, at moments the test names: no clock of the machine is read.
    #[test]
    fn the_allowance_is_the_burst_at_once_and_comes_back_at_the_rate_up_to_the_burst() {
        let (mut allowance, start) = allowance(5, 10);
        let at = |millis: u64| start + Duration::from_millis(millis);
        // the burst, at one moment, and not one more
        assert_eq!((0..8).filter(|_| allowance.take_at(at(0))).count(), 5);
        // 10 a second: nothing after 99 ms, one after 100 ms, and only that one
        assert!(!allowance.take_at(at(99)));
        assert!(allowance.take_at(at(100)));
        assert!(!allowance.take_at(at(100)));
        // 250 ms later two and a half came back: two are taken, the half stays for later
        assert_eq!((0..5).filter(|_| allowance.take_at(at(350))).count(), 2);
        assert!(allowance.take_at(at(400)));
        // a long pause gives the burst back, never more
        assert_eq!((0..50).filter(|_| allowance.take_at(at(60_000))).count(), 5);
    }

    /// A rate of nothing (the tests' way to count frames exactly): what is used never comes back.
    #[test]
    fn an_allowance_that_does_not_come_back() {
        let (mut allowance, start) = allowance(3, 0);
        let later = start + Duration::from_secs(86_400);
        assert_eq!((0..10).filter(|_| allowance.take_at(later)).count(), 3);
        assert!(!allowance.take_at(later + Duration::from_secs(86_400)));
    }
}
