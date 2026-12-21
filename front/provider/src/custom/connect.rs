// Created once by django_orm_bridge. This file is yours; it is never overwritten.

//! How this front reaches its service's data API: a WebSocket, the session's token on the
//! upgrade request and never in the address.
//!
//! - **Everywhere but in a browser** (`remote::tokio`): the token is the `Authorization: Bearer`
//!   header, and the data API's subprotocol ([`DATA_SUBPROTOCOL`]) is offered alone.
//! - **In a browser** (`remote::web`), whose `WebSocket` sets no header: the token is offered as
//!   a second subprotocol beside the data API's, `TOKEN_SUBPROTOCOL_PREFIX` and the token in
//!   base64url without padding (`remote::protocol::token_subprotocol`), so a token of any
//!   characters is made of those a subprotocol allows. The service reads it with
//!   `remote::protocol::token_from_subprotocols` and selects the data API's, never the
//!   token's: a token is not sent back in a response header.
//!
//! Either way the connection is used only when the service selected the data API's subprotocol.
//! `SessionStore` passes on nothing of an error of [`AppConnect::connect`] but its HTTP status
//! and close code.
//!
//! **`verify`** asks the service whether it still takes a token the way every request of it is
//! answered: `GET /me` beside the data API (`wss://host/api/ws` → `https://host/api/me`), the
//! token in the `Authorization` header. 401 is `Refused` (the session ends here), a success
//! `Valid`, anything else `Unknown`. The store asks when a connection ended without a close
//! frame (the network, a timeout) or did not open with no status (always so in a browser).

use django_orm_bridge::front::{Connect, Verified};
use django_orm_bridge::remote::RemoteStore;
use django_orm_bridge::remote::protocol::DATA_SUBPROTOCOL;
#[cfg(target_arch = "wasm32")]
use django_orm_bridge::remote::protocol::token_subprotocol;
use django_orm_bridge::remote::transport::TransportError;

use crate::generated::error::{ErrorKind, ProviderError};

/// The data API of the service at one address.
pub struct AppConnect {
    url: String,
    /// The service's endpoints beside it, for `verify`.
    service: crate::http::Api<crate::http::ReqwestTransport>,
    /// In the provider's own tests: the stand-in service ([`AppConnect::stand_in`]).
    #[cfg(test)]
    fake: Option<crate::testing::FakeService>,
}

impl AppConnect {
    /// For the data API at `url` (`wss://host/path`; `ws://` for a service on this machine).
    /// The host application decides the address: nothing here reads an environment.
    ///
    /// Outside a browser, clear text (`ws://`) is taken only to this machine: the platforms'
    /// own rules (iOS ATS, Android's cleartext policy) do not see a Rust client, so a phone
    /// would send the session's token in clear text without any warning. (A browser has its own
    /// rule for a page served over https.)
    pub fn new(url: String) -> Result<AppConnect, ProviderError> {
        if !url.starts_with("wss://") && !url.starts_with("ws://") {
            return Err(ProviderError::new(
                ErrorKind::Internal,
                "the address of the data API must begin with wss:// or ws://",
            ));
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(rest) = url.strip_prefix("ws://")
            && !this_machine(rest)
        {
            return Err(ProviderError::new(
                ErrorKind::Internal,
                "the address of the data API must be wss:// (ws:// only to this machine): \
                 over ws:// the session's token would travel in clear text",
            ));
        }
        let transport = crate::http::ReqwestTransport::new()
            .map_err(|why| ProviderError::new(ErrorKind::Internal, why))?;
        Ok(AppConnect {
            service: crate::http::Api::new(&crate::account::http_url(&url), transport),
            #[cfg(test)]
            fake: None,
            url,
        })
    }

    /// In the provider's own tests: the data API of the stand-in service, for
    /// `Data::open_with`.
    #[cfg(test)]
    pub fn stand_in(service: crate::testing::FakeService) -> AppConnect {
        let mut connect = AppConnect::new("ws://127.0.0.1:9/stand-in/ws".to_owned())
            .expect("a ws:// address of this machine");
        connect.fake = Some(service);
        connect
    }

    /// `GET /me` with `token`: whether the service still takes it.
    async fn me(&self, token: &str) -> Verified {
        #[cfg(test)]
        if let Some(fake) = &self.fake {
            return fake.verify(token).await;
        }
        let asked = self
            .service
            .call_as(
                Some(token.to_owned()),
                crate::http::Method::Get,
                "/me",
                None,
            )
            .await;
        match asked {
            Ok(_) => Verified::Valid,
            Err(failure) if failure.kind == crate::http::FailureKind::Unauthorized => {
                Verified::Refused
            }
            Err(_) => Verified::Unknown,
        }
    }
}

/// Whether the host of an address (what follows `ws://`) is this machine: a loopback address,
/// `localhost`, or, on Android, `10.0.2.2` (an emulator's name for its host). An address with a
/// user part (`host@other`) is not.
#[cfg(not(target_arch = "wasm32"))]
fn this_machine(rest: &str) -> bool {
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return false;
    }
    let host = match authority.strip_prefix('[') {
        // an IPv6 address in brackets, then nothing or a port
        Some(bracketed) => match bracketed.split_once(']') {
            Some((host, after)) if after.is_empty() || after.starts_with(':') => host,
            _ => return false,
        },
        None => authority.split(':').next().unwrap_or(""),
    };
    match host.parse::<std::net::IpAddr>() {
        // (on Android only: anywhere else 10.0.2.2 is an ordinary private address)
        Ok(std::net::IpAddr::V4(ip)) => {
            ip.is_loopback() || cfg!(target_os = "android") && ip.octets() == [10, 0, 2, 2]
        }
        Ok(std::net::IpAddr::V6(ip)) => ip.is_loopback(),
        Err(_) => host.eq_ignore_ascii_case("localhost"),
    }
}

/// The service answered the upgrade and did not select the data API's subprotocol.
fn another_protocol() -> TransportError {
    TransportError::new("the service did not select the data API's subprotocol")
}

#[cfg(not(target_arch = "wasm32"))]
impl Connect for AppConnect {
    async fn connect(&self, token: &str) -> Result<RemoteStore, TransportError> {
        #[cfg(test)]
        if let Some(fake) = &self.fake {
            return fake.connect_data(token);
        }
        let bearer = format!("Bearer {token}");
        let headers = [("Authorization", bearer.as_str())];
        let transport = django_orm_bridge::remote::tokio::connect_with_protocols(
            &self.url,
            headers,
            [DATA_SUBPROTOCOL],
        )
        .await?;
        if transport.protocol() != Some(DATA_SUBPROTOCOL) {
            return Err(another_protocol());
        }
        // `new`, not `connect`: a handshake the service refuses (another schema) is then the
        // error of the call that asked, as it is
        let (store, driver) = RemoteStore::new(transport, family_todo_models::remote::SCHEMA);
        // on the runtime the call runs on (flutter_rust_bridge's, a test's)
        tokio::spawn(driver);
        Ok(store)
    }

    /// `GET /me`: a token refused on the upgrade is seen as its HTTP status (401), and a session
    /// the service ends as the close code 4401; this is asked when a connection ended with
    /// neither (the network failed just as the session ended).
    async fn verify(&self, token: &str) -> Verified {
        self.me(token).await
    }
}

#[cfg(target_arch = "wasm32")]
impl Connect for AppConnect {
    async fn connect(&self, token: &str) -> Result<RemoteStore, TransportError> {
        let offered = [DATA_SUBPROTOCOL.to_owned(), token_subprotocol(token)];
        // its errors quote no protocol (one is the token)
        let transport =
            django_orm_bridge::remote::web::connect_with_protocols(&self.url, &offered).await?;
        if transport.protocol().as_deref() != Some(DATA_SUBPROTOCOL) {
            return Err(another_protocol());
        }
        let (store, driver) = RemoteStore::new(transport, family_todo_models::remote::SCHEMA);
        wasm_bindgen_futures::spawn_local(async move {
            let _ = driver.await;
        });
        Ok(store)
    }

    /// `GET /me`: a page is never told why a WebSocket did not open, so a token refused on the
    /// upgrade would look like a service that is not reached. The service closes a refused
    /// page's connection with 4401, which ends the session without asking; this is asked when a
    /// connection did not open at all (a proxy, the network).
    async fn verify(&self, token: &str) -> Verified {
        self.me(token).await
    }
}
