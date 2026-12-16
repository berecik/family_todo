//! The fronts' connection of the data API: a WebSocket to `GET /ws` of the service, the token
//! on the upgrade request and never in the address.
//!
//! - Everywhere but in a browser: the bridge's Tokio transport, the token in the
//!   `Authorization` header, as on every request.
//! - In a browser, whose `WebSocket` sets no header: the token is offered as a subprotocol
//!   (`family-todo.token.<token>`, beside the data API's own, which the service takes). The
//!   bridge's browser transport (`remote::web::connect(url)`, 0.5.0) takes an address only, so
//!   the transport here is the browser's `WebSocket` opened with the two subprotocols
//!   ([`web`]): the same few lines, and the one difference is that call.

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
        let headers = [
            ("Authorization", bearer.as_str()),
            ("Sec-WebSocket-Protocol", PROTOCOL),
        ];
        let transport = django_orm_bridge::remote::tokio::connect(&self.url, headers)
            .await
            .map_err(|_| unreachable())?;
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
        let transport = web::connect(&self.url, &offered)
            .await
            .map_err(|_| unreachable())?;
        let (store, driver) =
            RemoteStore::connect(transport, family_todo_models::remote::SCHEMA).await?;
        let (connection, driven) = Connection::new(store, driver);
        wasm_bindgen_futures::spawn_local(driven);
        Ok(connection)
    }
}

/// The browser's WebSocket as the bridge's `Transport`, opened with subprotocols.
///
/// A COPY of django_orm_bridge 0.5.0's `remote/web.rs`, but for the constructor call (the
/// subprotocols) and the errors' texts (none of the browser's: one may name the protocols, and
/// one of those is the token). Delete it, and use `remote::web`, as soon as the library's
/// `connect` takes subprotocols (reported to the library); until then a change of the library's
/// transport is not followed here. No Rust test runs it: the Playwright run does.
#[cfg(target_arch = "wasm32")]
pub mod web {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::future::poll_fn;
    use std::rc::Rc;
    use std::task::{Poll, Waker};

    use django_orm_bridge::remote::transport::{Transport, TransportError};
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::{JsCast, JsValue};
    use web_sys::MessageEvent;

    #[derive(Default)]
    struct Shared {
        messages: VecDeque<String>,
        opened: bool,
        error: Option<&'static str>,
        closed: bool,
        waker: Option<Waker>,
    }

    /// The browser's WebSocket. Dropping it closes the connection.
    pub struct WebSocket {
        socket: web_sys::WebSocket,
        shared: Rc<RefCell<Shared>>,
        _handlers: [Closure<dyn FnMut(JsValue)>; 4],
    }

    /// A WebSocket to `url` offering `protocols`, once open.
    pub async fn connect(url: &str, protocols: &[String]) -> Result<WebSocket, TransportError> {
        let offered = js_sys::Array::new();
        for protocol in protocols {
            offered.push(&JsValue::from_str(protocol));
        }
        // no text of the browser's error: it may name the protocols, and one is the token
        let socket = web_sys::WebSocket::new_with_str_sequence(url, &offered)
            .map_err(|_| TransportError::new("the WebSocket could not be made"))?;
        let shared = Rc::new(RefCell::new(Shared::default()));
        let on = |f: fn(&mut Shared, JsValue)| {
            let shared = shared.clone();
            Closure::<dyn FnMut(JsValue)>::new(move |event: JsValue| {
                let mut shared = shared.borrow_mut();
                f(&mut shared, event);
                if let Some(waker) = shared.waker.take() {
                    waker.wake();
                }
            })
        };
        let open = on(|s, _| s.opened = true);
        let message = on(|s, event| {
            let text = event
                .dyn_ref::<MessageEvent>()
                .and_then(|m| m.data().as_string());
            match text {
                Some(text) => s.messages.push_back(text),
                None => s.error = Some("a binary message: the protocol is text"),
            }
        });
        let error = on(|s, _| {
            if s.error.is_none() {
                s.error = Some("the WebSocket failed");
            }
        });
        let close = on(|s, _| s.closed = true);
        socket.set_onopen(Some(open.as_ref().unchecked_ref()));
        socket.set_onmessage(Some(message.as_ref().unchecked_ref()));
        socket.set_onerror(Some(error.as_ref().unchecked_ref()));
        socket.set_onclose(Some(close.as_ref().unchecked_ref()));
        let websocket = WebSocket {
            socket,
            shared,
            _handlers: [open, message, error, close],
        };
        poll_fn(|cx| {
            let mut shared = websocket.shared.borrow_mut();
            if shared.opened {
                Poll::Ready(Ok(()))
            } else if let Some(error) = shared.error {
                Poll::Ready(Err(TransportError::new(error)))
            } else if shared.closed {
                Poll::Ready(Err(TransportError::new(
                    "the WebSocket closed before it opened",
                )))
            } else {
                shared.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await?;
        Ok(websocket)
    }

    impl Transport for WebSocket {
        async fn send(&mut self, text: String) -> Result<(), TransportError> {
            self.socket
                .send_with_str(&text)
                .map_err(|_| TransportError::new("the WebSocket did not take the message"))
        }

        // cancel-safe: a message stays in the queue until a `recv` takes it
        async fn recv(&mut self) -> Result<Option<String>, TransportError> {
            poll_fn(|cx| {
                let mut shared = self.shared.borrow_mut();
                if let Some(text) = shared.messages.pop_front() {
                    Poll::Ready(Ok(Some(text)))
                } else if let Some(error) = shared.error.take() {
                    Poll::Ready(Err(TransportError::new(error)))
                } else if shared.closed {
                    Poll::Ready(Ok(None))
                } else {
                    shared.waker = Some(cx.waker().clone());
                    Poll::Pending
                }
            })
            .await
        }
    }

    impl Drop for WebSocket {
        fn drop(&mut self) {
            let _ = self.socket.close();
            self.socket.set_onopen(None);
            self.socket.set_onmessage(None);
            self.socket.set_onerror(None);
            self.socket.set_onclose(None);
        }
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
