//! `GET /ws`: the data API. The models generated from the Django models, served to the fronts by
//! the bridge's `serve_with` under the policy ([`crate::policy::data`]); a front holds a
//! `RemoteStore` on the other end (docs/design.md, "The data API").
//!
//! **The upgrade is the library's contract with the fronts** (django_orm_bridge's `new-layer
//! rust-api` scaffold implements the same, and the generated fronts are written against it). The
//! token travels on the upgrade request, never in the URL, in one of two places:
//!
//! - a native front (the Flutter app's provider) sends `Authorization: Bearer <token>`; a token
//!   the service refuses is answered 401, before any WebSocket exists;
//! - a browser's `WebSocket` sets no header, so a browser front offers the token as a second
//!   subprotocol (`TOKEN_SUBPROTOCOL_PREFIX` and the token in base64url, read with
//!   `token_from_subprotocols`). A page cannot read the status of a refused upgrade, so a token
//!   refused there is answered by accepting the upgrade and closing it with 4401
//!   (`close::SESSION_ENDED`), which a page does see. In the same way one connection too many of
//!   a user is 429 for a native front, and for a page an accepted upgrade closed with 4429
//!   (`close::TOO_MANY_CONNECTIONS`); a token that could not be checked (the database is away)
//!   is 503, and for a page 1013 (`close::TRY_AGAIN_LATER`): the fronts keep the session on both.
//!
//! **The header wins**: a request with an `Authorization` header is judged by it alone, whatever
//! it offers as subprotocols. The service selects the data API's subprotocol
//! (`DATA_SUBPROTOCOL`) and never the token's entry, which would send the token back in a
//! response header. A refused page is closed before anything of it is read (what still comes is
//! read only to end the closing handshake, in frames of at most [`REFUSAL_BYTES`], and thrown
//! away); at most [`REFUSALS_AT_ONCE`] such refusals are under way at once, and over that a page
//! gets the HTTP status as a native front does. An `Origin` is not checked: the caller is the
//! token a page must hold, not a cookie the browser attaches by itself. (A proxy in front of the
//! service sees a page's token in `Sec-WebSocket-Protocol`: use `wss://`, and do not let the
//! proxy log that header.)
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
use axum::http::header::{AUTHORIZATION, SEC_WEBSOCKET_PROTOCOL};
use axum::http::{HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use django_orm_bridge::remote::axum::{Axum, upgrade};
use django_orm_bridge::remote::close::{SESSION_ENDED, TOO_MANY_CONNECTIONS, TRY_AGAIN_LATER};
use django_orm_bridge::remote::protocol::{
    DATA_SUBPROTOCOL, TOKEN_SUBPROTOCOL_PREFIX, token_from_subprotocols,
};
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
use family_todo_models::todos::todo_list;
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};
use serde_json::Value;
use tokio::time::Instant;

use crate::AppState;
use crate::auth::{self, token};
use crate::error::{ApiError, store_error_kind};
use crate::policy::{Member, MemberFamily, Ruled};

/// How many refusals of a page may be under way at once: each is a WebSocket accepted only to
/// be closed, held for at most twice `remote::axum::CLOSE_WAIT`. Over it a page is answered
/// with the HTTP status, as a native front is (it then reads a connection that did not open).
pub const REFUSALS_AT_ONCE: usize = 64;

/// The largest frame and message a refused page's connection reads, to end the closing
/// handshake (what it reads is thrown away).
pub const REFUSAL_BYTES: usize = 1024;

/// What a request of an open connection is answered while its session cannot be checked.
pub const UNCHECKED: &str = "the session could not be checked: try again";

/// The token of an upgrade request, and where it was.
struct Presented {
    /// The token, when the request holds one that reads as one of the service's.
    token: Option<String>,
    /// It was offered as a subprotocol: a browser's request, whose refusal is a close code.
    by_subprotocol: bool,
}

/// What the request presents as its token. The header wins: with an `Authorization` header the
/// subprotocols are not looked at, whether the header reads as a bearer token or not.
fn presented(headers: &HeaderMap) -> Presented {
    let mut authorization = headers.get_all(AUTHORIZATION).iter();
    if let Some(first) = authorization.next() {
        // two headers: which one is meant is not ours to guess
        let token = match authorization.next() {
            None => bearer(first),
            Some(_) => None,
        };
        return Presented {
            token,
            by_subprotocol: false,
        };
    }
    let offered: Vec<&str> = headers
        .get_all(SEC_WEBSOCKET_PROTOCOL)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect();
    // an entry that is a token's, even one that does not read (two of them, bad base64url)
    let by_subprotocol = offered
        .iter()
        .flat_map(|text| text.split(','))
        .map(|entry| entry.trim_matches([' ', '\t']))
        .any(|entry| entry.starts_with(TOKEN_SUBPROTOCOL_PREFIX));
    Presented {
        token: token_from_subprotocols(&offered).filter(|t| token::looks_like_token(t)),
        by_subprotocol,
    }
}

/// The token of `Authorization: Bearer <token>`.
fn bearer(value: &HeaderValue) -> Option<String> {
    let (scheme, token) = value.to_str().ok()?.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && token::looks_like_token(token))
        .then(|| token.to_owned())
}

pub async fn ws(
    State(state): State<AppState>,
    headers: HeaderMap,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    let Presented {
        token,
        by_subprotocol,
    } = presented(&headers);
    // the token first: without one, the answer is the 401 of every route, whatever else is asked
    let Some(token) = token else {
        return refuse(&state, ws, by_subprotocol, Refusal::NotSignedIn);
    };
    let token_hash = token::token_hash(&token);
    let checked = match check(&state, &token_hash).await {
        Ok(Some(checked)) => checked,
        Ok(None) => return refuse(&state, ws, by_subprotocol, Refusal::NotSignedIn),
        Err(Unchecked) => {
            // the database's error is not logged: it can quote the statement and the token's hash
            tracing::warn!("a data connection refused: its session could not be checked");
            return refuse(&state, ws, by_subprotocol, Refusal::Unchecked);
        }
    };
    let user_id = checked.member.user;
    // the place is held until the connection ends, however it ends; an upgrade that never
    // completes gives it back when it is dropped
    let Some(slot) = state.data_connections.open(user_id) else {
        tracing::info!(user_id, "a data connection refused: too many are open");
        return refuse(&state, ws, by_subprotocol, Refusal::TooManyConnections);
    };
    let ws = match ws {
        Ok(ws) => ws,
        Err(_) => {
            return ApiError::Validation(
                "GET /ws is a WebSocket: ask for it with an upgrade request".into(),
            )
            .into_response();
        }
    };
    let limits = state.config.data.served;
    let session = Session::new(state.clone(), token_hash, checked.expires);
    // the data API's subprotocol when the front offered it; never the entry a token came in
    upgrade(ws.protocols([DATA_SUBPROTOCOL]), &limits).on_upgrade(move |socket| async move {
        let _slot = slot;
        let served = serve_connection(&state, Axum(socket), &session, limits);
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
    })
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

/// Why an upgrade is refused.
#[derive(Clone, Copy)]
enum Refusal {
    /// No token, or one the service does not take: the session is over.
    NotSignedIn,
    /// The user holds `DATA_CONNECTIONS_PER_USER` connections already.
    TooManyConnections,
    /// The token could not be checked (the database is away): not a refusal of the session.
    Unchecked,
}

impl Refusal {
    /// What a native front reads: the HTTP status (and the error body of every route).
    fn error(self) -> ApiError {
        match self {
            Refusal::NotSignedIn => ApiError::Unauthorized,
            Refusal::TooManyConnections => ApiError::TooManyConnections,
            Refusal::Unchecked => ApiError::SessionUnchecked,
        }
    }

    /// What a page reads: the close code and the reason.
    fn close(self) -> (u16, &'static str) {
        match self {
            Refusal::NotSignedIn => (SESSION_ENDED, "not signed in"),
            Refusal::TooManyConnections => (TOO_MANY_CONNECTIONS, "too many connections"),
            Refusal::Unchecked => (TRY_AGAIN_LATER, "the session could not be checked"),
        }
    }
}

/// An upgrade refused. A native front reads the HTTP status. A page reads none of a WebSocket
/// that did not open, so its upgrade (`by_subprotocol`) is accepted, the data API's subprotocol
/// selected as for any front, and closed at once with the refusal's code, before anything of it
/// is read: nothing of it is served. It holds no place of the user's connections, but one of
/// [`REFUSALS_AT_ONCE`]; with none left the page gets the status.
fn refuse(
    state: &AppState,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
    by_subprotocol: bool,
    refusal: Refusal,
) -> Response {
    let (Ok(ws), true) = (ws, by_subprotocol) else {
        return refusal.error().into_response();
    };
    let Some(place) = state.data_refusals.open(()) else {
        return refusal.error().into_response();
    };
    let (code, reason) = refusal.close();
    ws.protocols([DATA_SUBPROTOCOL])
        .max_message_size(REFUSAL_BYTES)
        .max_frame_size(REFUSAL_BYTES)
        .on_upgrade(move |socket| async move {
            let _place = place;
            Axum(socket).close_with(code, reason).await;
        })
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

#[cfg(test)]
mod tests {
    use django_orm_bridge::remote::protocol::token_subprotocol;

    use super::*;

    fn request(authorization: Option<&str>, protocols: Option<&str>) -> Presented {
        let mut headers = HeaderMap::new();
        if let Some(value) = authorization {
            headers.insert(AUTHORIZATION, value.parse().unwrap());
        }
        if let Some(value) = protocols {
            headers.insert(SEC_WEBSOCKET_PROTOCOL, value.parse().unwrap());
        }
        presented(&headers)
    }

    #[test]
    fn the_header_wins() {
        let (page, header) = (token::new_token(), token::new_token());
        let offered = format!("{DATA_SUBPROTOCOL}, {}", token_subprotocol(&page));
        let both = request(Some(&format!("Bearer {header}")), Some(&offered));
        assert_eq!(both.token, Some(header));
        assert!(!both.by_subprotocol);
        // a header that is no bearer token is still the header: the subprotocol is not read
        let both = request(Some("Basic dXNlcjpwYXNz"), Some(&offered));
        assert_eq!(both.token, None);
        assert!(!both.by_subprotocol);
    }

    #[test]
    fn a_browsers_token_is_read_from_the_subprotocols() {
        let token = token::new_token();
        let offered = format!("{DATA_SUBPROTOCOL}, {}", token_subprotocol(&token));
        let page = request(None, Some(&offered));
        assert_eq!(page.token, Some(token));
        assert!(page.by_subprotocol);
        // an entry that does not read as a token is a browser's all the same
        for offered in [
            "orm-bridge.token.!, orm-bridge.data.2".to_owned(),
            format!("{DATA_SUBPROTOCOL}, {}", token_subprotocol("short")),
        ] {
            let page = request(None, Some(&offered));
            assert_eq!(page.token, None, "{offered}");
            assert!(page.by_subprotocol, "{offered}");
        }
        let native = request(None, Some(DATA_SUBPROTOCOL));
        assert_eq!(native.token, None);
        assert!(!native.by_subprotocol);
    }
}
