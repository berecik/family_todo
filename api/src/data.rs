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
//! ([`Guarded`]): the token as above (deleted by a logout, expired, its user deactivated, the
//! password changed: refused, and the connection is closed with the close code
//! [`SESSION_ENDED`]) and the caller's families (the policy's [`Caller`] is read again, so an
//! accepted invitation or a family left holds for that very request). A connection is also
//! closed when its token expires, whether it asks anything or not.

use axum::extract::State;
use axum::extract::ws::{
    CloseFrame, Message, WebSocket, WebSocketUpgrade, rejection::WebSocketUpgradeRejection,
};
use axum::http::HeaderMap;
use axum::http::header::{AUTHORIZATION, SEC_WEBSOCKET_PROTOCOL};
use axum::response::{IntoResponse, Response};
use django_orm_bridge::remote::transport::{Transport, TransportError};
use django_orm_bridge::remote::{Limits, serve};
use family_todo_models::remote::Models;

use crate::AppState;
use crate::auth::{self, token};
use crate::error::ApiError;
use crate::policy::{Caller, Session};

/// The WebSocket subprotocol of the data API.
pub const PROTOCOL: &str = "family-todo.data.v1";
/// Before the token, in the subprotocol a browser offers it as.
pub const TOKEN_PROTOCOL_PREFIX: &str = "family-todo.token.";
/// The close code of a connection whose session ended (4000 to 4999 are an application's).
pub const SESSION_ENDED: u16 = 4401;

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
    let upgrade = upgrade.map_err(|_| {
        ApiError::Validation("GET /ws is a WebSocket: ask for it with an upgrade request".into())
    })?;
    let caller = Session::new(Caller::load(&*state.store, session.user.id).await?);
    let expires = session.token.expires;
    let user_id = session.user.id;
    let limits = Limits::default();
    Ok(upgrade
        .protocols([PROTOCOL])
        .max_message_size(2 * limits.message_bytes)
        .on_upgrade(move |socket| async move {
            let guarded = Guarded {
                socket,
                state: state.clone(),
                token_hash,
                caller: caller.clone(),
                waiting: None,
            };
            let left = (expires - chrono::Utc::now().fixed_offset())
                .to_std()
                .unwrap_or_default();
            let served = serve(
                guarded,
                &*state.store,
                &Models,
                &*state.data,
                caller,
                limits,
            );
            // dropping `serve` drops the socket: the connection is closed, its requests still
            // running are rolled back
            tokio::select! {
                ended = served => match ended {
                    Ok(()) => tracing::debug!(user_id, "a data connection ended"),
                    // the reason is the protocol's (a limit, a handshake), never a row's value
                    Err(error) => tracing::info!(user_id, %error, "a data connection ended"),
                },
                () = tokio::time::sleep(left) => {
                    tracing::info!(user_id, "a data connection ended: its token expired");
                }
            }
        })
        .into_response())
}

/// axum's WebSocket as the bridge's `Transport`, which lets a request through only while the
/// connection's session stands.
struct Guarded {
    socket: WebSocket,
    state: AppState,
    token_hash: String,
    caller: Session,
    /// A message read from the socket whose session is being checked. Kept here, so that a
    /// `recv` dropped during the check loses nothing (`serve` drops a pending `recv` to send).
    waiting: Option<String>,
}

/// The session as it is now; the policy's caller follows it.
async fn check(state: &AppState, token_hash: &str, caller: &Session) -> Result<(), ApiError> {
    let session = auth::session(state, token_hash).await?;
    caller.set(Caller::load(&*state.store, session.user.id).await?);
    Ok(())
}

impl Transport for Guarded {
    async fn send(&mut self, text: String) -> Result<(), TransportError> {
        let sent = self.socket.send(Message::Text(text.into())).await;
        sent.map_err(|e| TransportError::new(e.to_string()))
    }

    async fn recv(&mut self) -> Result<Option<String>, TransportError> {
        if self.waiting.is_none() {
            // cancel-safe: one `recv` of the socket per step
            self.waiting = loop {
                match self.socket.recv().await {
                    None | Some(Ok(Message::Close(_))) => return Ok(None),
                    Some(Ok(Message::Text(text))) => break Some(text.to_string()),
                    Some(Ok(Message::Binary(_))) => {
                        return Err(TransportError::new("a binary message"));
                    }
                    Some(Ok(_)) => continue, // ping, pong
                    Some(Err(e)) => return Err(TransportError::new(e.to_string())),
                }
            };
        }
        match check(&self.state, &self.token_hash, &self.caller).await {
            Ok(()) => Ok(self.waiting.take()),
            Err(ApiError::Unauthorized) => {
                self.waiting = None;
                let frame = CloseFrame {
                    code: SESSION_ENDED,
                    reason: "the session has ended".into(),
                };
                let _ = self.socket.send(Message::Close(Some(frame))).await;
                Ok(None)
            }
            // the database did not answer: the request is not carried out unchecked
            Err(_) => Err(TransportError::new("the session could not be checked")),
        }
    }

    async fn close(&mut self) {
        let _ = self.socket.send(Message::Close(None)).await;
    }
}
