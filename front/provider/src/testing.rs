//! A stand-in for the Rust service in the tests: the endpoints of api/README.md on rows held in
//! memory, answering as the service does (its JSON form, its error bodies). It is a `Transport`,
//! so the whole provider runs against it without a socket.

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::http::{Method, Request, Response, Transport, Unreachable};

pub const PASSWORD: &str = "correct horse battery staple";

#[derive(Default)]
pub struct State {
    pub offline: bool,
    /// Every request, as `"GET /me"`.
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

    /// Makes the service slow for the next `request` (as `"GET /lists/10"`): it is answered only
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
    fn list_out(&self, list: &Value) -> Value {
        let mut out = list.clone();
        let open = self
            .todos
            .iter()
            .filter(|t| t["list_id"] == list["id"] && t["done"] == false)
            .count();
        out["open_count"] = json!(open);
        out
    }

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
        // a list of another family is "not found", as the service's policy answers
        let mine = |list: &Value| families.iter().any(|f| list["family_id"] == *f);
        let my_list = |id: i64| self.lists.iter().any(|l| l["id"] == id && mine(l));
        let my_todo = |id: i64| {
            self.todos
                .iter()
                .any(|t| t["id"] == id && my_list(t["list_id"].as_i64().unwrap_or(-1)))
        };
        let (list_is_mine, todo_is_mine) = (my_list(id(1)), my_todo(id(1)));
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
            (Method::Get, ["families", _, "lists"]) if families.contains(&id(1)) => ok(
                200,
                self.lists
                    .iter()
                    .filter(|l| l["family_id"] == id(1))
                    .map(|l| self.list_out(l))
                    .collect(),
            ),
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
            (Method::Get, ["lists", _]) => {
                match self.lists.iter().find(|l| l["id"] == id(1) && mine(l)) {
                    Some(list) => {
                        let mut out = self.list_out(list);
                        out["todos"] = self
                            .todos
                            .iter()
                            .filter(|t| t["list_id"] == id(1))
                            .cloned()
                            .collect();
                        ok(200, out)
                    }
                    None => error(404, "not_found", "not found"),
                }
            }
            (Method::Post, ["lists", _, "todos"]) => {
                if !list_is_mine {
                    return error(404, "not_found", "not found");
                }
                let title = body["title"].as_str().unwrap_or("").trim().to_owned();
                if title.is_empty() || title.chars().count() > 200 {
                    return error(
                        422,
                        "validation_failed",
                        "title: 1 to 200 characters, not counting spaces at the ends",
                    );
                }
                self.next_id += 1;
                let todo = json!({
                    "id": self.next_id, "list_id": id(1), "title": title, "done": false,
                    "due": body.get("due").cloned().unwrap_or(Value::Null),
                    "assigned_to_id": body.get("assigned_to_id").cloned().unwrap_or(Value::Null),
                    "created_by_id": user, "created": stamp(self.next_id), "updated": stamp(self.next_id),
                });
                self.todos.push(todo.clone());
                ok(201, todo)
            }
            (Method::Patch, ["todos", _]) => {
                let found = self.todos.iter_mut().find(|t| t["id"] == id(1));
                let Some(todo) = found.filter(|_| todo_is_mine) else {
                    return error(404, "not_found", "not found");
                };
                let Some(changes) = body.as_object() else {
                    return error(422, "invalid_body", "an object");
                };
                for (key, value) in changes {
                    if !["title", "done", "due", "assigned_to_id"].contains(&key.as_str()) {
                        return error(422, "invalid_body", "unknown field");
                    }
                    if key == "title" && value.as_str().is_none_or(|t| t.trim().is_empty()) {
                        return error(
                            422,
                            "validation_failed",
                            "title: 1 to 200 characters, not counting spaces at the ends",
                        );
                    }
                    todo[key] = match value.as_str() {
                        Some(text) if key == "title" => json!(text.trim()),
                        _ => value.clone(),
                    };
                }
                todo["updated"] = json!("2026-12-30T10:00:00+00:00");
                ok(200, todo.clone())
            }
            (Method::Delete, ["todos", _]) => {
                if !todo_is_mine {
                    return error(404, "not_found", "not found");
                }
                self.todos.retain(|t| t["id"] != id(1));
                no_content()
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
