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

// --- Sign-in with a provider, and invitations

use crate::testing::{NONCE, id_token};
use crate::views::FamilyPeople;

async fn signed_in(username: &str) -> (Inner<FakeService>, FakeService) {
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

async fn family_names(provider: &Inner<FakeService>) -> Vec<String> {
    let families = provider.data(app::families(&provider.store)).await.unwrap();
    families.into_iter().map(|f| f.name).collect()
}

/// An invitation into the Demo family, made by its organiser; the token of its link.
async fn invited(service: &FakeService, email: &str) -> String {
    let organiser = Inner::new("http://service/", service.clone());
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
        [
            "POST /auth/provider",
            "GET /me",
            "GET /families/1/lists",
            "GET /lists/10",
            "GET /lists/11"
        ]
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
            "GET /me"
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
    let (guest, _) = (Inner::new("http://service/", service.clone()), ());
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
    let (provider, _) = (Inner::new("http://service/", service.clone()), ());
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
    let organiser = Inner::new("http://service/", service.clone());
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
    provider.leave_family(1).await.unwrap();
    assert_eq!(service.requests()[0], "POST /families/1/leave");
    assert!(family_names(&provider).await.is_empty());
    // nothing of the family is held any more
    assert!(provider.store.held_json("todos.TodoList").is_empty());
    assert_eq!(
        provider.leave_family(1).await.unwrap_err().kind,
        ErrorKind::NotFound
    );

    // demo_mom is its only organiser: the service's words, and she stays
    let (provider, _) = (Inner::new("http://service/", service.clone()), ());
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
    assert_eq!(
        service.requests(),
        ["GET /me", "GET /families/1/invitations"]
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
    let (guest, _) = (Inner::new("http://service/", service.clone()), ());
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
        ["GET /me"],
        "the invitations are not even asked for"
    );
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
    assert_eq!(provider.store.held_json("families.Invitation").len(), 1);
    // the organiser's screen is being read when the user logs out and a child signs in
    let hold = service.hold("GET /families/1/invitations", false);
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
    assert!(provider.store.held_json("families.Invitation").is_empty());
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
