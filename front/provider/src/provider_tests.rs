//! The provider end to end, against the stand-in service of `testing`.

use django_orm_bridge::{Store, StoreError};
use family_todo_models::todos::todo::{self, TodoLike};

use crate::app;
use crate::error::ErrorKind;
use crate::inner::Inner;
use crate::testing::{FakeService, PASSWORD};

fn provider() -> (Inner<FakeService>, FakeService) {
    let service = FakeService::seeded();
    (Inner::new("http://service/", service.clone()), service)
}

async fn logged_in() -> (Inner<FakeService>, FakeService) {
    let (provider, service) = provider();
    provider.login("demo_mom", PASSWORD).await.unwrap();
    service.state().requests.clear();
    (provider, service)
}

async fn open_counts(provider: &Inner<FakeService>) -> Vec<(String, i64)> {
    let lists = provider.data(app::lists(&provider.store, 1)).await.unwrap();
    lists.into_iter().map(|l| (l.title, l.open_count)).collect()
}

async fn labels(provider: &Inner<FakeService>, list_id: i64) -> Vec<String> {
    let todos = provider
        .data(app::todos(&provider.store, list_id))
        .await
        .unwrap();
    todos.into_iter().map(|t| t.label).collect()
}

fn counts(pairs: &[(&str, i64)]) -> Vec<(String, i64)> {
    pairs
        .iter()
        .map(|(title, n)| (title.to_string(), *n))
        .collect()
}

#[tokio::test]
async fn a_login_gives_the_token_and_reads_the_users_data() {
    let (provider, service) = provider();
    let session = provider.login("demo_mom", PASSWORD).await.unwrap();
    assert_eq!(session.token, "token-1");
    assert_eq!(session.user.username, "demo_mom");
    assert!(!format!("{session:?}").contains("token-1"));
    assert_eq!(
        service.requests(),
        [
            "POST /auth/login",
            "GET /me",
            "GET /families/1/lists",
            "GET /lists/10",
            "GET /lists/11"
        ]
    );
    let families = provider.data(app::families(&provider.store)).await.unwrap();
    assert_eq!(families[0].name, "Demo family");
    assert_eq!(
        open_counts(&provider).await,
        counts(&[("Chores", 1), ("Groceries", 3)])
    );
    assert_eq!(
        labels(&provider, 11).await,
        ["Take out the trash", "✓ Tidy the living room"]
    );
    // reading asked the service nothing more
    assert_eq!(service.requests().len(), 5);
}

#[tokio::test]
async fn a_wrong_password_is_invalid_credentials_and_nothing_is_readable() {
    let (provider, service) = provider();
    let error = provider.login("demo_mom", "wrong").await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidCredentials);
    assert_eq!(service.requests(), ["POST /auth/login"]);
    let error = provider
        .data(app::families(&provider.store))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unauthorized);
}

#[tokio::test]
async fn adding_a_todo_goes_to_the_service_and_the_count_is_the_services() {
    let (provider, service) = logged_in().await;
    let made = provider
        .data(app::add_todo(&provider.store, 10, "  Eggs "))
        .await
        .unwrap();
    // the service trimmed the title and set the defaults
    assert_eq!(
        (made.title.as_str(), made.done, made.label.as_str()),
        ("Eggs", false, "Eggs")
    );
    assert_eq!(
        service.requests(),
        ["POST /lists/10/todos", "GET /lists/10"]
    );
    assert_eq!(
        open_counts(&provider).await,
        counts(&[("Chores", 1), ("Groceries", 4)])
    );
    assert!(labels(&provider, 10).await.contains(&"Eggs".to_owned()));
}

#[tokio::test]
async fn completing_a_todo_changes_its_label_its_place_and_the_count() {
    let (provider, _service) = logged_in().await;
    let done = provider
        .data(app::set_todo_done(&provider.store, 20, true))
        .await
        .unwrap();
    assert_eq!(done.label, "✓ Milk");
    assert_eq!(labels(&provider, 10).await, ["Bread", "Apples", "✓ Milk"]);
    assert_eq!(
        open_counts(&provider).await,
        counts(&[("Chores", 1), ("Groceries", 2)])
    );
}

#[tokio::test]
async fn a_title_the_service_refuses_is_refused_with_its_words_and_nothing_changes() {
    let (provider, _service) = logged_in().await;
    let error = provider
        .data(app::rename_todo(&provider.store, 20, "   "))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Refused);
    assert!(
        error.message.starts_with("title: 1 to 200 characters"),
        "{}",
        error.message
    );
    assert_eq!(labels(&provider, 10).await, ["Milk", "Bread", "Apples"]);
    let renamed = provider
        .data(app::rename_todo(&provider.store, 20, "Oat milk"))
        .await
        .unwrap();
    assert_eq!(renamed.title, "Oat milk");
}

#[tokio::test]
async fn deleting_a_todo_removes_it_and_a_second_delete_is_not_found() {
    let (provider, service) = logged_in().await;
    provider
        .data(app::delete_todo(&provider.store, 21))
        .await
        .unwrap();
    assert_eq!(service.requests(), ["DELETE /todos/21", "GET /lists/10"]);
    assert_eq!(labels(&provider, 10).await, ["Milk", "Apples"]);
    assert_eq!(
        open_counts(&provider).await,
        counts(&[("Chores", 1), ("Groceries", 2)])
    );
    let error = provider
        .data(app::delete_todo(&provider.store, 21))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotFound);
}

#[tokio::test]
async fn offline_a_write_is_unavailable_and_what_was_read_stays_readable() {
    let (provider, service) = logged_in().await;
    service.state().offline = true;
    let error = provider
        .data(app::set_todo_done(&provider.store, 20, true))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unavailable);
    assert!(error.message.contains("Nothing was changed"));
    // not marked done locally, and the lists are still there
    assert_eq!(labels(&provider, 10).await, ["Milk", "Bread", "Apples"]);
    assert_eq!(
        open_counts(&provider).await,
        counts(&[("Chores", 1), ("Groceries", 3)])
    );
    let error = provider.refresh().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unavailable);
    assert_eq!(
        labels(&provider, 10).await.len(),
        3,
        "a failed refresh keeps the old rows"
    );
}

#[tokio::test]
async fn a_token_the_service_no_longer_takes_ends_the_session() {
    let (provider, service) = logged_in().await;
    service.state().tokens.clear();
    let error = provider
        .data(app::add_todo(&provider.store, 10, "Eggs"))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unauthorized);
    // the rows are forgotten with the session
    let error = provider
        .data(app::families(&provider.store))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unauthorized);
    assert_eq!(service.requests(), ["POST /lists/10/todos"]);
}

#[tokio::test]
async fn a_kept_token_resumes_the_session_and_a_dead_one_is_unauthorized() {
    let (first, service) = logged_in().await;
    drop(first);
    let again = Inner::new("http://service", service.clone());
    let user = again.resume("token-1".to_owned()).await.unwrap();
    assert_eq!(user.first_name, "Demo");
    assert_eq!(open_counts(&again).await.len(), 2);

    let stranger = Inner::new("http://service", service.clone());
    let error = stranger.resume("made-up".to_owned()).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unauthorized);
}

#[tokio::test]
async fn logout_tells_the_service_and_forgets_here_even_offline() {
    let (provider, service) = logged_in().await;
    provider.logout().await.unwrap();
    assert!(service.state().tokens.is_empty());
    let error = provider
        .data(app::families(&provider.store))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unauthorized);

    let (provider, service) = logged_in().await;
    service.state().offline = true;
    let error = provider.logout().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unavailable);
    service.state().offline = false;
    let error = provider
        .data(app::families(&provider.store))
        .await
        .unwrap_err();
    assert_eq!(
        error.kind,
        ErrorKind::Unauthorized,
        "logged out here all the same"
    );
}

#[tokio::test]
async fn what_another_device_changed_shows_after_a_write_or_a_refresh() {
    let (provider, service) = logged_in().await;
    // another device deletes Bread (21) and completes Apples (22)
    service.state().todos.retain(|t| t["id"] != 21);
    service
        .state()
        .todos
        .iter_mut()
        .find(|t| t["id"] == 22)
        .unwrap()["done"] = true.into();

    // a write to a todo that is gone: not found, and no longer shown
    let error = provider
        .data(app::set_todo_done(&provider.store, 21, true))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotFound);
    assert_eq!(labels(&provider, 10).await, ["Milk", "Apples"]);

    // a write to the list brings the rest; a refresh would too
    provider
        .data(app::set_todo_done(&provider.store, 20, true))
        .await
        .unwrap();
    assert_eq!(labels(&provider, 10).await, ["✓ Milk", "✓ Apples"]);
    assert_eq!(
        open_counts(&provider).await,
        counts(&[("Chores", 1), ("Groceries", 0)])
    );

    service.state().todos.retain(|t| t["id"] != 23);
    provider.refresh().await.unwrap();
    assert_eq!(
        open_counts(&provider).await,
        counts(&[("Chores", 0), ("Groceries", 0)])
    );
}

/// The temporary store says what it cannot do instead of guessing.
#[tokio::test]
async fn the_services_store_refuses_what_the_service_has_no_endpoint_for() {
    let (provider, service) = logged_in().await;
    let store = &provider.store;
    // a field the endpoint does not take: refused before any request
    let moved = todo::Changes {
        list_id: Some(11),
        ..Default::default()
    };
    let error = store.update::<todo::Model>(20, moved).await.unwrap_err();
    assert!(
        matches!(&error, StoreError::Refused(text) if text.contains("list_id")),
        "{error:?}"
    );
    let row = store.get::<todo::Model>(20).await.unwrap().unwrap();
    assert!(matches!(
        store.save(row.clone()).await,
        Err(StoreError::Refused(_))
    ));
    assert!(service.requests().is_empty());
    // users are not rows the service gives: not cached, never "no such user"
    let error = row.created_by(store).await.unwrap_err();
    assert!(matches!(error, StoreError::NotCached { .. }), "{error:?}");
    // no changes: nothing written, the row as held
    let same = store
        .update::<todo::Model>(20, todo::Changes::default())
        .await
        .unwrap();
    assert_eq!(same, row);
    assert!(service.requests().is_empty());
}

// A request of one session that is answered after that session ended (a logout, or another
// user's login) must leave nothing in the store, return no row and not touch the new session.

/// The titles of every list and todo the store holds, and its families' names.
fn held(provider: &Inner<FakeService>) -> Vec<String> {
    let mut found = Vec::new();
    for (label, key) in [
        ("families.Family", "name"),
        ("todos.TodoList", "title"),
        ("todos.Todo", "title"),
    ] {
        found.extend(
            provider
                .store
                .held_json(label)
                .iter()
                .map(|row| row[key].as_str().unwrap().to_owned()),
        );
    }
    found.sort();
    found
}

const OTHERS: [&str; 3] = ["Other family", "Secret plans", "Surprise party"];

#[tokio::test]
async fn a_sync_answered_after_logout_puts_nothing_in_the_store() {
    let (provider, service) = logged_in().await;
    let hold = service.hold("GET /lists/11", false);
    let (synced, ()) = tokio::join!(provider.refresh(), async {
        hold.arrived.notified().await;
        provider.logout().await.unwrap();
        // logout clears the store at once, not when the sync ends
        assert!(held(&provider).is_empty());
        hold.release.notify_one();
    });
    assert_eq!(synced.unwrap_err().kind, ErrorKind::Superseded);
    assert!(held(&provider).is_empty(), "{:?}", held(&provider));
}

#[tokio::test]
async fn a_sync_of_the_previous_user_answered_after_the_next_login_is_dropped() {
    let (provider, service) = logged_in().await;
    let hold = service.hold("GET /lists/11", false);
    let (synced, ()) = tokio::join!(provider.refresh(), async {
        hold.arrived.notified().await;
        provider.login("other_mom", PASSWORD).await.unwrap();
        hold.release.notify_one();
    });
    // no row and no user of the first session comes back
    assert_eq!(synced.unwrap_err().kind, ErrorKind::Superseded);
    assert_eq!(held(&provider), OTHERS);
    // and the new session goes on
    let families = provider.data(app::families(&provider.store)).await.unwrap();
    assert_eq!(families[0].name, "Other family");
}

#[tokio::test]
async fn a_write_answered_after_the_next_login_returns_nothing_and_stores_nothing() {
    // the answer to the write itself is late
    let (provider, service) = logged_in().await;
    let hold = service.hold("POST /lists/10/todos", false);
    let (made, ()) = tokio::join!(
        provider.data(app::add_todo(&provider.store, 10, "Eggs")),
        async {
            hold.arrived.notified().await;
            provider.login("other_mom", PASSWORD).await.unwrap();
            hold.release.notify_one();
        }
    );
    assert_eq!(made.unwrap_err().kind, ErrorKind::Superseded);
    assert_eq!(held(&provider), OTHERS);

    // the re-read after the write is late
    let (provider, service) = logged_in().await;
    let hold = service.hold("GET /lists/10", false);
    let (done, ()) = tokio::join!(
        provider.data(app::set_todo_done(&provider.store, 20, true)),
        async {
            hold.arrived.notified().await;
            provider.login("other_mom", PASSWORD).await.unwrap();
            hold.release.notify_one();
        }
    );
    assert_eq!(done.unwrap_err().kind, ErrorKind::Superseded);
    assert_eq!(held(&provider), OTHERS);

    // a delete, whose memory follows only after the answer
    let (provider, service) = logged_in().await;
    let hold = service.hold("DELETE /todos/20", false);
    let (deleted, ()) = tokio::join!(
        provider.data(app::delete_todo(&provider.store, 20)),
        async {
            hold.arrived.notified().await;
            provider.login("other_mom", PASSWORD).await.unwrap();
            hold.release.notify_one();
        }
    );
    assert_eq!(deleted.unwrap_err().kind, ErrorKind::Superseded);
    assert_eq!(held(&provider), OTHERS);
}

#[tokio::test]
async fn a_refusal_of_the_previous_sessions_token_does_not_end_the_next_session() {
    let (provider, service) = logged_in().await;
    // the service reads its tokens only when it answers: by then token-1 is deleted
    let hold = service.hold("GET /lists/11", true);
    let (synced, ()) = tokio::join!(provider.refresh(), async {
        hold.arrived.notified().await;
        provider.logout().await.unwrap();
        provider.login("other_mom", PASSWORD).await.unwrap();
        hold.release.notify_one();
    });
    assert_eq!(synced.unwrap_err().kind, ErrorKind::Superseded);
    // the 401 was the old session's: the new one still reads and writes
    assert_eq!(held(&provider), OTHERS);
    provider
        .data(app::add_todo(&provider.store, 30, "Balloons"))
        .await
        .unwrap();
    provider.refresh().await.unwrap();
}

#[tokio::test]
async fn a_login_answered_after_another_login_does_not_take_the_session_over() {
    let (provider, service) = provider();
    let hold = service.hold("POST /auth/login", false);
    let (first, ()) = tokio::join!(provider.login("demo_mom", PASSWORD), async {
        hold.arrived.notified().await;
        provider.login("other_mom", PASSWORD).await.unwrap();
        hold.release.notify_one();
    });
    assert_eq!(first.unwrap_err().kind, ErrorKind::Superseded);
    assert_eq!(held(&provider), OTHERS);
    let families = provider.data(app::families(&provider.store)).await.unwrap();
    assert_eq!(families[0].name, "Other family");
    // the token the late login was given is given back, not left valid
    let left: Vec<i64> = service
        .state()
        .tokens
        .iter()
        .map(|(_, user)| *user)
        .collect();
    assert_eq!(left, [2]);
}

#[tokio::test]
async fn only_a_refusal_of_the_current_sessions_token_is_unauthorized() {
    let (provider, service) = logged_in().await;
    service.state().tokens.clear();
    let error = provider.refresh().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unauthorized);
    // not logged in at all is unauthorized too: there is no session to be superseded
    let error = provider.refresh().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unauthorized);
}
