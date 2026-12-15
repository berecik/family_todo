//! The login limiter: 429 with `Retry-After` after the limit, per user name and per address.

use std::net::SocketAddr;
use std::time::Duration;

use axum::http::{Method, StatusCode, header};
use family_todo_api::config::{LOGIN_ATTEMPTS, RateLimit};
use serde_json::json;

use crate::support::TestApp;

fn addr(last: u8) -> SocketAddr {
    SocketAddr::from(([198, 51, 100, last], 40000))
}

async fn login_from(
    app: &TestApp,
    from: SocketAddr,
    username: &str,
    password: &str,
) -> crate::support::Response {
    app.call_from(
        from,
        Method::POST,
        "/auth/login",
        None,
        Some(json!({"username": username, "password": password})),
    )
    .await
}

#[tokio::test]
async fn a_user_name_is_limited_from_any_address() {
    let app = TestApp::start().await;
    for i in 0..LOGIN_ATTEMPTS {
        let r = login_from(&app, addr(i as u8), "anna", "wrong").await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
    // even the right password, from a new address
    let r = login_from(&app, addr(200), "anna", &app.world.passwords["anna"]).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited")
    );
    let retry: u64 = r.headers[header::RETRY_AFTER]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((295..=300).contains(&retry), "{retry}");
    // another user is not limited
    assert_eq!(
        login_from(&app, addr(201), "ben", &app.world.passwords["ben"])
            .await
            .status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn an_address_is_limited_for_any_user_name() {
    let app = TestApp::start().await;
    for i in 0..LOGIN_ATTEMPTS {
        let r = login_from(&app, addr(7), &format!("guess{i}"), "wrong").await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    }
    let r = login_from(&app, addr(7), "ben", &app.world.passwords["ben"]).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert!(r.headers.contains_key(header::RETRY_AFTER));
    assert_eq!(
        login_from(&app, addr(8), "ben", &app.world.passwords["ben"])
            .await
            .status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn the_limit_recovers_after_its_window() {
    let app = TestApp::start_with(RateLimit {
        attempts: 2,
        window: Duration::from_secs(1),
    })
    .await;
    let password = app.world.passwords["anna"].clone();
    for _ in 0..2 {
        assert_eq!(
            login_from(&app, addr(1), "anna", "wrong").await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    let r = login_from(&app, addr(1), "anna", &password).await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r.headers[header::RETRY_AFTER], "1");
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(
        login_from(&app, addr(1), "anna", &password).await.status,
        StatusCode::OK
    );
}
