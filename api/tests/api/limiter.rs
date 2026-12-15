//! The login limiter: failed logins per (user name, address) and per address; never per user
//! name alone, so nobody can lock a user out from elsewhere.

use std::net::SocketAddr;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use family_todo_api::config::{LOGIN_FAILURES_PER_ADDRESS, LOGIN_FAILURES_PER_PAIR, RateLimit};
use serde_json::json;

use std::sync::atomic::Ordering;

use crate::support::{Response, TestApp};

fn addr(last: u8) -> SocketAddr {
    SocketAddr::from(([198, 51, 100, last], 40000))
}

async fn login_from(app: &TestApp, from: SocketAddr, username: &str, password: &str) -> Response {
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
async fn failures_from_one_address_do_not_lock_the_user_out_elsewhere() {
    let app = TestApp::start().await;
    let (a, b) = (addr(1), addr(2));
    for _ in 0..LOGIN_FAILURES_PER_PAIR {
        assert_eq!(
            login_from(&app, a, "anna", "wrong").await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    // from A, anna is limited, even with the right password
    let r = login_from(&app, a, "anna", &app.world.passwords["anna"]).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited")
    );
    let retry: u64 = r.headers[header::RETRY_AFTER]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((280..=300).contains(&retry), "{retry}");
    // from B she logs in
    let r = login_from(&app, b, "anna", &app.world.passwords["anna"]).await;
    assert_eq!(r.status, StatusCode::OK);
    // and from A another user still may (the address allows more failures than one pair)
    assert_eq!(
        login_from(&app, a, "ben", &app.world.passwords["ben"])
            .await
            .status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn an_address_is_limited_for_every_user_name() {
    let app = TestApp::start().await;
    for i in 0..LOGIN_FAILURES_PER_ADDRESS {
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
async fn a_success_resets_the_pair() {
    let app = TestApp::start_with(RateLimit {
        per_pair: 3,
        ..RateLimit::default()
    })
    .await;
    let password = app.world.passwords["anna"].clone();
    for _ in 0..2 {
        assert_eq!(
            login_from(&app, addr(1), "anna", "wrong").await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        login_from(&app, addr(1), "anna", &password).await.status,
        StatusCode::OK
    );
    // three more failures are allowed again before the limit
    for _ in 0..3 {
        assert_eq!(
            login_from(&app, addr(1), "anna", "wrong").await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        login_from(&app, addr(1), "anna", &password).await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[tokio::test]
async fn the_limit_recovers_after_its_window() {
    let app = TestApp::start_with(RateLimit {
        per_pair: 2,
        window: Duration::from_secs(3),
        ..RateLimit::default()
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
    let retry: u64 = r.headers[header::RETRY_AFTER]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=3).contains(&retry), "{retry}");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        login_from(&app, addr(1), "anna", &password).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn without_a_client_address_one_global_bucket_counts() {
    let app = TestApp::start_with(RateLimit {
        unknown_address: 2,
        ..RateLimit::default()
    })
    .await;
    let login = |username: &str, password: &str| {
        // no ConnectInfo: the server does not know the address
        Request::builder()
            .method(Method::POST)
            .uri("/auth/login")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({"username": username, "password": password}).to_string(),
            ))
            .unwrap()
    };
    for name in ["x", "y"] {
        assert_eq!(
            app.send_unaddressed(login(name, "wrong")).await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    let r = app
        .send_unaddressed(login("ben", &app.world.passwords["ben"]))
        .await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    // a known address is not in that bucket
    assert_eq!(
        login_from(&app, addr(3), "ben", &app.world.passwords["ben"])
            .await
            .status,
        StatusCode::OK
    );
}

/// Parallel attempts reserve their slot before the password is verified: far more requests than
/// the limit, at once, and at most the limit reach the PBKDF2 verification.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn parallel_attempts_cannot_overrun_the_limit() {
    let app = TestApp::start().await;
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..50 {
        let router = app.router();
        tasks.spawn(async move {
            let mut request = Request::builder()
                .method(Method::POST)
                .uri("/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"username": "anna", "password": "wrong"}).to_string(),
                ))
                .unwrap();
            request
                .extensions_mut()
                .insert(axum::extract::ConnectInfo(addr(1)));
            tower::ServiceExt::oneshot(router, request)
                .await
                .unwrap()
                .status()
        });
    }
    let statuses = tasks.join_all().await;
    let refused = statuses
        .iter()
        .filter(|s| **s == StatusCode::UNAUTHORIZED)
        .count();
    let limited = statuses
        .iter()
        .filter(|s| **s == StatusCode::TOO_MANY_REQUESTS)
        .count();
    assert_eq!(
        (refused, limited),
        (
            LOGIN_FAILURES_PER_PAIR as usize,
            50 - LOGIN_FAILURES_PER_PAIR as usize
        )
    );
    let verified = app
        .state
        .counters
        .attempts
        .load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(verified, u64::from(LOGIN_FAILURES_PER_PAIR));
}

/// Failures for one name from many addresses never block it, but slow every login for it down,
/// a right password included.
#[tokio::test]
async fn failures_from_everywhere_slow_the_account_down_without_locking_it() {
    let app = TestApp::start_with(RateLimit {
        account_threshold: 2,
        account_step: Duration::from_millis(300),
        account_max_delay: Duration::from_millis(600),
        ..RateLimit::default()
    })
    .await;
    let password = app.world.passwords["anna"].clone();
    for i in 0..5 {
        assert_eq!(
            login_from(&app, addr(100 + i), "anna", "wrong")
                .await
                .status,
            StatusCode::UNAUTHORIZED
        );
    }
    // 5 failures, 3 over the threshold: 900 ms, capped at 600 ms; right or wrong alike
    let slowed = || {
        let c = &app.state.counters;
        (
            c.slowed.load(Ordering::Relaxed),
            c.slowed_ms.load(Ordering::Relaxed),
        )
    };
    assert_eq!(
        slowed(),
        (2, 900),
        "the 4th and 5th attempts saw 3 and 4 failures: 300 + 600 ms"
    );
    assert_eq!(
        login_from(&app, addr(150), "anna", &password).await.status,
        StatusCode::OK
    );
    assert_eq!(
        slowed(),
        (3, 1500),
        "a right password is held back too, 600 ms"
    );
    assert_eq!(
        login_from(&app, addr(151), "anna", "wrong").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(slowed(), (4, 2100));
    // another user is not slowed down by it
    assert_eq!(
        login_from(&app, addr(152), "ben", &app.world.passwords["ben"])
            .await
            .status,
        StatusCode::OK
    );
    assert_eq!(slowed(), (4, 2100));
}

/// The reviewer's probe 1: logins whose clients hang up right after sending them. The hashing
/// permit stays with the PBKDF2 run until it ends, so running hashes never exceed the permits,
/// and the attempts whose hash started are still counted by the limiter.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dropped_logins_never_run_more_hashes_than_permits() {
    let permits = 2;
    let app = TestApp::start_custom(
        RateLimit {
            per_pair: 5,
            ..RateLimit::default()
        },
        Some(permits),
    )
    .await;
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let router = app.router();
        tasks.push(tokio::spawn(async move {
            let mut request = Request::builder()
                .method(Method::POST)
                .uri("/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"username": "anna", "password": "wrong"}).to_string(),
                ))
                .unwrap();
            request
                .extensions_mut()
                .insert(axum::extract::ConnectInfo(addr(1)));
            tower::ServiceExt::oneshot(router, request)
                .await
                .unwrap()
                .status()
        }));
    }
    // the clients hang up once the first hashes have started
    let counters = app.state.counters.clone();
    while counters.hashing_now.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    for task in &tasks {
        task.abort();
    }
    // the hashes that started run to their end, holding their permits
    while app.state.hashing.available_permits() < permits {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let hashed = counters.attempts.load(Ordering::SeqCst);
    assert!(
        hashed >= 1 && hashed <= permits as u64,
        "{hashed} hashes for {permits} permits"
    );
    assert!(counters.hashing_max.load(Ordering::SeqCst) <= permits as u64);
    assert_eq!(
        app.state.login_queue.available_permits(),
        permits * 4,
        "every place given back"
    );
    // the dropped attempts that hashed count as failures; those dropped while waiting do not
    for _ in 0..(5 - hashed) {
        assert_eq!(
            login_from(&app, addr(1), "anna", "wrong").await.status,
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        login_from(&app, addr(1), "anna", "wrong").await.status,
        StatusCode::TOO_MANY_REQUESTS
    );
}

/// More logins at once than the queue holds: the rest are answered 503 at once, and no more
/// hashes run than there are permits.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_full_login_queue_answers_503() {
    let app = TestApp::start_custom(RateLimit::default(), Some(1)).await;
    let mut tasks = tokio::task::JoinSet::new();
    for i in 0..20u8 {
        let router = app.router();
        tasks.spawn(async move {
            let mut request = Request::builder()
                .method(Method::POST)
                .uri("/auth/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"username": format!("u{i}"), "password": "x"}).to_string(),
                ))
                .unwrap();
            request
                .extensions_mut()
                .insert(axum::extract::ConnectInfo(addr(i)));
            let response = tower::ServiceExt::oneshot(router, request).await.unwrap();
            (
                response.status(),
                response.headers().get(header::RETRY_AFTER).cloned(),
            )
        });
    }
    let answers = tasks.join_all().await;
    let busy: Vec<_> = answers
        .iter()
        .filter(|(s, _)| *s == StatusCode::SERVICE_UNAVAILABLE)
        .collect();
    let refused = answers
        .iter()
        .filter(|(s, _)| *s == StatusCode::UNAUTHORIZED)
        .count();
    assert!(!busy.is_empty(), "{answers:?}");
    assert!(busy.iter().all(|(_, retry)| retry.is_some()));
    assert_eq!(refused + busy.len(), 20);
    assert!(refused >= family_todo_api::MAX_QUEUED_LOGINS_PER_PERMIT);
    assert_eq!(app.state.counters.hashing_max.load(Ordering::SeqCst), 1);
}
