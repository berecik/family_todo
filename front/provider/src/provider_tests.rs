//! The provider end to end: the generated `Data` on its `SessionStore`, and `Account` (what is
//! not data), against the stand-in service of `testing` (its endpoints, and its data API reached
//! through `AppConnect`); and `Data::in_memory` on the fronts' fixture.
//!
//! Every session case of 0.5's provider is here, run against `SessionStore`: [`Fake`] is what a
//! front does with the two (a sign-in: the token, `start`, `begin`; a call: on
//! `data.session()`, taken when the call is made).

use std::fmt;
use std::future::Future;

use django_orm_bridge::{Store, StoreError};
use family_todo_models::todos::todo::{self, TodoLike};

use crate::account::{INVALID_CREDENTIALS, NOT_THE_OFFER_SHOWN, SIGN_IN_REFUSED};
use crate::generated::data::Data;
use crate::generated::error::{ErrorKind, ProviderError};
use crate::generated::views::{FamilyView, TodoChanges, TodoListView, TodoNew, TodoView};
use crate::session::SignedIn;
use crate::testing::{FakeService, PASSWORD};
use crate::views::{FamilyPeople, InvitationOffer, Joined, SessionUser};

/// A front on the stand-in: its one `Data` (`FakeService::data`: the data API and the
/// account side held, as `Data::connect` makes it), driven as a front drives it.
struct Fake {
    data: Data,
}

/// What a front holds after a sign-in: the token it keeps, and the welcomed session.
struct Signed {
    token: String,
    user: SessionUser,
    offer: Option<InvitationOffer>,
    invitation_error: Option<String>,
}

/// Never prints the token.
impl fmt::Debug for Signed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Signed")
            .field("token", &"<redacted>")
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

fn filtered(field: &str, value: i64) -> String {
    serde_json::json!({"filter": {"lookup": {"field": field, "op": "exact", "value": value}}})
        .to_string()
}

type Answer<T> = Result<T, ProviderError>;

impl Fake {
    fn new(service: &FakeService) -> Fake {
        Fake {
            data: service.data(),
        }
    }

    /// As a front does with a token: `start`, then `welcome` on the session it started.
    async fn begin(&self, token: String) -> Answer<Signed> {
        self.data.start(Some(token.clone()));
        let begun = self.data.session().welcome().await?;
        Ok(Signed {
            token,
            user: begun.user,
            offer: begun.offer,
            invitation_error: begun.invitation_error,
        })
    }

    async fn signed(&self, signed: Answer<SignedIn>) -> Answer<Signed> {
        self.begin(signed?.token).await
    }

    async fn login(&self, username: &str, password: &str) -> Answer<Signed> {
        let signed = self
            .data
            .login(username.to_owned(), password.to_owned())
            .await;
        self.signed(signed).await
    }

    async fn sign_in_with(
        &self,
        provider: &str,
        token: &str,
        nonce: Option<String>,
    ) -> Answer<Signed> {
        let signed = self
            .data
            .sign_in_with(provider.to_owned(), token.to_owned(), nonce)
            .await;
        self.signed(signed).await
    }

    async fn resume(&self, token: String) -> Answer<SessionUser> {
        Ok(self.begin(token).await?.user)
    }

    /// Ends the session here at once, then tells the service with its token.
    async fn logout(&self) -> Answer<()> {
        let session = self.data.session();
        self.data.end();
        session.logout().await
    }

    // Each call takes its session when it is made, as a front's.

    fn refresh(&self) -> impl Future<Output = Answer<SessionUser>> + use<> {
        let session = self.data.session();
        async move { session.me().await }
    }

    fn families(&self) -> impl Future<Output = Answer<Vec<FamilyView>>> + use<> {
        let session = self.data.session();
        async move { session.list_family("{}".to_owned()).await }
    }

    fn lists(&self, family_id: i64) -> impl Future<Output = Answer<Vec<TodoListView>>> + use<> {
        let session = self.data.session();
        async move {
            session
                .list_todo_list(filtered("family_id", family_id))
                .await
        }
    }

    fn todos(&self, list_id: i64) -> impl Future<Output = Answer<Vec<TodoView>>> + use<> {
        let session = self.data.session();
        async move { session.list_todo(filtered("list_id", list_id)).await }
    }

    fn add_todo(
        &self,
        list_id: i64,
        title: &str,
    ) -> impl Future<Output = Answer<TodoView>> + use<> {
        let (session, title) = (self.data.session(), title.to_owned());
        async move { session.add_todo(list_id, title).await }
    }

    fn rename_todo(&self, id: i64, title: &str) -> impl Future<Output = Answer<TodoView>> + use<> {
        let (session, title) = (self.data.session(), title.to_owned());
        async move { session.rename_todo(id, title).await }
    }

    fn set_todo_done(&self, id: i64, done: bool) -> impl Future<Output = Answer<TodoView>> + use<> {
        let session = self.data.session();
        let changes = TodoChanges {
            done: Some(done),
            ..Default::default()
        };
        async move { session.update_todo(id, changes).await }
    }

    fn delete_todo(&self, id: i64) -> impl Future<Output = Answer<i64>> + use<> {
        let session = self.data.session();
        async move { session.delete_todo(id).await }
    }

    fn open_invitation(
        &self,
        link: String,
    ) -> impl Future<Output = Answer<Option<InvitationOffer>>> + use<> {
        let session = self.data.session();
        async move { session.open_invitation(link).await }
    }

    fn accept_invitation(&self, offer_id: &str) -> impl Future<Output = Answer<Joined>> + use<> {
        let (session, offer_id) = (self.data.session(), offer_id.to_owned());
        async move { session.accept_invitation(offer_id).await }
    }

    fn decline_invitation(&self) {
        self.data.decline_invitation();
    }

    fn has_pending_invitation(&self) -> bool {
        self.data.has_pending_invitation()
    }

    fn leave_family(&self, family_id: i64) -> impl Future<Output = Answer<()>> + use<> {
        let session = self.data.session();
        async move { session.leave_family(family_id).await }
    }

    fn people(&self, family_id: i64) -> impl Future<Output = Answer<FamilyPeople>> + use<> {
        let session = self.data.session();
        async move { session.people(family_id).await }
    }

    fn invite(
        &self,
        family_id: i64,
        email: &str,
        role: Option<String>,
    ) -> impl Future<Output = Answer<FamilyPeople>> + use<> {
        let (session, email) = (self.data.session(), email.to_owned());
        async move { session.invite(family_id, email, role).await }
    }

    fn revoke_invitation(
        &self,
        family_id: i64,
        invitation_id: i64,
    ) -> impl Future<Output = Answer<FamilyPeople>> + use<> {
        let session = self.data.session();
        async move { session.revoke_invitation(family_id, invitation_id).await }
    }
}

fn provider() -> (Fake, FakeService) {
    let service = FakeService::seeded();
    (Fake::new(&service), service)
}

async fn logged_in() -> (Fake, FakeService) {
    let (provider, service) = provider();
    provider.login("demo_mom", PASSWORD).await.unwrap();
    service.state().requests.clear();
    (provider, service)
}

async fn open_counts(provider: &Fake) -> Vec<(String, i64)> {
    let lists = provider.lists(1).await.unwrap();
    lists.into_iter().map(|l| (l.title, l.open_count)).collect()
}

async fn labels(provider: &Fake, list_id: i64) -> Vec<String> {
    let todos = provider.todos(list_id).await.unwrap();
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

fn app_error(error: &ProviderError, code: &str) -> bool {
    error.kind == ErrorKind::App && error.code.as_deref() == Some(code)
}

/// What `begin` asks: who am I, and the session's connection (a count, to open it).
const BEGUN: [&str; 3] = ["GET /me", "CONNECT /ws", "count families.Family"];

#[tokio::test]
async fn a_login_gives_the_token_and_opens_the_sessions_connection() {
    let (provider, service) = provider();
    let session = provider.login("demo_mom", PASSWORD).await.unwrap();
    assert_eq!(session.token, "token-1");
    assert_eq!(session.user.username, "demo_mom");
    assert!(!format!("{session:?}").contains("token-1"));
    // who am I, and the connection of the data API: nothing is loaded
    let mut begun = vec!["POST /auth/login"];
    begun.extend(BEGUN);
    assert_eq!(service.requests(), begun);
    assert_eq!(service.open_connections(1).await, 1);
    let families = provider.families().await.unwrap();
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
    let asked = service.requests().split_off(4);
    assert_eq!(
        asked,
        [
            "list families.Family",
            "list todos.TodoList",
            "expression_values todos.TodoList",
            "list todos.Todo"
        ]
    );
}

#[tokio::test]
async fn a_wrong_password_is_invalid_credentials_and_nothing_is_readable() {
    let (provider, service) = provider();
    let error = provider.login("demo_mom", "wrong").await.unwrap_err();
    assert!(app_error(&error, INVALID_CREDENTIALS), "{error:?}");
    assert_eq!(error.message, "That username and password don't match.");
    assert_eq!(service.requests(), ["POST /auth/login"]);
    let error = provider.families().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unauthorized);
}

#[tokio::test]
async fn adding_a_todo_goes_to_the_service_and_the_count_is_the_services() {
    let (provider, service) = logged_in().await;
    let made = provider.add_todo(10, "  Eggs ").await.unwrap();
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
    let done = provider.set_todo_done(20, true).await.unwrap();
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
    let error = provider.rename_todo(20, "   ").await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Refused);
    assert!(
        error.message.starts_with("title: 1 to 200 characters"),
        "{}",
        error.message
    );
    assert!(service.requests().is_empty(), "nothing was sent");
    // a client that sends it all the same meets the database's rule, which has no words
    let blank = TodoChanges {
        title: Some("   ".into()),
        ..Default::default()
    };
    let error = provider
        .data
        .session()
        .update_todo(20, blank)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Constraint);
    assert_eq!(labels(&provider, 10).await, ["Milk", "Bread", "Apples"]);
    let renamed = provider.rename_todo(20, "Oat milk").await.unwrap();
    assert_eq!(renamed.title, "Oat milk");
}

#[tokio::test]
async fn deleting_a_todo_removes_it_and_a_second_delete_deletes_nothing() {
    let (provider, service) = logged_in().await;
    assert_eq!(provider.delete_todo(21).await.unwrap(), 1);
    assert_eq!(service.requests(), ["delete todos.Todo"]);
    assert_eq!(labels(&provider, 10).await, ["Milk", "Apples"]);
    assert_eq!(
        open_counts(&provider).await,
        counts(&[("Chores", 1), ("Groceries", 2)])
    );
    // the generated delete answers how many rows went: none now
    assert_eq!(provider.delete_todo(21).await.unwrap(), 0);
}

/// Offline nothing is read and nothing written, and the error says what is known: a write on a
/// connection that was lost may have reached the service; one that could not connect did not.
#[tokio::test]
async fn offline_is_unavailable_and_says_whether_a_write_may_have_been_saved() {
    let (provider, service) = logged_in().await;
    service.state().offline = true;
    // the connection was open: the request went out, and no answer came
    let error = provider.set_todo_done(20, true).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unanswered);
    assert!(
        error.message.contains("may or may not have been saved"),
        "{}",
        error.message
    );
    assert_eq!(service.open_connections(0).await, 0);
    // no connection any more: this one was never sent
    let error = provider.set_todo_done(20, true).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unavailable);
    assert!(
        error.message.contains("Nothing was changed"),
        "{}",
        error.message
    );
    // a store on the service keeps no rows: reading waits for the service too
    let read = provider.lists(1).await.unwrap_err();
    let who = provider.refresh().await.unwrap_err();
    for error in [read, who] {
        assert_eq!(error.kind, ErrorKind::Unavailable);
    }
    // back: the session stands (it was the network, not the token), on a new connection
    service.state().offline = false;
    assert_eq!(labels(&provider, 10).await, ["Milk", "Bread", "Apples"]);
    assert_eq!(service.open_connections(1).await, 1);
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
    let _ = provider.lists(1).await;
    service.state().offline = false;
    assert_eq!(service.open_connections(0).await, 0);
    service.state().requests.clear();
    provider.set_todo_done(20, true).await.unwrap();
    assert_eq!(service.requests(), ["CONNECT /ws", "update todos.Todo"]);

    // a read whose connection ends under it: asked once more
    let (provider, service) = logged_in().await;
    let hold = service.hold("list families.Family", true);
    let (families, ()) = tokio::join!(provider.families(), async {
        hold.arrived.notified().await;
        service.state().offline = true;
        hold.release.notify_one();
        // the request is dropped with its connection; the service comes back at once
        tokio::task::yield_now().await;
        service.state().offline = false;
    });
    match families {
        Ok(families) => assert_eq!(families[0].name, "Demo family"),
        // the second try may still have met the service offline
        Err(error) => assert_eq!(error.kind, ErrorKind::Unavailable),
    }
}

/// The service closes a connection that asked nothing for a while (1000 `idle`). The next
/// call, a read or a write, opens another and is answered: nobody sees an error.
#[tokio::test]
async fn a_connection_the_service_closed_as_idle_is_opened_again_without_a_word() {
    for write in [true, false] {
        let (provider, service) = provider();
        service.state().idle = Some(std::time::Duration::from_millis(60));
        provider.login("demo_mom", PASSWORD).await.unwrap();
        service.state().requests.clear();
        // as long as the machine takes (the idle timeout is the service's, 60 ms here)
        for _ in 0..2000 {
            if service.state().open == 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(service.state().open, 0, "the service closed it");
        if write {
            let done = provider.set_todo_done(20, true);
            assert_eq!(done.await.unwrap().label, "✓ Milk");
            assert_eq!(service.requests(), ["CONNECT /ws", "update todos.Todo"]);
        } else {
            assert_eq!(labels(&provider, 10).await, ["Milk", "Bread", "Apples"]);
            assert_eq!(service.requests(), ["CONNECT /ws", "list todos.Todo"]);
        }
        // who am I was not asked: the connection was known to be gone before anything was sent
        assert_eq!(service.open_connections(1).await, 1);
    }
}

/// A request over the connection's rate is told when to try again, is not a lost connection
/// and not an ended session: the connection stays, and nothing was written.
#[tokio::test]
async fn a_request_the_service_refuses_as_too_fast_says_try_again_and_keeps_the_connection() {
    let (provider, service) = logged_in().await;
    service.state().too_fast = true;
    let write = provider.set_todo_done(20, true).await.unwrap_err();
    let read = provider.lists(1).await.unwrap_err();
    for error in [write, read] {
        assert_eq!(error.kind, ErrorKind::RateLimited);
        assert_eq!(error.retry_after_secs, Some(2), "1500 ms, rounded up");
        assert_eq!(error.message, "Too many requests. Try again in a moment.");
    }
    assert_eq!(service.open_connections(1).await, 1);
    assert_eq!(
        service.requests(),
        [
            "update todos.Todo (too fast)",
            "list todos.TodoList (too fast)"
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
    let error = provider.add_todo(10, "Eggs").await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unauthorized);
    // the service closed the connection without carrying the write out, and said why with the
    // close code (4401): nobody had to ask who I am
    assert_eq!(service.requests(), ["insert todos.Todo"]);
    assert_eq!(service.state().todos.len(), 6);
    // the session is over here too
    assert_eq!(service.open_connections(0).await, 0);
    let error = provider.families().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unauthorized);
    assert_eq!(service.requests().len(), 1, "nothing more was asked");
}

/// A connection the service closed with a code that is not about the session (1009: a message
/// over its limit; 1008: a frame over the rate without an id): nobody asks who I am. A read is
/// asked again on a new connection; a write is reported, never sent again.
#[tokio::test]
async fn a_connection_closed_with_another_code_is_not_an_ended_session() {
    for code in [1009, 1008] {
        let (provider, service) = logged_in().await;
        service.state().close_next = Some(code);
        assert_eq!(labels(&provider, 10).await, ["Milk", "Bread", "Apples"]);
        assert_eq!(
            service.requests(),
            ["list todos.Todo", "CONNECT /ws", "list todos.Todo"],
            "{code}"
        );
        service.state().requests.clear();
        service.state().close_next = Some(code);
        let error = provider.set_todo_done(20, true).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Unanswered, "{code}");
        assert!(
            error.message.contains("may or may not have been saved"),
            "{}",
            error.message
        );
        assert_eq!(service.requests(), ["update todos.Todo"]);
        // the session stands
        assert_eq!(labels(&provider, 10).await, ["Milk", "Bread", "Apples"]);
    }
}

/// Another close code (1009) while the session had really ended at the service: the code says
/// nothing of the session, so nobody asks then. A read asks again on a new connection, whose
/// upgrade is refused (401), and so notices it in the same call; a write is reported as
/// possibly saved, and the ended session is noticed at the next call.
#[tokio::test]
async fn another_close_code_while_the_session_had_ended_is_noticed_by_the_next_connection() {
    // a read: in the same call
    let (provider, service) = logged_in().await;
    service.state().tokens.clear();
    service.state().close_next = Some(1009);
    let error = provider.families().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unauthorized);
    assert_eq!(service.requests(), ["list families.Family", "CONNECT /ws"]);

    // a write: reported, never sent again; the next call notices
    let (provider, service) = logged_in().await;
    service.state().tokens.clear();
    service.state().close_next = Some(1009);
    let error = provider.set_todo_done(20, true).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unanswered);
    assert_eq!(service.requests(), ["update todos.Todo"]);
    let error = provider.families().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unauthorized);
    assert_eq!(service.requests(), ["update todos.Todo", "CONNECT /ws"]);
}

/// The service takes no more connections of the user (429; a page: 4429), or could not check
/// the session (503; a page: 1013): `Unavailable`, a write not made, and the session stands.
#[tokio::test]
async fn too_many_connections_and_an_unchecked_session_keep_the_session() {
    for (status, says) in [
        (429, "open in too many places"),
        (503, "Can't reach the server"),
    ] {
        let (provider, service) = logged_in().await;
        // the connection of the sign-in is gone (idle); the next upgrade is refused
        service.state().close_next = Some(1000);
        let _ = provider.lists(1).await;
        assert_eq!(service.open_connections(1).await, 1);
        service.state().close_next = Some(1000);
        let _ = provider.set_todo_done(22, false).await;
        assert_eq!(service.open_connections(0).await, 0);
        service.state().requests.clear();
        service.state().refuse_next = Some(status);
        let error = provider.set_todo_done(20, true).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Unavailable, "{status}");
        assert!(error.message.contains(says), "{status}: {}", error.message);
        assert_eq!(service.requests(), ["CONNECT /ws"], "{status}: not made");
        // the session stands: the next call is answered
        assert_eq!(labels(&provider, 10).await, ["Milk", "Bread", "Apples"]);
    }
}

#[tokio::test]
async fn a_kept_token_resumes_the_session_and_a_dead_one_is_unauthorized() {
    let (first, service) = logged_in().await;
    drop(first);
    let again = Fake::new(&service);
    let user = again.resume("token-1".to_owned()).await.unwrap();
    assert_eq!(user.first_name, "Demo");
    assert_eq!(open_counts(&again).await.len(), 2);

    let stranger = Fake::new(&service);
    service.state().requests.clear();
    let error = stranger.resume("made-up".to_owned()).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unauthorized);
    assert_eq!(service.requests(), ["GET /me"], "no connection was opened");
}

#[tokio::test]
async fn logout_tells_the_service_and_forgets_here_even_offline() {
    let (provider, service) = logged_in().await;
    provider.logout().await.unwrap();
    assert!(service.state().tokens.is_empty());
    assert_eq!(
        service.open_connections(0).await,
        0,
        "the connection goes with the session"
    );
    let error = provider.families().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unauthorized);

    let (provider, service) = logged_in().await;
    service.state().offline = true;
    let error = provider.logout().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unavailable);
    service.state().offline = false;
    assert_eq!(service.open_connections(0).await, 0);
    let error = provider.families().await.unwrap_err();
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
    let error = provider.set_todo_done(21, true).await.unwrap_err();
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

/// The store is the service's data API: what the policy lets a member do, the store does.
#[tokio::test]
async fn the_store_does_what_the_services_policy_allows_and_no_more() {
    let (provider, service) = logged_in().await;
    let session = provider.data.session();
    let store = session.store();
    let row = store.get::<todo::Model>(20).await.unwrap().unwrap();
    // who made it is a row now: a member of the family, by name
    let by = row.created_by(&store).await.unwrap().unwrap();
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
    let error = family_todo_models::accounts::auth_token::Model::objects(&store)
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
    let Ok(families) = provider.families().await else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for family in families {
        for list in provider.lists(family.id).await.unwrap() {
            let todos = provider.todos(list.id).await.unwrap();
            found.extend(todos.into_iter().map(|t| t.title));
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
        assert_eq!(service.open_connections(0).await, 0);
        hold.release.notify_one();
    });
    assert_eq!(synced.unwrap_err().kind, ErrorKind::Superseded);
    assert!(shown(&provider).await.is_empty());

    // rows
    let (provider, service) = logged_in().await;
    let hold = service.hold("list todos.Todo", false);
    let (todos, ()) = tokio::join!(provider.todos(10), async {
        hold.arrived.notified().await;
        provider.logout().await.unwrap();
        hold.release.notify_one();
    });
    assert_eq!(todos.unwrap_err().kind, ErrorKind::Superseded);
    assert_eq!(service.open_connections(0).await, 0);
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
    let hold = service.hold("list todos.Todo", false);
    let (todos, ()) = tokio::join!(provider.todos(10), async {
        hold.arrived.notified().await;
        provider.login("other_mom", PASSWORD).await.unwrap();
        hold.release.notify_one();
    });
    assert_eq!(todos.unwrap_err().kind, ErrorKind::Superseded);
    // and the new session goes on, on a connection of its own
    assert_eq!(shown(&provider).await, OTHERS);

    // nor a member's value joined to the next user's rows: the lists and their open_count are
    // one session's
    provider.login("demo_mom", PASSWORD).await.unwrap();
    let hold = service.hold("expression_values todos.TodoList", false);
    let (lists, ()) = tokio::join!(provider.lists(1), async {
        hold.arrived.notified().await;
        provider.login("other_mom", PASSWORD).await.unwrap();
        hold.release.notify_one();
    });
    assert_eq!(lists.unwrap_err().kind, ErrorKind::Superseded);
    assert_eq!(shown(&provider).await, OTHERS);
}

#[tokio::test]
async fn a_write_answered_after_the_next_login_returns_nothing() {
    // an insert, a change and a delete, each answered late
    let (provider, service) = logged_in().await;
    let hold = service.hold("insert todos.Todo", false);
    let (made, ()) = tokio::join!(provider.add_todo(10, "Eggs"), async {
        hold.arrived.notified().await;
        provider.login("other_mom", PASSWORD).await.unwrap();
        hold.release.notify_one();
    });
    assert_eq!(made.unwrap_err().kind, ErrorKind::Superseded);
    assert_eq!(shown(&provider).await, OTHERS);

    let (provider, service) = logged_in().await;
    let hold = service.hold("update todos.Todo", false);
    let (done, ()) = tokio::join!(provider.set_todo_done(20, true), async {
        hold.arrived.notified().await;
        provider.login("other_mom", PASSWORD).await.unwrap();
        hold.release.notify_one();
    });
    assert_eq!(done.unwrap_err().kind, ErrorKind::Superseded);
    assert_eq!(shown(&provider).await, OTHERS);

    let (provider, service) = logged_in().await;
    let hold = service.hold("delete todos.Todo", false);
    let (deleted, ()) = tokio::join!(provider.delete_todo(20), async {
        hold.arrived.notified().await;
        provider.login("other_mom", PASSWORD).await.unwrap();
        hold.release.notify_one();
    });
    assert_eq!(deleted.unwrap_err().kind, ErrorKind::Superseded);
    assert_eq!(shown(&provider).await, OTHERS);
}

/// A call made in one statement, a sign-in in the next: the call is the first session's, never
/// the next user's, however late its work starts.
#[tokio::test]
async fn a_call_made_before_the_next_sign_in_is_never_the_next_users() {
    let (provider, service) = logged_in().await;
    let signed = provider
        .data
        .login("other_mom".to_owned(), PASSWORD.to_owned())
        .await
        .unwrap();
    let made = provider.add_todo(30, "Balloons");
    provider.begin(signed.token).await.unwrap();
    assert_eq!(made.await.unwrap_err().kind, ErrorKind::Superseded);
    assert_eq!(service.state().todos.len(), 6, "written nowhere");
}

#[tokio::test]
async fn a_refusal_of_the_previous_sessions_token_does_not_end_the_next_session() {
    let (provider, service) = logged_in().await;
    // the service looks at the token only when it carries the request out: by then token-1 is
    // deleted, and it closes the connection of the first session
    let hold = service.hold("list families.Family", true);
    let (families, ()) = tokio::join!(provider.families(), async {
        hold.arrived.notified().await;
        provider.logout().await.unwrap();
        provider.login("other_mom", PASSWORD).await.unwrap();
        hold.release.notify_one();
    });
    assert_eq!(families.unwrap_err().kind, ErrorKind::Superseded);
    // the refusal was the old session's: the new one still reads and writes
    assert_eq!(shown(&provider).await, OTHERS);
    provider.add_todo(30, "Balloons").await.unwrap();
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
    // the service no longer takes the session's token: the session is over (the hooks and
    // notifiers sign out on `session_ended`)
    assert_eq!(
        (error.kind, error.session_ended),
        (ErrorKind::Unauthorized, true)
    );
    // not signed in at all is unauthorized too: there is no session to be superseded
    provider.data.end();
    let error = provider.refresh().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unauthorized);
}

/// Review of Task 19 (I-1): what is not data is sent with the token of the session the call was
/// made on, taken from that session (`DataSession::token`), and no other: a front cannot pair a
/// session with another user's token, because it gives none. A call of a session that is over
/// is `Superseded` and sends nothing; one of nobody's session, `Unauthorized`.
#[tokio::test]
async fn an_account_call_is_sent_with_its_own_sessions_token_only() {
    let (provider, service) = logged_in().await;
    let first = provider.data.session();
    let signed = provider
        .data
        .login("other_mom".to_owned(), PASSWORD.to_owned())
        .await
        .unwrap();
    // a session started without its welcome: its calls are sent with ITS token
    provider.data.start(Some(signed.token));
    service.state().requests.clear();
    let me = provider.refresh().await.unwrap();
    assert_eq!(me.username, "other_mom");
    // the earlier session is over: its call sends nothing, with no token
    service.state().requests.clear();
    let error = first.me().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Superseded);
    let error = first.invite(1, "x@example.org".to_owned(), None).await;
    assert_eq!(error.unwrap_err().kind, ErrorKind::Superseded);
    assert!(service.requests().is_empty(), "nothing was sent");
    // nobody signed in: nothing to send it with
    provider.data.end();
    let error = provider.data.session().welcome().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unauthorized);
    assert!(service.requests().is_empty(), "nothing was sent");
}

/// Review of Task 19 (M3): a late logout of an older session leaves the current one as it is:
/// who it is, and the link that waits in it.
#[tokio::test]
async fn a_late_logout_of_an_older_session_touches_nothing_of_the_current_one() {
    let (provider, service) = logged_in().await;
    let first = provider.data.session();
    provider.data.end();
    provider.login("demo_kid", PASSWORD).await.unwrap();
    let link = invited(&service, "kid@example.org").await;
    let offer = provider.open_invitation(link).await.unwrap();
    assert!(offer.is_some());
    // the first session's logout arrives now, with its own token
    first.logout().await.unwrap();
    assert!(
        provider.has_pending_invitation(),
        "the current session's link waits"
    );
    assert_eq!(provider.refresh().await.unwrap().username, "demo_kid");
    provider.people(1).await.unwrap();
}

// --- Sign-in with a provider, and invitations

use crate::testing::{NONCE, id_token};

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
    let families = provider.families().await.unwrap();
    families.into_iter().map(|f| f.name).collect()
}

/// An invitation into the Demo family, made by its organiser; the token of its link.
async fn invited(service: &FakeService, email: &str) -> String {
    let organiser = Fake::new(service);
    organiser.login("demo_mom", PASSWORD).await.unwrap();
    organiser.invite(1, email, None).await.unwrap();
    let link = service.state().invitations.last().unwrap().1.clone();
    service.state().requests.clear();
    link
}

#[tokio::test]
async fn the_sign_in_screen_learns_which_providers_are_configured() {
    let (provider, service) = provider();
    let config = provider.data.sign_in_config().await.unwrap();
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
    let config = provider.data.sign_in_config().await.unwrap();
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
    let mut begun = vec!["POST /auth/provider"];
    begun.extend(BEGUN);
    assert_eq!(service.requests(), begun);
    // the ID token goes with the nonce it was asked with, and nothing else
    assert_eq!(
        service.state().sign_ins,
        [
            serde_json::json!({"provider": "google", "id_token": id_token("demo_mom"), "nonce": NONCE})
        ]
    );
    assert_eq!(family_names(&provider).await, ["Demo family"]);
    // an access token (Facebook on the web) goes alone
    let _ = provider
        .data
        .sign_in_with("facebook".to_owned(), "EAAB".to_owned(), None)
        .await;
    assert_eq!(
        service.state().sign_ins[1],
        serde_json::json!({"provider": "facebook", "access_token": "EAAB"})
    );
}

#[tokio::test]
async fn a_refused_sign_in_says_so_and_leaves_the_session_as_it_was() {
    let (provider, service) = logged_in().await;
    let error = provider
        .sign_in_with(
            "google",
            "a-token-google-never-made",
            Some(NONCE.to_owned()),
        )
        .await
        .unwrap_err();
    assert!(app_error(&error, SIGN_IN_REFUSED), "{error:?}");
    assert!(
        error.message.contains("sign-in was refused"),
        "{}",
        error.message
    );
    // a sign-in gives a token and starts nothing: the session there was stands (a front shows
    // the sign-in to nobody who is signed in)
    assert_eq!(family_names(&provider).await, ["Demo family"]);
    // a provider that is not configured: the service's words
    let error = provider
        .sign_in_with("apple", "x", Some(NONCE.to_owned()))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Refused);
    assert!(error.message.contains("not configured"));
    assert_eq!(
        service.requests(),
        [
            "POST /auth/provider",
            "list families.Family",
            "POST /auth/provider"
        ]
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
    let mut asked = vec!["POST /auth/provider"];
    asked.extend(BEGUN);
    asked.push("POST /invitations/preview");
    assert_eq!(service.requests(), asked);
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
    let error = provider
        .accept_invitation(&offer.offer_id)
        .await
        .unwrap_err();
    assert!(app_error(&error, NOT_THE_OFFER_SHOWN), "{error:?}");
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
    let error = provider
        .accept_invitation(&offer.offer_id)
        .await
        .unwrap_err();
    assert!(app_error(&error, NOT_THE_OFFER_SHOWN), "{error:?}");
    // the invitation is untouched: the link still works for whoever opens and accepts it
    let guest = Fake::new(&service);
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
    let provider = Fake::new(&service);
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
    let organiser = Fake::new(service);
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
    assert!(app_error(&refused, NOT_THE_OFFER_SHOWN), "{refused:?}");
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
        let error = provider.accept_invitation(id).await.unwrap_err();
        assert!(app_error(&error, NOT_THE_OFFER_SHOWN), "{id}: {error:?}");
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
    let error = provider
        .accept_invitation(&offer.offer_id)
        .await
        .unwrap_err();
    assert!(app_error(&error, NOT_THE_OFFER_SHOWN), "{error:?}");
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
    let error = provider
        .accept_invitation(&offer.offer_id)
        .await
        .unwrap_err();
    assert!(app_error(&error, NOT_THE_OFFER_SHOWN), "{error:?}");

    // a sign-in that is refused begins no session: the session there is keeps its link, and
    // the next person to sign in is offered nothing of it
    let offer = provider
        .open_invitation(link.clone())
        .await
        .unwrap()
        .unwrap();
    assert!(provider.login("newcomer", "wrong").await.is_err());
    assert!(provider.has_pending_invitation());
    let session = provider.login("newcomer", PASSWORD).await.unwrap();
    assert_eq!(session.offer, None, "the link was demo_kid's session's");
    assert!(!provider.has_pending_invitation());
    let error = provider
        .accept_invitation(&offer.offer_id)
        .await
        .unwrap_err();
    assert!(app_error(&error, NOT_THE_OFFER_SHOWN), "{error:?}");

    // the service refuses the session's token (ended elsewhere): the session is over, the link too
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
    assert!(provider.lists(1).await.unwrap().is_empty());
    assert_eq!(
        provider.leave_family(1).await.unwrap_err().kind,
        ErrorKind::NotFound
    );

    // demo_mom is its only organiser: the service's words, and she stays
    let provider = Fake::new(&service);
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
    // the row is the generated view, the members are the generated members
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
    let guest = Fake::new(&service);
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
    let session = provider.data.session();
    let store = session.store();
    let asked = family_todo_models::families::invitation::Model::objects(&store);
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

// --- Rows in memory: the fronts' fixture (`front/fixture.json`)

fn in_memory() -> Data {
    Data::in_memory(crate::testing::fixture()).unwrap()
}

#[tokio::test]
async fn in_memory_the_rows_come_in_djangos_order_with_the_fixtures_open_count() {
    let data = in_memory();
    let session = data.session();
    let families = session.list_family("{}".to_owned()).await.unwrap();
    assert_eq!(families[0].name, "Demo family");
    let lists = session
        .list_todo_list(filtered("family_id", 1))
        .await
        .unwrap();
    let shown: Vec<(&str, i64)> = lists
        .iter()
        .map(|l| (l.title.as_str(), l.open_count))
        .collect();
    // TodoList.Meta.ordering, and the fixture's value (no count of the rows held)
    assert_eq!(shown, [("Chores", 1), ("Groceries", 2)]);
    let todos = session.list_todo(filtered("list_id", 10)).await.unwrap();
    let labels: Vec<&str> = todos.iter().map(|t| t.label.as_str()).collect();
    // Todo.Meta.ordering: done, due (NULLs last), created, id; the generated label
    assert_eq!(labels, ["Bread", "Milk", "✓ Apples"]);
    assert!(todos[0].is_assigned && !todos[1].is_assigned);
    // the title rule's members are in every view
    assert_eq!(
        (
            todos[0].cleaned_title.as_str(),
            todos[0].title_problem.clone()
        ),
        ("Bread", None)
    );
}

#[tokio::test]
async fn in_memory_a_new_list_has_the_fixtures_default_open_count() {
    let data = in_memory();
    let made = data
        .session()
        .insert_todo_list(crate::generated::views::TodoListNew {
            id: Some(12),
            family_id: 1,
            title: "Garden".to_owned(),
            created_by_id: Some(1),
            created: Some("2026-12-21T10:00:00+00:00".to_owned()),
        })
        .await
        .unwrap();
    // `expression_defaults`: the store computes no expression, the fixture says what a new
    // list's is; every list of the family reads again
    assert_eq!(made.open_count, 0);
    let lists = data
        .session()
        .list_todo_list(filtered("family_id", 1))
        .await
        .unwrap();
    assert_eq!(lists.len(), 3);
}

#[tokio::test]
async fn in_memory_completing_renaming_and_deleting_change_the_rows() {
    let data = in_memory();
    let session = data.session();
    let done = TodoChanges {
        done: Some(true),
        ..Default::default()
    };
    let milk = session.update_todo(20, done).await.unwrap();
    assert_eq!((milk.done, milk.label.as_str()), (true, "✓ Milk"));
    let renamed = session
        .rename_todo(20, "  Oat milk ".to_owned())
        .await
        .unwrap();
    assert_eq!(renamed.label, "✓ Oat milk");
    let error = session.rename_todo(20, "   ".to_owned()).await.unwrap_err();
    assert!(error.message.starts_with("title: 1 to 200 characters"));
    assert_eq!(session.delete_todo(20).await.unwrap(), 1);
    assert_eq!(session.delete_todo(20).await.unwrap(), 0);
    let ids: Vec<i64> = session
        .list_todo(filtered("list_id", 10))
        .await
        .unwrap()
        .iter()
        .map(|t| t.id)
        .collect();
    assert_eq!(ids, [21, 22]);
    // rows in memory take no default: an insert names every NOT NULL field
    let error = session.add_todo(10, "Eggs".to_owned()).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Refused, "{error:?}");
}

/// What a form asks of a typed title (`Data::new_todo_cleaned_title`, `new_todo_title_problem`
/// of the row to insert) is the generated members' answer, as a stored row's view has it.
#[test]
fn a_form_asks_the_title_rule_of_what_was_typed() {
    let typed = |title: &str| TodoNew {
        id: None,
        list_id: 10,
        title: title.to_owned(),
        done: None,
        due: None,
        assigned_to_id: None,
        created_by_id: None,
        created: None,
        updated: None,
    };
    assert_eq!(
        Data::new_todo_cleaned_title(typed("  Eggs ")).unwrap(),
        "Eggs"
    );
    assert_eq!(Data::new_todo_title_problem(typed("Eggs")).unwrap(), None);
    let problem = Data::new_todo_title_problem(typed("\u{200b}")).unwrap();
    assert!(problem.unwrap().starts_with("title: 1 to 200 characters"));
    let row: todo::Model = serde_json::from_value(serde_json::json!({
        "id": 1, "list_id": 1, "title": " x", "done": false, "due": null, "assigned_to_id": null,
        "created_by_id": null, "created": "2026-12-21T10:00:00+00:00",
        "updated": "2026-12-21T10:00:00+00:00",
    }))
    .unwrap();
    // a stored row's own members say of its title what Django's rule says
    let view = TodoView::of(&row).unwrap();
    assert_eq!(
        view.title_problem.as_deref(),
        Some("title: no space at its ends")
    );
    assert_eq!(view.cleaned_title, "x");
    assert_eq!(row.title(), " x");
}
