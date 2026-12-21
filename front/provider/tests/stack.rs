//! The provider against the real stack (PostgreSQL, the Django seed, the Rust service), with the
//! real transport: the generated `Data` on the bridge's WebSocket (the library's contract: the
//! data subprotocol, the token in `Authorization: Bearer`) and `Account` on the service's
//! endpoints. Run through `front/scripts/with-stack.sh` (`make front-test-stack`), which gives
//! FRONT_API_URL, DEMO_USER and DEMO_PASSWORD.

use family_todo_front::custom::app::Account;
use family_todo_front::session::{Session, SignInNonce};
use family_todo_front::views::{FamilyPeople, InvitationOffer, Joined, SessionUser, SignInConfig};
use family_todo_front::{
    Data, ErrorKind, FamilyView, ProviderError, TodoChanges, TodoListView, TodoView,
};

fn env(name: &str) -> String {
    std::env::var(name)
        .unwrap_or_else(|_| panic!("{name} is not set: run through front/scripts/with-stack.sh"))
}

type Answer<T> = Result<T, ProviderError>;

fn filtered(field: &str, value: i64) -> String {
    serde_json::json!({"filter": {"lookup": {"field": field, "op": "exact", "value": value}}})
        .to_string()
}

/// What a front holds: its `Account` and its one `Data`, on the data API the account names.
/// Every call takes the session when it is made.
struct Provider {
    account: Account,
    data: Data,
}

/// A sign-in, as a front keeps it: the token, and the begun session.
struct Signed {
    token: String,
    user: SessionUser,
    offer: Option<InvitationOffer>,
    invitation_error: Option<String>,
}

/// Never prints the token.
impl std::fmt::Debug for Signed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Signed")
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

impl Provider {
    fn open(url: String) -> Answer<Provider> {
        let account = Account::open(url)?;
        let data = Data::open(account.data_url())?;
        Ok(Provider { account, data })
    }

    async fn begin(&self, token: String) -> Answer<Signed> {
        self.data.start(Some(token.clone()));
        let session = self.data.session();
        let Session {
            user,
            offer,
            invitation_error,
        } = self
            .account
            .begin(&self.data, &session, token.clone())
            .await?;
        Ok(Signed {
            token,
            user,
            offer,
            invitation_error,
        })
    }

    async fn login(&self, user: String, password: String) -> Answer<Signed> {
        let signed = self.account.login(user, password).await?;
        self.begin(signed.token).await
    }

    async fn sign_in_with(
        &self,
        provider: String,
        token: String,
        nonce: Option<String>,
    ) -> Answer<Signed> {
        let signed = self.account.sign_in_with(provider, token, nonce).await?;
        self.begin(signed.token).await
    }

    async fn resume(&self, token: String) -> Answer<SessionUser> {
        Ok(self.begin(token).await?.user)
    }

    async fn refresh(&self) -> Answer<SessionUser> {
        self.account.me(&self.data, &self.data.session()).await
    }

    async fn logout(&self) -> Answer<()> {
        let session = self.data.session();
        self.data.end();
        self.account.logout(&session).await
    }

    async fn sign_in_config(&self) -> Answer<SignInConfig> {
        self.account.sign_in_config().await
    }

    fn new_nonce(&self) -> Answer<SignInNonce> {
        self.account.new_nonce()
    }

    async fn families(&self) -> Answer<Vec<FamilyView>> {
        self.data.session().family_list("{}".to_owned()).await
    }

    async fn lists(&self, family: i64) -> Answer<Vec<TodoListView>> {
        let session = self.data.session();
        session.todo_list_list(filtered("family_id", family)).await
    }

    async fn todos(&self, list: i64) -> Answer<Vec<TodoView>> {
        let session = self.data.session();
        session.todo_list(filtered("list_id", list)).await
    }

    async fn add_todo(&self, list: i64, title: String) -> Answer<TodoView> {
        self.data.session().add_todo(list, title).await
    }

    async fn rename_todo(&self, id: i64, title: String) -> Answer<TodoView> {
        self.data.session().rename_todo(id, title).await
    }

    async fn set_todo_done(&self, id: i64, done: bool) -> Answer<TodoView> {
        let changes = TodoChanges {
            done: Some(done),
            ..Default::default()
        };
        self.data.session().todo_update(id, changes).await
    }

    async fn delete_todo(&self, id: i64) -> Answer<i64> {
        self.data.session().todo_delete(id).await
    }

    async fn people(&self, family: i64) -> Answer<FamilyPeople> {
        let session = self.data.session();
        self.account.people(&self.data, &session, family).await
    }

    async fn invite(
        &self,
        family: i64,
        email: String,
        role: Option<String>,
    ) -> Answer<FamilyPeople> {
        let session = self.data.session();
        self.account
            .invite(&self.data, &session, family, email, role)
            .await
    }

    async fn revoke_invitation(&self, family: i64, id: i64) -> Answer<FamilyPeople> {
        let session = self.data.session();
        self.account
            .revoke_invitation(&self.data, &session, family, id)
            .await
    }

    async fn open_invitation(&self, link: String) -> Answer<Option<InvitationOffer>> {
        let session = self.data.session();
        self.account
            .open_invitation(&self.data, &session, link)
            .await
    }

    async fn accept_invitation(&self, offer_id: String) -> Answer<Joined> {
        let session = self.data.session();
        self.account
            .accept_invitation(&self.data, &session, offer_id)
            .await
    }

    fn decline_invitation(&self) {
        self.account.decline_invitation();
    }

    fn has_pending_invitation(&self) -> bool {
        self.account.has_pending_invitation()
    }

    async fn leave_family(&self, family: i64) -> Answer<()> {
        let session = self.data.session();
        self.account
            .leave_family(&self.data, &session, family)
            .await
    }
}

fn app_error(error: &ProviderError, code: &str) -> bool {
    error.kind == ErrorKind::App && error.code.as_deref() == Some(code)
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
    assert!(app_error(&refused, "invalid_credentials"), "{refused:?}");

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
    let labels = |todos: &[TodoView]| todos.iter().map(|t| t.label.clone()).collect::<Vec<_>>();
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
    assert_eq!(provider.delete_todo(eggs.id).await.unwrap(), 1);
    assert_eq!(provider.delete_todo(eggs.id).await.unwrap(), 0);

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
    // the policy narrows every query: nothing of theirs is in it
    assert!(provider.lists(theirs[0].id).await.unwrap().is_empty());
    assert!(provider.todos(garden[0].id).await.unwrap().is_empty());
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
        let detail = error.detail.unwrap_or_default();
        assert!(detail.contains("https"), "{detail}");
    }
    for taken in [
        "https://todo.example/api",
        "http://127.0.0.1:8088",
        "http://localhost:8088",
        "http://[::1]:8088",
    ] {
        assert!(Provider::open(taken.into()).is_ok(), "{taken}");
    }
    // an Android emulator's name for its host; anywhere else an ordinary private address, which
    // the data API's connection (`AppConnect`) refuses in clear text
    let emulator = Provider::open("http://10.0.2.2:8088".into());
    assert_eq!(emulator.is_ok(), cfg!(target_os = "android"));
}

/// The link of the invitation mailed to `email`: its token, read from the mail Django wrote
/// into STACK_MAIL_DIR (the stack's `send_outbox`; nothing is sent anywhere).
async fn mailed_link(email: &str) -> String {
    let dir = env("STACK_MAIL_DIR");
    for _ in 0..100 {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let text = std::fs::read_to_string(entry.path()).unwrap_or_default();
            if let (true, Some((_, rest))) = (text.contains(email), text.split_once("/i/")) {
                return rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || "-_".contains(*c))
                    .collect();
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("no invitation mail to {email} in {dir}");
}

/// An ID token of the TEST identity provider (front/scripts/test-idp.mjs) for `sub`, asked with
/// the hashed nonce as a provider's SDK is.
async fn test_id_token(sub: &str, hashed_nonce: &str) -> String {
    let body = format!(r#"{{"sub": "{sub}", "nonce": "{hashed_nonce}", "given_name": "Guest"}}"#);
    let answer = reqwest::Client::new()
        .post(format!("{}/token", env("TEST_IDP_URL")))
        .header("content-type", "application/json")
        .body(body)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let (_, rest) = answer.split_once(r#""id_token":""#).unwrap();
    rest.trim_end_matches("\"}").to_owned()
}

/// Signs in at the test provider as `sub`, after opening `link` (when given) signed out.
async fn guest(sub: &str, link: Option<&str>) -> (Provider, Signed) {
    let provider = Provider::open(env("FRONT_API_URL")).unwrap();
    if let Some(link) = link {
        assert_eq!(
            provider.open_invitation(link.to_owned()).await.unwrap(),
            None
        );
        assert!(provider.has_pending_invitation());
    }
    let nonce = provider.new_nonce().unwrap();
    let token = test_id_token(sub, &nonce.hashed).await;
    let session = provider
        .sign_in_with("test".into(), token, Some(nonce.nonce))
        .await
        .unwrap();
    (provider, session)
}

#[tokio::test]
#[ignore = "needs the running stack: front/scripts/with-stack.sh"]
async fn invitations_and_sign_in_with_a_provider_on_the_real_stack() {
    let (url, user, password) = (env("FRONT_API_URL"), env("DEMO_USER"), env("DEMO_PASSWORD"));
    let run = std::process::id();

    // No real provider is configured: the sign-in screen is told so. The test provider is
    // there because this stack's service is a test build.
    let organiser = Provider::open(url.clone()).unwrap();
    let config = organiser.sign_in_config().await.unwrap();
    assert_eq!(config.not_configured, ["Google", "Apple", "Facebook"]);
    assert_eq!(config.test_client_id, Some(env("TEST_IDP_CLIENT_ID")));

    // The organiser invites; the mail with the link is rendered by Django.
    organiser.login(user, password).await.unwrap();
    let family = organiser.families().await.unwrap()[0].id;
    let people = organiser.people(family).await.unwrap();
    assert!(people.can_invite);
    let member_count = people.members.len();
    let email = format!("guest-{run}@example.org");
    let people = organiser.invite(family, email.clone(), None).await.unwrap();
    let invited = people
        .invitations
        .iter()
        .find(|i| i.invitation.email == email)
        .unwrap();
    assert!(invited.is_open && invited.invitation.is_pending);
    let link = mailed_link(&email).await;
    assert_eq!(link.len(), 43);

    // The invited person opens the link, signs in with the provider, and is a member: the
    // family's lists are theirs to see.
    let (first, session) = guest(&format!("guest-{run}"), Some(&link)).await;
    // Signed in, and asked: nobody has joined by opening the link.
    let offer = session.offer.expect("the link that waited is offered");
    assert_eq!(
        (offer.family_name.as_str(), offer.invited_by.as_deref()),
        ("Demo family", Some("demo_mom"))
    );
    assert_eq!(session.invitation_error, None);
    assert!(
        session.user.username.starts_with("test_"),
        "{}",
        session.user.username
    );
    assert!(first.families().await.unwrap().is_empty());
    assert_eq!(
        organiser.people(family).await.unwrap().members.len(),
        member_count
    );
    // The person accepts, and is a member: the family's lists are theirs to see.
    let joined = first
        .accept_invitation(offer.offer_id.clone())
        .await
        .unwrap();
    assert_eq!(
        (joined.family_name.as_str(), joined.role.as_str()),
        ("Demo family", "child")
    );
    let lists = first.lists(family).await.unwrap();
    assert_eq!(
        lists.iter().map(|l| l.title.as_str()).collect::<Vec<_>>(),
        ["Chores", "Groceries"]
    );
    // a member, not an organiser: no invitations to see, none to make
    let theirs = first.people(family).await.unwrap();
    assert!(!theirs.can_invite && theirs.invitations.is_empty());
    assert_eq!(theirs.members.len(), member_count + 1);
    assert_eq!(
        first
            .invite(family, "x@example.org".into(), None)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Refused
    );

    // The same person signing in again is the same user.
    let (again, session) = guest(&format!("guest-{run}"), None).await;
    assert_eq!(session.user.id, first.refresh().await.unwrap().id);
    assert_eq!(again.families().await.unwrap().len(), 1);

    // A used link is refused for anybody else, already when it is looked at; their sign-in
    // stands, with no family.
    let (second, session) = guest(&format!("second-{run}"), Some(&link)).await;
    assert_eq!(session.offer, None);
    assert!(session.invitation_error.unwrap().contains("cannot be used"));
    assert!(second.families().await.unwrap().is_empty());
    let refused = second.open_invitation(link.clone()).await.unwrap_err();
    assert_eq!(refused.kind, ErrorKind::Refused);

    // Somebody declines: nothing is told to the service, the link still works; and a member
    // who joined leaves again, while the family's only organiser cannot.
    let declined = format!("declined-{run}@example.org");
    organiser
        .invite(family, declined.clone(), None)
        .await
        .unwrap();
    let declined_link = mailed_link(&declined).await;
    assert!(
        second
            .open_invitation(declined_link.clone())
            .await
            .unwrap()
            .is_some()
    );
    second.decline_invitation();
    assert!(!second.has_pending_invitation());
    assert!(second.families().await.unwrap().is_empty());
    let offered = second
        .open_invitation(declined_link)
        .await
        .unwrap()
        .unwrap();
    // a yes under another id than the one shown joins nobody
    let stale = second
        .accept_invitation("not-the-offer-shown".into())
        .await
        .unwrap_err();
    assert!(app_error(&stale, "not_the_offer_shown"), "{stale:?}");
    assert!(second.families().await.unwrap().is_empty());
    second.accept_invitation(offered.offer_id).await.unwrap();
    assert_eq!(second.families().await.unwrap().len(), 1);
    second.leave_family(family).await.unwrap();
    assert!(second.families().await.unwrap().is_empty());
    assert!(second.lists(family).await.unwrap().is_empty());
    let neighbour = Provider::open(env("FRONT_API_URL")).unwrap();
    neighbour
        .login("demo_neighbour".into(), env("DEMO_PASSWORD"))
        .await
        .unwrap();
    let theirs = neighbour.families().await.unwrap()[0].id;
    let last = neighbour.leave_family(theirs).await.unwrap_err();
    assert_eq!(last.kind, ErrorKind::Refused);
    assert!(last.message.contains("last organiser"), "{}", last.message);
    assert_eq!(neighbour.families().await.unwrap().len(), 1);

    // The organiser sees who joined, and revokes another invitation: its link is refused.
    let people = organiser.people(family).await.unwrap();
    let used = people
        .invitations
        .iter()
        .find(|i| i.invitation.email == email)
        .unwrap();
    assert_eq!(
        used.accepted_by.as_deref(),
        Some(session_username(&first).await.as_str())
    );
    assert!(!used.is_open);
    let email = format!("revoked-{run}@example.org");
    let people = organiser
        .invite(family, email.clone(), Some("parent".into()))
        .await
        .unwrap();
    let revoked_link = mailed_link(&email).await;
    let id = people
        .invitations
        .iter()
        .find(|i| i.invitation.email == email)
        .unwrap()
        .invitation
        .id;
    let people = organiser.revoke_invitation(family, id).await.unwrap();
    let revoked = people
        .invitations
        .iter()
        .find(|i| i.invitation.id == id)
        .unwrap();
    assert!(!revoked.is_open && revoked.invitation.revoked_at.is_some());
    assert_eq!(
        second.open_invitation(revoked_link).await.unwrap_err().kind,
        ErrorKind::Refused
    );
    assert!(second.families().await.unwrap().is_empty());

    // A token asked with another nonce than the one sent with it is refused.
    let provider = Provider::open(url).unwrap();
    let token = test_id_token("replayed", &provider.new_nonce().unwrap().hashed).await;
    let other_nonce = provider.new_nonce().unwrap().nonce;
    let refused = provider
        .sign_in_with("test".into(), token, Some(other_nonce))
        .await
        .unwrap_err();
    assert!(app_error(&refused, "sign_in_refused"), "{refused:?}");
    // and a real provider, which this stack does not configure, in the service's words
    let refused = provider
        .sign_in_with("google".into(), "x".into(), Some("n".repeat(20)))
        .await
        .unwrap_err();
    assert_eq!(refused.kind, ErrorKind::Refused);
    assert!(
        refused.message.contains("not configured"),
        "{}",
        refused.message
    );
}

async fn session_username(provider: &Provider) -> String {
    provider.refresh().await.unwrap().username
}

/// The data API's session on the real stack: a session ended at the service (a logout on
/// another device, with the same token) ends the open connection here, and the provider says
/// "sign in again", not "offline".
#[tokio::test]
#[ignore = "needs the running stack: front/scripts/with-stack.sh"]
async fn a_session_ended_at_the_service_ends_it_here_on_the_real_stack() {
    let (url, user, password) = (env("FRONT_API_URL"), env("DEMO_USER"), env("DEMO_PASSWORD"));
    let here = Provider::open(url.clone()).unwrap();
    let session = here.login(user, password).await.unwrap();
    let family = here.families().await.unwrap()[0].id;
    let list = here.lists(family).await.unwrap()[0].id;
    let before = here.todos(list).await.unwrap().len();

    // the same session on another device, which logs out: the service deletes the token
    let elsewhere = Provider::open(url).unwrap();
    elsewhere.resume(session.token.clone()).await.unwrap();
    elsewhere.logout().await.unwrap();

    // here the connection is still open: the next write is refused by the service, not made
    let refused = here
        .add_todo(list, "Written after the logout".into())
        .await
        .unwrap_err();
    assert_eq!(refused.kind, ErrorKind::Unauthorized, "{}", refused.message);
    assert_eq!(
        here.families().await.unwrap_err().kind,
        ErrorKind::Unauthorized
    );
    assert_eq!(
        here.resume(session.token).await.unwrap_err().kind,
        ErrorKind::Unauthorized
    );
    // and nothing was written
    let again = Provider::open(env("FRONT_API_URL")).unwrap();
    again
        .login(env("DEMO_USER"), env("DEMO_PASSWORD"))
        .await
        .unwrap();
    assert_eq!(again.todos(list).await.unwrap().len(), before);
}

/// The service closes a data connection that asks nothing for `DATA_IDLE_TIMEOUT_SECS`
/// (`make front-test-stack` runs this test, alone, on a stack with 1 second; a deployment's
/// default is 300, and the other tests run on that, so that none of them races a close). The
/// provider's next call opens another and is answered: a write is made once, nobody sees an
/// error. On the real transport (the bridge's on Tokio).
#[tokio::test]
#[ignore = "needs the running stack: front/scripts/with-stack.sh"]
async fn a_connection_the_service_closed_as_idle_is_opened_again_on_the_real_stack() {
    let idle: u64 = std::env::var("DATA_IDLE_TIMEOUT_SECS")
        .ok()
        .and_then(|secs| secs.parse().ok())
        .filter(|secs| *secs <= 2)
        .expect(
            "run this test on a stack with DATA_IDLE_TIMEOUT_SECS=1 (make front-test-stack does)",
        );
    let provider = Provider::open(env("FRONT_API_URL")).unwrap();
    provider
        .login(env("DEMO_USER"), env("DEMO_PASSWORD"))
        .await
        .unwrap();
    let family = provider.families().await.unwrap()[0].id;
    let list = provider.lists(family).await.unwrap()[0].id;
    let before = provider.todos(list).await.unwrap().len();
    for round in 0..2 {
        // well past the timeout: by now the service has closed, and the provider knows
        tokio::time::sleep(std::time::Duration::from_millis(idle * 1000 + 4000)).await;
        // a write first after the pause, then a read after the next
        if round == 0 {
            let made = provider.add_todo(list, "After a pause".into()).await;
            let made = made.expect("a write after the service closed the idle connection");
            assert_eq!(provider.todos(list).await.unwrap().len(), before + 1);
            provider.delete_todo(made.id).await.unwrap();
        } else {
            assert_eq!(provider.todos(list).await.unwrap().len(), before);
        }
    }
}
