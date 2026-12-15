//! The service refuses a database whose Django migrations are not the ones the models were
//! generated from (`ensure_schema`).

use std::time::Duration;

use django_orm_bridge::BridgeError;
use family_todo_api::{StartupError, connect};

use crate::support::{TestDb, manage};

#[tokio::test]
async fn refuses_a_database_with_a_missing_migration() {
    let db = TestDb::migrated().await;
    // Django unapplies the last migration of todos
    manage(&db.name, &["migrate", "todos", "0001", "--no-input"], &[]).await;

    match connect(&db.url()).await {
        Err(StartupError::Schema(BridgeError::Schema {
            missing,
            unexpected,
        })) => {
            assert_eq!(missing, ["todos.0002_db_defaults_and_plain_ordering"]);
            assert!(unexpected.is_empty());
        }
        Err(other) => panic!("unexpected error: {other}"),
        Ok(_) => panic!("connected to a database with a missing migration"),
    }

    // the binary does not start on it
    let mut server = tokio::process::Command::new(env!("CARGO_BIN_EXE_family-todo-api"))
        .env("DATABASE_URL", db.url())
        .env("BIND", "127.0.0.1:0")
        .env("RUST_LOG", "family_todo_api=info")
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let status = tokio::time::timeout(Duration::from_secs(30), server.wait())
        .await
        .expect("the service started on a database with a missing migration")
        .unwrap();
    assert!(!status.success());
    let mut out = String::new();
    tokio::io::AsyncReadExt::read_to_string(&mut server.stdout.take().unwrap(), &mut out)
        .await
        .unwrap();
    assert!(
        out.contains("refusing to start") && out.contains("todos.0002"),
        "{out}"
    );
}

#[tokio::test]
async fn refuses_a_database_django_never_migrated() {
    let db = TestDb::empty().await;
    assert!(matches!(
        connect(&db.url()).await,
        Err(StartupError::Schema(BridgeError::NoMigrationsTable))
    ));
}

/// What the Rust side repeats of Django by hand (bridge 0.4 does not carry it): the lifetime of
/// an invitation, the roles, the organiser's role, the outbox's kind, the shape of a link token.
#[tokio::test]
async fn the_constants_repeated_by_hand_are_djangos() {
    use family_todo_models::families::invitation::custom::LIFETIME_DAYS;

    let db = TestDb::migrated().await;
    let made = crate::support::django(&db.name, serde_json::json!([{"op": "contract"}])).await;
    let django = &made.values[0];
    assert_eq!(django["invitation_lifetime_days"], LIFETIME_DAYS as f64);
    let mut roles = family_todo_api::policy::ROLES.to_vec();
    roles.sort_unstable();
    assert_eq!(django["roles"], serde_json::json!(roles));
    assert_eq!(
        django["organiser_role"],
        family_todo_api::policy::ORGANISER_ROLE
    );
    assert_eq!(
        django["email_kind"],
        family_todo_api::routes::invitations::EMAIL_KIND
    );
    assert_eq!(
        django["token_chars"],
        family_todo_api::auth::token::TOKEN_CHARS
    );
}
