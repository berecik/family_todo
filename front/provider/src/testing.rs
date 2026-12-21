//! A stand-in for the Rust service in the tests, in two faces on the same rows held in memory:
//!
//! - its endpoints (api/README.md: sign-in, `/me`, invitations, leaving), answering as the
//!   service does (its JSON form, its error bodies): a `Transport`;
//! - its data API: the bridge's real `serve`, under a policy like the service's, over a
//!   loopback transport, on a store that does what the database does (defaults, `open_count`,
//!   the cascade, the title's constraint), refusing an upgrade and closing a connection as the
//!   service does (401, 429, 503; 4401, 1000, 1008, 1009). `AppConnect` connects to it when
//!   `Data::open` is given the address it was registered under ([`FakeService::register`]).
//!
//! So the whole provider, the generated `Data` on its `SessionStore` included, runs against it
//! without a socket. And the rows in memory of `Data::in_memory`: [`fixture`].

use std::sync::{Arc, Mutex};

use django_orm_bridge::front::Verified;
use django_orm_bridge::remote::close::SESSION_ENDED;
use django_orm_bridge::remote::transport::{
    Loopback, Transport as DataTransport, TransportError, loopback,
};
use django_orm_bridge::remote::{Limits, Policy, RemoteStore, serve};
use django_orm_bridge::{AtomicUnit, BridgeModel, Deleted, MemoryStore, Query, Store, StoreError};
use family_todo_models::auth::user;
use family_todo_models::families::{family, invitation, membership};
use family_todo_models::remote::Models;
use family_todo_models::todos::{todo, todo_list};
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::http::{Method, Request, Response, Transport, Unreachable};

/// The rows in memory the fronts' tests and the provider's run on (`Data::in_memory`): the
/// demo family, its lists and todos, with `open_count` for each list and for a list made here
/// (`expression_defaults`).
pub fn fixture() -> String {
    include_str!("../../fixture.json").to_owned()
}

pub const PASSWORD: &str = "correct horse battery staple";

#[derive(Default)]
pub struct State {
    pub offline: bool,
    /// The next upgrade of the data API is answered with this HTTP status (429: too many
    /// connections of the user; 503: the session could not be checked), once.
    pub refuse_next: Option<u16>,
    /// Data connections open now (the service's end still serving).
    pub open: usize,
    /// The service closes a data connection that asks nothing for this long (its
    /// `DATA_IDLE_TIMEOUT_SECS`); none: never.
    pub idle: Option<std::time::Duration>,
    /// The connection's allowance of requests is used up (the service's
    /// `DATA_REQUESTS_PER_SECOND`): a request is answered `rate_limited`, not carried out.
    pub too_fast: bool,
    /// The service closes the connection at the next request with this close code (not 4401:
    /// one about the connection, 1009 for a message over its limit, 1008 a frame over the rate
    /// without an id, say), once.
    pub close_next: Option<u16>,
    /// Every request: of an endpoint as `"GET /me"`, of the data API as its operation and
    /// model, `"insert todos.Todo"`, and a connection opened as `"CONNECT /ws"`.
    pub requests: Vec<String>,
    /// The tokens given out, each with its user's id.
    pub tokens: Vec<(String, i64)>,
    hold: Option<Hold>,
    pub lists: Vec<Value>,
    pub todos: Vec<Value>,
    /// `(user id, family id, role)`.
    pub memberships: Vec<(i64, i64, &'static str)>,
    /// Invitations as the service answers them, each with the token of its link.
    pub invitations: Vec<(Value, String)>,
    /// The body of every `POST /auth/provider`.
    pub sign_ins: Vec<Value>,
    /// Whether Google is configured (`GET /auth/config`).
    pub google: bool,
    /// Whether the service lets every user log in with a password (`PASSWORD_LOGIN=all`).
    pub password_login: bool,
    issued: u32,
    next_id: i64,
}

/// One request the service is slow to answer: see [`FakeService::hold`].
#[derive(Clone)]
pub struct Hold {
    request: String,
    late: bool,
    /// Notified when the request has arrived.
    pub arrived: Arc<Notify>,
    /// Notify it to let the answer go.
    pub release: Arc<Notify>,
}

/// `(user id, username)`. The first two have a family each and share nothing; the third is a
/// child of the first one's family; the fourth has none.
const USERS: &[(i64, &str)] = &[
    (1, "demo_mom"),
    (2, "other_mom"),
    (3, "demo_kid"),
    (4, "newcomer"),
];
const FAMILIES: &[(i64, &str)] = &[(1, "Demo family"), (2, "Other family")];

/// The ID token the stand-in's Google gives its user `username`, and the nonce it wants.
pub fn id_token(username: &str) -> String {
    format!("idtoken-of-{username}")
}
pub const NONCE: &str = "a-nonce-of-the-test-0123456789";

fn user_out(id: i64) -> Value {
    let name = USERS.iter().find(|u| u.0 == id).map_or("gone", |u| u.1);
    json!({"id": id, "username": name, "first_name": "Demo", "last_name": "Mom"})
}

#[derive(Clone, Default)]
pub struct FakeService(pub Arc<Mutex<State>>);

fn ok(status: u16, body: Value) -> Response {
    Response {
        status,
        retry_after_secs: None,
        body: Some(body),
    }
}

fn error(status: u16, code: &str, message: &str) -> Response {
    ok(
        status,
        json!({"error": {"code": code, "message": message, "request_id": "test"}}),
    )
}

fn no_content() -> Response {
    Response {
        status: 204,
        retry_after_secs: None,
        body: None,
    }
}

fn stamp(n: i64) -> String {
    format!("2026-12-{:02}T10:00:00+00:00", 1 + n % 28)
}

impl FakeService {
    /// The demo data: one family, "Groceries" (3 open) and "Chores" (1 open, 1 done).
    pub fn seeded() -> FakeService {
        let service = FakeService::default();
        {
            let mut state = service.0.lock().unwrap();
            state.next_id = 100;
            state.google = true;
            state.password_login = true;
            state.memberships = vec![(1, 1, "parent"), (2, 2, "parent"), (3, 1, "child")];
            for (id, family_id, title) in [
                (10, 1, "Groceries"),
                (11, 1, "Chores"),
                (30, 2, "Secret plans"),
            ] {
                state.lists.push(json!({
                    "id": id, "family_id": family_id, "title": title, "created_by_id": 1, "created": stamp(0),
                }));
            }
            for (id, list_id, title, done) in [
                (20, 10, "Milk", false),
                (21, 10, "Bread", false),
                (22, 10, "Apples", false),
                (23, 11, "Take out the trash", false),
                (24, 11, "Tidy the living room", true),
                (40, 30, "Surprise party", false),
            ] {
                state.todos.push(json!({
                    "id": id, "list_id": list_id, "title": title, "done": done, "due": null,
                    "assigned_to_id": null, "created_by_id": 1, "created": stamp(id), "updated": stamp(id),
                }));
            }
        }
        service
    }

    pub fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    pub fn requests(&self) -> Vec<String> {
        self.state().requests.clone()
    }

    /// Makes the service slow for the next `request` (as `"GET /me"`, or `"list todos.Todo"` of
    /// the data API): it is answered only
    /// when `release` is notified; `arrived` tells that it is waiting. `late`: the service also
    /// reads its state only then (a token deleted meanwhile is refused); otherwise the answer is
    /// made on arrival and only delivered late.
    pub fn hold(&self, request: &str, late: bool) -> Hold {
        let hold = Hold {
            request: request.to_owned(),
            late,
            arrived: Arc::new(Notify::new()),
            release: Arc::new(Notify::new()),
        };
        self.state().hold = Some(hold.clone());
        hold
    }
}

impl State {
    fn answer(&mut self, request: &Request) -> Response {
        let path = request
            .url
            .strip_prefix("http://service")
            .expect("the base URL");
        let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        let id = |at: usize| {
            parts
                .get(at)
                .and_then(|p| p.parse::<i64>().ok())
                .unwrap_or(-1)
        };
        let body = request.body.clone().unwrap_or(Value::Null);

        if (request.method, path) == (Method::Get, "/auth/config") {
            let id = self.google.then_some("web.apps.example");
            return ok(
                200,
                json!({
                    "google": {"configured": self.google, "web_client_id": id, "ios_client_id": null},
                    "apple": {"configured": false, "services_id": null, "bundle_id": null},
                    "facebook": {"configured": false, "app_id": null},
                    "password_login": self.password_login,
                }),
            );
        }
        if (request.method, path) == (Method::Post, "/auth/login")
            || (request.method, path) == (Method::Post, "/auth/provider")
        {
            let user = if path == "/auth/login" {
                let user = USERS.iter().find(|u| body["username"] == u.1);
                let Some(user) = user.filter(|_| body["password"] == PASSWORD) else {
                    return error(401, "invalid_credentials", "invalid username or password");
                };
                user
            } else {
                self.sign_ins.push(body.clone());
                if body["provider"] != "google" {
                    return error(
                        422,
                        "provider_not_configured",
                        "sign-in with this provider is not configured",
                    );
                }
                // Google's ID token of a user, asked with the test's nonce; anything else is refused
                let user = USERS
                    .iter()
                    .find(|u| body["id_token"] == id_token(u.1) && body["nonce"] == NONCE);
                let Some(user) = user else {
                    return error(401, "provider_refused", "the sign-in was refused");
                };
                user
            };
            self.issued += 1;
            let token = format!("token-{}", self.issued);
            self.tokens.push((token.clone(), user.0));
            return ok(
                200,
                json!({"token": token, "expires": "2027-01-14T10:00:00+00:00"}),
            );
        }
        let known = |t: &String| {
            self.tokens
                .iter()
                .find(|(token, _)| token == t)
                .map(|(_, user)| *user)
        };
        let Some((token, user)) = request
            .token
            .clone()
            .and_then(|t| known(&t).map(|user| (t, user)))
        else {
            return error(401, "unauthorized", "authentication required");
        };
        let families: Vec<i64> = self
            .memberships
            .iter()
            .filter(|m| m.0 == user)
            .map(|m| m.1)
            .collect();
        let role = |family: i64| {
            self.memberships
                .iter()
                .find(|m| m.0 == user && m.1 == family)
                .map(|m| m.2)
        };
        match (request.method, parts.as_slice()) {
            (Method::Post, ["auth", "logout"]) => {
                self.tokens.retain(|(t, _)| *t != token);
                no_content()
            }
            (Method::Get, ["me"]) => {
                let families: Vec<Value> = FAMILIES
                    .iter()
                    .filter(|f| families.contains(&f.0))
                    .map(|&(family, name)| {
                        let mut members: Vec<Value> = self
                            .memberships
                            .iter()
                            .filter(|m| m.1 == family)
                            .map(|m| {
                                let mut member = user_out(m.0);
                                member["role"] = json!(m.2);
                                member
                            })
                            .collect();
                        members.sort_by_key(|m| m["username"].as_str().map(str::to_owned));
                        json!({
                            "id": family, "name": name, "role": role(family),
                            "organiser": role(family) == Some("parent"), "members": members,
                        })
                    })
                    .collect();
                ok(200, json!({"user": user_out(user), "families": families}))
            }
            (_, ["families", _, "invitations", ..]) if role(id(1)).is_none() => {
                error(404, "not_found", "not found")
            }
            (_, ["families", _, "invitations", ..]) if role(id(1)) != Some("parent") => error(
                403,
                "forbidden",
                "only an organiser of the family may do this",
            ),
            (Method::Get, ["families", _, "invitations"]) => ok(
                200,
                self.invitations
                    .iter()
                    .rev()
                    .filter(|(i, _)| i["family_id"] == id(1))
                    .map(|(i, _)| i.clone())
                    .collect(),
            ),
            (Method::Post, ["families", _, "invitations"]) => {
                let email = body["email"].as_str().unwrap_or("").trim().to_owned();
                if !email.contains('@') {
                    return error(
                        422,
                        "validation_failed",
                        "email: an email address, such as anna@example.org",
                    );
                }
                self.next_id += 1;
                let invitation = json!({
                    "id": self.next_id, "family_id": id(1), "email": email,
                    "role": body["role"].as_str().unwrap_or("child"), "invited_by_id": user,
                    "created": stamp(self.next_id), "expires": "2099-01-01T10:00:00+00:00",
                    "accepted_by_id": null, "accepted_by": null, "accepted_at": null,
                    "revoked_at": null, "is_open": true,
                });
                let link = format!("link-{}", self.next_id);
                self.invitations.push((invitation.clone(), link));
                ok(201, invitation)
            }
            (Method::Delete, ["families", _, "invitations", _]) => {
                let found = self
                    .invitations
                    .iter_mut()
                    .find(|(i, _)| i["id"] == id(3) && i["family_id"] == id(1));
                let Some((invitation, _)) = found else {
                    return error(404, "not_found", "not found");
                };
                invitation["revoked_at"] = json!("2026-12-30T10:00:00+00:00");
                invitation["is_open"] = json!(false);
                no_content()
            }
            (Method::Post, ["invitations", "preview"]) => {
                let found = self
                    .invitations
                    .iter()
                    .find(|(i, link)| body["token"] == *link && i["is_open"] == true);
                let Some((invitation, _)) = found else {
                    return error(
                        422,
                        "invitation_refused",
                        "this invitation link cannot be used: it was used already, was withdrawn, or has expired",
                    );
                };
                let family = invitation["family_id"].as_i64().unwrap_or(-1);
                let name = FAMILIES.iter().find(|f| f.0 == family).map(|f| f.1);
                ok(200, json!({"family_name": name, "invited_by": "Demo Mom"}))
            }
            (Method::Post, ["families", _, "leave"]) => {
                let Some(mine) = role(id(1)) else {
                    return error(404, "not_found", "not found");
                };
                let parents = self
                    .memberships
                    .iter()
                    .filter(|m| m.1 == id(1) && m.2 == "parent")
                    .count();
                if mine == "parent" && parents <= 1 {
                    return error(
                        422,
                        "validation_failed",
                        "you are the last organiser of this family and cannot leave it: invite another parent first, so that somebody can still invite and manage it",
                    );
                }
                let family = id(1);
                self.memberships.retain(|m| !(m.0 == user && m.1 == family));
                no_content()
            }
            (Method::Post, ["invitations", "accept"]) => {
                let refused = error(
                    422,
                    "invitation_refused",
                    "this invitation link cannot be used: it was used already, was withdrawn, or has expired",
                );
                let found = self
                    .invitations
                    .iter_mut()
                    .find(|(_, link)| body["token"] == *link);
                let Some((invitation, _)) = found else {
                    return refused;
                };
                let family = invitation["family_id"].as_i64().unwrap_or(-1);
                let name = FAMILIES.iter().find(|f| f.0 == family).map(|f| f.1);
                let answer = |role: &str, already: bool| {
                    ok(
                        200,
                        json!({"family": {"id": family, "name": name}, "role": role, "already_member": already}),
                    )
                };
                if let Some(mine) = role(family) {
                    return answer(mine, true);
                }
                if invitation["is_open"] != true {
                    return refused;
                }
                invitation["is_open"] = json!(false);
                invitation["accepted_by_id"] = json!(user);
                invitation["accepted_by"] = user_out(user);
                invitation["accepted_at"] = json!("2026-12-30T10:00:00+00:00");
                let role: &'static str = if invitation["role"] == "parent" {
                    "parent"
                } else {
                    "child"
                };
                self.memberships.push((user, family, role));
                answer(role, false)
            }
            _ => error(404, "not_found", "not found"),
        }
    }
}

impl Transport for FakeService {
    async fn send(&self, request: Request) -> Result<Response, Unreachable> {
        let method = format!("{:?}", request.method).to_uppercase();
        let path = request
            .url
            .strip_prefix("http://service")
            .unwrap_or(&request.url);
        let line = format!("{method} {path}");
        // the lock is not held while the answer waits
        let (answer, hold) = {
            let mut state = self.state();
            state.requests.push(line.clone());
            if state.offline {
                return Err(Unreachable("connection refused".to_owned()));
            }
            let hold = state.hold.take_if(|h| h.request == line);
            let late = hold.as_ref().is_some_and(|h| h.late);
            ((!late).then(|| state.answer(&request)), hold)
        };
        if let Some(hold) = hold {
            hold.arrived.notify_one();
            hold.release.notified().await;
        }
        Ok(answer.unwrap_or_else(|| self.state().answer(&request)))
    }
}

// --- The data API: the bridge's `serve` on these rows ---

/// The caller of a data connection: the stand-in reads their families when a rule asks.
struct Caller {
    service: FakeService,
    user: i64,
}

impl Caller {
    fn families(&self) -> Vec<i64> {
        let state = self.service.state();
        let mine = state.memberships.iter().filter(|m| m.0 == self.user);
        mine.map(|m| m.1).collect()
    }

    fn organised(&self) -> Vec<i64> {
        let state = self.service.state();
        let mine = state
            .memberships
            .iter()
            .filter(|m| m.0 == self.user && m.2 == "parent");
        mine.map(|m| m.1).collect()
    }

    /// Themselves, the members of their families, and who joined a family they organise.
    fn shown_users(&self) -> Vec<i32> {
        let (families, organised) = (self.families(), self.organised());
        let state = self.service.state();
        let members = state
            .memberships
            .iter()
            .filter(|m| families.contains(&m.1))
            .map(|m| m.0);
        let joined = state
            .invitations
            .iter()
            .filter(|(i, _)| organised.iter().any(|f| i["family_id"] == *f))
            .filter_map(|(i, _)| i["accepted_by_id"].as_i64());
        let mut users: Vec<i32> = members
            .chain(joined)
            .chain([self.user])
            .map(|u| u as i32)
            .collect();
        users.sort_unstable();
        users.dedup();
        users
    }
}

/// The service's policy (api/src/policy.rs), as far as the provider can tell the difference.
fn policy() -> Policy<Caller> {
    let lists = |c: &Caller| Some(todo_list::fields::FAMILY_ID.is_in(c.families()));
    let todos =
        |c: &Caller| Some(todo::fields::LIST.via(todo_list::fields::FAMILY_ID.is_in(c.families())));
    Policy::deny_all()
        .read::<family::Model, _>(|c: &Caller| Some(family::fields::ID.is_in(c.families())))
        .read::<membership::Model, _>(|c: &Caller| {
            Some(membership::fields::FAMILY_ID.is_in(c.families()))
        })
        .read::<user::Model, _>(|c: &Caller| Some(user::fields::ID.is_in(c.shown_users())))
        .read::<invitation::Model, _>(|c: &Caller| {
            Some(invitation::fields::FAMILY_ID.is_in(c.organised()))
        })
        .read::<todo_list::Model, _>(lists)
        .insert::<todo_list::Model, _>(lists)
        .delete::<todo_list::Model, _>(lists)
        .expression::<todo_list::Model>("open_count")
        .read::<todo::Model, _>(todos)
        .insert::<todo::Model, _>(todos)
        .update::<todo::Model, _>(todos)
        .delete::<todo::Model, _>(todos)
        .set_on_insert(todo::fields::CREATED_BY_ID, |c: &Caller| {
            Some(c.user as i32)
        })
        .readonly_fields::<todo::Model>(["created", "updated"])
}

/// The stand-ins `AppConnect` reaches, by the address each was registered under.
static REGISTERED: Mutex<Vec<(String, Arc<FakeService>)>> = Mutex::new(Vec::new());

/// The stand-in registered under `url`, for `AppConnect::new`.
pub fn fake_at(url: &str) -> Option<Arc<FakeService>> {
    let registered = REGISTERED.lock().unwrap_or_else(|e| e.into_inner());
    registered
        .iter()
        .find(|(at, _)| at == url)
        .map(|(_, fake)| fake.clone())
}

impl FakeService {
    /// An address of its data API for `Data::open` (a loopback address: `AppConnect` takes it).
    pub fn register(&self) -> String {
        let mut registered = REGISTERED.lock().unwrap_or_else(|e| e.into_inner());
        let url = format!("ws://127.0.0.1:9/fake-{}/ws", registered.len());
        registered.push((url.clone(), Arc::new(self.clone())));
        url
    }

    /// `verify` of `AppConnect`: `GET /me` with the token, as the service answers it.
    pub async fn verify(&self, token: &str) -> Verified {
        let mut state = self.state();
        state.requests.push("GET /me".to_owned());
        if state.offline {
            Verified::Unknown
        } else if state.tokens.iter().any(|(t, _)| t == token) {
            Verified::Valid
        } else {
            Verified::Refused
        }
    }

    /// `connect` of `AppConnect`: the upgrade, as the service answers a native front, and the
    /// connection served on the loopback.
    pub fn connect_data(&self, token: &str) -> Result<RemoteStore, TransportError> {
        let user = {
            let mut state = self.state();
            state.requests.push("CONNECT /ws".to_owned());
            if state.offline {
                return Err(TransportError::new("connection refused"));
            }
            if let Some(status) = state.refuse_next.take() {
                return Err(TransportError::http(status, "refused by the test"));
            }
            let known = state.tokens.iter().find(|(t, _)| t == token);
            known
                .map(|(_, user)| *user)
                .ok_or_else(|| TransportError::http(401, "unauthorized"))?
        };
        let (client, server) = loopback();
        let closed = Arc::new(Mutex::new(None));
        let client = Client {
            inner: client,
            closed: closed.clone(),
        };
        let guarded = Guarded {
            inner: server,
            closed,
            service: self.clone(),
            token: token.to_owned(),
            waiting: None,
            delayed: None,
        };
        let (db, caller) = (
            Db(self.clone()),
            Caller {
                service: self.clone(),
                user,
            },
        );
        let limits = match self.state().idle {
            Some(idle) => Limits::default().idle_timeout(idle),
            None => Limits::default(),
        };
        let service = self.clone();
        service.state().open += 1;
        tokio::spawn(async move {
            let _ = serve(guarded, &db, &Models, &policy(), caller, limits).await;
            service.state().open -= 1;
        });
        let (store, driver) = RemoteStore::new(client, family_todo_models::remote::SCHEMA);
        tokio::spawn(driver);
        Ok(store)
    }

    /// Waits (at most 2 s) until `n` data connections are open.
    pub async fn open_connections(&self, n: usize) -> usize {
        for _ in 0..200 {
            if self.state().open == n {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        self.state().open
    }
}

/// The close frame a connection was closed with: the loopback has none, so the service's end
/// puts it here and the front's end gives it as a WebSocket does.
type Closed = Arc<Mutex<Option<TransportError>>>;

/// The front's end of a data connection: the loopback, with the close frame.
struct Client {
    inner: Loopback,
    closed: Closed,
}

impl DataTransport for Client {
    async fn send(&mut self, text: String) -> Result<(), TransportError> {
        self.inner.send(text).await
    }

    async fn recv(&mut self) -> Result<Option<String>, TransportError> {
        self.inner.recv().await
    }

    fn closed_with(&self) -> Option<TransportError> {
        self.closed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

/// The service's end of a data connection: it notes every request, holds the one a test asked
/// it to hold, and, as the service does, carries a request out only while its token stands.
struct Guarded {
    inner: Loopback,
    /// The close frame of the connection, for the front's end ([`Client`]).
    closed: Closed,
    service: FakeService,
    token: String,
    /// A request read and not yet handed on (held, with its hold when it is a late one).
    waiting: Option<(String, Option<Hold>)>,
    /// The request whose answer is delivered only when the hold is released.
    delayed: Option<(Value, Hold)>,
}

impl DataTransport for Guarded {
    async fn send(&mut self, text: String) -> Result<(), TransportError> {
        let id = serde_json::from_str::<Value>(&text)
            .ok()
            .map(|v| v["id"].clone());
        if let Some((_, hold)) = self
            .delayed
            .take_if(|(held, _)| Some(&*held) == id.as_ref())
        {
            hold.release.notified().await;
        }
        self.inner.send(text).await
    }

    async fn recv(&mut self) -> Result<Option<String>, TransportError> {
        while self.waiting.is_none() {
            let Some(text) = self.inner.recv().await? else {
                return Ok(None);
            };
            let message: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            let Some(op) = message["op"].as_str() else {
                return Ok(Some(text)); // the hello
            };
            let line = format!("{op} {}", message["model"].as_str().unwrap_or(""));
            if self.service.state().too_fast {
                // as the service: answered by the connection itself, not carried out
                self.service
                    .state()
                    .requests
                    .push(format!("{line} (too fast)"));
                let error = json!({"kind": "rate_limited", "retry_after_ms": 1500});
                let answer = json!({"id": message["id"], "error": error});
                self.inner.send(answer.to_string()).await?;
                continue;
            }
            let hold = {
                let mut state = self.service.state();
                state.requests.push(line.clone());
                state.hold.take_if(|h| h.request == line)
            };
            let late = match hold {
                Some(hold) => {
                    hold.arrived.notify_one();
                    if hold.late {
                        Some(hold)
                    } else {
                        self.delayed = Some((message["id"].clone(), hold));
                        None
                    }
                }
                None => None,
            };
            self.waiting = Some((text, late));
        }
        if let Some((_, Some(hold))) = &self.waiting {
            let release = hold.release.clone();
            release.notified().await;
        }
        let (text, _) = self.waiting.take().expect("a request");
        let (offline, ended, close) = {
            let mut state = self.service.state();
            let ended = !state.tokens.iter().any(|(t, _)| *t == self.token);
            (state.offline, ended, state.close_next.take())
        };
        if offline {
            return Err(TransportError::new("connection reset"));
        }
        if let Some(code) = close {
            self.close_with(code, "closed by the test").await;
            return Ok(None);
        }
        if ended {
            // the session ended: the connection is closed, as the service closes it
            self.close_with(SESSION_ENDED, "session ended").await;
            return Ok(None);
        }
        Ok(Some(text))
    }

    /// The first close frame is the connection's (`serve` closes again when it ends).
    async fn close_with(&mut self, code: u16, reason: &str) {
        let mut closed = self.closed.lock().unwrap_or_else(|e| e.into_inner());
        if closed.is_none() {
            *closed = Some(TransportError::closed(code, reason));
        }
    }
}

/// The rows of the stand-in as a store: reads are answered by a `MemoryStore` filled from them,
/// writes change them as the database would (Django's defaults and `auto_now`, the title's
/// constraint, the cascade of a list), and a unit that fails is undone.
struct Db(FakeService);

fn refused(label: &str) -> StoreError {
    StoreError::Refused(format!("{label}: the stand-in does not write it"))
}

fn read<V: serde::de::DeserializeOwned>(row: Value, label: &str) -> Result<V, StoreError> {
    serde_json::from_value(row).map_err(|e| StoreError::Backend(format!("{label}: {e}")))
}

fn json<V: serde::Serialize>(value: &V) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

impl Db {
    /// Everything as a `MemoryStore`, with `open_count` as the database would count it.
    fn snapshot(&self) -> Result<MemoryStore, StoreError> {
        let state = self.0.state();
        let memory = MemoryStore::new(family_todo_models::registry());
        let users = USERS.iter().map(|(id, _)| user_out(*id));
        memory.load_json("auth.User", users)?;
        let families = FAMILIES
            .iter()
            .map(|(id, name)| json!({"id": id, "name": name}));
        memory.load_json("families.Family", families)?;
        let memberships = state.memberships.iter().enumerate().map(
            |(n, m)| json!({"id": n as i64 + 1, "user_id": m.0, "family_id": m.1, "role": m.2}),
        );
        memory.load_json("families.Membership", memberships)?;
        memory.load_json("todos.TodoList", state.lists.iter().cloned())?;
        memory.load_json("todos.Todo", state.todos.iter().cloned())?;
        let invitations = state.invitations.iter().map(|(invitation, _)| {
            let mut row = invitation.clone();
            // what the endpoint adds to the row
            for extra in ["accepted_by", "is_open"] {
                row.as_object_mut().map(|o| o.remove(extra));
            }
            row
        });
        memory.load_json("families.Invitation", invitations)?;
        let counts = state.lists.iter().map(|list| {
            let open = state
                .todos
                .iter()
                .filter(|t| t["list_id"] == list["id"] && t["done"] == false)
                .count();
            (list["id"].clone(), json!(open))
        });
        memory.load_expression_json("todos.TodoList", "open_count", counts)?;
        memory.mark_all_complete()?;
        Ok(memory)
    }

    /// The database's constraint on a title (Django's): trimmed, not empty.
    fn title(row: &Value) -> Result<(), StoreError> {
        match row["title"].as_str() {
            Some(title) if !title.is_empty() && title.trim() == title => Ok(()),
            _ => Err(StoreError::Constraint(
                "todos_todo_title_trimmed".to_owned(),
            )),
        }
    }
}

impl Store for Db {
    async fn get<M: BridgeModel>(&self, pk: M::Pk) -> Result<Option<M>, StoreError> {
        self.snapshot()?.get::<M>(pk).await
    }

    async fn list<M: BridgeModel>(&self, query: Query<M>) -> Result<Vec<M>, StoreError> {
        self.snapshot()?.list(query).await
    }

    async fn count<M: BridgeModel>(&self, query: Query<M>) -> Result<u64, StoreError> {
        self.snapshot()?.count(query).await
    }

    async fn expression_values<M: BridgeModel>(
        &self,
        name: &str,
        pks: Vec<M::Pk>,
    ) -> Result<Vec<(M::Pk, Value)>, StoreError> {
        self.snapshot()?.expression_values::<M>(name, pks).await
    }

    async fn insert<M: BridgeModel>(&self, new: M::New) -> Result<M, StoreError> {
        let mut row = json(&new);
        Db::title(&row)?;
        let mut state = self.0.state();
        state.next_id += 1;
        let now = stamp(state.next_id);
        row["id"] = json!(state.next_id);
        row["created"] = json!(now);
        if row.get("created_by_id").is_none() {
            row["created_by_id"] = Value::Null;
        }
        match M::LABEL {
            "todos.Todo" => {
                row["updated"] = json!(now);
                for (field, default) in [
                    ("done", json!(false)),
                    ("due", Value::Null),
                    ("assigned_to_id", Value::Null),
                ] {
                    if row.get(field).is_none_or(Value::is_null) {
                        row[field] = default;
                    }
                }
                state.todos.push(row.clone());
            }
            "todos.TodoList" => state.lists.push(row.clone()),
            other => return Err(refused(other)),
        }
        read(row, M::LABEL)
    }

    async fn update<M: BridgeModel>(
        &self,
        pk: M::Pk,
        changes: M::Changes,
    ) -> Result<M, StoreError> {
        if M::LABEL != "todos.Todo" {
            return Err(refused(M::LABEL));
        }
        let (pk, changes) = (json(&pk), json(&changes));
        let mut state = self.0.state();
        let found = state.todos.iter_mut().find(|t| t["id"] == pk);
        let todo = found.ok_or_else(|| StoreError::DoesNotExist {
            model: M::LABEL.to_owned(),
        })?;
        let mut changed = todo.clone();
        for (key, value) in changes.as_object().into_iter().flatten() {
            changed[key] = value.clone();
        }
        Db::title(&changed)?;
        changed["updated"] = json!("2026-12-30T10:00:00+00:00");
        *todo = changed.clone();
        read(changed, M::LABEL)
    }

    async fn save<M: BridgeModel>(&self, _row: M) -> Result<M, StoreError> {
        Err(refused(M::LABEL))
    }

    async fn delete<M: BridgeModel>(&self, pk: M::Pk) -> Result<Deleted, StoreError> {
        let pk = json(&pk);
        let mut state = self.0.state();
        let (lists, todos) = (state.lists.len(), state.todos.len());
        match M::LABEL {
            "todos.Todo" => state.todos.retain(|t| t["id"] != pk),
            "todos.TodoList" => {
                state.lists.retain(|l| l["id"] != pk);
                state.todos.retain(|t| t["list_id"] != pk); // CASCADE
            }
            other => return Err(refused(other)),
        }
        let gone = [
            ("todos.TodoList", lists - state.lists.len()),
            ("todos.Todo", todos - state.todos.len()),
        ];
        Ok(Deleted::from_counts(
            gone.into_iter()
                .filter(|(_, n)| *n > 0)
                .map(|(label, n)| (label.to_owned(), n as u64)),
        ))
    }

    async fn update_where<M: BridgeModel>(
        &self,
        _query: Query<M>,
        _changes: M::Changes,
    ) -> Result<u64, StoreError> {
        Err(refused(M::LABEL))
    }

    /// One unit: what it wrote is undone when it fails (the policy's check of a stored row).
    async fn atomic<U: AtomicUnit>(&self, unit: U) -> Result<U::Output, StoreError> {
        let before = {
            let state = self.0.state();
            (state.lists.clone(), state.todos.clone(), state.next_id)
        };
        let done = unit.run(self).await;
        if done.is_err() {
            let mut state = self.0.state();
            (state.lists, state.todos, state.next_id) = before;
        }
        done
    }
}
