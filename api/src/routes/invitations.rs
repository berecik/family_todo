//! Invitations: `POST`/`GET /families/{id}/invitations` and
//! `DELETE /families/{id}/invitations/{invitation_id}` for an organiser of the family, and
//! `POST /invitations/preview` and `POST /invitations/accept` for whoever holds a link and is
//! signed in.
//!
//! The link is the authorisation (docs/product-design.md, call 2): its token is 32 random bytes,
//! in the email only. The database keeps its SHA-256, and no answer of this API carries either.
//! An invitation and its email are written in one transaction: the email as a row of the outbox
//! (`accounts.OutgoingEmail`), which Django renders and sends (`manage.py send_outbox`).
//!
//! Accepting is single use: one `UPDATE` that only matches an invitation still open marks it
//! accepted, in the transaction that makes the membership; of two requests with one token, one
//! matches. Unknown, used, revoked, expired and malformed tokens get the same answer.

use std::collections::HashMap;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use chrono::{SubsecRound, TimeDelta, Utc};
use django_orm_bridge::StoreError;
use django_orm_bridge::types::DateTime;
use family_todo_models::accounts::outgoing_email;
use family_todo_models::auth::user;
use family_todo_models::families::invitation::custom::{InvitationOpen, LIFETIME_DAYS, open_at};
use family_todo_models::families::{family, invitation, membership};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use super::{ApiJson, ApiPath, ClientAddr, UserOut};
use crate::auth::{AuthUser, limiter, token};
use crate::error::ApiError;
use crate::{AppState, policy};

/// `OutgoingEmail.Kind.INVITATION` in Django.
pub const EMAIL_KIND: &str = "invitation";
/// Invitations of one family that may be open at once, and made within a day: an organiser
/// cannot make the service mail without end.
pub const MAX_OPEN_INVITATIONS: u64 = 20;
pub const MAX_INVITATIONS_PER_DAY: u64 = 50;
/// The `max_length` of Django's `EmailField`.
const MAX_EMAIL_CHARS: usize = 254;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewInvitation {
    pub email: String,
    /// `parent` or `child`; without it, Django's default (`child`).
    #[serde(default)]
    pub role: Option<String>,
}

/// An invitation as an organiser sees it: every field of the model but the token's hash (so
/// the fronts' store reads it as a row), with who joined and `is_open`. Never the token.
#[derive(Serialize)]
pub struct InvitationOut {
    pub id: i64,
    pub family_id: i64,
    pub email: String,
    pub role: String,
    pub invited_by_id: Option<i32>,
    #[serde(with = "django_orm_bridge::serde_datetime")]
    pub created: DateTime,
    #[serde(with = "django_orm_bridge::serde_datetime")]
    pub expires: DateTime,
    pub accepted_by_id: Option<i32>,
    /// Who joined with it (the user of `accepted_by_id`, as the API shows a user).
    pub accepted_by: Option<UserOut>,
    #[serde(with = "django_orm_bridge::serde_datetime::option")]
    pub accepted_at: Option<DateTime>,
    #[serde(with = "django_orm_bridge::serde_datetime::option")]
    pub revoked_at: Option<DateTime>,
    /// `Invitation.is_open(now)`: may still be accepted.
    pub is_open: bool,
}

fn out(row: invitation::Model, accepted_by: Option<UserOut>, now: DateTime) -> InvitationOut {
    InvitationOut {
        is_open: row.is_open(now),
        id: row.id,
        family_id: row.family_id,
        email: row.email,
        role: row.role,
        invited_by_id: row.invited_by_id,
        created: row.created,
        expires: row.expires,
        accepted_by_id: row.accepted_by_id,
        accepted_by,
        accepted_at: row.accepted_at,
        revoked_at: row.revoked_at,
    }
}

fn now() -> DateTime {
    // PostgreSQL keeps microseconds: compare and answer with values as they are stored.
    Utc::now().fixed_offset().trunc_subsecs(6)
}

/// An address a mail can be sent to, trimmed: one `@`, a local part and a domain with a dot, of
/// the characters addresses are made of. Django's `EmailField` is not run on rows written here.
pub fn email(raw: &str) -> Result<String, ApiError> {
    let refuse =
        || ApiError::Validation("email: an email address, such as anna@example.org".into());
    let email = raw.trim();
    let (local, domain) = email.rsplit_once('@').ok_or_else(refuse)?;
    let local_ok = !local.is_empty()
        && local.len() <= 64
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".!#$%&'*+/=?^_`{|}~-".contains(&b));
    let domain_ok = domain.contains('.')
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
    if email.len() > MAX_EMAIL_CHARS || !local_ok || !domain_ok {
        return Err(refuse());
    }
    Ok(email.to_owned())
}

pub async fn create(
    State(state): State<AppState>,
    auth: AuthUser,
    ApiPath(family_id): ApiPath<i64>,
    ApiJson(body): ApiJson<NewInvitation>,
) -> Result<(StatusCode, Json<InvitationOut>), ApiError> {
    let store = &*state.store;
    let family = policy::organised_family(store, &auth.user, family_id).await?;
    let to = email(&body.email)?;
    if let Some(role) = &body.role
        && !policy::ROLES.contains(&role.as_str())
    {
        return Err(ApiError::Validation("role: parent or child".into()));
    }
    let now = now();
    let of_family = invitation::fields::FAMILY_ID.exact(family.id);
    let open = invitation::Model::objects(store)
        .filter(of_family.clone() & open_at(now))
        .count()
        .await?;
    let today = invitation::Model::objects(store)
        .filter(of_family & invitation::fields::CREATED.gt(now - TimeDelta::days(1)))
        .count()
        .await?;
    if open >= MAX_OPEN_INVITATIONS || today >= MAX_INVITATIONS_PER_DAY {
        return Err(ApiError::Validation(format!(
            "this family has too many invitations: at most {MAX_OPEN_INVITATIONS} open, \
             {MAX_INVITATIONS_PER_DAY} a day; revoke one or wait"
        )));
    }

    // The token exists in this function, in the outbox row until its mail is sent, and in the
    // mail. The invitation and its mail: both or neither.
    let link_token = token::new_token();
    let tx = store.begin().await?;
    let mut row = invitation::Model::objects(&tx)
        .create(invitation::New {
            id: None,
            family_id: family.id,
            email: to.clone(),
            role: body.role,
            invited_by_id: Some(auth.user.id),
            token_hash: token::token_hash(&link_token),
            created: None, // Django's auto_now_add, applied by the store
            expires: Some(now + TimeDelta::days(LIFETIME_DAYS)),
            accepted_by_id: None,
            accepted_at: None,
            revoked_at: None,
        })
        .await?;
    // The lifetime counts from `created`, which the store has just set: exactly Django's.
    row.expires = row.created + TimeDelta::days(LIFETIME_DAYS);
    invitation::Model::objects(&tx)
        .filter(invitation::fields::ID.exact(row.id))
        .update(invitation::Changes {
            expires: Some(row.expires),
            ..Default::default()
        })
        .await?;
    outgoing_email::Model::objects(&tx)
        .create(outgoing_email::New {
            id: None,
            kind: EMAIL_KIND.to_owned(),
            to,
            invitation_id: Some(row.id),
            token: Some(link_token),
            created: None,
            sent_at: None,
            attempts: None,
            retry_at: None,
            last_error: None, // the database's default, an empty text
        })
        .await?;
    tx.commit().await?;
    tracing::info!(
        invitation_id = row.id,
        family_id = family.id,
        user_id = auth.user.id,
        "invitation created"
    );
    Ok((StatusCode::CREATED, Json(out(row, None, now))))
}

/// The family's invitations, newest first (`Invitation.Meta.ordering`), with who joined.
pub async fn index(
    State(state): State<AppState>,
    auth: AuthUser,
    ApiPath(family_id): ApiPath<i64>,
) -> Result<Json<Vec<InvitationOut>>, ApiError> {
    let store = &*state.store;
    let family = policy::organised_family(store, &auth.user, family_id).await?;
    let rows = invitation::Model::objects(store)
        .filter(invitation::fields::FAMILY_ID.exact(family.id))
        .to_vec()
        .await?;
    let joined: HashMap<i32, UserOut> = user::Model::objects(store)
        .filter(user::fields::ID.is_in(rows.iter().filter_map(|r| r.accepted_by_id)))
        .to_vec()
        .await?
        .iter()
        .map(|u| (u.id, UserOut::from(u)))
        .collect();
    let now = now();
    Ok(Json(
        rows.into_iter()
            .map(|row| {
                let accepted_by = row.accepted_by_id.and_then(|id| joined.get(&id).cloned());
                out(row, accepted_by, now)
            })
            .collect(),
    ))
}

/// Revokes an invitation that was not accepted: its link stops working, and the token of a mail
/// not yet sent is forgotten. Revoking a revoked one changes nothing (204 again).
pub async fn revoke(
    State(state): State<AppState>,
    auth: AuthUser,
    ApiPath((family_id, invitation_id)): ApiPath<(i64, i64)>,
) -> Result<StatusCode, ApiError> {
    let store = &*state.store;
    let family = policy::organised_family(store, &auth.user, family_id).await?;
    let this = invitation::fields::ID.exact(invitation_id)
        & invitation::fields::FAMILY_ID.exact(family.id);
    let row = invitation::Model::objects(store)
        .filter(this.clone())
        .first()
        .await?
        .ok_or(ApiError::NotFound)?;
    if row.accepted_at.is_some() {
        return Err(ApiError::Validation(
            "this invitation was accepted: remove the member instead".into(),
        ));
    }
    let tx = store.begin().await?;
    let revoked = invitation::Model::objects(&tx)
        .filter(
            this & invitation::fields::ACCEPTED_AT.isnull(true)
                & invitation::fields::REVOKED_AT.isnull(true),
        )
        .update(invitation::Changes {
            revoked_at: Some(Some(now())),
            ..Default::default()
        })
        .await?;
    forget_mail_token(&tx, invitation_id).await?;
    tx.commit().await?;
    if revoked == 0 {
        // Accepted between the read and the update, or revoked already.
        let accepted = invitation::Model::objects(store)
            .filter(
                invitation::fields::ID.exact(invitation_id)
                    & invitation::fields::ACCEPTED_AT.isnull(false),
            )
            .exists()
            .await?;
        if accepted {
            return Err(ApiError::Validation(
                "this invitation was accepted: remove the member instead".into(),
            ));
        }
    } else {
        tracing::info!(invitation_id, user_id = auth.user.id, "invitation revoked");
    }
    Ok(StatusCode::NO_CONTENT)
}

/// The link's token in the outbox rows of an invitation is emptied: when the invitation is
/// revoked or accepted, a mail of it that was not sent yet must not carry a working link, and
/// the token must not wait in the table.
async fn forget_mail_token<S: django_orm_bridge::Store>(
    store: &S,
    invitation_id: i64,
) -> Result<(), ApiError> {
    outgoing_email::Model::objects(store)
        .filter(outgoing_email::fields::INVITATION_ID.exact(invitation_id))
        .update(outgoing_email::Changes {
            token: Some(String::new()),
            ..Default::default()
        })
        .await?;
    Ok(())
}

/// What a link leads to, for the question the fronts ask before anybody joins: the family's
/// name and who invited, and nothing else.
#[derive(Serialize)]
pub struct Preview {
    pub family_name: String,
    /// The inviter's name when it is fit to show ([`super::display_name`]), else `null`.
    pub invited_by: Option<String>,
}

/// `POST /invitations/preview`: what the link of this token is, without using it. Limited with
/// the accepts, and refused as they are: an unknown, used, revoked, expired or malformed token
/// gets the one `invitation_refused`.
pub async fn preview(
    State(state): State<AppState>,
    ClientAddr(addr): ClientAddr,
    auth: AuthUser,
    ApiJson(body): ApiJson<Accept>,
) -> Result<Json<Preview>, ApiError> {
    let reservation = state
        .accept_limiter
        .reserve(&format!("user:{}", auth.user.id), addr, Instant::now())
        .map_err(|wait| ApiError::RateLimited {
            retry_after_secs: limiter::retry_after_secs(wait),
        })?;
    match preview_token(&state, &body.token).await {
        // released, not "succeeded": looking at a link clears no count of refused ones
        Ok(preview) => {
            reservation.release();
            Ok(Json(preview))
        }
        Err(ApiError::InvitationRefused) => {
            reservation.failed();
            Err(ApiError::InvitationRefused)
        }
        Err(other) => {
            reservation.release();
            Err(other)
        }
    }
}

async fn preview_token(state: &AppState, link_token: &str) -> Result<Preview, ApiError> {
    if !token::looks_like_token(link_token) {
        return Err(ApiError::InvitationRefused);
    }
    let store = &*state.store;
    let row = invitation::Model::objects(store)
        .filter(invitation::fields::TOKEN_HASH.exact(token::token_hash(link_token)))
        .first()
        .await?
        .filter(|row| row.is_open(now()))
        .ok_or(ApiError::InvitationRefused)?;
    let family = family::Model::objects(store)
        .get(family::fields::ID.exact(row.family_id))
        .await?;
    let inviter = match row.invited_by_id {
        Some(id) => {
            user::Model::objects(store)
                .filter(user::fields::ID.exact(id))
                .first()
                .await?
        }
        None => None,
    };
    Ok(Preview {
        family_name: family.name,
        invited_by: inviter
            .and_then(|u| super::display_name(&u.first_name, &u.last_name, &u.username)),
    })
}

/// The body of `POST /invitations/accept` and `/invitations/preview`. No `Debug`: nothing
/// should print the token.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Accept {
    pub token: String,
}

#[derive(Serialize)]
pub struct Accepted {
    /// The family joined, in its model's JSON form.
    pub family: family::Model,
    pub role: String,
    /// The user was a member before; the invitation was not used up.
    pub already_member: bool,
}

/// The signed-in user joins the family of the link whose token this is.
pub async fn accept(
    State(state): State<AppState>,
    ClientAddr(addr): ClientAddr,
    auth: AuthUser,
    ApiJson(body): ApiJson<Accept>,
) -> Result<Json<Accepted>, ApiError> {
    let reservation = state
        .accept_limiter
        .reserve(&format!("user:{}", auth.user.id), addr, Instant::now())
        .map_err(|wait| ApiError::RateLimited {
            retry_after_secs: limiter::retry_after_secs(wait),
        })?;
    match accept_token(&state, &auth.user, &body.token).await {
        Ok(accepted) => {
            reservation.succeeded();
            Ok(Json(accepted))
        }
        Err(ApiError::InvitationRefused) => {
            reservation.failed();
            tracing::info!(user_id = auth.user.id, "invitation refused");
            Err(ApiError::InvitationRefused)
        }
        Err(other) => {
            reservation.release();
            Err(other)
        }
    }
}

async fn accept_token(
    state: &AppState,
    user: &user::Model,
    link_token: &str,
) -> Result<Accepted, ApiError> {
    // What cannot be a token names no invitation; the answer is the one of an unknown token.
    if !token::looks_like_token(link_token) {
        return Err(ApiError::InvitationRefused);
    }
    let store = &*state.store;
    // Found by the token's hash: the comparison is the database's, on a value an attacker
    // cannot steer byte by byte.
    let by_hash = invitation::fields::TOKEN_HASH.exact(token::token_hash(link_token));
    let row = invitation::Model::objects(store)
        .filter(by_hash.clone())
        .first()
        .await?
        .ok_or(ApiError::InvitationRefused)?;
    let now = now();
    let mine = row.accepted_by_id == Some(user.id);
    if !mine && !row.is_open(now) {
        return Err(ApiError::InvitationRefused);
    }
    let family = family::Model::objects(store)
        .get(family::fields::ID.exact(row.family_id))
        .await?;
    // A member already (or this user's own accepted invitation, asked again): nothing to do, and
    // an open invitation stays open for the person it was meant for.
    let membership = membership::Model::objects(store)
        .filter(
            membership::fields::FAMILY_ID.exact(family.id)
                & membership::fields::USER_ID.exact(user.id),
        )
        .first()
        .await?;
    if let Some(membership) = membership {
        return Ok(Accepted {
            family,
            role: membership.role,
            already_member: true,
        });
    }
    if mine {
        // Accepted by this user once, who is no longer a member (removed since): used is used.
        return Err(ApiError::InvitationRefused);
    }

    let tx = store.begin().await?;
    // Single use: the row is taken only while it is still open. A second request with the same
    // token waits for this transaction and then matches nothing.
    let taken = invitation::Model::objects(&tx)
        .filter(by_hash & open_at(now))
        .update(invitation::Changes {
            accepted_by_id: Some(Some(user.id)),
            accepted_at: Some(Some(now)),
            ..Default::default()
        })
        .await?;
    if taken != 1 {
        return Err(ApiError::InvitationRefused);
    }
    match membership::Model::objects(&tx)
        .create(membership::New {
            id: None,
            family_id: family.id,
            user_id: user.id,
            role: row.role.clone(),
        })
        .await
    {
        Ok(_) => {}
        // The user became a member in another request meanwhile: the invitation is not used up
        // (dropping the transaction leaves it open).
        Err(StoreError::Conflict(_)) => {
            drop(tx);
            return Ok(Accepted {
                family,
                role: row.role,
                already_member: true,
            });
        }
        Err(other) => return Err(other.into()),
    }
    // a mail of it not sent yet has nothing to carry any more
    forget_mail_token(&tx, row.id).await?;
    tx.commit().await?;
    tracing::info!(
        invitation_id = row.id,
        family_id = family.id,
        user_id = user.id,
        "invitation accepted"
    );
    Ok(Accepted {
        family,
        role: row.role,
        already_member: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emails() {
        assert_eq!(
            email("  Anna.Smith+todo@example.org ").unwrap(),
            "Anna.Smith+todo@example.org"
        );
        for bad in [
            "",
            "anna",
            "anna@",
            "@example.org",
            "anna@example",
            "anna@@example.org",
            "an na@example.org",
            "anna@exa mple.org",
            "anna@example.org\nBcc: x@y.z",
            "anna@-example.org",
            "anna@example..org",
            ".anna@example.org",
            "a..b@example.org",
            "anna@example.org, ben@example.org",
            "<anna@example.org>",
            "żaneta@example.org",
        ] {
            assert!(email(bad).is_err(), "{bad:?}");
        }
        assert!(email(&format!("{}@example.org", "a".repeat(65))).is_err());
        assert!(email(&format!("a@{}.org", "b".repeat(250))).is_err());
    }

    #[test]
    fn requests_refuse_unknown_fields() {
        assert!(
            serde_json::from_str::<NewInvitation>(r#"{"email": "a@b.c", "token": "x"}"#).is_err()
        );
        assert!(serde_json::from_str::<Accept>(r#"{"token": "x", "family_id": 1}"#).is_err());
    }
}
