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
    manage(&db.name, &["migrate", "todos", "0004", "--no-input"], &[]).await;

    match connect(&db.url()).await {
        Err(StartupError::Schema(BridgeError::Schema {
            missing,
            unexpected,
        })) => {
            assert_eq!(missing, ["todos.0005_unassign_when_a_membership_ends"]);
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
        out.contains("refusing to start") && out.contains("todos.0005"),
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

/// What the Rust side repeats of Django by hand (bridge 0.5.1 does not carry it): the lifetime of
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

/// The title rule is Django's (`backend/todos/titles.py`); `clean_title` in the generated
/// crate's custom file repeats it by hand for the fronts. Both, and the database's constraints,
/// on the same titles: every code point up to U+3100 (and the byte order mark) alone, at an
/// end and inside a word, and the cases of the review.
#[tokio::test]
async fn the_title_rule_repeated_by_hand_is_djangos() {
    use family_todo_models::todos::todo::custom::clean_title;

    let db = TestDb::migrated().await;
    let ranges = [(1u32, 0x3100u32), (0xfeff, 0xfeff)];
    let titles: Vec<String> = [
        "Milk",
        "  Milk ",
        "Milk\u{a0}",
        "\u{a0}",
        "\u{200b}",
        " \u{200b}\u{feff}\u{202e} ",
        "a\u{200b}\u{202e}b",
        "\u{1f468}\u{200d}\u{1f469}",
        "",
        "   ",
        "\u{1f}Milk\u{1c}",
    ]
    .iter()
    .map(|t| t.to_string())
    .chain([200, 201].map(|n| "é".repeat(n)))
    .chain([
        format!(" {} ", "x".repeat(200)),
        format!("{}{}", '\u{a0}', "x".repeat(201)),
    ])
    .collect();
    // what the database takes as it is: only what cleaning leaves unchanged and accepts
    let stored = [
        "Milk",
        " Milk",
        "Milk\u{a0}",
        "\u{2003}Milk",
        "\u{200b}",
        "\u{ad}\u{feff}",
        "a\u{200b}b",
        "a\u{a0}b",
        "a\tb",
        "a\u{85}b",
        "a\u{7f}b",
        "\u{1c}a",
        "",
        "\u{3000}",
    ];
    let made = crate::support::django(
        &db.name,
        serde_json::json!([{"op": "titles", "ranges": ranges, "titles": titles, "stored": stored}]),
    )
    .await;
    let django = made.values[0]["answers"].as_array().unwrap();
    let mut probes = Vec::new();
    for (first, last) in ranges {
        for c in (first..=last).filter_map(char::from_u32) {
            probes.extend([
                format!("{c}"),
                format!("{c}a"),
                format!("a{c}"),
                format!("a{c}b"),
            ]);
        }
    }
    probes.extend(titles);
    assert_eq!(probes.len(), django.len());
    let mut refused = 0;
    for (typed, answer) in probes.iter().zip(django) {
        let (cleaned, problem) = (answer[0].as_str().unwrap(), answer[1].as_str());
        match clean_title(typed) {
            Ok(title) => assert_eq!((title.as_str(), None), (cleaned, problem), "{typed:?}"),
            Err(why) => {
                refused += 1;
                assert_eq!(Some(why.to_string().as_str()), problem, "{typed:?}");
            }
        }
    }
    assert!(
        refused > 200 && refused < probes.len() / 2,
        "{refused} refused"
    );
    for (typed, taken) in stored
        .iter()
        .zip(made.values[0]["stored"].as_array().unwrap())
    {
        let unchanged = clean_title(typed).is_ok_and(|title| title == *typed);
        assert_eq!(
            taken.as_bool(),
            Some(unchanged),
            "the database and {typed:?}"
        );
    }
}
