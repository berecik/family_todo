//! `POST /auth/login`: success, and refusals that cannot be told apart.

use std::sync::atomic::Ordering;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use chrono::{DateTime, TimeDelta, Utc};
use family_todo_api::auth::password::CURRENT_DJANGO_ITERATIONS;
use family_todo_api::auth::token;
use family_todo_models::accounts::auth_token;
use serde_json::{Value, json};

use crate::support::{TestApp, new_password};

#[tokio::test]
async fn login_gives_a_token_stored_only_as_its_hash_and_bound_to_the_password() {
    let app = TestApp::start().await;
    let r = app.login_as("anna", &app.world.passwords["anna"]).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(r.headers[header::CACHE_CONTROL], "no-store");
    let keys: Vec<&String> = r.body.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["expires", "token"]);

    let token = r.body["token"].as_str().unwrap();
    assert!(token::looks_like_token(token), "{token}");
    let expires: DateTime<Utc> = r.body["expires"].as_str().unwrap().parse().unwrap();
    let ttl = expires - Utc::now();
    assert!(ttl > TimeDelta::days(30) - TimeDelta::minutes(1) && ttl <= TimeDelta::days(30));

    // the row: the token's SHA-256, never the token; Django's defaults filled `created`
    let rows = auth_token::Model::objects(app.store())
        .to_vec()
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.user_id, app.world.user("anna"));
    // secrets: read by the store (`Some`), never in the JSON form
    let token_hash = row.token_hash.as_deref().expect("the store reads secrets");
    assert_eq!(token_hash, token::token_hash(token));
    assert_ne!(token_hash, token);
    assert!(row.last_used.is_none());
    assert!((Utc::now() - row.created.to_utc()).num_seconds().abs() < 60);
    assert_eq!(row.expires.to_utc(), expires);

    // the fingerprint is the one Django computes: AuthToken.fingerprint_of(user)
    let made = app
        .django(json!([{"op": "tokens", "username": "anna"}]))
        .await;
    let django = &made.values[0];
    assert_eq!(django["tokens"][0]["fingerprint"], django["fingerprint"]);
    assert_eq!(django["tokens"][0]["valid"], true);
    assert!(
        row.password_fingerprint.is_some(),
        "the store read the secret"
    );
    assert_eq!(
        row.password_fingerprint.as_deref(),
        django["fingerprint"].as_str()
    );

    // and it works
    let me = app.call(Method::GET, "/me", Some(token), None).await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.body["user"]["username"], "anna");
}

/// Wrong password, unknown user, inactive user, unusable password, a hasher the service does not
/// support, malformed hashes: the same status and body, and the same work (one PBKDF2 run, real
/// or dummy, counted by the service).
#[tokio::test]
async fn every_refusal_looks_the_same_and_does_the_same_work() {
    let app = TestApp::start().await;
    let erin_password = new_password();
    let (gina, hugo, ivan) = (new_password(), new_password(), new_password());
    app.django(json!([
        {"op": "user", "username": "erin", "password": erin_password, "iterations": 1000, "active": false},
        {"op": "user", "username": "fred", "password": null},
        {"op": "user", "username": "gina", "password": gina, "iterations": 1000},
        {"op": "store_password", "username": "gina",
         "value": "argon2$argon2id$v=19$m=102400,t=2,p=8$c29tZXNhbHQ$Zm9vYmFyYmF6cXV4cXV1eA"},
        {"op": "user", "username": "hugo", "password": hugo, "iterations": 1000},
        {"op": "store_password", "username": "hugo", "value": "pbkdf2_sha256$1000$salt$not-base64"},
        {"op": "user", "username": "ivan", "password": ivan, "iterations": 1000},
        {"op": "store_password", "username": "ivan",
         "value": "pbkdf2_sha256$999999999999$salt$Ja730/3PvAVIEeMB2cAvpe/sLE4qsHOhJF2cTv/kqps="},
    ]))
    .await;
    let current = u64::from(CURRENT_DJANGO_ITERATIONS);
    let wrong = app.login_as("anna", "not-her-password").await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        wrong.body,
        json!({"error": {"code": "invalid_credentials", "message": "invalid username or password"}})
    );
    // anna's hash has 1000 rounds: those, then a dummy run up to Django's current count
    assert_eq!(work(&app), (1, 1000, current - 1000));

    let attempts: [(&str, &str, &str); 7] = [
        ("unknown user", "nobody", "whatever"),
        ("inactive user, right password", "erin", &erin_password),
        ("unusable password", "fred", "whatever"),
        ("unsupported hasher", "gina", &gina),
        ("malformed hash", "hugo", &hugo),
        ("iteration count above the cap", "ivan", &ivan),
        ("empty user name", "", "whatever"),
    ];
    for (case, username, password) in attempts {
        let before = work(&app);
        let r = app.login_as(username, password).await;
        assert_eq!(r.status, wrong.status, "{case}");
        assert_eq!(r.body, wrong.body, "{case}");
        let after = work(&app);
        assert_eq!(
            (after.0 - before.0, after.1 - before.1, after.2 - before.2),
            (1, 0, current),
            "{case}: a dummy run at Django's current count, nothing else"
        );
    }
    assert_eq!(
        auth_token::Model::objects(app.store())
            .count()
            .await
            .unwrap(),
        0
    );
}

/// (attempts, real rounds, dummy rounds) so far.
fn work(app: &TestApp) -> (u64, u64, u64) {
    let c = &app.state.counters;
    (
        c.attempts.load(Ordering::Relaxed),
        c.real_iterations.load(Ordering::Relaxed),
        c.dummy_iterations.load(Ordering::Relaxed),
    )
}

#[tokio::test]
async fn a_success_does_the_same_work_as_a_refusal() {
    let app = TestApp::start().await;
    let current = u64::from(CURRENT_DJANGO_ITERATIONS);
    let password = new_password();
    // set_password: Django's default hasher and iteration count
    app.django(json!([{"op": "set_password", "username": "dora", "password": password}]))
        .await;
    let r = app.login_as("dora", &password).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(work(&app), (1, current, 0));
    // a hash with fewer rounds (the test users': 1000) is topped up with a dummy run
    let r = app.login_as("anna", &app.world.passwords["anna"]).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(work(&app), (2, current + 1000, current - 1000));
}

#[tokio::test]
async fn login_bodies_are_checked() {
    let app = TestApp::start().await;
    let post = |body: &str, content_type: Option<&str>| {
        let mut r = Request::builder().method(Method::POST).uri("/auth/login");
        if let Some(ct) = content_type {
            r = r.header(header::CONTENT_TYPE, ct);
        }
        r.body(Body::from(body.to_owned())).unwrap()
    };
    let json_type = Some("application/json");

    let r = app.send(post(r#"{"username": "anna"}"#, json_type)).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::UNPROCESSABLE_ENTITY, "invalid_body")
    );
    let r = app
        .send(post(
            r#"{"username": "anna", "password": "x", "otp": "1"}"#,
            json_type,
        ))
        .await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::UNPROCESSABLE_ENTITY, "invalid_body")
    );
    assert!(
        r.body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unknown field")
    );
    let r = app.send(post("{not json", json_type)).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::BAD_REQUEST, "invalid_json")
    );
    let r = app
        .send(post(r#"{"username": "a", "password": "b"}"#, None))
        .await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_media_type")
    );
    let huge = json!({"username": "anna", "password": "x".repeat(20_000)}).to_string();
    let r = app.send(post(&huge, json_type)).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large")
    );
    // longer than the service accepts, within the body limit: refused like any wrong password
    let r = app.login_as("anna", &"x".repeat(5000)).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::UNAUTHORIZED, "invalid_credentials")
    );
    let r = app.login_as(&"a".repeat(151), "x").await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::UNAUTHORIZED, "invalid_credentials")
    );
    let r = app.login_as("nul\u{0}name", "x").await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::UNAUTHORIZED, "invalid_credentials")
    );
    assert_eq!(
        r.body["error"]["message"],
        Value::from("invalid username or password")
    );
}
