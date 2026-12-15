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

    // Django's seed (seed_demo), in TodoList.Meta.ordering, with the database's open_count:
    // Groceries has three todos and two of them open.
    let lists = provider.lists(families[0].id).await.unwrap();
    let shown: Vec<(&str, i64)> = lists
        .iter()
        .map(|l| (l.title.as_str(), l.open_count))
        .collect();
    assert_eq!(shown, [("Chores", 2), ("Groceries", 2)]);
    let groceries = lists[1].id;
    let labels = |todos: &[family_todo_front::views::Todo]| {
        todos.iter().map(|t| t.label.clone()).collect::<Vec<_>>()
    };
    // Todo.Meta.ordering: open before done, a due date before none; Django's label marks Milk
    let todos = provider.todos(groceries).await.unwrap();
    assert_eq!(labels(&todos), ["Bread", "Apples", "✓ Milk"]);
    assert!(todos[0].due.is_some() && todos[1].due.is_none());
    // Apples is assigned to demo_dad: the generated member says so
    assert_eq!(
        todos.iter().map(|t| t.is_assigned).collect::<Vec<_>>(),
        [false, true, false]
    );

    // add (Django's defaults through the service), complete, rename, delete
    let eggs = provider
        .add_todo(groceries, "  Eggs ".into())
        .await
        .unwrap();
    assert_eq!((eggs.title.as_str(), eggs.done), ("Eggs", false));
    assert_eq!(
        provider.lists(families[0].id).await.unwrap()[1].open_count,
        3
    );
    let bread = &todos[0];
    let done = provider.set_todo_done(bread.id, true).await.unwrap();
    assert_eq!(done.label, "✓ Bread");
    assert_ne!(done.updated, bread.updated, "auto_now is the service's");
    assert_eq!(
        labels(&provider.todos(groceries).await.unwrap()),
        ["Apples", "Eggs", "✓ Bread", "✓ Milk"]
    );
    assert_eq!(
        provider.lists(families[0].id).await.unwrap()[1].open_count,
        2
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

    // The seed's second family: its member sees it and nothing of the first, and the first
    // family's member cannot reach it, as if it were not there.
    let neighbour = Provider::open(url.clone()).unwrap();
    neighbour
        .login("demo_neighbour".into(), env("DEMO_PASSWORD"))
        .await
        .unwrap();
    let theirs = neighbour.families().await.unwrap();
    assert_eq!(
        theirs.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
        ["Demo neighbours"]
    );
    let garden = neighbour.lists(theirs[0].id).await.unwrap();
    assert_eq!(
        garden.iter().map(|l| l.title.as_str()).collect::<Vec<_>>(),
        ["Garden"]
    );
    assert_eq!(
        provider.lists(theirs[0].id).await.unwrap_err().kind,
        ErrorKind::NotFound
    );
    assert_eq!(
        provider.todos(garden[0].id).await.unwrap_err().kind,
        ErrorKind::NotFound
    );
    let rake = neighbour.todos(garden[0].id).await.unwrap()[0].id;
    assert_eq!(
        provider.set_todo_done(rake, true).await.unwrap_err().kind,
        ErrorKind::NotFound
    );
    assert!(!neighbour.todos(garden[0].id).await.unwrap()[0].done);
    neighbour.logout().await.unwrap();

    // a second provider with the kept token sees what the first wrote
    let other = Provider::open(url.clone()).unwrap();
    other.resume(session.token.clone()).await.unwrap();
    assert_eq!(
        labels(&other.todos(groceries).await.unwrap()),
        ["Apples", "✓ Bread", "✓ Milk"]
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
