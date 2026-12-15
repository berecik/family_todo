//! The bearer token on every other route: what refuses it, logout, `last_used`.

use axum::http::{Method, StatusCode, header};
use chrono::{TimeDelta, Utc};
use family_todo_api::auth::token;
use family_todo_models::accounts::auth_token;
use serde_json::json;

use crate::support::{TestApp, new_password};

async fn token_row(app: &TestApp, token: &str) -> Option<auth_token::Model> {
    auth_token::Model::objects(app.store())
        .filter(auth_token::fields::TOKEN_HASH.exact(token::token_hash(token)))
        .first()
        .await
        .unwrap()
}

async fn me_status(app: &TestApp, token: &str) -> StatusCode {
    app.call(Method::GET, "/me", Some(token), None).await.status
}

#[tokio::test]
async fn missing_malformed_and_unknown_tokens_are_refused_alike() {
    let app = TestApp::start().await;
    let refused = app.call(Method::GET, "/me", None, None).await;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert_eq!(refused.headers[header::WWW_AUTHENTICATE], "Bearer");
    assert_eq!(
        refused.body,
        json!({"error": {"code": "unauthorized", "message": "authentication required"}})
    );
    let unknown = token::new_token();
    for value in [
        format!("Bearer {unknown}"),
        "Bearer".to_owned(),
        "Bearer short".to_owned(),
        format!("Basic {unknown}"),
        format!("Token {unknown}"),
        format!("Bearer {unknown}x"),
    ] {
        let request = axum::http::Request::builder()
            .uri("/me")
            .header(header::AUTHORIZATION, value.as_str())
            .body(axum::body::Body::empty())
            .unwrap();
        let r = app.send(request).await;
        assert_eq!(
            (r.status, &r.body),
            (refused.status, &refused.body),
            "{value}"
        );
    }
    // the scheme is case-insensitive
    let token = app.token("anna").await;
    let request = axum::http::Request::builder()
        .uri("/me")
        .header(header::AUTHORIZATION, format!("bearer {token}"))
        .body(axum::body::Body::empty())
        .unwrap();
    assert_eq!(app.send(request).await.status, StatusCode::OK);
}

#[tokio::test]
async fn an_expired_token_is_refused() {
    let app = TestApp::start().await;
    let token = app.token("anna").await;
    assert_eq!(me_status(&app, &token).await, StatusCode::OK);
    let row = token_row(&app, &token).await.unwrap();
    auth_token::Model::objects(app.store())
        .filter(auth_token::fields::ID.exact(row.id))
        .update(auth_token::Changes {
            expires: Some(Utc::now().fixed_offset() - TimeDelta::seconds(1)),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(me_status(&app, &token).await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn a_deleted_token_is_refused() {
    let app = TestApp::start().await;
    let token = app.token("anna").await;
    token_row(&app, &token)
        .await
        .unwrap()
        .delete(app.store())
        .await
        .unwrap();
    assert_eq!(me_status(&app, &token).await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn deactivating_the_user_refuses_the_token() {
    let app = TestApp::start().await;
    let (anna, ben) = (app.token("anna").await, app.token("ben").await);
    // without Django's signal (QuerySet.update): the token row stays, the service refuses it
    app.django(json!([{"op": "bulk_deactivate", "username": "anna"}]))
        .await;
    assert!(token_row(&app, &anna).await.is_some());
    assert_eq!(me_status(&app, &anna).await, StatusCode::UNAUTHORIZED);
    // through save(): Django's signal deletes the tokens as well
    app.django(json!([{"op": "deactivate", "username": "ben"}]))
        .await;
    assert!(token_row(&app, &ben).await.is_none());
    assert_eq!(me_status(&app, &ben).await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn changing_the_password_in_django_refuses_old_tokens() {
    let app = TestApp::start().await;
    let (anna, ben, carl) = (
        app.token("anna").await,
        app.token("ben").await,
        app.token("carl").await,
    );
    let (anna_new, ben_new) = (new_password(), new_password());
    app.django(json!([
        {"op": "set_password", "username": "anna", "password": anna_new},
        {"op": "bulk_set_password", "username": "ben", "password": ben_new},
    ]))
    .await;
    // set_password + save: refused (Django's signal also deleted the row)
    assert_eq!(me_status(&app, &anna).await, StatusCode::UNAUTHORIZED);
    // QuerySet.update(password=make_password(...)): no signal, the row is still there; the
    // fingerprint no longer matches the stored password, so it is refused
    let row = token_row(&app, &ben)
        .await
        .expect("a bulk update sends no signal");
    let made = app
        .django(json!([{"op": "tokens", "username": "ben"}]))
        .await;
    assert_eq!(
        made.values[0]["tokens"][0]["valid"], false,
        "Django agrees: not valid for the password"
    );
    assert_ne!(
        row.password_fingerprint
            .as_deref()
            .expect("the store reads secrets"),
        made.values[0]["fingerprint"].as_str().unwrap()
    );
    assert_eq!(me_status(&app, &ben).await, StatusCode::UNAUTHORIZED);
    // others are not affected; the new passwords work
    assert_eq!(me_status(&app, &carl).await, StatusCode::OK);
    assert_eq!(app.login_as("anna", &anna_new).await.status, StatusCode::OK);
    let fresh = app.login_as("ben", &ben_new).await;
    assert_eq!(
        me_status(&app, fresh.body["token"].as_str().unwrap()).await,
        StatusCode::OK
    );
}

#[tokio::test]
async fn logout_deletes_only_the_presented_token() {
    let app = TestApp::start().await;
    let (phone, laptop) = (app.token("anna").await, app.token("anna").await);
    let r = app
        .call(Method::POST, "/auth/logout", Some(&phone), None)
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert!(token_row(&app, &phone).await.is_none());
    assert_eq!(me_status(&app, &phone).await, StatusCode::UNAUTHORIZED);
    assert_eq!(
        app.call(Method::POST, "/auth/logout", Some(&phone), None)
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(me_status(&app, &laptop).await, StatusCode::OK);
}

#[tokio::test]
async fn last_used_is_written_at_most_once_a_minute() {
    let app = TestApp::start().await;
    let token = app.token("anna").await;
    assert!(token_row(&app, &token).await.unwrap().last_used.is_none());

    assert_eq!(me_status(&app, &token).await, StatusCode::OK);
    let first = token_row(&app, &token)
        .await
        .unwrap()
        .last_used
        .expect("written on first use");
    assert_eq!(me_status(&app, &token).await, StatusCode::OK);
    assert_eq!(me_status(&app, &token).await, StatusCode::OK);
    assert_eq!(
        token_row(&app, &token).await.unwrap().last_used,
        Some(first),
        "not on every request"
    );

    // a minute later it is written again
    let row = token_row(&app, &token).await.unwrap();
    let earlier = Utc::now().fixed_offset() - TimeDelta::seconds(61);
    auth_token::Model::objects(app.store())
        .filter(auth_token::fields::ID.exact(row.id))
        .update(auth_token::Changes {
            last_used: Some(Some(earlier)),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(me_status(&app, &token).await, StatusCode::OK);
    let later = token_row(&app, &token).await.unwrap().last_used.unwrap();
    assert!(later > first, "{later} > {first}");
}
