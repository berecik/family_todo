//! The provider end to end, against the stand-in service of `testing`.

use django_orm_bridge::{Store, StoreError};
use family_todo_models::todos::todo::{self, TodoLike};

use crate::app;
use crate::error::ErrorKind;
use crate::inner::Inner;
use crate::testing::{FakeService, PASSWORD};

/// The provider on the stand-in service: its endpoints and its data API.
type Fake = Inner<FakeService, FakeService>;

fn provider() -> (Fake, FakeService) {
    let service = FakeService::seeded();
    (
        Inner::new("http://service/", service.clone(), service.clone()),
        service,
    )
}

async fn logged_in() -> (Fake, FakeService) {
    let (provider, service) = provider();
    provider.login("demo_mom", PASSWORD).await.unwrap();
    service.state().requests.clear();
    (provider, service)
}

async fn open_counts(provider: &Fake) -> Vec<(String, i64)> {
    let lists = provider.data(app::lists(&provider.store, 1)).await.unwrap();
    lists.into_iter().map(|l| (l.title, l.open_count)).collect()
}

async fn labels(provider: &Fake, list_id: i64) -> Vec<String> {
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

/// Whether a request went to an endpoint (`"GET /me"`) and not to the data API (`"list ..."`).
fn endpoint(request: &str) -> bool {
    ["GET ", "POST ", "PATCH ", "DELETE "]
        .iter()
        .any(|method| request.starts_with(method))
}

#[tokio::test]
async fn a_login_gives_the_token_and_opens_the_sessions_connection() {
    let (provider, service) = provider();
    let session = provider.login("demo_mom", PASSWORD).await.unwrap();
    assert_eq!(session.token, "token-1");
    assert_eq!(session.user.username, "demo_mom");
    assert!(!format!("{session:?}").contains("token-1"));
    // who am I, and the connection of the data API: nothing is loaded
    assert_eq!(
        service.requests(),
        ["POST /auth/login", "GET /me", "CONNECT /ws"]
    );
    assert!(provider.store.is_connected());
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
    // every read was asked of the data API, on the one connection: no endpoint, no row kept
    let asked = service.requests().split_off(3);
    assert_eq!(
        asked,
        [
            "list families.Family",
            "get families.Family",
            "list todos.TodoList",
            "expression_values todos.TodoList",
            "get todos.TodoList",
            "list todos.Todo"
        ]
    );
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
    // the title is trimmed, the service set the defaults and who made it
    assert_eq!(
        (made.title.as_str(), made.done, made.label.as_str()),
        ("Eggs", false, "Eggs")
    );
    assert_eq!(made.created_by_id, Some(1));
    assert_eq!(service.requests(), ["insert todos.Todo"]);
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
async fn a_title_that_would_be_refused_is_refused_in_words_and_nothing_changes() {
    let (provider, service) = logged_in().await;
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
    assert!(service.requests().is_empty(), "nothing was sent");
    // a client that sends it all the same meets the database's rule, which has no words
    let blank = todo::Changes {
        title: Some("   ".into()),
        ..Default::default()
    };
    let error = provider
        .data(provider.store.update::<todo::Model>(20, blank))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Internal);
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
    assert_eq!(service.requests(), ["get todos.Todo", "delete todos.Todo"]);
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

/// Offline nothing is read and nothing written, and the error says what is known: a write on a
/// connection that was lost may have reached the service; one that could not connect did not.
#[tokio::test]
async fn offline_is_unavailable_and_says_whether_a_write_may_have_been_saved() {
    let (provider, service) = logged_in().await;
    service.state().offline = true;
    // the connection was open: the request went out, and no answer came
    let error = provider
        .data(app::set_todo_done(&provider.store, 20, true))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unavailable);
    assert!(
        error.message.contains("may or may not have been saved"),
        "{}",
        error.message
    );
    assert!(!provider.store.is_connected());
    // no connection any more: this one was never sent
    let error = provider
        .data(app::set_todo_done(&provider.store, 20, true))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unavailable);
    assert!(
        error.message.contains("Nothing was changed"),
        "{}",
        error.message
    );
    // a store on the service keeps no rows: reading waits for the service too
    for error in [
        provider.data(app::lists(&provider.store, 1)).await.err(),
        provider.refresh().await.err(),
    ] {
        assert_eq!(error.unwrap().kind, ErrorKind::Unavailable);
    }
    // back: the session stands (it was the network, not the token), on a new connection
    service.state().offline = false;
    assert_eq!(labels(&provider, 10).await, ["Milk", "Bread", "Apples"]);
    assert!(provider.store.is_connected());
    assert_eq!(
        open_counts(&provider).await,
        counts(&[("Chores", 1), ("Groceries", 3)])
    );
}

/// A connection that was lost while nothing was asked: the next read is asked again on a new
/// one, the next write is sent on a new one, and neither is an error.
#[tokio::test]
async fn a_lost_connection_is_opened_again_for_the_next_call() {
    let (provider, service) = logged_in().await;
    // the service drops the connection at the next message; then it is back
    service.state().offline = true;
    let _ = provider.data(app::lists(&provider.store, 1)).await;
    service.state().offline = false;
    service.state().requests.clear();
    provider
        .data(app::set_todo_done(&provider.store, 20, true))
        .await
        .unwrap();
    assert_eq!(service.requests(), ["CONNECT /ws", "update todos.Todo"]);

    // a read whose connection ends under it: asked once more, after asking who I am
    let (provider, service) = logged_in().await;
    let hold = service.hold("list families.Family", true);
    let (families, ()) = tokio::join!(provider.data(app::families(&provider.store)), async {
        hold.arrived.notified().await;
        service.state().offline = true;
        hold.release.notify_one();
        // the request is dropped with its connection; the service comes back at once
        tokio::task::yield_now().await;
        service.state().offline = false;
    });
    match families {
        Ok(families) => assert_eq!(families[0].name, "Demo family"),
        // the question "who am I" may still have met the service offline
        Err(error) => assert_eq!(error.kind, ErrorKind::Unavailable),
    }
}

/// The service closes a connection that asked nothing for a while (review, Important 3). The
/// next call, a read or a write, opens another and is answered: nobody sees an error.
#[tokio::test]
async fn a_connection_the_service_closed_as_idle_is_opened_again_without_a_word() {
    for write in [true, false] {
        let (provider, service) = provider();
        service.state().idle = Some(std::time::Duration::from_millis(60));
        provider.login("demo_mom", PASSWORD).await.unwrap();
        assert!(provider.store.is_connected());
        service.state().requests.clear();
        // as long as the machine takes (the idle timeout is the service's, 60 ms here)
        for _ in 0..2000 {
            if !provider.store.is_connected() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(!provider.store.is_connected(), "the service closed it");
        if write {
            let done = provider.data(app::set_todo_done(&provider.store, 20, true));
            assert_eq!(done.await.unwrap().label, "✓ Milk");
            assert_eq!(service.requests(), ["CONNECT /ws", "update todos.Todo"]);
        } else {
            assert_eq!(labels(&provider, 10).await, ["Milk", "Bread", "Apples"]);
            assert_eq!(
                service.requests(),
                ["CONNECT /ws", "get todos.TodoList", "list todos.Todo"]
            );
        }
        // who am I was not asked: the connection was known to be gone before anything was sent
        assert!(provider.store.is_connected());
    }
}

/// A request over the connection's rate (review, Important 3) is told "try again", is not a
/// lost connection and not an ended session: the connection stays, and nothing was written.
#[tokio::test]
async fn a_request_the_service_refuses_as_too_fast_says_try_again_and_keeps_the_connection() {
    let (provider, service) = logged_in().await;
    service.state().too_fast = true;
    for error in [
        provider
            .data(app::set_todo_done(&provider.store, 20, true))
            .await
            .unwrap_err(),
        provider
            .data(app::lists(&provider.store, 1))
            .await
            .unwrap_err(),
    ] {
        assert_eq!(error.kind, ErrorKind::RateLimited);
        assert_eq!(
            error.message,
            "Too many requests at once. Try again in a moment."
        );
    }
    assert!(provider.store.is_connected());
    assert_eq!(
        service.requests(),
        [
            "update todos.Todo (too fast)",
            "get families.Family (too fast)"
        ],
        "asked once each, no question about the session, no new connection"
    );
    service.state().too_fast = false;
    assert_eq!(labels(&provider, 10).await, ["Milk", "Bread", "Apples"]);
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
    // the service closed the connection without carrying the write out, and said why with the
    // close code (4401, `RemoteStore::closed_with`): nobody had to ask who I am
    assert_eq!(service.requests(), ["insert todos.Todo"]);
    assert_eq!(service.state().todos.len(), 6);
    // the session is over here too
    assert!(!provider.store.is_connected());
    let error = provider
        .data(app::families(&provider.store))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unauthorized);
    assert_eq!(service.requests().len(), 1, "nothing more was asked");
}

/// A connection the service closed with a code that is not about the session (1009, say): the
/// close frame says so (`RemoteStore::closed_with`), so nobody asks who I am. A read is asked
/// again on a new connection; a write is reported, never sent again.
#[tokio::test]
async fn a_connection_closed_with_another_code_is_not_an_ended_session() {
    let (provider, service) = logged_in().await;
    service.state().requests.clear();
    service.state().close_next = Some(1009);
    assert_eq!(labels(&provider, 10).await, ["Milk", "Bread", "Apples"]);
    assert_eq!(
        service.requests(),
        [
            "get todos.TodoList",
            "CONNECT /ws",
            "get todos.TodoList",
            "list todos.Todo"
        ]
    );
    service.state().requests.clear();
    service.state().close_next = Some(1009);
    let error = provider
        .data(app::set_todo_done(&provider.store, 20, true))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unavailable);
    assert!(
        error.message.contains("may or may not have been saved"),
        "{}",
        error.message
    );
    assert_eq!(service.requests(), ["update todos.Todo"]);
    // the session stands
    assert_eq!(labels(&provider, 10).await, ["Milk", "Bread", "Apples"]);
}

/// Another close code (1009) while the session had really ended at the service: the code says
/// nothing of the session, so nobody asks then. A read asks again on a new connection, whose
/// upgrade is refused, and so notices it in the same call; a write is reported as possibly saved,
/// and the ended session is noticed at the next call.
#[tokio::test]
async fn another_close_code_while_the_session_had_ended_is_noticed_by_the_next_connection() {
    // a read: in the same call
    let (provider, service) = logged_in().await;
    service.state().requests.clear();
    service.state().tokens.clear();
    service.state().close_next = Some(1009);
    let error = provider
        .data(app::families(&provider.store))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unauthorized);
    assert_eq!(
        service.requests(),
        ["list families.Family", "CONNECT /ws", "GET /me"]
    );

    // a write: reported, never sent again; the next call notices
    let (provider, service) = logged_in().await;
    service.state().requests.clear();
    service.state().tokens.clear();
    service.state().close_next = Some(1009);
    let error = provider
        .data(app::set_todo_done(&provider.store, 20, true))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unavailable);
    assert!(
        error.message.contains("may or may not have been saved"),
        "{}",
        error.message
    );
    assert_eq!(service.requests(), ["update todos.Todo"]);
    let error = provider
        .data(app::families(&provider.store))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unauthorized);
    assert_eq!(
        service.requests(),
        ["update todos.Todo", "CONNECT /ws", "GET /me"]
    );
}

#[tokio::test]
async fn a_kept_token_resumes_the_session_and_a_dead_one_is_unauthorized() {
    let (first, service) = logged_in().await;
    drop(first);
    let again = Inner::new("http://service", service.clone(), service.clone());
    let user = again.resume("token-1".to_owned()).await.unwrap();
    assert_eq!(user.first_name, "Demo");
    assert_eq!(open_counts(&again).await.len(), 2);

    let stranger = Inner::new("http://service", service.clone(), service.clone());
    let error = stranger.resume("made-up".to_owned()).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unauthorized);
    assert!(!stranger.store.is_connected());
}

#[tokio::test]
async fn logout_tells_the_service_and_forgets_here_even_offline() {
    let (provider, service) = logged_in().await;
    provider.logout().await.unwrap();
    assert!(service.state().tokens.is_empty());
    assert!(
        !provider.store.is_connected(),
        "the connection goes with the session"
    );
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
    assert!(!provider.store.is_connected());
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
async fn what_another_device_changed_shows_at_the_next_read() {
    let (provider, service) = logged_in().await;
    // another device deletes Bread (21) and completes Apples (22)
    service.state().todos.retain(|t| t["id"] != 21);
    service
        .state()
        .todos
        .iter_mut()
        .find(|t| t["id"] == 22)
        .unwrap()["done"] = true.into();

    // a write to a todo that is gone: not found
    let error = provider
        .data(app::set_todo_done(&provider.store, 21, true))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotFound);
    // and every read is the service's rows as they are now
    assert_eq!(labels(&provider, 10).await, ["Milk", "✓ Apples"]);
    assert_eq!(
        open_counts(&provider).await,
        counts(&[("Chores", 1), ("Groceries", 1)])
    );
    service.state().todos.retain(|t| t["id"] != 23);
    assert_eq!(
        open_counts(&provider).await,
        counts(&[("Chores", 0), ("Groceries", 1)])
    );
}

/// The store is the service's data API: what the policy lets a member do, the store does (the
/// temporary store of the first API refused all of these for want of an endpoint).
#[tokio::test]
async fn the_store_does_what_the_services_policy_allows_and_no_more() {
    let (provider, service) = logged_in().await;
    let store = &provider.store;
    let row = store.get::<todo::Model>(20).await.unwrap().unwrap();
    // who made it is a row now: a member of the family, by name
    let by = row.created_by(store).await.unwrap().unwrap();
    assert_eq!(by.username, "demo_mom");
    assert!(by.password.is_none() && by.email.is_none(), "names only");
    // a todo moves between the family's lists
    let moved = todo::Changes {
        list_id: Some(11),
        ..Default::default()
    };
    let moved = store.update::<todo::Model>(20, moved).await.unwrap();
    assert_eq!(moved.list_id, 11);
    // but not into another family's, nor is another family's todo there to change or delete
    let out = todo::Changes {
        list_id: Some(30),
        ..Default::default()
    };
    let error = store.update::<todo::Model>(20, out).await.unwrap_err();
    assert!(
        matches!(&error, StoreError::Refused(text) if text == "todos.Todo: not allowed"),
        "{error:?}"
    );
    assert!(store.get::<todo::Model>(40).await.unwrap().is_none());
    let error = store
        .update::<todo::Model>(40, todo::Changes::default())
        .await
        .unwrap_err();
    assert!(
        matches!(error, StoreError::DoesNotExist { .. }),
        "{error:?}"
    );
    assert_eq!(store.delete::<todo::Model>(40).await.unwrap().total, 0);
    assert_eq!(service.state().todos.len(), 6);
    // what the policy does not name is refused, in the service's words
    let error = family_todo_models::accounts::auth_token::Model::objects(store)
        .count()
        .await
        .unwrap_err();
    assert!(
        matches!(&error, StoreError::Refused(text) if text == "accounts.AuthToken: not allowed"),
        "{error:?}"
    );
    assert!(service.requests().iter().all(|r| !endpoint(r)));
}

// A request of one session that is answered after that session ended (a logout, or another
// user's login) must return no row and not touch the new session.

/// What the session there is now shows: its families' names and the titles of their lists and
/// todos, read through the provider. Nothing when nobody is signed in.
async fn shown(provider: &Fake) -> Vec<String> {
    let Ok(families) = provider.data(app::families(&provider.store)).await else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for family in families {
        let lists = provider.data(app::lists(&provider.store, family.id));
        for list in lists.await.unwrap() {
            let todos = provider.data(app::todos(&provider.store, list.id));
            found.extend(todos.await.unwrap().into_iter().map(|t| t.title));
            found.push(list.title);
        }
        found.push(family.name);
    }
    found.sort();
    found
}

const OTHERS: [&str; 3] = ["Other family", "Secret plans", "Surprise party"];

#[tokio::test]
async fn an_answer_that_comes_after_logout_is_dropped_with_its_connection() {
    // who am I
    let (provider, service) = logged_in().await;
    let hold = service.hold("GET /me", false);
    let (synced, ()) = tokio::join!(provider.refresh(), async {
        hold.arrived.notified().await;
        provider.logout().await.unwrap();
        // logout drops the connection at once, not when the answer comes
        assert!(!provider.store.is_connected());
        hold.release.notify_one();
    });
    assert_eq!(synced.unwrap_err().kind, ErrorKind::Superseded);
    assert!(shown(&provider).await.is_empty());

    // rows
    let (provider, service) = logged_in().await;
    let hold = service.hold("list todos.Todo", false);
    let (todos, ()) = tokio::join!(provider.data(app::todos(&provider.store, 10)), async {
        hold.arrived.notified().await;
        provider.logout().await.unwrap();
        assert!(!provider.store.is_connected());
        hold.release.notify_one();
    });
    assert_eq!(todos.unwrap_err().kind, ErrorKind::Superseded);
    assert!(shown(&provider).await.is_empty());
}

#[tokio::test]
async fn an_answer_for_the_previous_user_that_comes_after_the_next_login_is_dropped() {
    let (provider, service) = logged_in().await;
    let hold = service.hold("GET /me", false);
    let (synced, ()) = tokio::join!(provider.refresh(), async {
        hold.arrived.notified().await;
        provider.login("other_mom", PASSWORD).await.unwrap();
        hold.release.notify_one();
    });
    // no user of the first session comes back
    assert_eq!(synced.unwrap_err().kind, ErrorKind::Superseded);
    assert_eq!(shown(&provider).await, OTHERS);

    // nor a row: the first user's todos, answered on the first user's connection
    let (provider, service) = logged_in().await;
    for held in ["get todos.TodoList", "list todos.Todo"] {
        provider.login("demo_mom", PASSWORD).await.unwrap();
        let hold = service.hold(held, false);
        let (todos, ()) = tokio::join!(provider.data(app::todos(&provider.store, 10)), async {
            hold.arrived.notified().await;
            provider.login("other_mom", PASSWORD).await.unwrap();
            hold.release.notify_one();
        });
        assert_eq!(todos.unwrap_err().kind, ErrorKind::Superseded, "{held}");
        // and the new session goes on, on a connection of its own
        assert_eq!(shown(&provider).await, OTHERS, "{held}");
    }
}

#[tokio::test]
async fn a_write_answered_after_the_next_login_returns_nothing() {
    // an insert, a change and a delete, each answered late
    let (provider, service) = logged_in().await;
    let hold = service.hold("insert todos.Todo", false);
    let (made, ()) = tokio::join!(
        provider.data(app::add_todo(&provider.store, 10, "Eggs")),
        async {
            hold.arrived.notified().await;
            provider.login("other_mom", PASSWORD).await.unwrap();
            hold.release.notify_one();
        }
    );
    assert_eq!(made.unwrap_err().kind, ErrorKind::Superseded);
    assert_eq!(shown(&provider).await, OTHERS);

    let (provider, service) = logged_in().await;
    let hold = service.hold("update todos.Todo", false);
    let (done, ()) = tokio::join!(
        provider.data(app::set_todo_done(&provider.store, 20, true)),
        async {
            hold.arrived.notified().await;
            provider.login("other_mom", PASSWORD).await.unwrap();
            hold.release.notify_one();
        }
    );
    assert_eq!(done.unwrap_err().kind, ErrorKind::Superseded);
    assert_eq!(shown(&provider).await, OTHERS);

    let (provider, service) = logged_in().await;
    let hold = service.hold("delete todos.Todo", false);
    let (deleted, ()) = tokio::join!(
        provider.data(app::delete_todo(&provider.store, 20)),
        async {
            hold.arrived.notified().await;
            provider.login("other_mom", PASSWORD).await.unwrap();
            hold.release.notify_one();
        }
    );
    assert_eq!(deleted.unwrap_err().kind, ErrorKind::Superseded);
    assert_eq!(shown(&provider).await, OTHERS);
}

#[tokio::test]
async fn a_refusal_of_the_previous_sessions_token_does_not_end_the_next_session() {
    let (provider, service) = logged_in().await;
    // the service looks at the token only when it carries the request out: by then token-1 is
    // deleted, and it closes the connection of the first session
    let hold = service.hold("list families.Family", true);
    let (families, ()) = tokio::join!(provider.data(app::families(&provider.store)), async {
        hold.arrived.notified().await;
        provider.logout().await.unwrap();
        provider.login("other_mom", PASSWORD).await.unwrap();
        hold.release.notify_one();
    });
    assert_eq!(families.unwrap_err().kind, ErrorKind::Superseded);
    // the refusal was the old session's: the new one still reads and writes
    assert_eq!(shown(&provider).await, OTHERS);
    provider
        .data(app::add_todo(&provider.store, 30, "Balloons"))
        .await
        .unwrap();
    provider.refresh().await.unwrap();

    // the same for the endpoint that says who I am
    let (provider, service) = logged_in().await;
    let hold = service.hold("GET /me", true);
    let (synced, ()) = tokio::join!(provider.refresh(), async {
        hold.arrived.notified().await;
        provider.logout().await.unwrap();
        provider.login("other_mom", PASSWORD).await.unwrap();
        hold.release.notify_one();
    });
    assert_eq!(synced.unwrap_err().kind, ErrorKind::Superseded);
    assert_eq!(shown(&provider).await, OTHERS);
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
    assert_eq!(shown(&provider).await, OTHERS);
    // the token the late login was given is given back, not left valid
    let left: Vec<i64> = service
        .state()
        .tokens
        .iter()
        .map(|(_, user)| *user)
        .collect();
    assert_eq!(left, [2]);
    // and no connection was opened with it
    let opened = service
        .requests()
        .iter()
        .filter(|r| *r == "CONNECT /ws")
        .count();
    assert_eq!(opened, 1);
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

// --- Sign-in with a provider, and invitations

use crate::testing::{NONCE, id_token};
use crate::views::FamilyPeople;

async fn signed_in(username: &str) -> (Fake, FakeService) {
    let (provider, service) = provider();
    let token = id_token(username);
    let nonce = Some(NONCE.to_owned());
    provider
        .sign_in_with("google", &token, nonce)
        .await
        .unwrap();
    service.state().requests.clear();
    (provider, service)
}

async fn family_names(provider: &Fake) -> Vec<String> {
    let families = provider.data(app::families(&provider.store)).await.unwrap();
    families.into_iter().map(|f| f.name).collect()
}

/// An invitation into the Demo family, made by its organiser; the token of its link.
async fn invited(service: &FakeService, email: &str) -> String {
    let organiser = Inner::new("http://service/", service.clone(), service.clone());
    organiser.login("demo_mom", PASSWORD).await.unwrap();
    organiser.invite(1, email, None).await.unwrap();
    let link = service.state().invitations.last().unwrap().1.clone();
    service.state().requests.clear();
    link
}

#[tokio::test]
async fn the_sign_in_screen_learns_which_providers_are_configured() {
    let (provider, service) = provider();
    let config = provider.sign_in_config().await.unwrap();
    assert!(config.google_configured && !config.apple_configured && !config.facebook_configured);
    assert_eq!(
        config.google_web_client_id.as_deref(),
        Some("web.apps.example")
    );
    assert_eq!(config.not_configured, ["Apple", "Facebook"]);
    assert!(config.any_configured);
    assert!(
        config.password_login,
        "the stand-in is a development service"
    );
    assert_eq!(config.test_client_id, None);
    assert_eq!(service.requests(), ["GET /auth/config"]);

    service.state().google = false;
    let config = provider.sign_in_config().await.unwrap();
    assert_eq!(config.not_configured, ["Google", "Apple", "Facebook"]);
    assert!(!config.any_configured);
}

#[tokio::test]
async fn a_sign_in_with_a_provider_is_a_session_as_a_login_is() {
    let (provider, service) = provider();
    let nonce = Some(NONCE.to_owned());
    let session = provider
        .sign_in_with("google", &id_token("demo_mom"), nonce)
        .await
        .unwrap();
    assert_eq!(
        (session.token.as_str(), session.user.username.as_str()),
        ("token-1", "demo_mom")
    );
    assert_eq!(
        (session.offer.clone(), session.invitation_error.clone()),
        (None, None)
    );
    assert_eq!(
        service.requests(),
        ["POST /auth/provider", "GET /me", "CONNECT /ws"]
    );
    // the ID token goes with the nonce it was asked with, and nothing else
    assert_eq!(
        service.state().sign_ins,
        [
            serde_json::json!({"provider": "google", "id_token": id_token("demo_mom"), "nonce": NONCE})
        ]
    );
    assert_eq!(family_names(&provider).await, ["Demo family"]);
    // an access token (Facebook on the web) goes alone
    let _ = provider.sign_in_with("facebook", "EAAB", None).await;
    assert_eq!(
        service.state().sign_ins[1],
        serde_json::json!({"provider": "facebook", "access_token": "EAAB"})
    );
}

#[tokio::test]
async fn a_refused_sign_in_says_so_and_leaves_nobody_signed_in() {
    let (provider, service) = logged_in().await;
    let error = provider
        .sign_in_with(
            "google",
            "a-token-google-never-made",
            Some(NONCE.to_owned()),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::SignInRefused);
    assert!(
        error.message.contains("sign-in was refused"),
        "{}",
        error.message
    );
    // trying to sign in ended the session there was, as a login does
    let error = provider
        .data(app::families(&provider.store))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unauthorized);
    // a provider that is not configured: the service's words
    let error = provider
        .sign_in_with("apple", "x", Some(NONCE.to_owned()))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Refused);
    assert!(error.message.contains("not configured"));
    assert_eq!(
        service.requests(),
        ["POST /auth/provider", "POST /auth/provider"]
    );
}

#[tokio::test]
async fn a_link_opened_before_the_sign_in_waits_and_the_person_is_asked_after_it() {
    let (provider, service) = provider();
    let link = invited(&service, "new@example.org").await;
    // nobody is signed in: the token waits, in memory, and nothing is asked
    assert_eq!(provider.open_invitation(link.clone()).await.unwrap(), None);
    assert!(provider.has_pending_invitation());
    assert!(service.requests().is_empty());

    let nonce = Some(NONCE.to_owned());
    let session = provider
        .sign_in_with("google", &id_token("newcomer"), nonce)
        .await
        .unwrap();
    // the link was looked at, not used: nobody has joined
    assert_eq!(
        service.requests(),
        [
            "POST /auth/provider",
            "POST /invitations/preview",
            "GET /me",
            "CONNECT /ws"
        ]
    );
    let offer = session.offer.unwrap();
    assert_eq!(
        (offer.family_name.as_str(), offer.invited_by.as_deref()),
        ("Demo family", Some("Demo Mom"))
    );
    assert_eq!(
        offer.question,
        "Join the family Demo family? Demo Mom invited you."
    );
    assert_eq!(session.invitation_error, None);
    assert!(family_names(&provider).await.is_empty());
    assert!(provider.has_pending_invitation());
    assert_eq!(service.state().memberships.len(), 3);

    // the person says yes: now they join, and see the family's lists at once
    service.state().requests.clear();
    let joined = provider.accept_invitation(&offer.offer_id).await.unwrap();
    assert_eq!(service.requests()[0], "POST /invitations/accept");
    assert_eq!(
        (
            joined.family_id,
            joined.family_name.as_str(),
            joined.already_member
        ),
        (1, "Demo family", false)
    );
    assert_eq!(joined.message, "You are now a member of Demo family.");
    assert_eq!(family_names(&provider).await, ["Demo family"]);
    assert_eq!(
        open_counts(&provider).await,
        counts(&[("Chores", 1), ("Groceries", 3)])
    );
    // the token was used: nothing waits, a second yes has nothing to accept
    assert!(!provider.has_pending_invitation());
    assert_eq!(
        provider
            .accept_invitation(&offer.offer_id)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Refused
    );
    service.state().requests.clear();
    let session = provider.login("newcomer", PASSWORD).await.unwrap();
    assert_eq!(session.offer, None);
    assert!(
        !service
            .requests()
            .iter()
            .any(|r| r.contains("/invitations/"))
    );
}

#[tokio::test]
async fn a_signed_in_user_is_asked_and_joins_only_by_accepting() {
    let (provider, service) = signed_in("other_mom").await;
    let link = invited(&service, "other@example.org").await;
    let offer = provider
        .open_invitation(link.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(offer.family_name, "Demo family");
    assert_eq!(service.requests(), ["POST /invitations/preview"]);
    assert_eq!(family_names(&provider).await, ["Other family"]);
    assert!(provider.has_pending_invitation());

    let joined = provider.accept_invitation(&offer.offer_id).await.unwrap();
    assert_eq!(
        (joined.family_name.as_str(), joined.role.as_str()),
        ("Demo family", "child")
    );
    assert!(!provider.has_pending_invitation());
    assert_eq!(
        family_names(&provider).await,
        ["Demo family", "Other family"]
    );
}

#[tokio::test]
async fn declining_forgets_the_link_and_leaves_the_invitation_as_it_was() {
    let (provider, service) = signed_in("other_mom").await;
    let link = invited(&service, "other@example.org").await;
    let offer = provider
        .open_invitation(link.clone())
        .await
        .unwrap()
        .unwrap();
    service.state().requests.clear();
    provider.decline_invitation();
    // nothing was told to the service, nobody joined, and nothing waits any more
    assert!(service.requests().is_empty());
    assert!(!provider.has_pending_invitation());
    assert_eq!(family_names(&provider).await, ["Other family"]);
    assert_eq!(service.state().invitations[0].0["is_open"], true);
    assert_eq!(
        provider
            .accept_invitation(&offer.offer_id)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Refused
    );
    // the invitation is untouched: the link still works for whoever opens and accepts it
    let (guest, _) = (
        Inner::new("http://service/", service.clone(), service.clone()),
        (),
    );
    guest.login("newcomer", PASSWORD).await.unwrap();
    let offered = guest.open_invitation(link).await.unwrap().unwrap();
    guest.accept_invitation(&offered.offer_id).await.unwrap();
    assert_eq!(family_names(&guest).await, ["Demo family"]);
}

#[tokio::test]
async fn a_link_that_cannot_be_used_says_so_and_the_sign_in_still_stands() {
    // while signed in
    let (provider, service) = signed_in("other_mom").await;
    let error = provider
        .open_invitation("no-such-link".to_owned())
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Refused);
    assert!(
        error.message.contains("cannot be used"),
        "{}",
        error.message
    );
    assert!(
        !provider.has_pending_invitation(),
        "a dead link does not wait"
    );
    assert_eq!(family_names(&provider).await, ["Other family"]);

    // through a sign-in: the session is given, with what became of the link
    let (provider, _) = (
        Inner::new("http://service/", service.clone(), service.clone()),
        (),
    );
    assert_eq!(
        provider
            .open_invitation("no-such-link".to_owned())
            .await
            .unwrap(),
        None
    );
    let nonce = Some(NONCE.to_owned());
    let session = provider
        .sign_in_with("google", &id_token("newcomer"), nonce)
        .await
        .unwrap();
    assert_eq!(session.offer, None);
    assert!(session.invitation_error.unwrap().contains("cannot be used"));
    assert!(family_names(&provider).await.is_empty());
    assert!(!provider.has_pending_invitation());
}

#[tokio::test]
async fn a_refused_sign_in_keeps_the_link_waiting_for_the_next_one() {
    let (provider, service) = provider();
    let link = invited(&service, "new@example.org").await;
    provider.open_invitation(link).await.unwrap();
    let nonce = || Some(NONCE.to_owned());
    provider
        .sign_in_with("google", "refused", nonce())
        .await
        .unwrap_err();
    assert!(provider.has_pending_invitation());
    let session = provider
        .sign_in_with("google", &id_token("newcomer"), nonce())
        .await
        .unwrap();
    assert!(session.offer.is_some());
}

#[tokio::test]
async fn a_preview_that_fails_leaves_nothing_waiting() {
    let (provider, service) = signed_in("other_mom").await;
    let link = invited(&service, "other@example.org").await;
    service.state().offline = true;
    let error = provider.open_invitation(link).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unavailable);
    assert!(
        !provider.has_pending_invitation(),
        "nothing waits that was not shown"
    );
}

/// An invitation into the Other family, made by its organiser; the token of its link.
async fn invited_into_the_other_family(service: &FakeService) -> String {
    let organiser = Inner::new("http://service/", service.clone(), service.clone());
    organiser.login("other_mom", PASSWORD).await.unwrap();
    organiser.invite(2, "x@example.org", None).await.unwrap();
    let link = service.state().invitations.last().unwrap().1.clone();
    service.state().requests.clear();
    link
}

#[tokio::test]
async fn a_yes_joins_the_family_that_was_shown_never_a_link_opened_since() {
    let (provider, service) = signed_in("newcomer").await;
    let shown = invited(&service, "new@example.org").await;
    let other = invited_into_the_other_family(&service).await;
    // "Join the family Demo family?" is on the screen
    let first = provider.open_invitation(shown).await.unwrap().unwrap();
    assert_eq!(first.family_name, "Demo family");
    // a second link is opened (sent by somebody else) before the person answers
    let second = provider.open_invitation(other).await.unwrap().unwrap();
    assert_eq!(second.family_name, "Other family");
    assert_ne!(first.offer_id, second.offer_id);
    service.state().requests.clear();

    // the yes to what was shown first joins nobody anywhere
    let refused = provider
        .accept_invitation(&first.offer_id)
        .await
        .unwrap_err();
    assert_eq!(refused.kind, ErrorKind::Refused);
    assert!(
        refused.message.contains("no longer the one shown"),
        "{}",
        refused.message
    );
    assert!(service.requests().is_empty(), "nothing was sent");
    assert!(family_names(&provider).await.is_empty());
    // the newer offer still waits, and is accepted under its own id only
    assert!(provider.has_pending_invitation());
    let joined = provider.accept_invitation(&second.offer_id).await.unwrap();
    assert_eq!(joined.family_name, "Other family");
    assert_eq!(family_names(&provider).await, ["Other family"]);
    // an id is good once, and a made-up one never
    for id in [second.offer_id.as_str(), "", "0", "999"] {
        assert_eq!(
            provider.accept_invitation(id).await.unwrap_err().kind,
            ErrorKind::Refused
        );
    }
}

#[tokio::test]
async fn a_preview_answered_after_a_newer_link_was_opened_is_dropped() {
    let (provider, service) = signed_in("newcomer").await;
    let slow = invited(&service, "new@example.org").await;
    let newer = invited_into_the_other_family(&service).await;
    // the first link's preview is slow; the second link is opened and answered meanwhile
    let hold = service.hold("POST /invitations/preview", false);
    let (first, second) = tokio::join!(provider.open_invitation(slow), async {
        hold.arrived.notified().await;
        let second = provider.open_invitation(newer).await;
        hold.release.notify_one();
        second
    });
    // the late answer shows nothing; what waits and what is shown is the newer link
    assert_eq!(first.unwrap_err().kind, ErrorKind::Superseded);
    let second = second.unwrap().unwrap();
    assert_eq!(second.family_name, "Other family");
    assert!(provider.has_pending_invitation());
    let joined = provider.accept_invitation(&second.offer_id).await.unwrap();
    assert_eq!(joined.family_name, "Other family");
}

#[tokio::test]
async fn a_link_that_waits_ends_with_its_session() {
    // logout
    let (provider, service) = signed_in("other_mom").await;
    let link = invited(&service, "other@example.org").await;
    let offer = provider
        .open_invitation(link.clone())
        .await
        .unwrap()
        .unwrap();
    provider.logout().await.unwrap();
    assert!(!provider.has_pending_invitation());
    // the next person to sign in on this device is offered nothing, and the old yes is dead
    let session = provider.login("newcomer", PASSWORD).await.unwrap();
    assert_eq!((session.offer, session.invitation_error), (None, None));
    assert_eq!(
        provider
            .accept_invitation(&offer.offer_id)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Refused
    );
    assert!(family_names(&provider).await.is_empty());

    // another user's sign-in while a session is there (no logout between)
    let offer = provider
        .open_invitation(link.clone())
        .await
        .unwrap()
        .unwrap();
    let session = provider.login("demo_kid", PASSWORD).await.unwrap();
    assert_eq!(session.offer, None);
    assert!(!provider.has_pending_invitation());
    assert_eq!(
        provider
            .accept_invitation(&offer.offer_id)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Refused
    );

    // a sign-in that is refused ends the session there was, and its link with it
    provider.open_invitation(link.clone()).await.unwrap();
    assert!(provider.login("demo_kid", "wrong").await.is_err());
    assert!(!provider.has_pending_invitation());

    // the service refuses the session's token (ended elsewhere): the session is over, the link too
    provider.login("newcomer", PASSWORD).await.unwrap();
    provider.open_invitation(link).await.unwrap().unwrap();
    service.state().tokens.clear();
    let error = provider.refresh().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unauthorized);
    assert!(!provider.has_pending_invitation());
    assert_eq!(
        service.state().memberships.len(),
        3,
        "nobody joined anything"
    );
}

#[tokio::test]
async fn only_a_link_opened_with_nobody_signed_in_is_kept_through_the_sign_in() {
    let (provider, service) = provider();
    let link = invited(&service, "new@example.org").await;
    assert_eq!(provider.open_invitation(link).await.unwrap(), None);
    // a wrong password first: nobody was signed in, the link still waits
    assert!(provider.login("newcomer", "wrong").await.is_err());
    assert!(provider.has_pending_invitation());
    let session = provider.login("newcomer", PASSWORD).await.unwrap();
    let offer = session.offer.expect("offered to the one who signed in");
    // and it is theirs: answered under its id
    provider.accept_invitation(&offer.offer_id).await.unwrap();
    assert_eq!(family_names(&provider).await, ["Demo family"]);
}

#[tokio::test]
async fn a_member_leaves_a_family_and_the_last_organiser_is_told_why_not() {
    // demo_kid, a child of the Demo family, leaves it
    let (provider, service) = signed_in("demo_kid").await;
    assert_eq!(family_names(&provider).await, ["Demo family"]);
    service.state().requests.clear();
    provider.leave_family(1).await.unwrap();
    assert_eq!(service.requests()[0], "POST /families/1/leave");
    assert!(family_names(&provider).await.is_empty());
    // nothing of the family is theirs to read any more
    let lists = provider.data(app::lists(&provider.store, 1)).await;
    assert_eq!(lists.unwrap_err().kind, ErrorKind::NotFound);
    assert_eq!(
        provider.leave_family(1).await.unwrap_err().kind,
        ErrorKind::NotFound
    );

    // demo_mom is its only organiser: the service's words, and she stays
    let (provider, _) = (
        Inner::new("http://service/", service.clone(), service.clone()),
        (),
    );
    provider.login("demo_mom", PASSWORD).await.unwrap();
    let error = provider.leave_family(1).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Refused);
    assert!(
        error.message.contains("last organiser"),
        "{}",
        error.message
    );
    assert_eq!(family_names(&provider).await, ["Demo family"]);
}

fn emails(people: &FamilyPeople) -> Vec<(&str, bool)> {
    people
        .invitations
        .iter()
        .map(|i| (i.invitation.email.as_str(), i.is_open))
        .collect()
}

#[tokio::test]
async fn an_organiser_sees_members_and_invitations_invites_and_revokes() {
    let (provider, service) = logged_in().await;
    let people = provider.people(1).await.unwrap();
    assert!(people.can_invite);
    let members: Vec<(&str, &str)> = people
        .members
        .iter()
        .map(|m| (m.username.as_str(), m.role.as_str()))
        .collect();
    assert_eq!(members, [("demo_kid", "child"), ("demo_mom", "parent")]);
    assert!(people.invitations.is_empty());
    // rows of the store, all of them: the family, its memberships, its invitations, the users
    assert_eq!(
        service.requests(),
        [
            "get families.Family",
            "list families.Membership",
            "list families.Invitation",
            "list auth.User"
        ]
    );

    let people = provider
        .invite(1, " gran@example.org ", Some("parent".to_owned()))
        .await
        .unwrap();
    assert_eq!(emails(&people), [("gran@example.org", true)]);
    let first = &people.invitations[0];
    // the row is the generated model's, the members are the generated members
    assert!(first.invitation.is_pending && first.invitation.role == "parent");
    assert_eq!(first.accepted_by, None);
    let people = provider.invite(1, "uncle@example.org", None).await.unwrap();
    assert_eq!(
        emails(&people),
        [("uncle@example.org", true), ("gran@example.org", true)]
    );

    // a refused address: the service's words, nothing added
    let error = provider
        .invite(1, "not an address", None)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Refused);
    assert!(error.message.starts_with("email:"));

    let people = provider
        .revoke_invitation(1, first.invitation.id)
        .await
        .unwrap();
    assert_eq!(
        emails(&people),
        [("uncle@example.org", true), ("gran@example.org", false)]
    );
    assert!(!people.invitations[1].invitation.is_pending);

    // somebody joins with the other link: the organiser sees who
    let link = service.state().invitations[1].1.clone();
    let (guest, _) = (
        Inner::new("http://service/", service.clone(), service.clone()),
        (),
    );
    guest.login("newcomer", PASSWORD).await.unwrap();
    let offered = guest.open_invitation(link).await.unwrap().unwrap();
    guest.accept_invitation(&offered.offer_id).await.unwrap();
    let people = provider.people(1).await.unwrap();
    assert_eq!(
        people.invitations[0].accepted_by.as_deref(),
        Some("newcomer")
    );
    assert!(!people.invitations[0].is_open);
    assert_eq!(people.members.len(), 3);
}

#[tokio::test]
async fn a_member_who_is_no_organiser_sees_the_members_and_is_not_asked_to_invite() {
    let (provider, service) = signed_in("demo_kid").await;
    let people = provider.people(1).await.unwrap();
    assert!(!people.can_invite);
    assert_eq!(people.members.len(), 2);
    assert!(people.invitations.is_empty());
    assert_eq!(
        service.requests(),
        [
            "get families.Family",
            "list families.Membership",
            "list auth.User"
        ],
        "the invitations are not even asked for"
    );
    // and were they asked for, the service would show none
    let asked = family_todo_models::families::invitation::Model::objects(&provider.store);
    assert!(asked.to_vec().await.unwrap().is_empty());
    // and the service refuses the attempt, in its own words
    let error = provider.invite(1, "x@example.org", None).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Refused);
    assert!(error.message.contains("organiser"), "{}", error.message);
    // a family that is not the user's
    assert_eq!(
        provider.people(2).await.unwrap_err().kind,
        ErrorKind::NotFound
    );
}

#[tokio::test]
async fn invitations_of_one_session_do_not_reach_the_next() {
    let (provider, service) = logged_in().await;
    provider.invite(1, "gran@example.org", None).await.unwrap();
    assert_eq!(provider.people(1).await.unwrap().invitations.len(), 1);
    // the organiser's screen is being read when the user logs out and a child signs in
    let hold = service.hold("list families.Invitation", false);
    let (reading, _) = tokio::join!(provider.people(1), async {
        hold.arrived.notified().await;
        provider.logout().await.unwrap();
        let nonce = Some(NONCE.to_owned());
        provider
            .sign_in_with("google", &id_token("demo_kid"), nonce)
            .await
            .unwrap();
        hold.release.notify_one();
    });
    assert_eq!(reading.unwrap_err().kind, ErrorKind::Superseded);
    let people = provider.people(1).await.unwrap();
    assert!(!people.can_invite && people.invitations.is_empty());
}

#[test]
fn a_nonce_is_random_and_comes_with_the_hash_the_provider_is_given() {
    let (a, b) = (
        crate::session::new_nonce().unwrap(),
        crate::session::new_nonce().unwrap(),
    );
    assert_ne!(a.nonce, b.nonce);
    assert_eq!(a.nonce.len(), 43);
    assert_eq!(a.hashed.len(), 64);
    // hashlib.sha256(b"abc").hexdigest()
    assert_eq!(
        crate::session::hashed_nonce("abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(a.hashed, crate::session::hashed_nonce(&a.nonce));
    assert!(!format!("{a:?}").contains(&a.nonce));
}
