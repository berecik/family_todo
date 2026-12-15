//! The endpoints of docs/design.md ("The API"), and the small pieces they share: the JSON and
//! path extractors that answer with [`ApiError`], the client address, the user as the API shows
//! it, and the title and date rules.

pub mod auth;
pub mod lists;
pub mod me;
pub mod todos;

use std::convert::Infallible;
use std::net::{IpAddr, SocketAddr};

use axum::extract::{ConnectInfo, FromRequest, FromRequestParts};
use axum::http::request::Parts;
use chrono::{Datelike, NaiveDate};
use family_todo_models::auth::user;
use serde::{Deserialize, Deserializer, Serialize};

use crate::error::ApiError;

/// A JSON body; a body that does not fit answers with [`ApiError`] (400, 413, 415 or 422).
#[derive(FromRequest)]
#[from_request(via(axum::Json), rejection(ApiError))]
pub struct ApiJson<T>(pub T);

/// A path parameter, parsed as the model's key type; one that does not parse answers 404.
#[derive(FromRequestParts)]
#[from_request(via(axum::extract::Path), rejection(ApiError))]
pub struct ApiPath<T>(pub T);

/// The address of the connection's peer (not a forwarded header), when the server knows it.
pub struct ClientAddr(pub Option<IpAddr>);

impl<S: Send + Sync> FromRequestParts<S> for ClientAddr {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<ClientAddr, Infallible> {
        Ok(ClientAddr(
            parts
                .extensions
                .get::<ConnectInfo<SocketAddr>>()
                .map(|info| info.0.ip()),
        ))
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
