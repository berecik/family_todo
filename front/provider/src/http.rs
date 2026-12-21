//! Requests to the Rust service (`api/`): JSON over HTTP with the session's token, and the
//! service's error codes read into [`Failure`]. The transport is a trait, so the tests answer
//! the requests themselves; the fronts use [`ReqwestTransport`] (the browser's `fetch` in
//! WebAssembly, Tokio and rustls elsewhere).

use django_orm_bridge::{MaybeSend, MaybeSync};
use serde_json::Value;
use std::future::Future;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Patch,
    Delete,
}

/// A request. No `Debug`: the body of a login holds a password, and the token is a secret.
pub struct Request {
    pub method: Method,
    pub url: String,
    pub token: Option<String>,
    pub body: Option<Value>,
}

/// An answer: its status, `Retry-After` in seconds when given, and its body when it is JSON.
pub struct Response {
    pub status: u16,
    pub retry_after_secs: Option<u32>,
    pub body: Option<Value>,
}

/// The service was not reached; why, for a log.
#[derive(Debug)]
pub struct Unreachable(pub String);

/// Carries one request. Its future is `Send` wherever there are threads, as a store's.
pub trait Transport: MaybeSend + MaybeSync + 'static {
    fn send(
        &self,
        request: Request,
    ) -> impl Future<Output = Result<Response, Unreachable>> + MaybeSend;
}

/// Why a request did not do what was asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    /// Not reached, or a gateway in between could not reach it.
    Unreachable,
    /// 503 `busy` / `timeout`: reached, and nothing was done.
    Busy,
    /// 401 `unauthorized`: the token is not (or no longer) valid.
    Unauthorized,
    /// 401 `invalid_credentials`.
    InvalidCredentials,
    /// 401 `provider_refused`: a sign-in with a provider's token that the service refused.
    SignInRefused,
    /// 403: a member, but not one who may do this (only an organiser invites).
    Forbidden,
    /// 429.
    RateLimited,
    /// 404.
    NotFound,
    /// 422: the service's message says what it refused.
    Refused,
    /// Anything else: a fault of the service or of this client.
    Unexpected,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub kind: FailureKind,
    /// The service's message (written for people) or the transport's reason.
    pub message: String,
    pub retry_after_secs: Option<u32>,
}

/// The service at a base URL. It holds no token: every request is given the token of the
/// session it is made for (`crate::account`), so no request is ever sent with a token of
/// another session.
pub struct Api<T> {
    base_url: String,
    transport: T,
}

impl<T: Transport> Api<T> {
    pub fn new(base_url: &str, transport: T) -> Api<T> {
        Api {
            base_url: base_url.trim_end_matches('/').to_owned(),
            transport,
        }
    }

    /// The base URL, without a `/` at its end.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Sends the request with `token`; the JSON of a 2xx answer (none for 204).
    pub async fn call_as(
        &self,
        token: Option<String>,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Option<Value>, Failure> {
        let request = Request {
            method,
            url: format!("{}{path}", self.base_url),
            token,
            body,
        };
        let response = self
            .transport
            .send(request)
            .await
            .map_err(|Unreachable(why)| Failure {
                kind: FailureKind::Unreachable,
                message: why,
                retry_after_secs: None,
            })?;
        if (200..300).contains(&response.status) {
            return Ok(response.body);
        }
        Err(failure(response))
    }
}

/// The service answers errors as `{"error": {"code", "message", "request_id"}}` (api/README.md).
fn failure(response: Response) -> Failure {
    let error = response.body.as_ref().and_then(|b| b.get("error"));
    let text = |key| error.and_then(|e| e.get(key)).and_then(Value::as_str);
    let code = text("code").unwrap_or("");
    let kind = match (response.status, code) {
        (401, "invalid_credentials") => FailureKind::InvalidCredentials,
        (401, "provider_refused") => FailureKind::SignInRefused,
        (403, _) => FailureKind::Forbidden,
        (401, _) => FailureKind::Unauthorized,
        (404, _) => FailureKind::NotFound,
        (422, _) => FailureKind::Refused,
        (429, _) => FailureKind::RateLimited,
        (503, "busy" | "timeout") => FailureKind::Busy,
        // a proxy in front that could not reach the service
        (502..=504, _) => FailureKind::Unreachable,
        _ => FailureKind::Unexpected,
    };
    let mut message =
        text("message").map_or_else(|| format!("HTTP {}", response.status), str::to_owned);
    if let Some(id) = text("request_id")
        && kind == FailureKind::Unexpected
    {
        message = format!("{message} (request {id})");
    }
    Failure {
        kind,
        message,
        retry_after_secs: response.retry_after_secs,
    }
}

/// Refuses a base URL over which a password would travel in clear text: https, or http to
/// this machine only (loopback; on Android also `10.0.2.2`, an emulator's name for its host,
/// which anywhere else is an ordinary private address). The platforms' own rules (iOS ATS,
/// Android's cleartext policy) do not see a Rust client, so a phone would otherwise send it
/// without any warning.
#[cfg(not(target_arch = "wasm32"))]
pub fn no_clear_text(base_url: &str) -> Result<(), String> {
    let refused =
        || format!("the service's address must be https (or http to this machine): {base_url}");
    let url = reqwest::Url::parse(base_url).map_err(|_| refused())?;
    let host = url.host_str().unwrap_or("").trim_matches(['[', ']']);
    let local = match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => {
            ip.is_loopback() || cfg!(target_os = "android") && ip.octets() == [10, 0, 2, 2]
        }
        Ok(std::net::IpAddr::V6(ip)) => ip.is_loopback(),
        Err(_) => host == "localhost",
    };
    match url.scheme() {
        "https" => Ok(()),
        "http" if local => Ok(()),
        _ => Err(refused()),
    }
}

/// The real transport: reqwest, which is the browser's `fetch` in WebAssembly.
pub struct ReqwestTransport {
    client: reqwest::Client,
}

impl ReqwestTransport {
    pub fn new() -> Result<ReqwestTransport, String> {
        let builder = reqwest::Client::builder();
        // The browser has its own limits; elsewhere a request must not hang for ever (the
        // service answers every request within 30 s).
        #[cfg(not(target_arch = "wasm32"))]
        let builder = builder
            .connect_timeout(std::time::Duration::from_secs(10))
            .timeout(std::time::Duration::from_secs(40));
        let client = builder.build().map_err(|e| e.to_string())?;
        Ok(ReqwestTransport { client })
    }
}

/// The transport of the account side ([`crate::account::Accounts`]): reqwest, or in the
/// provider's own tests the stand-in service.
pub enum AppHttp {
    Real(ReqwestTransport),
    #[cfg(test)]
    StandIn(crate::testing::FakeService),
}

impl Transport for AppHttp {
    async fn send(&self, request: Request) -> Result<Response, Unreachable> {
        match self {
            AppHttp::Real(transport) => transport.send(request).await,
            #[cfg(test)]
            AppHttp::StandIn(service) => service.send(request).await,
        }
    }
}

impl Transport for ReqwestTransport {
    async fn send(&self, request: Request) -> Result<Response, Unreachable> {
        let method = match request.method {
            Method::Get => reqwest::Method::GET,
            Method::Post => reqwest::Method::POST,
            Method::Patch => reqwest::Method::PATCH,
            Method::Delete => reqwest::Method::DELETE,
        };
        let mut builder = self.client.request(method, &request.url);
        if let Some(token) = &request.token {
            builder = builder.bearer_auth(token);
        }
        if let Some(body) = &request.body {
            builder = builder
                .header("content-type", "application/json")
                .body(body.to_string());
        }
        // without_url: the text is for a log, and stays free of anything but the reason
        let unreachable = |e: reqwest::Error| Unreachable(e.without_url().to_string());
        let response = builder.send().await.map_err(unreachable)?;
        let status = response.status().as_u16();
        let retry_after_secs = response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse().ok());
        let text = response.text().await.map_err(unreachable)?;
        Ok(Response {
            status,
            retry_after_secs,
            body: serde_json::from_str(&text).ok(),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn answer(status: u16, code: &str) -> Response {
        Response {
            status,
            retry_after_secs: None,
            body: Some(json!({"error": {"code": code, "message": "words", "request_id": "r1"}})),
        }
    }

    #[test]
    fn the_services_codes_become_kinds() {
        let kind = |status, code| failure(answer(status, code)).kind;
        assert_eq!(kind(401, "unauthorized"), FailureKind::Unauthorized);
        assert_eq!(
            kind(401, "invalid_credentials"),
            FailureKind::InvalidCredentials
        );
        assert_eq!(kind(401, "provider_refused"), FailureKind::SignInRefused);
        assert_eq!(kind(403, "forbidden"), FailureKind::Forbidden);
        assert_eq!(kind(422, "invitation_refused"), FailureKind::Refused);
        assert_eq!(kind(422, "provider_not_configured"), FailureKind::Refused);
        assert_eq!(kind(404, "not_found"), FailureKind::NotFound);
        assert_eq!(kind(422, "validation_failed"), FailureKind::Refused);
        assert_eq!(kind(422, "not_a_family_member"), FailureKind::Refused);
        assert_eq!(kind(429, "rate_limited"), FailureKind::RateLimited);
        assert_eq!(kind(503, "busy"), FailureKind::Busy);
        assert_eq!(kind(500, "internal"), FailureKind::Unexpected);
    }

    #[test]
    fn a_gateway_that_cannot_reach_the_service_is_unreachable() {
        for status in [502, 503, 504] {
            let bare = Response {
                status,
                retry_after_secs: None,
                body: None,
            };
            assert_eq!(failure(bare).kind, FailureKind::Unreachable, "{status}");
        }
    }

    /// Review of Task 19 (M8): http is taken to this machine only, and `10.0.2.2` is this
    /// machine only on Android (an emulator's host); elsewhere it is a LAN address.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn clear_text_only_to_this_machine() {
        for local in [
            "http://127.0.0.1:8088",
            "http://localhost/api",
            "http://[::1]:8088",
        ] {
            assert!(no_clear_text(local).is_ok(), "{local}");
        }
        assert!(no_clear_text("https://todo.example.org/api").is_ok());
        for remote in [
            "http://todo.example.org",
            "http://192.168.1.2:8088",
            "ftp://127.0.0.1",
        ] {
            assert!(no_clear_text(remote).is_err(), "{remote}");
        }
        assert_eq!(
            no_clear_text("http://10.0.2.2:8088").is_ok(),
            cfg!(target_os = "android")
        );
    }

    #[test]
    fn an_unexpected_failure_names_the_request_for_the_log() {
        assert_eq!(
            failure(answer(500, "internal")).message,
            "words (request r1)"
        );
        assert_eq!(failure(answer(422, "validation_failed")).message, "words");
    }
}
