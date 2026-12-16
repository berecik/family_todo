//! The fronts' connection of the data API: a WebSocket to `GET /ws` of the service, the token
//! on the upgrade request and never in the address. Both are the bridge's transports
//! (`remote::tokio`, `remote::web`), opened offering the data API's subprotocol ([`PROTOCOL`]),
//! which the service selects:
//!
//! - Everywhere but in a browser: `remote::tokio::connect_with_protocols`, the token in the
//!   `Authorization` header, as on every request.
//! - In a browser, whose `WebSocket` sets no header: `remote::web::connect_with_protocols`, the
//!   token offered as a second subprotocol (`family-todo.token.<token>`), which the service reads
//!   and never selects.

use django_orm_bridge::StoreError;
use django_orm_bridge::remote::RemoteStore;

use crate::remote::{Connect, Connection};

/// The WebSocket subprotocol of the service's data API (`api/src/data.rs`).
pub const PROTOCOL: &str = "family-todo.data.v1";
/// Before the token, in the subprotocol a browser offers it as.
pub const TOKEN_PROTOCOL_PREFIX: &str = "family-todo.token.";

/// The data API of the service at a base URL.
pub struct WebSocketConnect {
    url: String,
}

impl WebSocketConnect {
    /// For the service at `base_url` (`https://host/api`): its `wss://host/api/ws`.
    pub fn new(base_url: &str) -> WebSocketConnect {
        WebSocketConnect {
            url: ws_url(base_url),
        }
    }
}

/// `http://host/path` → `ws://host/path/ws`, `https` → `wss`.
pub fn ws_url(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    let address = match base.split_once("://") {
        Some(("https", rest)) => format!("wss://{rest}"),
        Some(("http", rest)) => format!("ws://{rest}"),
        _ => base.to_owned(),
    };
    format!("{address}/ws")
}

/// Never the transport's own text: it may quote the request, and the request carries the token.
fn unreachable() -> StoreError {
    StoreError::Unavailable("the service's data connection could not be opened".to_owned())
}

#[cfg(not(target_arch = "wasm32"))]
impl Connect for WebSocketConnect {
    async fn connect(&self, token: &str) -> Result<Connection, StoreError> {
        let bearer = format!("Bearer {token}");
        let headers = [("Authorization", bearer.as_str())];
        let transport = django_orm_bridge::remote::tokio::connect_with_protocols(
            &self.url,
            headers,
            [PROTOCOL],
        )
        .await
        .map_err(|_| unreachable())?;
        // the transport fails a handshake that selects none of the offered protocols
        if transport.protocol() != Some(PROTOCOL) {
            return Err(unreachable());
        }
        let (store, driver) =
            RemoteStore::connect(transport, family_todo_models::remote::SCHEMA).await?;
        let (connection, driven) = Connection::new(store, driver);
        // on the runtime the call runs on (flutter_rust_bridge's, the tests')
        tokio::spawn(driven);
        Ok(connection)
    }
}

#[cfg(target_arch = "wasm32")]
impl Connect for WebSocketConnect {
    async fn connect(&self, token: &str) -> Result<Connection, StoreError> {
        let offered = [
            PROTOCOL.to_owned(),
            format!("{TOKEN_PROTOCOL_PREFIX}{token}"),
        ];
        // its errors quote no protocol (one is the token); none of its text is passed on anyway
        let transport = django_orm_bridge::remote::web::connect_with_protocols(&self.url, &offered)
            .await
            .map_err(|_| unreachable())?;
        // a browser fails a handshake that selects none of the offered protocols; the service
        // selects the data API's, never the token
        if transport.protocol().as_deref() != Some(PROTOCOL) {
            return Err(unreachable());
        }
        let (store, driver) =
            RemoteStore::connect(transport, family_todo_models::remote::SCHEMA).await?;
        let (connection, driven) = Connection::new(store, driver);
        wasm_bindgen_futures::spawn_local(driven);
        Ok(connection)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_data_api_is_ws_beside_the_services_address() {
        assert_eq!(
            ws_url("https://example.org/api"),
            "wss://example.org/api/ws"
        );
        assert_eq!(ws_url("http://127.0.0.1:8088/"), "ws://127.0.0.1:8088/ws");
    }
}
