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
