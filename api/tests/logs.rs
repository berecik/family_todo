//! Review of Task 18 (M2): what the service logs carries no token, no token's hash, no password,
//! no value of a row, and no text of the database: its lines are captured while it refuses
//! tokens, a password and a value, and serves a request.
//!
//! A test binary of its own (review of Task 19, M2): the capture is the process's global
//! subscriber, which no other test shares, so the test does not depend on which tests run
//! beside it or in what order.

#[path = "api/idp.rs"]
#[allow(dead_code)]
mod idp;
#[path = "api/support.rs"]
#[allow(dead_code)]
mod support;

use std::io::Write;
use std::sync::{Arc, Mutex};

use django_orm_bridge::remote::protocol::{DATA_SUBPROTOCOL, token_subprotocol};
use family_todo_api::auth::token;
use serde_json::json;

use crate::support::TestApp;

/// Where the captured lines go.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Captured;

    fn make_writer(&'a self) -> Captured {
        self.clone()
    }
}

#[tokio::test]
async fn the_logs_carry_no_token_no_password_no_row_and_no_database_text() {
    let captured = Captured::default();
    // the service's own lines and its libraries', at their most talkative, from every thread
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::{Layer, fmt};
    let layer = fmt::layer()
        .with_writer(captured.clone())
        .with_ansi(false)
        .with_filter(family_todo_api::log_filter(Some(
            "family_todo_api=trace,tower_http=trace,django_orm_bridge=trace",
        )));
    tracing::subscriber::set_global_default(tracing_subscriber::registry().with(layer))
        .expect("the only subscriber of this test binary");

    let app = TestApp::start().await;
    let wrong_password = "WRONG-pass-of-tests-logs-rs";
    assert!(
        !app.login_as("anna", wrong_password)
            .await
            .status
            .is_success()
    );
    let unknown = token::new_token();
    // a token the service does not know: by the header, and as a page's subprotocol
    let bearer = format!("Bearer {unknown}");
    assert!(app.upgrade(&[("Authorization", &bearer)]).await.is_err());
    let url = app.ws_url().await;
    let entry = token_subprotocol(&unknown);
    let page = django_orm_bridge::remote::tokio::connect_with_protocols(
        &url,
        [],
        [DATA_SUBPROTOCOL, &entry],
    )
    .await;
    drop(page);
    // a token it knows: a value the database refuses, and a read
    let anna = app.token("anna").await;
    let mut raw = app.raw(&anna).await;
    let title = " SECRET-TITLE-of-tests-logs-rs ";
    let refused = raw
        .ask(
            "insert",
            json!({"model": "todos.Todo", "new": {"list_id": app.world.list("Groceries"), "title": title}}),
        )
        .await
        .unwrap_err();
    assert_eq!(refused["kind"], "constraint", "{refused}");
    raw.ask("list", json!({"model": "todos.Todo", "query": {}}))
        .await
        .unwrap();
    drop(raw);
    // what the connections log as they end
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    let logged = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    assert!(
        logged.contains("family_todo_api"),
        "nothing was captured:\n{logged}"
    );
    for secret in [
        unknown.as_str(),
        &token::token_hash(&unknown),
        &anna,
        &token::token_hash(&anna),
        entry.as_str(),
        wrong_password,
        "SECRET-TITLE",
        app.world.passwords["anna"].as_str(),
    ] {
        assert!(!logged.contains(secret), "logged: {secret}\n{logged}");
    }
    for database_text in ["SELECT", "INSERT", "violates", "todos_todo", "auth_user"] {
        assert!(
            !logged.contains(database_text),
            "logged: {database_text}\n{logged}"
        );
    }
}
