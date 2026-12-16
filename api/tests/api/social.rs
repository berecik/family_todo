//! `GET /auth/config` and `POST /auth/provider`: sign-in with a provider's token, end to end on
//! a real database, with the providers of `idp.rs` (keys made here, a fake network).

use axum::http::{Method, StatusCode, header};
use chrono::Utc;
use family_todo_api::config::RateLimit;
use serde_json::{Value, json};

use crate::idp::*;
use crate::support::{Response, TestApp};

fn t() -> i64 {
    Utc::now().timestamp()
}

fn google(sub: &str) -> String {
    keys().current.sign(&google_claims(sub, t()))
}

async fn identities(app: &TestApp) -> Vec<Value> {
    let made = app.django(json!([{"op": "identities"}])).await;
    made.values[0].as_array().unwrap().clone()
}

async fn user_count(app: &TestApp) -> i64 {
    app.django(json!([{"op": "user_count"}])).await.values[0]
        .as_i64()
        .unwrap()
}

async fn me(app: &TestApp, token: &str) -> Value {
    let r = app.call(Method::GET, "/me", Some(token), None).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    r.body
}

fn refused(r: &Response) -> bool {
    (r.status, r.code()) == (StatusCode::UNAUTHORIZED, "provider_refused")
}

#[tokio::test]
async fn config_says_no_provider_is_configured_by_default() {
    let app = TestApp::start().await;
    let r = app.call(Method::GET, "/auth/config", None, None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(
        r.body,
        json!({
            "google": {"configured": false, "web_client_id": null, "ios_client_id": null},
            "apple": {"configured": false, "services_id": null, "bundle_id": null},
            "facebook": {"configured": false, "app_id": null},
            "password_login": true,
        })
    );
    // and each is refused, whatever is sent: nothing is fetched, nobody is signed in
    for provider in ["google", "apple", "facebook"] {
        let r = app.sign_in_with(provider, &google("g-1")).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::UNPROCESSABLE_ENTITY, "provider_not_configured")
        );
        let body = json!({"provider": provider, "access_token": "EAAB"});
        let r = app
            .call(Method::POST, "/auth/provider", None, Some(body))
            .await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::UNPROCESSABLE_ENTITY, "provider_not_configured")
        );
    }
    assert!(identities(&app).await.is_empty());
}

#[tokio::test]
async fn config_gives_the_public_ids_and_never_the_secret() {
    let (mut app, _) = TestApp::start_with_providers(RateLimit::default()).await;
    // the ids as the environment gives them
    let vars = [
        ("GOOGLE_WEB_CLIENT_ID", GOOGLE_AUD),
        ("APPLE_SERVICES_ID", APPLE_AUD),
        ("FACEBOOK_APP_ID", FACEBOOK_APP),
        ("FACEBOOK_APP_SECRET", app_secret()),
    ];
    let providers = family_todo_api::auth::identity::Providers::from_lookup(|name| {
        vars.iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| (*v).to_owned())
    })
    .unwrap();
    app.replace_providers(providers);
    let r = app.call(Method::GET, "/auth/config", None, None).await;
    assert_eq!(
        r.body,
        json!({
            "google": {"configured": true, "web_client_id": GOOGLE_AUD, "ios_client_id": null},
            "apple": {"configured": true, "services_id": APPLE_AUD, "bundle_id": null},
            "facebook": {"configured": true, "app_id": FACEBOOK_APP},
            "password_login": true,
        })
    );
    assert!(!r.body.to_string().contains(app_secret()));
}

#[tokio::test]
async fn the_first_sign_in_creates_the_user_and_later_ones_find_them() {
    let (app, _) = TestApp::start_with_providers(RateLimit::default()).await;
    let before = user_count(&app).await;
    let r = app.sign_in_with("google", &google("g-1001")).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    // the answer of /auth/login: the service's own token and its expiry, not to be cached
    assert_eq!(r.body.as_object().unwrap().len(), 2);
    assert_eq!(r.headers[header::CACHE_CONTROL], "no-store");
    assert!(r.body["expires"].is_string());
    let token = r.body["token"].as_str().unwrap();
    assert_eq!(token.len(), 43);

    let mine = me(&app, token).await;
    assert_eq!(mine["families"], json!([]));
    assert_eq!(mine["user"]["first_name"], "Greta");
    let username = mine["user"]["username"].as_str().unwrap();
    assert!(
        username.starts_with("google_") && !username.contains("g-1001"),
        "{username}"
    );

    // Django sees the identity in allauth's table, on a user without a usable password
    let rows = identities(&app).await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(
        (row["provider"].as_str(), row["uid"].as_str()),
        (Some("google"), Some("g-1001"))
    );
    assert_eq!(row["user"], mine["user"]["id"]);
    assert_eq!(row["email"], "g-1001@example.org");
    assert_eq!(row["usable_password"], false);
    assert_eq!(row["staff"], false);
    assert_eq!(
        row["extra_data"],
        json!({}),
        "nothing of the provider's token is kept"
    );
    assert_eq!(user_count(&app).await, before + 1);

    // again: the same user, no second one; and the token of the first sign-in still works
    let again = app.google_token("g-1001").await;
    assert_ne!(again, token);
    assert_eq!(me(&app, &again).await["user"], mine["user"]);
    assert_eq!(user_count(&app).await, before + 1);
    me(&app, token).await;

    // logout ends that token only
    let r = app
        .call(Method::POST, "/auth/logout", Some(&again), None)
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    assert_eq!(
        app.call(Method::GET, "/me", Some(&again), None)
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn an_identity_with_a_users_email_is_never_that_user() {
    let (app, _) = TestApp::start_with_providers(RateLimit::default()).await;
    // anna@example.org is anna's address in Django. An attacker makes a provider account
    // with that address (the provider even calls it verified) and signs in.
    let claims = with(
        google_claims("attacker-1", t()),
        "email",
        json!("anna@example.org"),
    );
    let r = app
        .sign_in_with("google", &keys().current.sign(&claims))
        .await;
    assert_eq!(r.status, StatusCode::OK);
    let mine = me(&app, r.body["token"].as_str().unwrap()).await;
    assert_ne!(mine["user"]["id"], json!(app.world.user("anna")));
    assert_eq!(mine["families"], json!([]), "nothing of anna's is reached");
    // anna has no identity; the attacker's is on a user of its own
    let rows = identities(&app).await;
    assert_eq!(rows.len(), 1);
    assert_ne!(rows[0]["user"], json!(app.world.user("anna")));
    // and the same address at a second provider is a third user
    let apple = with(
        with(claims, "iss", json!(APPLE_ISS)),
        "aud",
        json!(APPLE_AUD),
    );
    let r2 = app
        .sign_in_with("apple", &keys().current.sign(&apple))
        .await;
    assert_eq!(r2.status, StatusCode::OK);
    let other = me(&app, r2.body["token"].as_str().unwrap()).await;
    assert_ne!(other["user"]["id"], mine["user"]["id"]);
    assert_eq!(identities(&app).await.len(), 2);
}

#[tokio::test]
async fn every_refusal_is_the_same_answer_and_creates_nobody() {
    // more refusals from one address than the limiter allows by default
    let limit = RateLimit {
        per_pair: 100,
        per_address: 100,
        ..RateLimit::default()
    };
    let (app, net) = TestApp::start_with_providers(limit).await;
    let before = user_count(&app).await;
    let good = || google_claims("g-1", t());
    let tokens = [
        keys().current.sign(&with(
            good(),
            "aud",
            json!("another-app.apps.googleusercontent.com"),
        )),
        keys()
            .current
            .sign(&with(good(), "iss", json!("https://evil.example"))),
        keys().current.sign(&with(good(), "exp", json!(t() - 3600))),
        keys()
            .current
            .sign(&with(good(), "nonce", json!("0".repeat(64)))),
        unsigned("key-1", &good()),
        keys().current.sign_hs256_with_the_public_key(&good()),
        keys().current.sign_as("key-9", &good()),
        keys().attacker.sign(&good()),
        "garbage".to_owned(),
    ];
    let mut bodies = Vec::new();
    for token in &tokens {
        let r = app.sign_in_with("google", token).await;
        assert!(refused(&r), "{} {:?}", r.status, r.body);
        assert!(r.headers.get(header::WWW_AUTHENTICATE).is_none());
        bodies.push(r.body);
    }
    assert!(
        bodies.windows(2).all(|pair| pair[0] == pair[1]),
        "one answer for every reason"
    );
    // a good token with another nonce than the one it was asked with
    let body = json!({"provider": "google", "id_token": google("g-1"), "nonce": "another-nonce-0123456789abcdef"});
    assert!(refused(
        &app.call(Method::POST, "/auth/provider", None, Some(body))
            .await
    ));
    // an access token where the provider gives none; a Facebook token Facebook does not know
    let body = json!({"provider": "google", "access_token": "ya29.token"});
    assert!(refused(
        &app.call(Method::POST, "/auth/provider", None, Some(body))
            .await
    ));
    net.set(
        GRAPH,
        br#"{"data": {"is_valid": false, "app_id": "1234567890"}}"#.to_vec(),
    );
    let body = json!({"provider": "facebook", "access_token": "EAAB"});
    assert!(refused(
        &app.call(Method::POST, "/auth/provider", None, Some(body))
            .await
    ));

    assert_eq!(user_count(&app).await, before);
    assert!(identities(&app).await.is_empty());
}

#[tokio::test]
async fn bodies_that_are_not_a_sign_in_are_refused() {
    let (app, _) = TestApp::start_with_providers(RateLimit::default()).await;
    let token = google("g-1");
    for (body, code) in [
        (
            json!({"provider": "google", "id_token": token}),
            "validation_failed",
        ), // no nonce
        (
            json!({"provider": "google", "nonce": NONCE}),
            "validation_failed",
        ),
        (
            json!({"provider": "google", "id_token": token, "access_token": "x", "nonce": NONCE}),
            "validation_failed",
        ),
        (
            json!({"provider": "facebook", "access_token": "x", "nonce": NONCE}),
            "validation_failed",
        ),
        (
            json!({"provider": "github", "id_token": token, "nonce": NONCE}),
            "validation_failed",
        ),
        (
            json!({"provider": "test", "id_token": token, "nonce": NONCE}),
            "validation_failed",
        ),
        (
            json!({"provider": "google", "id_token": token, "nonce": NONCE, "email": "anna@example.org"}),
            "invalid_body",
        ),
        (json!({"id_token": token, "nonce": NONCE}), "invalid_body"),
    ] {
        let r = app
            .call(Method::POST, "/auth/provider", None, Some(body.clone()))
            .await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::UNPROCESSABLE_ENTITY, code),
            "{body}"
        );
    }
    assert!(identities(&app).await.is_empty());
}

#[tokio::test]
async fn one_subject_at_two_providers_is_two_users_and_facebooks_two_tokens_are_one() {
    let (app, net) = TestApp::start_with_providers(RateLimit::default()).await;
    let google_user = me(&app, &app.google_token("777").await).await["user"]["id"].clone();

    // Facebook on the web: an access token, checked with the Graph
    net.set(
        GRAPH,
        json!({"data": {"app_id": FACEBOOK_APP, "type": "USER", "is_valid": true, "expires_at": t() + 600, "user_id": "777"}})
            .to_string()
            .into_bytes(),
    );
    let body = json!({"provider": "facebook", "access_token": "EAAB-web-token"});
    let r = app
        .call(Method::POST, "/auth/provider", None, Some(body))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    let facebook_user = me(&app, r.body["token"].as_str().unwrap()).await["user"]["id"].clone();
    assert_ne!(
        facebook_user, google_user,
        "the same uid at another provider is another person"
    );

    // Facebook on iOS (Limited Login): an ID token of the same Facebook user
    let claims = with(
        with(google_claims("777", t()), "iss", json!(FACEBOOK_ISS)),
        "aud",
        json!(FACEBOOK_APP),
    );
    let r = app
        .sign_in_with("facebook", &keys().current.sign(&claims))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(
        me(&app, r.body["token"].as_str().unwrap()).await["user"]["id"],
        facebook_user
    );
    assert_eq!(identities(&app).await.len(), 2);
    // the app secret went to the Graph only
    assert!(!format!("{:?}", r.body).contains(app_secret()));
}

#[tokio::test]
async fn first_sign_ins_of_one_identity_at_once_make_one_user() {
    let (app, _) = TestApp::start_with_providers(RateLimit::default()).await;
    let before = user_count(&app).await;
    // eight devices of one person: eight tokens of the provider (a token is accepted once)
    let tokens: Vec<String> = (0..8).map(|_| google("g-racer")).collect();
    let answers = futures(8, |i| app.sign_in_with("google", &tokens[i])).await;
    let mut users = Vec::new();
    for r in answers {
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        users.push(me(&app, r.body["token"].as_str().unwrap()).await["user"]["id"].clone());
    }
    assert!(users.windows(2).all(|pair| pair[0] == pair[1]));
    assert_eq!(identities(&app).await.len(), 1);
    assert_eq!(user_count(&app).await, before + 1);
}

/// `n` calls at once, their answers in order.
pub async fn futures<F: Future<Output = Response>>(
    n: usize,
    call: impl Fn(usize) -> F,
) -> Vec<Response> {
    let mut pending: Vec<std::pin::Pin<Box<F>>> = (0..n).map(|i| Box::pin(call(i))).collect();
    let mut done: Vec<Option<Response>> = (0..n).map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut waiting = false;
        for (i, future) in pending.iter_mut().enumerate() {
            if done[i].is_none() {
                match future.as_mut().poll(cx) {
                    std::task::Poll::Ready(r) => done[i] = Some(r),
                    std::task::Poll::Pending => waiting = true,
                }
            }
        }
        if waiting {
            std::task::Poll::Pending
        } else {
            std::task::Poll::Ready(())
        }
    })
    .await;
    done.into_iter().map(Option::unwrap).collect()
}

#[tokio::test]
async fn a_deactivated_user_is_refused_and_their_tokens_stop() {
    let (app, _) = TestApp::start_with_providers(RateLimit::default()).await;
    let token = app.google_token("g-gone").await;
    let username = me(&app, &token).await["user"]["username"]
        .as_str()
        .unwrap()
        .to_owned();
    app.django(json!([{"op": "bulk_deactivate", "username": username}]))
        .await;
    assert!(refused(
        &app.sign_in_with("google", &google("g-gone")).await
    ));
    assert_eq!(
        app.call(Method::GET, "/me", Some(&token), None)
            .await
            .status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn a_user_of_a_provider_has_no_password_to_log_in_with() {
    let (app, _) = TestApp::start_with_providers(RateLimit::default()).await;
    let token = app.google_token("g-nopw").await;
    let username = me(&app, &token).await["user"]["username"]
        .as_str()
        .unwrap()
        .to_owned();
    for password in ["", "!", "password", &username] {
        let r = app.login_as(&username, password).await;
        assert_ne!(r.status, StatusCode::OK, "{password:?}");
    }
    // while the users Django made with a password still log in with it
    app.token("anna").await;
}

#[tokio::test]
async fn a_provider_that_cannot_be_asked_is_503_not_an_acceptance() {
    let (app, net) = TestApp::start_with_providers(RateLimit::default()).await;
    net.fail(GOOGLE_JWKS);
    let r = app.sign_in_with("google", &google("g-1")).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::SERVICE_UNAVAILABLE, "busy")
    );
    assert!(r.headers.contains_key(header::RETRY_AFTER));
    net.fail(GRAPH);
    let body = json!({"provider": "facebook", "access_token": "EAAB"});
    let r = app
        .call(Method::POST, "/auth/provider", None, Some(body))
        .await;
    assert_eq!(r.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(identities(&app).await.is_empty());
}

#[tokio::test]
async fn refused_sign_ins_are_limited_per_address_as_logins_are() {
    let limit = RateLimit {
        per_pair: 3,
        per_address: 50,
        ..RateLimit::default()
    };
    let (app, _) = TestApp::start_with_providers(limit).await;
    let bad = keys().attacker.sign(&google_claims("g-1", t()));
    for _ in 0..3 {
        assert!(refused(&app.sign_in_with("google", &bad).await));
    }
    // the fourth is not even looked at, good or bad
    for token in [&bad, &google("g-1")] {
        let r = app.sign_in_with("google", token).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::TOO_MANY_REQUESTS, "rate_limited")
        );
        assert!(r.headers.contains_key(header::RETRY_AFTER));
    }
    // another address is not held back by it, and a success there counts against nobody
    let elsewhere = "198.51.100.20:40000".parse().unwrap();
    let body = json!({"provider": "google", "id_token": google("g-1"), "nonce": NONCE});
    let r = app
        .call_from(elsewhere, Method::POST, "/auth/provider", None, Some(body))
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    // nor are the password logins of the limited address
    app.token("anna").await;
}
