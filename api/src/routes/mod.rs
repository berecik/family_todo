//! The endpoints of docs/design.md ("The API"), and the small pieces they share: the JSON and
//! path extractors that answer with [`ApiError`], the client address, the user as the API shows
//! it, and the title and date rules.

pub mod auth;
pub mod families;
pub mod invitations;
pub mod lists;
pub mod me;
pub mod todos;

use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};

use axum::extract::{ConnectInfo, FromRequest, FromRequestParts};
use axum::http::HeaderName;
use axum::http::request::Parts;
use chrono::{Datelike, NaiveDate};
use family_todo_models::auth::user;
use serde::{Deserialize, Deserializer, Serialize};

use crate::AppState;
use crate::error::ApiError;

/// A JSON body; a body that does not fit answers with [`ApiError`] (400, 413, 415 or 422).
#[derive(FromRequest)]
#[from_request(via(axum::Json), rejection(ApiError))]
pub struct ApiJson<T>(pub T);

/// A path parameter, parsed as the model's key type; one that does not parse answers 404.
#[derive(FromRequestParts)]
#[from_request(via(axum::extract::Path), rejection(ApiError))]
pub struct ApiPath<T>(pub T);

/// The client's address: the connection's peer, or, only when `TRUSTED_PROXY_HEADER` names a
/// header, the address the trusted proxy wrote there (its last entry, the one the proxy added).
/// None when it is not known or does not parse.
pub struct ClientAddr(pub Option<IpAddr>);

impl FromRequestParts<AppState> for ClientAddr {
    type Rejection = Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<ClientAddr, Infallible> {
        Ok(ClientAddr(client_addr(
            parts,
            state.config.trusted_proxy_header.as_ref(),
        )))
    }
}

fn client_addr(parts: &Parts, trusted_header: Option<&HeaderName>) -> Option<IpAddr> {
    match trusted_header {
        None => parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|info| info.0.ip()),
        Some(name) => parts
            .headers
            .get_all(name)
            .iter()
            .next_back()?
            .to_str()
            .ok()?
            .rsplit(',')
            .next()?
            .trim()
            .parse()
            .ok(),
    }
}

/// A user as the API shows one: never the password, nor anything else from `auth_user`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UserOut {
    pub id: i32,
    pub username: String,
    pub first_name: String,
    pub last_name: String,
}

impl From<&user::Model> for UserOut {
    fn from(u: &user::Model) -> UserOut {
        UserOut {
            id: u.id,
            username: u.username.clone(),
            first_name: u.first_name.clone(),
            last_name: u.last_name.clone(),
        }
    }
}

/// A name fit to show to somebody who does not know the person (the question "Join the family?
/// Invited by ..."): the full name, else the user name unless the service made it up for a
/// provider's user; at most 60 characters; only letters, digits, spaces and `.'’-_`; nothing
/// shaped like a host or an address. Names come from the providers' accounts, which anybody
/// names as they like. `None`: say "somebody" instead.
///
/// The same rule as Django's `accounts.outbox.display_name` (the email's);
/// `api/tests/api/invitations.rs` compares the two on the same names.
pub fn display_name(first_name: &str, last_name: &str, username: &str) -> Option<String> {
    const MAX_NAME_CHARS: usize = 60;
    let one_line = |text: &str| {
        let kept: String = text
            .chars()
            .filter(|c| !c.is_control() || c.is_whitespace())
            .collect();
        kept.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let cut = |text: &str| text.chars().take(MAX_NAME_CHARS).collect::<String>();
    let mut name = cut(&one_line(&format!("{first_name} {last_name}")))
        .trim()
        .to_owned();
    if name.is_empty() && !made_for_a_provider(username) {
        name = cut(username);
    }
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let only_a_name = name.chars().all(|c| word(c) || " .'’-".contains(c));
    let lower = name.to_lowercase();
    let chars: Vec<char> = name.chars().collect();
    let like_a_host = lower.contains("www.")
        || lower.contains("http")
        || lower.contains("hxxp")
        || chars
            .windows(4)
            .any(|w| word(w[0]) && w[1] == '.' && word(w[2]) && word(w[3]));
    (!name.is_empty() && only_a_name && !like_a_host).then_some(name)
}

/// `<provider>_<16 hex>`: the user name `auth/social.rs` gives a provider's user.
fn made_for_a_provider(username: &str) -> bool {
    username.split_once('_').is_some_and(|(provider, rest)| {
        ["google", "apple", "facebook", "test"].contains(&provider)
            && rest.len() == 16
            && rest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// The `max_length` of `TodoList.title` and `Todo.title`.
const MAX_TITLE_CHARS: usize = 200;

/// A title trimmed, 1 to 200 characters, without control characters.
pub fn title(field: &str, raw: &str) -> Result<String, ApiError> {
    let title = raw.trim();
    let chars = title.chars().count();
    if chars == 0 || chars > MAX_TITLE_CHARS {
        return Err(ApiError::Validation(format!(
            "{field}: 1 to {MAX_TITLE_CHARS} characters, not counting spaces at the ends"
        )));
    }
    if title.chars().any(char::is_control) {
        return Err(ApiError::Validation(format!(
            "{field}: control characters are not allowed"
        )));
    }
    Ok(title.to_owned())
}

/// A due date Django can read back (`datetime.date`: years 1 to 9999).
pub fn due(date: NaiveDate) -> Result<NaiveDate, ApiError> {
    if (1..=9999).contains(&date.year()) {
        Ok(date)
    } else {
        Err(ApiError::Validation(
            "due: a date in the years 1 to 9999".into(),
        ))
    }
}

/// For a nullable field of a PATCH body: absent is `None` (unchanged), `null` is `Some(None)`
/// (cleared), a value is `Some(Some(v))`. Use with `#[serde(default)]`.
pub fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(peer: Option<[u8; 4]>, headers: &[(&str, &str)]) -> Parts {
        let mut request = axum::http::Request::builder();
        for (k, v) in headers {
            request = request.header(*k, *v);
        }
        let (mut parts, ()) = request.body(()).unwrap().into_parts();
        if let Some(ip) = peer {
            parts
                .extensions
                .insert(ConnectInfo(SocketAddr::from((ip, 1234))));
        }
        parts
    }

    #[test]
    fn client_addresses() {
        let forwarded = [("x-forwarded-for", "203.0.113.9, 198.51.100.7")];
        let peer = Some(IpAddr::from([192, 0, 2, 1]));
        // by default the peer, and a forwarded header is ignored
        assert_eq!(
            client_addr(&parts(Some([192, 0, 2, 1]), &forwarded), None),
            peer
        );
        assert_eq!(client_addr(&parts(None, &forwarded), None), None);
        // with a trusted proxy header: its last entry
        let name = HeaderName::from_static("x-forwarded-for");
        assert_eq!(
            client_addr(&parts(Some([192, 0, 2, 1]), &forwarded), Some(&name)),
            Some(IpAddr::from([198, 51, 100, 7]))
        );
        assert_eq!(
            client_addr(&parts(Some([192, 0, 2, 1]), &[]), Some(&name)),
            None
        );
        assert_eq!(
            client_addr(&parts(None, &[("x-forwarded-for", "junk")]), Some(&name)),
            None
        );
    }

    #[test]
    fn titles() {
        assert_eq!(title("title", "  Milk ").unwrap(), "Milk");
        assert_eq!(
            title("title", &"é".repeat(200)).unwrap().chars().count(),
            200
        );
        assert!(title("title", &"é".repeat(201)).is_err());
        assert!(title("title", "   ").is_err());
        assert!(title("title", "").is_err());
        assert!(title("title", "a\u{0}b").is_err());
        assert!(title("title", "a\nb").is_err());
    }

    #[test]
    fn due_dates() {
        assert!(due(NaiveDate::from_ymd_opt(2026, 12, 24).unwrap()).is_ok());
        assert!(due(NaiveDate::from_ymd_opt(10000, 1, 1).unwrap()).is_err());
        assert!(due(NaiveDate::from_ymd_opt(0, 1, 1).unwrap()).is_err());
    }
}
