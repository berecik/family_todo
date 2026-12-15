//! The provider against the real stack (PostgreSQL, the Django seed, the Rust service), with the
//! real transport. Run through `front/scripts/with-stack.sh` (`make front-test-stack`), which
//! gives FRONT_API_URL, DEMO_USER and DEMO_PASSWORD.

use family_todo_front::error::ErrorKind;
use family_todo_front::provider::Provider;

fn env(name: &str) -> String {
    std::env::var(name)
        .unwrap_or_else(|_| panic!("{name} is not set: run through front/scripts/with-stack.sh"))
}

#[tokio::test]
#[ignore = "needs the running stack: front/scripts/with-stack.sh"]
async fn the_provider_on_the_real_stack() {
    let (url, user, password) = (env("FRONT_API_URL"), env("DEMO_USER"), env("DEMO_PASSWORD"));

    let provider = Provider::open(url.clone()).unwrap();
    let refused = provider
        .login(user.clone(), "not the password".into())
        .await
        .unwrap_err();
    assert_eq!(refused.kind, ErrorKind::InvalidCredentials);

    let session = provider.login(user.clone(), password).await.unwrap();
    assert_eq!(session.user.username, user);
    let families = provider.families().await.unwrap();
    assert_eq!(families.len(), 1);
    assert_eq!(families[0].name, "Demo family");

    // Django's seed, in TodoList.Meta.ordering, with the database's open_count
    let lists = provider.lists(families[0].id).await.unwrap();
    let shown: Vec<(&str, i64)> = lists
        .iter()
        .map(|l| (l.title.as_str(), l.open_count))
        .collect();
    assert_eq!(shown, [("Chores", 2), ("Groceries", 3)]);
    let groceries = lists[1].id;
    let labels = |todos: &[family_todo_front::views::Todo]| {
        todos.iter().map(|t| t.label.clone()).collect::<Vec<_>>()
    };
    let todos = provider.todos(groceries).await.unwrap();
    assert_eq!(labels(&todos), ["Milk", "Bread", "Apples"]);
    // Apples is assigned to demo_dad: the generated member says so
    assert_eq!(
        todos.iter().map(|t| t.is_assigned).collect::<Vec<_>>(),
        [false, false, true]
    );

    // add (Django's defaults through the service), complete, rename, delete
    let eggs = provider
        .add_todo(groceries, "  Eggs ".into())
        .await
        .unwrap();
    assert_eq!((eggs.title.as_str(), eggs.done), ("Eggs", false));
    assert_eq!(
        provider.lists(families[0].id).await.unwrap()[1].open_count,
        4
    );
    let done = provider.set_todo_done(todos[0].id, true).await.unwrap();
    assert_eq!(done.label, "✓ Milk");
    assert_ne!(done.updated, todos[0].updated, "auto_now is the service's");
    assert_eq!(
        labels(&provider.todos(groceries).await.unwrap()),
        ["Bread", "Apples", "Eggs", "✓ Milk"]
    );
    assert_eq!(
        provider.lists(families[0].id).await.unwrap()[1].open_count,
        3
    );
    let renamed = provider
        .rename_todo(eggs.id, "Six eggs".into())
        .await
        .unwrap();
    assert_eq!(renamed.label, "Six eggs");
    let too_long = provider
        .rename_todo(eggs.id, "x".repeat(201))
        .await
        .unwrap_err();
    assert_eq!(too_long.kind, ErrorKind::Refused);
    assert!(
        too_long.message.contains("1 to 200 characters"),
        "{}",
        too_long.message
    );
    provider.delete_todo(eggs.id).await.unwrap();
    assert_eq!(
        provider.delete_todo(eggs.id).await.unwrap_err().kind,
        ErrorKind::NotFound
    );

    // a second provider with the kept token sees what the first wrote
    let other = Provider::open(url.clone()).unwrap();
    other.resume(session.token.clone()).await.unwrap();
    assert_eq!(
        labels(&other.todos(groceries).await.unwrap()),
        ["Bread", "Apples", "✓ Milk"]
    );

    // logout deletes the token at the service: the kept one is dead
    provider.logout().await.unwrap();
    assert_eq!(
        other.refresh().await.unwrap_err().kind,
        ErrorKind::Unauthorized
    );
    assert_eq!(
        other.resume(session.token).await.unwrap_err().kind,
        ErrorKind::Unauthorized
    );
}

#[tokio::test]
async fn a_service_that_is_not_there_is_unavailable() {
    // a port nothing listens on
    let provider = Provider::open("http://127.0.0.1:9".into()).unwrap();
    let error = provider
        .login("demo_mom".into(), "whatever".into())
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unavailable);
}

/// The platform's own rules against clear text (iOS ATS, Android's cleartext policy) do not see
/// the Rust client, so the provider keeps them: off this machine, https only.
#[test]
fn a_password_is_never_sent_in_clear_text_off_this_machine() {
    for refused in [
        "http://todo.example",
        "http://192.168.1.20:8088",
        "ftp://todo.example",
        "todo.example",
    ] {
        let error = Provider::open(refused.into())
            .err()
            .unwrap_or_else(|| panic!("{refused} was taken"));
        assert_eq!(error.kind, ErrorKind::Internal, "{refused}");
        assert!(error.detail.contains("https"), "{}", error.detail);
    }
    for taken in [
        "https://todo.example/api",
        "http://127.0.0.1:8088",
        "http://localhost:8088",
        "http://[::1]:8088",
        "http://10.0.2.2:8088", // an Android emulator's name for its host
    ] {
        assert!(Provider::open(taken.into()).is_ok(), "{taken}");
    }
}
