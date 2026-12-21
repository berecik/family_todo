//! The data API (`GET /ws`): a front's `RemoteStore` over a real WebSocket, against the policy.
//!
//! These are the cases of the first API's lists and todos endpoints (and of its "another
//! family's member" loop), each asked the way a front now asks: a remote query, an insert, an
//! update, a delete with its cascade, a condition across a relation, an ordering. Then what the
//! endpoints could not be asked: the session of a connection (expiry, logout, a changed
//! password, a membership that changes), and the models the policy does not serve.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use chrono::{NaiveDate, TimeDelta, Utc};
use django_orm_bridge::remote::RemoteStore;
use django_orm_bridge::remote::close;
use django_orm_bridge::remote::protocol::{DATA_SUBPROTOCOL, PROTOCOL, token_subprotocol};
use django_orm_bridge::remote::transport::Transport;
use django_orm_bridge::{Store, StoreError};
use family_todo_api::auth::token;
use family_todo_models::accounts::{auth_token, outgoing_email};
use family_todo_models::auth::user;
use family_todo_models::families::family::{self, FamilyLike};
use family_todo_models::families::invitation::{self, InvitationLike};
use family_todo_models::families::membership;
use family_todo_models::families::membership::MembershipShared;
use family_todo_models::todos::todo::{self, TodoShared};
use family_todo_models::todos::todo_list::{self, TodoListLike};
use serde_json::{Value, json};

use crate::support::{TestApp, has_key, new_password};

fn new_todo(list_id: i64, title: &str) -> todo::New {
    todo::New {
        id: None,
        list_id,
        title: title.to_owned(),
        done: None,
        due: None,
        assigned_to_id: None,
        created_by_id: None,
        created: None,
        updated: None,
    }
}

fn new_list(family_id: i64, title: &str) -> todo_list::New {
    todo_list::New {
        id: None,
        family_id,
        title: title.to_owned(),
        created_by_id: None,
        created: None,
    }
}

/// The policy's refusal: one text for a row outside the caller's rules and for a missing one.
fn not_allowed(error: &StoreError, label: &str) -> bool {
    matches!(error, StoreError::Refused(text) if text == &format!("{label}: not allowed"))
}

fn missing(error: &StoreError) -> bool {
    matches!(error, StoreError::DoesNotExist { .. })
}

/// Every todo as the database has it: `(title, list, done, assigned_to)`, by key.
async fn stored_todos(app: &TestApp) -> Vec<(String, i64, bool, Option<i32>)> {
    todo::Model::objects(app.store())
        .order_by([todo::fields::ID.asc()])
        .to_vec()
        .await
        .unwrap()
        .into_iter()
        .map(|t| (t.title, t.list_id, t.done, t.assigned_to_id))
        .collect()
}

async fn list_titles(store: &RemoteStore) -> Vec<String> {
    todo_list::Model::objects(store)
        .values_list(todo_list::fields::TITLE)
        .await
        .unwrap()
}

// --- the upgrade ---

#[tokio::test]
async fn the_upgrade_needs_a_token_as_every_route_does() {
    let app = TestApp::start().await;
    // without a token, with or without an upgrade: the 401 of every route
    let plain = app.call(Method::GET, "/ws", None, None).await;
    assert_eq!(
        (plain.status, plain.code()),
        (StatusCode::UNAUTHORIZED, "unauthorized")
    );
    let unknown = token::new_token();
    let anna = app.token("anna").await;
    for headers in [
        vec![],
        vec![("Authorization", format!("Bearer {unknown}"))],
        vec![("Authorization", "Bearer short".to_owned())],
        vec![("Authorization", format!("Basic {anna}"))],
        // the header wins: a page's good token is not read beside one the service refuses
        vec![
            ("Authorization", format!("Bearer {unknown}")),
            (
                "Sec-WebSocket-Protocol",
                format!("{DATA_SUBPROTOCOL}, {}", token_subprotocol(&anna)),
            ),
        ],
        vec![
            ("Authorization", format!("Basic {anna}")),
            (
                "Sec-WebSocket-Protocol",
                format!("{DATA_SUBPROTOCOL}, {}", token_subprotocol(&anna)),
            ),
        ],
        // the token is never taken from the address, nor from a header of another name
        vec![("X-Token", anna.clone())],
        vec![("Sec-WebSocket-Protocol", DATA_SUBPROTOCOL.to_owned())],
    ] {
        let headers: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let refused = app.upgrade(&headers).await.err().unwrap();
        assert!(refused.contains("401"), "{headers:?}: {refused}");
    }
    let url = format!("{}?token={anna}", app.ws_url().await);
    let in_the_url = django_orm_bridge::remote::tokio::connect(&url, []).await;
    assert!(in_the_url.err().unwrap().to_string().contains("401"));
    // with a token but no upgrade: said so, nothing served
    let no_upgrade = app.call(Method::GET, "/ws", Some(&anna), None).await;
    assert_eq!(
        (no_upgrade.status, no_upgrade.code()),
        (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed")
    );
}

/// What a browser does, which sets no header on a WebSocket: the token is offered as a
/// subprotocol beside the data API's (the library's contract: `TOKEN_SUBPROTOCOL_PREFIX` and the
/// token in base64url); the service selects the data API's and never echoes the token.
#[tokio::test]
async fn a_browser_gives_the_token_as_a_subprotocol_and_it_is_never_echoed() {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let app = TestApp::start().await;
    let anna = app.token("anna").await;
    let entry = token_subprotocol(&anna);
    let mut request = app.ws_url().await.into_client_request().unwrap();
    request.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        format!("{DATA_SUBPROTOCOL}, {entry}").parse().unwrap(),
    );
    let (stream, response) = tokio_tungstenite::connect_async(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    assert_eq!(
        response.headers()["Sec-WebSocket-Protocol"],
        DATA_SUBPROTOCOL
    );
    let all = format!("{:?}", response.headers());
    assert!(
        !all.contains(&anna) && !all.contains(&entry),
        "the token is in the answer: {all}"
    );
    // and the connection is anna's
    let transport = django_orm_bridge::remote::tokio::WebSocket::from_stream(stream);
    let (store, driver) = RemoteStore::connect(transport, family_todo_models::remote::SCHEMA)
        .await
        .unwrap();
    tokio::spawn(driver);
    assert_eq!(list_titles(&store).await, ["Chores", "Groceries"]);
}

/// A page reads no HTTP status of a WebSocket that did not open, so a token it offers that the
/// service refuses is answered by accepting the upgrade and closing it at once with 4401,
/// before anything of it is read: nothing is served on it.
#[tokio::test]
async fn a_browsers_refused_token_is_an_accepted_upgrade_closed_with_4401() {
    let app = TestApp::start().await;
    let unknown = token::new_token();
    for entry in [
        token_subprotocol(&unknown),
        // reads as a token's entry, and is no token of the service
        token_subprotocol("short"),
        // a token's entry that does not read (not base64url)
        "orm-bridge.token.!".to_owned(),
    ] {
        let url = app.ws_url().await;
        let mut socket = django_orm_bridge::remote::tokio::connect_with_protocols(
            &url,
            [],
            [DATA_SUBPROTOCOL, entry.as_str()],
        )
        .await
        .unwrap_or_else(|e| panic!("{entry}: {e}"));
        assert_eq!(socket.protocol(), Some(DATA_SUBPROTOCOL));
        // closed before its hello is read: no welcome, the close frame alone
        let hello =
            json!({"hello": {"protocol": PROTOCOL, "schema": family_todo_models::remote::SCHEMA}});
        let _ = socket.send(hello.to_string()).await;
        assert!(
            matches!(socket.recv().await, Ok(None) | Err(_)),
            "{entry}: something was answered"
        );
        let closed = socket.closed_with().expect("a close frame");
        assert_eq!(
            (closed.close_code(), closed.close_reason()),
            (Some(close::SESSION_ENDED), Some("not signed in")),
            "{entry}"
        );
    }
}

#[tokio::test]
async fn a_front_generated_from_other_models_is_refused_by_the_handshake() {
    let app = TestApp::start().await;
    let bearer = format!("Bearer {}", app.token("anna").await);
    let transport = app.upgrade(&[("Authorization", &bearer)]).await.unwrap();
    let refused = RemoteStore::connect(transport, "0000").await.err().unwrap();
    let text = refused.to_string();
    assert!(
        text.contains("schema mismatch") && text.contains(family_todo_models::remote::SCHEMA),
        "{text}"
    );
}

// --- reads: the first API's GET routes ---

/// `GET /families/{id}/lists`: `TodoList.Meta.ordering`, `open_count` from the database.
#[tokio::test]
async fn lists_of_a_family_with_open_count() {
    let app = TestApp::start().await;
    let store = app.data("anna").await;
    let smiths = store
        .get::<family::Model>(app.world.family("Smiths"))
        .await
        .unwrap()
        .unwrap();
    let lists = smiths.lists(&store).to_vec().await.unwrap();
    let titles: Vec<&str> = lists.iter().map(|l| l.title.as_str()).collect();
    assert_eq!(titles, ["Chores", "Groceries"]);
    let groceries = &lists[1];
    assert_eq!(groceries.id, app.world.list("Groceries"));
    assert_eq!(groceries.family_id, app.world.family("Smiths"));
    assert_eq!(groceries.created_by_id, Some(app.world.user("anna")));
    let counts = todo_list::expressions::OPEN_COUNT
        .values(&store, lists.iter().map(|l| l.id).collect())
        .await
        .unwrap();
    assert_eq!(counts, [(lists[0].id, 0), (lists[1].id, 2)]);
    assert_eq!(groceries.open_count(&store).await.unwrap(), 2);
}

/// `GET /lists/{id}`: the todos in `Todo.Meta.ordering`, each row in the model's JSON form.
#[tokio::test]
async fn a_list_with_its_todos() {
    let app = TestApp::start().await;
    let anna = app.token("anna").await;
    let store = app.data_as(&anna).await;
    let list = store
        .get::<todo_list::Model>(app.world.list("Groceries"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(list.title, "Groceries");
    let todos = list.todos(&store).to_vec().await.unwrap();
    // Todo.Meta.ordering: done, due, created, id
    let titles: Vec<&str> = todos.iter().map(|t| t.title.as_str()).collect();
    assert_eq!(titles, ["Milk", "Bread"]);
    assert_eq!(todos[0].assigned_to_id, Some(app.world.user("ben")));
    assert_eq!(todos[0].due, None);
    assert_eq!(
        (todos[0].label(), todos[0].is_assigned()),
        ("Milk".into(), true)
    );
    // the row on the wire: the model's fields, Django's JSON form
    let mut raw = app.raw(&anna).await;
    let milk = raw
        .ask(
            "get",
            json!({"model": "todos.Todo", "pk": app.world.todo("Milk")}),
        )
        .await
        .unwrap();
    let keys: Vec<&String> = milk["row"].as_object().unwrap().keys().collect();
    assert_eq!(
        keys,
        [
            "assigned_to_id",
            "created",
            "created_by_id",
            "done",
            "due",
            "id",
            "list_id",
            "title",
            "updated"
        ]
    );
    assert!(milk["row"]["created"].as_str().unwrap().ends_with("+00:00"));
}

/// `/me`'s families and members, through the store: the caller's families in Django's order,
/// who is in them with their role, and of each user the id and the names only.
#[tokio::test]
async fn families_and_members_come_through_the_store_without_secrets() {
    let app = TestApp::start().await;
    app.django(json!([
        {"op": "family", "name": "Zebras", "members": [["ben", "parent"]]},
        {"op": "family", "name": "Alphas", "members": [["ben", "child"]]},
    ]))
    .await;
    let ben = app.token("ben").await;
    let store = app.data_as(&ben).await;
    let families = family::Model::objects(&store).to_vec().await.unwrap();
    let names: Vec<&str> = families.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(
        names,
        ["Alphas", "Smiths", "Zebras"],
        "Family.Meta.ordering"
    );

    let smiths = families[1].clone();
    let memberships = smiths.memberships(&store).to_vec().await.unwrap();
    let users = user::Model::objects(&store)
        .filter(user::fields::ID.is_in(memberships.iter().map(|m| m.user_id)))
        .order_by([user::fields::USERNAME.asc()])
        .to_vec()
        .await
        .unwrap();
    let shown: Vec<(&str, &str, bool)> = users
        .iter()
        .map(|u| {
            let of = memberships.iter().find(|m| m.user_id == u.id).unwrap();
            (u.username.as_str(), of.role.as_str(), of.is_organiser())
        })
        .collect();
    assert_eq!(shown, [("anna", "parent", true), ("ben", "child", false)]);
    // nothing but the id and the names was read: the rest of auth.User stays in the service
    let anna = &users[0];
    assert_eq!(anna.first_name, "ANNA");
    assert!(
        anna.password.is_none()
            && anna.email.is_none()
            && anna.is_staff.is_none()
            && anna.is_superuser.is_none()
            && anna.is_active.is_none()
            && anna.date_joined.is_none()
    );
    let mut raw = app.raw(&ben).await;
    let row = raw
        .ask(
            "get",
            json!({"model": "auth.User", "pk": app.world.user("anna")}),
        )
        .await
        .unwrap();
    // the id and the names: the rest is secret, and `last_login` is left out at export
    // (`ORM_BRIDGE["EXCLUDE_FIELDS"]`: no struct has it)
    let keys: Vec<&String> = row["row"].as_object().unwrap().keys().collect();
    assert_eq!(keys, ["first_name", "id", "last_name", "username"]);
    // every user ben may read: himself and the members of his families; carl and dora are not
    let everybody = user::Model::objects(&store)
        .values_list(user::fields::USERNAME)
        .await
        .unwrap();
    assert_eq!(everybody, ["anna", "ben"]);
    // a secret field cannot be asked for, filtered or ordered by
    for query in [
        json!({"filter": {"lookup": {"field": "email", "op": "exact", "value": "anna@example.org"}}}),
        json!({"filter": {"lookup": {"field": "password", "op": "startswith", "value": "pbkdf2"}}}),
        json!({"filter": {"lookup": {"field": "is_staff", "op": "exact", "value": false}}}),
        json!({"order": [{"field": {"name": "date_joined", "desc": false}}]}),
    ] {
        let refused = raw
            .ask("list", json!({"model": "auth.User", "query": query}))
            .await
            .unwrap_err();
        assert_eq!(refused["error"]["kind"], "secret", "{query}: {refused}");
    }

    // dora belongs to no family: nothing, and herself
    let dora = app.data("dora").await;
    assert!(
        family::Model::objects(&dora)
            .to_vec()
            .await
            .unwrap()
            .is_empty()
    );
    assert!(list_titles(&dora).await.is_empty());
    assert_eq!(
        user::Model::objects(&dora)
            .values_list(user::fields::USERNAME)
            .await
            .unwrap(),
        ["dora"]
    );
}

// --- writes: the first API's POST, PATCH and DELETE routes ---

/// `POST /families/{id}/lists`.
#[tokio::test]
async fn create_a_list() {
    let app = TestApp::start().await;
    let ben_token = app.token("ben").await;
    let store = app.data_as(&ben_token).await; // a child may, in this version
    let smiths = app.world.family("Smiths");
    // whoever the request says made it, it is the caller
    let made = todo_list::Model::objects(&store)
        .create(todo_list::New {
            created_by_id: Some(app.world.user("anna")),
            ..new_list(smiths, "Holidays")
        })
        .await
        .unwrap();
    assert_eq!(made.title, "Holidays");
    assert_eq!(made.created_by_id, Some(app.world.user("ben")));
    assert_eq!(made.open_count(&store).await.unwrap(), 0);
    let stored = todo_list::Model::objects(app.store())
        .get(todo_list::fields::ID.exact(made.id))
        .await
        .unwrap();
    assert_eq!(
        (stored.family_id, stored.title.as_str()),
        (smiths, "Holidays")
    );

    // what a title may be is the database's rule (Django's constraints), for every writer
    let before = todo_list::Model::objects(app.store())
        .count()
        .await
        .unwrap();
    for title in [
        "".to_owned(),
        "   ".to_owned(),
        "  Holidays  ".to_owned(),
        "x".repeat(201),
        "a\u{1}b".to_owned(),
        "a\nb".to_owned(),
    ] {
        let refused = todo_list::Model::objects(&store)
            .create(new_list(smiths, &title))
            .await
            .unwrap_err();
        // a check constraint's refusal is `constraint`; a title over the column's length is
        // refused by the column itself, `backend`
        let expected = if title.chars().count() > 200 {
            matches!(refused, StoreError::Backend(_))
        } else {
            matches!(refused, StoreError::Constraint(_))
        };
        assert!(expected, "{title:?}: {refused:?}");
        // and nothing of the database's words reaches the client: not the constraint's name
        assert!(!refused.to_string().contains("todolist_"), "{refused}");
    }
    let mut raw = app.raw(&ben_token).await;
    for (new, why) in [
        (json!({"family_id": smiths, "title": 5}), "bad_json"),
        (json!({"family_id": smiths}), "bad_json"),
        (
            json!({"family_id": smiths, "title": "ok", "colour": "red"}),
            "bad_json",
        ),
        (json!({"title": "ok"}), "bad_json"),
    ] {
        let refused = raw
            .ask("insert", json!({"model": "todos.TodoList", "new": new}))
            .await
            .unwrap_err();
        assert_eq!(refused["error"]["kind"], why, "{new}: {refused}");
    }
    // a key is the service's to give, and `created` the database's
    for (new, text) in [
        (
            json!({"family_id": smiths, "title": "ok", "id": 4000}),
            "todos.TodoList: the key is assigned by the service",
        ),
        (
            json!({"family_id": smiths, "title": "ok", "created": "2020-01-01T00:00:00+00:00"}),
            "todos.TodoList.created: not allowed",
        ),
    ] {
        let refused = raw
            .ask("insert", json!({"model": "todos.TodoList", "new": new}))
            .await
            .unwrap_err();
        assert_eq!(
            refused,
            json!({"kind": "refused", "message": text}),
            "{new}"
        );
    }
    assert_eq!(
        todo_list::Model::objects(app.store())
            .count()
            .await
            .unwrap(),
        before
    );
    let long = todo_list::Model::objects(&store)
        .create(new_list(smiths, &"x".repeat(200)))
        .await
        .unwrap();
    assert_eq!(long.title.len(), 200);
    // a list is not renamed or moved through the data API: the app has no such function
    let rename = json!({"model": "todos.TodoList", "pk": made.id, "changes": {"title": "Other"}});
    assert_eq!(
        raw.ask("update", rename).await.unwrap_err(),
        json!({"kind": "refused", "message": "todos.TodoList: not allowed"})
    );
}

/// `DELETE /lists/{id}`: the list and, as Django's `on_delete=CASCADE` says, its todos.
#[tokio::test]
async fn delete_a_list_and_its_todos() {
    let app = TestApp::start().await;
    let store = app.data("anna").await;
    let list = app.world.list("Groceries");
    let deleted = store.delete::<todo_list::Model>(list).await.unwrap();
    assert_eq!(deleted.total, 3);
    let mut by_model = deleted.by_model.clone();
    by_model.sort();
    assert_eq!(
        by_model,
        [
            ("todos.Todo".to_owned(), 2),
            ("todos.TodoList".to_owned(), 1)
        ]
    );
    assert!(store.get::<todo_list::Model>(list).await.unwrap().is_none());
    let milk = app.world.todo("Milk");
    let gone = store
        .update::<todo::Model>(
            milk,
            todo::Changes {
                done: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(missing(&gone), "{gone:?}");
    // CASCADE: Milk and Bread went with it; the Joneses' todo stayed
    let left = todo::Model::objects(app.store())
        .values_list(todo::fields::TITLE)
        .await
        .unwrap();
    assert_eq!(left, ["Hidden"]);
    // a second delete deletes nothing, as for any missing row
    assert_eq!(
        store.delete::<todo_list::Model>(list).await.unwrap().total,
        0
    );
}

/// `POST /lists/{id}/todos`.
#[tokio::test]
async fn create_a_todo() {
    let app = TestApp::start().await;
    let anna = app.token("anna").await;
    let store = app.data_as(&anna).await;
    let groceries = app.world.list("Groceries");
    let ben = app.world.user("ben");
    let due = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
    let eggs = todo::Model::objects(&store)
        .create(todo::New {
            due: Some(due),
            assigned_to_id: Some(ben),
            // whoever the request says made it, it is the caller
            created_by_id: Some(ben),
            ..new_todo(groceries, "Eggs")
        })
        .await
        .unwrap();
    assert_eq!(
        (
            eggs.title.as_str(),
            eggs.due,
            eggs.assigned_to_id,
            eggs.done
        ),
        ("Eggs", Some(due), Some(ben), false)
    );
    assert_eq!(eggs.created_by_id, Some(app.world.user("anna")));
    assert_eq!(eggs.list_id, groceries);
    let tea = todo::Model::objects(&store)
        .create(new_todo(groceries, "Tea"))
        .await
        .unwrap();
    assert_eq!((tea.due, tea.assigned_to_id), (None, None));

    // assigning to someone outside the family: carl (another family), dora (none), no such user
    for outsider in [app.world.user("carl"), app.world.user("dora"), 999_999] {
        let refused = todo::Model::objects(&store)
            .create(todo::New {
                assigned_to_id: Some(outsider),
                ..new_todo(groceries, "x")
            })
            .await
            .unwrap_err();
        // one answer for a user of another family, of none, and one that does not exist
        assert!(
            not_allowed(&refused, "todos.Todo"),
            "{outsider}: {refused:?}"
        );
    }
    // What a title and a due date may be is the database's rule (Django's constraints): each of
    // these is refused there, as `constraint` (a check constraint; over the column's length, by
    // the column: `backend`), with the request's number and none of its words. (The first API said `validation_failed` or `invalid_body` for them; one
    // kind per case here too.) A no-break space at an end is a space, and a zero-width title shows
    // nothing.
    for (title, due) in [
        ("", None),
        (" x", None),
        ("x\u{a0}", None),
        ("\u{200b}", None),
        (&*"x".repeat(201), None),
        ("a\u{1}b", None),
        ("x", NaiveDate::from_ymd_opt(10000, 1, 1)),
        ("x", NaiveDate::from_ymd_opt(0, 12, 31)),
    ] {
        let refused = todo::Model::objects(&store)
            .create(todo::New {
                due,
                ..new_todo(groceries, title)
            })
            .await
            .unwrap_err();
        // over the column's length: the column refuses it, `backend`
        if title.chars().count() > 200 {
            assert!(matches!(refused, StoreError::Backend(_)), "{refused:?}");
            continue;
        }
        let StoreError::Constraint(text) = &refused else {
            panic!("{title:?} {due:?}: {refused:?}");
        };
        assert!(
            text.starts_with("request ")
                && text.ends_with(
                    "the database refused the write by a check constraint \
                     (the server's message is left out)"
                ),
            "{title:?} {due:?}: {text}"
        );
    }
    let mut raw = app.raw(&anna).await;
    for (extra, why) in [
        (json!({"due": "2026-13-01"}), "bad_json"),
        (json!({"due": "tomorrow"}), "bad_json"),
        (json!({"assigned_to_id": 4_294_967_296_i64}), "bad_json"),
        (json!({"assigned_to_id": "1"}), "bad_json"),
        (json!({"done": "yes"}), "bad_json"),
        (json!({"colour": "red"}), "bad_json"),
    ] {
        let mut new = json!({"list_id": groceries, "title": "x"});
        new.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let refused = raw
            .ask("insert", json!({"model": "todos.Todo", "new": new}))
            .await
            .unwrap_err();
        assert_eq!(refused["error"]["kind"], why, "{new}: {refused}");
    }
    for (extra, text) in [
        (
            json!({"id": 4000}),
            "todos.Todo: the key is assigned by the service",
        ),
        (
            json!({"updated": "2020-01-01T00:00:00+00:00"}),
            "todos.Todo.updated: not allowed",
        ),
        // a list of another family
        (
            json!({"list_id": app.world.list("Secret")}),
            "todos.Todo: not allowed",
        ),
    ] {
        let mut new = json!({"list_id": groceries, "title": "x"});
        new.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let refused = raw
            .ask("insert", json!({"model": "todos.Todo", "new": new}))
            .await
            .unwrap_err();
        assert_eq!(
            refused,
            json!({"kind": "refused", "message": text}),
            "{new}"
        );
    }
    // nothing of the refused ones was stored: Milk, Bread, Hidden, Eggs, Tea
    assert_eq!(todo::Model::objects(app.store()).count().await.unwrap(), 5);
}

/// `todo.save()` of a row read before another change (django_orm_bridge 0.5.1): `updated` is
/// the database's (`auto_now`, read-only in the policy), so the stale value the row carries is
/// ignored and the save is carried out; 0.5.0 refused it as `todos.Todo.updated: not allowed`.
/// `created` (`auto_now_add`) likewise. What the stale row says of other fields is written, as
/// Django's `save()` writes them.
#[tokio::test]
async fn a_todo_read_before_another_change_is_saved() {
    let app = TestApp::start().await;
    let store = app.data("anna").await;
    let milk = app.world.todo("Milk");
    let read = store.get::<todo::Model>(milk).await.unwrap().unwrap();
    let done = todo::Changes {
        done: Some(true),
        ..Default::default()
    };
    let changed = store.update::<todo::Model>(milk, done).await.unwrap();
    assert!(changed.updated > read.updated);
    let mut stale = read.clone();
    stale.title = "Oat milk".to_owned();
    let saved = store.save(stale).await.unwrap();
    assert_eq!((saved.title.as_str(), saved.done), ("Oat milk", read.done));
    let stored = todo::Model::objects(app.store())
        .get(todo::fields::ID.exact(milk))
        .await
        .unwrap();
    assert!(
        stored.updated > changed.updated,
        "auto_now: set by this save"
    );
    assert_eq!(stored.created, read.created);
    // a value of its own for `updated` is not taken either: the database's time, never the one
    // sent (and the answer is the same whatever was sent, so it tells nothing of the stored one)
    let mut forged = stored.clone();
    forged.updated = read.updated;
    forged.title = "Milk".to_owned();
    let saved = store.save(forged).await.unwrap();
    let stored_again = todo::Model::objects(app.store())
        .get(todo::fields::ID.exact(milk))
        .await
        .unwrap();
    assert!(stored_again.updated > stored.updated);
    assert_eq!(saved.updated, stored_again.updated);
}

/// `PATCH /todos/{id}`.
#[tokio::test]
async fn change_a_todo() {
    let app = TestApp::start().await;
    let anna = app.token("anna").await;
    let store = app.data_as(&anna).await;
    let milk = app.world.todo("Milk");
    let before = todo::Model::objects(app.store())
        .get(todo::fields::ID.exact(milk))
        .await
        .unwrap();
    let due = NaiveDate::from_ymd_opt(2027, 1, 2).unwrap();
    let changed = store
        .update::<todo::Model>(
            milk,
            todo::Changes {
                done: Some(true),
                title: Some("Oat milk".into()),
                due: Some(Some(due)),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (changed.done, changed.title.as_str(), changed.due),
        (true, "Oat milk", Some(due))
    );
    assert_eq!(changed.label(), "✓ Oat milk");
    assert_eq!(
        changed.assigned_to_id,
        Some(app.world.user("ben")),
        "absent fields stay"
    );
    let after = todo::Model::objects(app.store())
        .get(todo::fields::ID.exact(milk))
        .await
        .unwrap();
    assert!(after.updated > before.updated, "auto_now: updated is set");
    assert_eq!(after.created, before.created);

    // null clears; anna herself is a member
    let cleared = store
        .update::<todo::Model>(
            milk,
            todo::Changes {
                due: Some(None),
                assigned_to_id: Some(Some(app.world.user("anna"))),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        (cleared.due, cleared.assigned_to_id),
        (None, Some(app.world.user("anna")))
    );
    let nobody = todo::Changes {
        assigned_to_id: Some(None),
        ..Default::default()
    };
    let unassigned = store.update::<todo::Model>(milk, nobody).await.unwrap();
    assert_eq!(unassigned.assigned_to_id, None);
    // nothing to change
    let same = store
        .update::<todo::Model>(milk, todo::Changes::default())
        .await
        .unwrap();
    assert_eq!(same.title, "Oat milk");

    for outsider in [app.world.user("carl"), app.world.user("dora")] {
        let refused = store
            .update::<todo::Model>(
                milk,
                todo::Changes {
                    assigned_to_id: Some(Some(outsider)),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(not_allowed(&refused, "todos.Todo"), "{refused:?}");
    }
    let blank = store
        .update::<todo::Model>(
            milk,
            todo::Changes {
                title: Some("  ".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(blank, StoreError::Constraint(_)), "{blank:?}");
    // an update that would move the todo into another family's list: undone and refused
    let moved = store
        .update::<todo::Model>(
            milk,
            todo::Changes {
                list_id: Some(app.world.list("Secret")),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(not_allowed(&moved, "todos.Todo"), "{moved:?}");
    // within the family it may move
    let to_chores = store
        .update::<todo::Model>(
            milk,
            todo::Changes {
                list_id: Some(app.world.list("Chores")),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(to_chores.list_id, app.world.list("Chores"));

    let mut raw = app.raw(&anna).await;
    for (changes, kind) in [
        (json!({"due": "2026-02-30"}), "query"),
        (json!({"done": "yes"}), "query"),
        (json!({"colour": "red"}), "query"),
        // the key, who made it and the database's times are not a client's to change
        (json!({"id": milk + 1000}), "query"),
        (json!({"created_by_id": app.world.user("ben")}), "refused"),
        (json!({"updated": "2026-01-01T00:00:00+00:00"}), "refused"),
        (json!({"created": "2026-01-01T00:00:00+00:00"}), "refused"),
    ] {
        let refused = raw
            .ask(
                "update",
                json!({"model": "todos.Todo", "pk": milk, "changes": changes}),
            )
            .await
            .unwrap_err();
        assert_eq!(refused["kind"], kind, "{changes}: {refused}");
    }
    // NOT NULL in Django: a null for `title` or `done` is refused, naming the field
    // (django_orm_bridge 0.5.1; 0.5.0 read it as "not changed" and answered with the row as it
    // was). The same for an insert.
    for changes in [
        json!({"done": null}),
        json!({"title": null}),
        json!({"title": null, "done": null}),
    ] {
        let refused = raw
            .ask(
                "update",
                json!({"model": "todos.Todo", "pk": milk, "changes": changes}),
            )
            .await
            .unwrap_err();
        assert_eq!(refused["error"]["kind"], "bad_json", "{changes}: {refused}");
        assert!(
            refused["error"]["what"]
                .as_str()
                .is_some_and(|what| what.contains("which is not nullable")),
            "{changes}: {refused}"
        );
    }
    let new = json!({"list_id": app.world.list("Groceries"), "title": null});
    let refused = raw
        .ask("insert", json!({"model": "todos.Todo", "new": new}))
        .await
        .unwrap_err();
    assert_eq!(refused["error"]["kind"], "bad_json", "{refused}");
    assert!(
        refused["error"]["what"]
            .as_str()
            .is_some_and(|what| what.contains("`title`, which is not nullable")),
        "{refused}"
    );
    let last = todo::Model::objects(app.store())
        .get(todo::fields::ID.exact(milk))
        .await
        .unwrap();
    assert_eq!(
        (
            last.list_id,
            last.assigned_to_id,
            last.title.as_str(),
            last.done,
            last.created_by_id
        ),
        (app.world.list("Chores"), None, "Oat milk", true, None)
    );
}

/// `DELETE /todos/{id}`.
#[tokio::test]
async fn delete_a_todo() {
    let app = TestApp::start().await;
    let store = app.data("ben").await;
    let bread = app.world.todo("Bread");
    let row = store.get::<todo::Model>(bread).await.unwrap().unwrap();
    assert_eq!(row.delete(&store).await.unwrap().total, 1);
    assert!(store.get::<todo::Model>(bread).await.unwrap().is_none());
    // gone: a second delete deletes nothing
    assert_eq!(store.delete::<todo::Model>(bread).await.unwrap().total, 0);
    assert_eq!(todo::Model::objects(app.store()).count().await.unwrap(), 2);
}

// --- another family's member: every attempt of the first API's loop, and what a query adds ---

#[tokio::test]
async fn another_family_s_member_reaches_nothing_of_the_smiths() {
    let app = TestApp::start().await;
    let carl_token = app.token("carl").await;
    let carl = app.data_as(&carl_token).await;
    let (smiths, groceries, milk) = (
        app.world.family("Smiths"),
        app.world.list("Groceries"),
        app.world.todo("Milk"),
    );
    let before = stored_todos(&app).await;
    const ABSENT: i64 = 987_654_321;

    // a read by key: as a row that does not exist
    assert!(carl.get::<family::Model>(smiths).await.unwrap().is_none());
    assert!(
        carl.get::<todo_list::Model>(groceries)
            .await
            .unwrap()
            .is_none()
    );
    assert!(carl.get::<todo::Model>(milk).await.unwrap().is_none());
    assert!(carl.get::<todo::Model>(ABSENT).await.unwrap().is_none());
    for user in ["anna", "ben", "dora"] {
        let row = carl.get::<user::Model>(app.world.user(user)).await.unwrap();
        assert!(row.is_none(), "{user}");
    }
    // a query: his own rows, whatever it asks for
    assert_eq!(list_titles(&carl).await, ["Secret"]);
    let by_family = todo_list::Model::objects(&carl)
        .filter(todo_list::fields::FAMILY_ID.exact(smiths))
        .count()
        .await
        .unwrap();
    assert_eq!(by_family, 0);
    let todos = todo::Model::objects(&carl)
        .filter(todo::fields::LIST_ID.exact(groceries) | todo::fields::DONE.exact(false))
        .values_list(todo::fields::TITLE)
        .await
        .unwrap();
    assert_eq!(todos, ["Hidden"]);
    let named: Vec<String> = family::Model::objects(&carl)
        .values_list(family::fields::NAME)
        .await
        .unwrap();
    assert_eq!(named, ["Joneses"]);
    let people = membership::Model::objects(&carl).to_vec().await.unwrap();
    assert_eq!(people.len(), 1, "his own membership only");
    let users = user::Model::objects(&carl)
        .values_list(user::fields::USERNAME)
        .await
        .unwrap();
    assert_eq!(users, ["carl"]);

    // a condition across a relation is an oracle: it sees only what he may read
    for (what, count) in [
        (
            "a list by its todos' titles",
            todo_list::Model::objects(&carl)
                .filter(todo_list::fields::TODOS.via(todo::fields::TITLE.exact("Milk")))
                .count()
                .await,
        ),
        (
            "a family by its lists' titles",
            family::Model::objects(&carl)
                .filter(family::fields::LISTS.via(todo_list::fields::TITLE.exact("Groceries")))
                .count()
                .await,
        ),
        (
            "a family by its members",
            family::Model::objects(&carl)
                .filter(
                    family::fields::MEMBERSHIPS
                        .via(membership::fields::USER_ID.exact(app.world.user("anna"))),
                )
                .count()
                .await,
        ),
        (
            "a user by the todos assigned to them",
            user::Model::objects(&carl)
                .filter(user::fields::ASSIGNED_TODOS.via(todo::fields::TITLE.exact("Milk")))
                .count()
                .await,
        ),
        (
            "todos by their list's family",
            todo::Model::objects(&carl)
                .filter(todo::fields::LIST.via(todo_list::fields::FAMILY_ID.exact(smiths)))
                .count()
                .await,
        ),
    ] {
        assert_eq!(count.unwrap(), 0, "{what}");
    }
    // the same conditions do find his own
    let own = todo_list::Model::objects(&carl)
        .filter(todo_list::fields::TODOS.via(todo::fields::TITLE.exact("Hidden")))
        .count()
        .await
        .unwrap();
    assert_eq!(own, 1);
    // an ordering does not bring another family's rows in either
    let ordered = todo::Model::objects(&carl)
        .order_by([todo::fields::TITLE.desc()])
        .values_list(todo::fields::TITLE)
        .await
        .unwrap();
    assert_eq!(ordered, ["Hidden"]);
    let counts = todo_list::expressions::OPEN_COUNT
        .values(&carl, vec![groceries, app.world.list("Secret")])
        .await
        .unwrap();
    assert_eq!(
        counts,
        [(app.world.list("Secret"), 1)],
        "no count of a list he may not read"
    );

    // an insert into the Smiths' list or family: stored, found outside the rule, undone, refused
    let refused = todo::Model::objects(&carl)
        .create(new_todo(groceries, "Planted"))
        .await
        .unwrap_err();
    assert!(not_allowed(&refused, "todos.Todo"), "{refused:?}");
    let refused = todo_list::Model::objects(&carl)
        .create(new_list(smiths, "Planted"))
        .await
        .unwrap_err();
    assert!(not_allowed(&refused, "todos.TodoList"), "{refused:?}");
    // an update of the Smiths' todo: as a missing row, with the same answer
    let done = todo::Changes {
        done: Some(true),
        ..Default::default()
    };
    let theirs = carl
        .update::<todo::Model>(milk, done.clone())
        .await
        .unwrap_err();
    let absent = carl
        .update::<todo::Model>(ABSENT, done.clone())
        .await
        .unwrap_err();
    assert!(
        missing(&theirs) && theirs == absent,
        "{theirs:?} {absent:?}"
    );
    // an update that moves his own todo into the Smiths' list: undone and refused
    let hidden = app.world.todo("Hidden");
    let moved = carl
        .update::<todo::Model>(
            hidden,
            todo::Changes {
                list_id: Some(groceries),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(not_allowed(&moved, "todos.Todo"), "{moved:?}");
    // assigning his own todo to a Smith
    let assigned = carl
        .update::<todo::Model>(
            hidden,
            todo::Changes {
                assigned_to_id: Some(Some(app.world.user("anna"))),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(not_allowed(&assigned, "todos.Todo"), "{assigned:?}");
    // a bulk update and a bulk delete act on his rows only
    let changed = todo::Model::objects(&carl)
        .filter(todo::fields::LIST_ID.exact(groceries))
        .update(done.clone())
        .await
        .unwrap();
    assert_eq!(changed, 0);
    let deleted = todo::Model::objects(&carl)
        .filter(todo::fields::TITLE.is_in(["Milk", "Bread"]))
        .delete()
        .await
        .unwrap();
    assert_eq!(deleted.total, 0);
    // a delete (with its cascade) of the Smiths' list and todo: nothing, as for a missing row
    for (what, deleted) in [
        (
            "their list",
            carl.delete::<todo_list::Model>(groceries).await,
        ),
        ("their todo", carl.delete::<todo::Model>(milk).await),
        ("no list", carl.delete::<todo_list::Model>(ABSENT).await),
    ] {
        let deleted = deleted.unwrap();
        assert_eq!((deleted.total, deleted.by_model.len()), (0, 0), "{what}");
    }
    // nothing of the Smiths changed, nor of his own
    assert_eq!(stored_todos(&app).await, before);
    assert_eq!(
        todo_list::Model::objects(app.store())
            .count()
            .await
            .unwrap(),
        3
    );
    let anna = app.data("anna").await;
    assert_eq!(list_titles(&anna).await, ["Chores", "Groceries"]);

    // the wire says the same for their rows as for rows that do not exist
    let mut raw = app.raw(&carl_token).await;
    for (op, keys) in [
        ("get", json!({"model": "todos.TodoList"})),
        ("get", json!({"model": "todos.Todo"})),
        ("delete", json!({"model": "todos.TodoList"})),
        (
            "update",
            json!({"model": "todos.Todo", "changes": {"done": true}}),
        ),
    ] {
        let mut theirs = keys.clone();
        let own_key = if keys["model"] == "todos.Todo" {
            milk
        } else {
            groceries
        };
        theirs["pk"] = own_key.into();
        let mut absent = keys.clone();
        absent["pk"] = ABSENT.into();
        let (theirs, absent) = (raw.ask(op, theirs).await, raw.ask(op, absent).await);
        assert_eq!(theirs, absent, "{op} {keys}");
        let text = format!("{theirs:?}");
        for word in ["Groceries", "Milk", "Smiths"] {
            assert!(!text.contains(word), "{word} in {text}");
        }
    }
}

/// A user of two families writes in both, and may not assign a todo of one to a member of the
/// other: the rule is per family.
#[tokio::test]
async fn an_assignee_is_a_member_of_the_todos_own_family() {
    let app = TestApp::start().await;
    app.django(json!([
        {"op": "family", "name": "Zebras", "members": [["anna", "parent"], ["dora", "child"]]},
        {"op": "list", "family": "Zebras", "title": "Stripes", "by": "anna"},
    ]))
    .await;
    let made = app
        .django(json!([{"op": "family_id", "name": "Zebras"}]))
        .await;
    let zebras = made.values[0].as_i64().unwrap();
    let store = app.data("anna").await;
    let stripes = todo_list::Model::objects(&store)
        .get(todo_list::fields::FAMILY_ID.exact(zebras))
        .await
        .unwrap();
    let (ben, dora) = (app.world.user("ben"), app.world.user("dora"));
    let assigned = |list_id: i64, user: i32| todo::New {
        assigned_to_id: Some(user),
        ..new_todo(list_id, "Paint")
    };
    // dora is a Zebra, ben a Smith: each in their own family's list
    let ok = todo::Model::objects(&store)
        .create(assigned(stripes.id, dora))
        .await
        .unwrap();
    todo::Model::objects(&store)
        .create(assigned(app.world.list("Groceries"), ben))
        .await
        .unwrap();
    for (list, user) in [(stripes.id, ben), (app.world.list("Groceries"), dora)] {
        let refused = todo::Model::objects(&store)
            .create(assigned(list, user))
            .await
            .unwrap_err();
        assert!(not_allowed(&refused, "todos.Todo"), "{refused:?}");
    }
    // moving dora's todo into the Smiths' list would leave it assigned to a stranger there
    let moved = store
        .update::<todo::Model>(
            ok.id,
            todo::Changes {
                list_id: Some(app.world.list("Groceries")),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(not_allowed(&moved, "todos.Todo"), "{moved:?}");
    // nor with the assignee changed in the same write: a todo does not move between two
    // families at all (`review.rs`, `a_todo_does_not_move_between_two_families`)
    let moved = store
        .update::<todo::Model>(
            ok.id,
            todo::Changes {
                list_id: Some(app.world.list("Groceries")),
                assigned_to_id: Some(Some(ben)),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(not_allowed(&moved, "todos.Todo"), "{moved:?}");
    let stored = todo::Model::objects(app.store())
        .get(todo::fields::ID.exact(ok.id))
        .await
        .unwrap();
    assert_eq!(
        (stored.list_id, stored.assigned_to_id),
        (stripes.id, Some(dora))
    );
}

#[tokio::test]
async fn orderings_and_conditions_on_open_count() {
    let app = TestApp::start().await;
    let store = app.data("anna").await;
    let by_count = todo_list::Model::objects(&store)
        .order_by([todo_list::expressions::OPEN_COUNT.desc()])
        .values_list(todo_list::fields::TITLE)
        .await
        .unwrap();
    assert_eq!(by_count, ["Groceries", "Chores"]);
    let with_open = todo_list::Model::objects(&store)
        .filter(todo_list::expressions::OPEN_COUNT.gt(0))
        .values_list(todo_list::fields::TITLE)
        .await
        .unwrap();
    assert_eq!(with_open, ["Groceries"]);
    // newest first, by a field
    let newest = todo::Model::objects(&store)
        .order_by([todo::fields::ID.desc()])
        .slice(0, Some(1))
        .values_list(todo::fields::TITLE)
        .await
        .unwrap();
    assert_eq!(newest, ["Bread"]);
    // the lists that have a todo assigned to ben
    let bens = todo_list::Model::objects(&store)
        .filter(
            todo_list::fields::TODOS.via(todo::fields::ASSIGNED_TO_ID.exact(app.world.user("ben"))),
        )
        .values_list(todo_list::fields::TITLE)
        .await
        .unwrap();
    assert_eq!(bens, ["Groceries"]);
}

// --- the models the policy does not serve, and the ones it only shows ---

#[tokio::test]
async fn tokens_and_the_outbox_are_not_served_and_memberships_are_only_read() {
    let app = TestApp::start().await;
    let anna = app.token("anna").await;
    let store = app.data_as(&anna).await;
    let refused = auth_token::Model::objects(&store)
        .to_vec()
        .await
        .unwrap_err();
    assert!(not_allowed(&refused, "accounts.AuthToken"), "{refused:?}");
    let refused = outgoing_email::Model::objects(&store)
        .count()
        .await
        .unwrap_err();
    assert!(
        not_allowed(&refused, "accounts.OutgoingEmail"),
        "{refused:?}"
    );
    let mut raw = app.raw(&anna).await;
    let (smiths, dora) = (app.world.family("Smiths"), app.world.user("dora"));
    let own = membership::Model::objects(&store)
        .get(membership::fields::USER_ID.exact(app.world.user("ben")))
        .await
        .unwrap();
    let invited = app
        .django(json!([{"op": "invitation", "family": "Smiths", "by": "anna"}]))
        .await;
    let invitation_id = invited.values[0]["id"].as_i64().unwrap();
    for (op, keys, label) in [
        (
            "get",
            json!({"model": "accounts.AuthToken", "pk": 1}),
            "accounts.AuthToken",
        ),
        (
            "delete",
            json!({"model": "accounts.AuthToken", "pk": 1}),
            "accounts.AuthToken",
        ),
        (
            "list",
            json!({"model": "accounts.OutgoingEmail", "query": {}}),
            "accounts.OutgoingEmail",
        ),
        // a relation step into a model that is not served
        (
            "count",
            json!({"model": "auth.User", "query": {"filter": {"via": {"relation": "tokens", "cond": "all"}}}}),
            "accounts.AuthToken",
        ),
        (
            "count",
            json!({"model": "families.Invitation", "query": {"filter": {"via": {"relation": "emails", "cond": "all"}}}}),
            "accounts.OutgoingEmail",
        ),
        // joining is by invitation, leaving by its endpoint, roles are Django's
        (
            "insert",
            json!({"model": "families.Membership", "new": {"family_id": smiths, "user_id": dora, "role": "parent"}}),
            "families.Membership",
        ),
        (
            "update",
            json!({"model": "families.Membership", "pk": own.id, "changes": {"role": "parent"}}),
            "families.Membership",
        ),
        (
            "delete",
            json!({"model": "families.Membership", "pk": own.id}),
            "families.Membership",
        ),
        (
            "update",
            json!({"model": "families.Family", "pk": smiths, "changes": {"name": "Ours"}}),
            "families.Family",
        ),
        (
            "delete",
            json!({"model": "families.Family", "pk": smiths}),
            "families.Family",
        ),
        (
            "update",
            json!({"model": "auth.User", "pk": dora, "changes": {"username": "mine"}}),
            "auth.User",
        ),
        (
            "delete",
            json!({"model": "auth.User", "pk": dora}),
            "auth.User",
        ),
        // invitations are made, revoked and accepted by their endpoints only
        (
            "update",
            json!({"model": "families.Invitation", "pk": invitation_id, "changes": {"role": "parent"}}),
            "families.Invitation",
        ),
        (
            "delete",
            json!({"model": "families.Invitation", "pk": invitation_id}),
            "families.Invitation",
        ),
        (
            "delete_where",
            json!({"model": "families.Invitation", "query": {}}),
            "families.Invitation",
        ),
    ] {
        let refused = raw.ask(op, keys.clone()).await.unwrap_err();
        assert_eq!(
            refused,
            json!({"kind": "refused", "message": format!("{label}: not allowed")}),
            "{op} {keys}"
        );
    }
    // nothing changed
    let made = app.django(json!([{"op": "memberships"}])).await;
    assert_eq!(
        made.values[0],
        json!([
            ["Joneses", "carl", "parent"],
            ["Smiths", "anna", "parent"],
            ["Smiths", "ben", "child"]
        ])
    );
    assert_eq!(
        invitation::Model::objects(app.store())
            .count()
            .await
            .unwrap(),
        1
    );
}

/// Invitations: an organiser of the family reads its rows (never the token's hash); another
/// member and another family's organiser read none, by any query.
#[tokio::test]
async fn only_an_organiser_reads_a_family_s_invitations() {
    let app = TestApp::start().await;
    let invited = app
        .django(json!([
            {"op": "invitation", "family": "Smiths", "by": "anna", "email": "gran@example.org", "accepted_by": "dora"},
            {"op": "invitation", "family": "Joneses", "by": "carl", "email": "x@example.org"},
        ]))
        .await;
    let of_smiths = invited.values[0]["id"].as_i64().unwrap();
    let anna_token = app.token("anna").await;
    let anna = app.data_as(&anna_token).await;
    let rows = invitation::Model::objects(&anna).to_vec().await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].id, rows[0].email.as_str()),
        (of_smiths, "gran@example.org")
    );
    assert!(rows[0].token_hash.is_none(), "a secret field is not read");
    // who joined by it, by name: an organiser reads that user, a member or not
    let joined = rows[0].accepted_by(&anna).await.unwrap().unwrap();
    assert_eq!(joined.username, "dora");
    let mut raw = app.raw(&anna_token).await;
    let row = raw
        .ask(
            "get",
            json!({"model": "families.Invitation", "pk": of_smiths}),
        )
        .await
        .unwrap();
    assert!(
        !has_key(&row, "token_hash") && !has_key(&row, "token"),
        "{row}"
    );
    let by_hash =
        json!({"filter": {"lookup": {"field": "token_hash", "op": "startswith", "value": "a"}}});
    let refused = raw
        .ask(
            "count",
            json!({"model": "families.Invitation", "query": by_hash}),
        )
        .await
        .unwrap_err();
    assert_eq!(refused["error"]["kind"], "secret", "{refused}");

    // ben is a member, not an organiser; carl organises another family
    for (name, sees) in [("ben", 0), ("carl", 1), ("dora", 0)] {
        let store = app.data(name).await;
        let rows = invitation::Model::objects(&store).to_vec().await.unwrap();
        assert_eq!(rows.len(), sees, "{name}");
        assert!(rows.iter().all(|r| r.id != of_smiths), "{name}");
        assert!(
            store
                .get::<invitation::Model>(of_smiths)
                .await
                .unwrap()
                .is_none()
        );
        let through = family::Model::objects(&store)
            .filter(
                family::fields::INVITATIONS
                    .via(invitation::fields::EMAIL.exact("gran@example.org")),
            )
            .count()
            .await
            .unwrap();
        assert_eq!(through, 0, "{name}: not through a condition either");
        // and dora, who joined by it, is not shown to a member who is no organiser
        if name == "ben" {
            assert!(
                store
                    .get::<user::Model>(app.world.user("dora"))
                    .await
                    .unwrap()
                    .is_none()
            );
        }
    }
}

// --- the session of a connection ---

async fn expire(app: &TestApp, token_text: &str) {
    let changed = auth_token::Model::objects(app.store())
        .filter(auth_token::fields::TOKEN_HASH.exact(token::token_hash(token_text)))
        .update(auth_token::Changes {
            expires: Some(Utc::now().fixed_offset() - TimeDelta::seconds(1)),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(changed, 1);
}

/// What ends a session ends its connection: the next request is not carried out, the
/// connection is closed, and a new one is refused on the upgrade (401).
#[tokio::test]
async fn a_session_that_ended_refuses_the_next_request_and_closes_the_connection() {
    let app = TestApp::start().await;
    let new = new_password();
    let ends: Vec<(&str, Value)> = vec![
        ("the token expired", Value::Null),
        ("a logout", Value::Null),
        // the normal way (Django's signal deletes the tokens) and a bulk update (no signal:
        // the token's row stays, bound to the old password)
        (
            "the password was changed in Django",
            json!({"op": "set_password", "username": "anna", "password": new}),
        ),
        (
            "the password was changed by a bulk update",
            json!({"op": "bulk_set_password", "username": "anna", "password": new}),
        ),
        (
            "the user was deactivated",
            json!({"op": "bulk_deactivate", "username": "anna"}),
        ),
    ];
    for (what, op) in ends {
        let anna = app.token("anna").await;
        let store = app.data_as(&anna).await;
        assert_eq!(list_titles(&store).await, ["Chores", "Groceries"], "{what}");
        let before = stored_todos(&app).await;
        match what {
            "the token expired" => expire(&app, &anna).await,
            "a logout" => {
                let r = app
                    .call(Method::POST, "/auth/logout", Some(&anna), None)
                    .await;
                assert_eq!(r.status, StatusCode::NO_CONTENT);
            }
            _ => {
                app.django(json!([op])).await;
            }
        }
        // a write on the open connection: not carried out
        let refused = todo::Model::objects(&store)
            .create(new_todo(app.world.list("Groceries"), "Late"))
            .await
            .unwrap_err();
        assert!(
            matches!(refused, StoreError::Unavailable(_)),
            "{what}: {refused:?}"
        );
        assert_eq!(stored_todos(&app).await, before, "{what}");
        // the connection is closed: every later call fails too, without a round trip
        let read = todo_list::Model::objects(&store).count().await.unwrap_err();
        assert!(
            matches!(read, StoreError::Unavailable(_)),
            "{what}: {read:?}"
        );
        // and a new connection is refused on the upgrade
        let bearer = format!("Bearer {anna}");
        let again = app
            .upgrade(&[("Authorization", &bearer)])
            .await
            .err()
            .unwrap();
        assert!(again.contains("401"), "{what}: {again}");
        // put anna back for the next round
        app.django(json!([
            {"op": "store_password", "username": "anna", "value": ""},
        ]))
        .await;
        let world_password = &app.world.passwords["anna"];
        app.django(json!([{"op": "set_password", "username": "anna", "password": world_password}]))
            .await;
        sea_orm::ConnectionTrait::execute_unprepared(
            app.store().connection(),
            "UPDATE auth_user SET is_active = true",
        )
        .await
        .unwrap();
    }
}

/// The close a browser sees when its session ended: the application's code 4401.
#[tokio::test]
async fn the_connection_of_an_ended_session_is_closed_with_the_code_4401() {
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let app = TestApp::start().await;
    let anna = app.token("anna").await;
    let mut request = app.ws_url().await.into_client_request().unwrap();
    request
        .headers_mut()
        .insert("Authorization", format!("Bearer {anna}").parse().unwrap());
    let (mut stream, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    use futures_util::{SinkExt, StreamExt};
    let hello =
        json!({"hello": {"protocol": PROTOCOL, "schema": family_todo_models::remote::SCHEMA}});
    stream.send(Message::text(hello.to_string())).await.unwrap();
    assert!(stream.next().await.unwrap().unwrap().is_text());
    expire(&app, &anna).await;
    let ask = json!({"id": 1, "op": "count", "model": "todos.Todo", "query": {}});
    stream.send(Message::text(ask.to_string())).await.unwrap();
    // the request is not carried out: the library's last word, then the close frame
    let said = stream.next().await.unwrap().unwrap();
    assert_eq!(said.to_text().unwrap(), r#"{"closing":"session ended"}"#);
    match stream.next().await.unwrap().unwrap() {
        Message::Close(Some(frame)) => {
            assert_eq!(u16::from(frame.code), 4401);
            assert_eq!(frame.reason.as_str(), "session ended");
        }
        other => panic!("not a close: {other:?}"),
    }
}

/// What a front holds learns why its connection ended (django_orm_bridge 0.5.1): the close code
/// reaches `RemoteStore::closed_with`, so an ended session (4401) is told from a network loss.
#[tokio::test]
async fn a_front_learns_from_the_close_code_that_its_session_ended() {
    let app = TestApp::start().await;
    let anna = app.token("anna").await;
    let store = app.data_as(&anna).await;
    assert!(!list_titles(&store).await.is_empty());
    assert_eq!(store.closed_with(), None, "open");
    expire(&app, &anna).await;
    let refused = todo_list::Model::objects(&store)
        .values_list(todo_list::fields::TITLE)
        .await
        .unwrap_err();
    assert!(matches!(refused, StoreError::Unavailable(_)), "{refused:?}");
    let closed = store.closed_with().expect("the close frame");
    assert_eq!(closed.close_code(), Some(close::SESSION_ENDED));
    assert_eq!(closed.close_reason(), Some("session ended"));
}

/// A frame the service will not read ends the connection with a close frame that says why, not
/// with a reset: 1003 for a binary frame, 1009 for a message over the limit (one a little over:
/// `serve`'s own refusal; one over twice the limit: the WebSocket's, refused at the frame's
/// header by the library's axum transport, which then ends without reading the rest: the
/// peer still sending may meet a reset before it reads the close frame).
#[tokio::test]
async fn a_frame_the_service_will_not_read_is_answered_with_a_close_code() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let app = TestApp::start().await;
    let anna = app.token("anna").await;
    let limit = django_orm_bridge::remote::Limits::default().message_bytes;
    let padded = |bytes: usize| {
        let ask = json!({"id": 1, "op": "count", "model": "todos.Todo", "query": {}});
        let mut text = ask.to_string();
        text.push_str(&" ".repeat(bytes - text.len()));
        Message::text(text)
    };
    for (frame, code) in [
        (Message::binary(vec![1u8, 2, 3]), 1003),
        (padded(limit + 10), 1009),
        (padded(2 * limit + 10), 1009),
    ] {
        let mut request = app.ws_url().await.into_client_request().unwrap();
        request
            .headers_mut()
            .insert("Authorization", format!("Bearer {anna}").parse().unwrap());
        let (mut stream, _) = tokio_tungstenite::connect_async(request).await.unwrap();
        let hello =
            json!({"hello": {"protocol": PROTOCOL, "schema": family_todo_models::remote::SCHEMA}});
        stream.send(Message::text(hello.to_string())).await.unwrap();
        assert!(stream.next().await.unwrap().unwrap().is_text());
        let far_over = matches!(&frame, Message::Text(text) if text.len() > 2 * limit);
        let sent = stream.send(frame).await;
        let closed = loop {
            match tokio::time::timeout(Duration::from_secs(30), stream.next())
                .await
                .expect("no close within 30 s")
            {
                Some(Ok(Message::Close(frame))) => break frame,
                Some(Ok(Message::Text(_))) => continue, // serve's `closing` message
                // a frame far over the limit: the service ended while it was still being sent
                Some(Err(_)) | None if far_over => break None,
                other => panic!("{code}: not a close frame: {other:?}"),
            }
        };
        match closed {
            Some(frame) => assert_eq!(u16::from(frame.code), code),
            None => assert!(far_over && sent.is_err(), "{code}: no close frame"),
        }
    }
}

/// A connection does not outlive its token, also when it asks nothing: it is closed as every
/// ended session is, with the code 4401.
#[tokio::test]
async fn an_idle_connection_is_closed_when_its_token_expires() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let app = TestApp::start().await;
    let anna = app.token("anna").await;
    // the token expires in a moment: the connection opened now is told to end then
    auth_token::Model::objects(app.store())
        .filter(auth_token::fields::TOKEN_HASH.exact(token::token_hash(&anna)))
        .update(auth_token::Changes {
            // late enough to open the connection before it, on a machine of any speed
            expires: Some(Utc::now().fixed_offset() + TimeDelta::seconds(8)),
            ..Default::default()
        })
        .await
        .unwrap();
    let mut request = app.ws_url().await.into_client_request().unwrap();
    request
        .headers_mut()
        .insert("Authorization", format!("Bearer {anna}").parse().unwrap());
    let (mut stream, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    // a front says hello and is welcomed; then it asks nothing
    let hello =
        json!({"hello": {"protocol": PROTOCOL, "schema": family_todo_models::remote::SCHEMA}});
    stream.send(Message::text(hello.to_string())).await.unwrap();
    assert!(stream.next().await.unwrap().unwrap().is_text());
    let closed = loop {
        let next = tokio::time::timeout(Duration::from_secs(90), stream.next())
            .await
            .expect("the server did not close the connection");
        match next {
            Some(Ok(Message::Text(_))) => continue, // serve's `closing` message
            other => break other,
        }
    };
    match closed {
        Some(Ok(Message::Close(Some(frame)))) => {
            assert_eq!(u16::from(frame.code), close::SESSION_ENDED);
            assert_eq!(frame.reason.as_str(), "session ended");
        }
        other => panic!("not the close of an ended session: {other:?}"),
    }
}

/// The caller's families are read again for every request: an invitation accepted and a family
/// left hold on the connection that is open, at once.
#[tokio::test]
async fn a_membership_that_changes_holds_for_the_next_request_of_an_open_connection() {
    let app = TestApp::start().await;
    let dora = app.token("dora").await;
    let store = app.data_as(&dora).await;
    assert!(list_titles(&store).await.is_empty());
    let invited = app
        .django(json!([{"op": "invitation", "family": "Smiths", "by": "anna"}]))
        .await;
    let link = invited.values[0]["token"].as_str().unwrap();
    let accepted = app
        .call(
            Method::POST,
            "/invitations/accept",
            Some(&dora),
            Some(json!({"token": link})),
        )
        .await;
    assert_eq!(accepted.status, StatusCode::OK, "{:?}", accepted.body);
    // the same connection: the Smiths' lists, and she may write there
    assert_eq!(list_titles(&store).await, ["Chores", "Groceries"]);
    let made = todo::Model::objects(&store)
        .create(new_todo(app.world.list("Chores"), "Dust"))
        .await
        .unwrap();
    assert_eq!(made.created_by_id, Some(app.world.user("dora")));

    let left = app
        .call(
            Method::POST,
            &format!("/families/{}/leave", app.world.family("Smiths")),
            Some(&dora),
            None,
        )
        .await;
    assert_eq!(left.status, StatusCode::NO_CONTENT);
    assert!(list_titles(&store).await.is_empty());
    assert!(store.get::<todo::Model>(made.id).await.unwrap().is_none());
    let refused = todo::Model::objects(&store)
        .create(new_todo(app.world.list("Chores"), "Again"))
        .await
        .unwrap_err();
    assert!(not_allowed(&refused, "todos.Todo"), "{refused:?}");
    // A membership taken away by anybody else (here plain SQL: no code of Django's or of this
    // service runs) holds as well, and what was assigned to that member is nobody's: the
    // database's own rule (Django's migration `todos.0005`), so the others can change it.
    let ben = app.data("ben").await;
    assert_eq!(list_titles(&ben).await, ["Chores", "Groceries"]);
    let milk = app.world.todo("Milk");
    let stored = todo::Model::objects(app.store())
        .get(todo::fields::ID.exact(milk))
        .await
        .unwrap();
    assert_eq!(stored.assigned_to_id, Some(app.world.user("ben")));
    sea_orm::ConnectionTrait::execute_unprepared(
        app.store().connection(),
        &format!(
            "DELETE FROM families_membership WHERE user_id = {}",
            app.world.user("ben")
        ),
    )
    .await
    .unwrap();
    assert!(list_titles(&ben).await.is_empty());
    let after = todo::Model::objects(app.store())
        .get(todo::fields::ID.exact(milk))
        .await
        .unwrap();
    assert_eq!(after.assigned_to_id, None, "unassigned by the database");
    assert!(after.updated > stored.updated);
}

/// No answer of the data API carries a secret, at any depth, whatever is asked of each model.
#[tokio::test]
async fn no_answer_of_the_data_api_carries_a_secret() {
    let app = TestApp::start().await;
    app.django(json!([{"op": "invitation", "family": "Smiths", "by": "anna"}]))
        .await;
    let anna = app.token("anna").await;
    let mut raw = app.raw(&anna).await;
    let mut answers = Vec::new();
    for model in [
        "auth.User",
        "families.Family",
        "families.Membership",
        "families.Invitation",
        "todos.TodoList",
        "todos.Todo",
    ] {
        let rows = raw
            .ask("list", json!({"model": model, "query": {}}))
            .await
            .unwrap();
        assert!(!rows["rows"].as_array().unwrap().is_empty(), "{model}");
        answers.push(rows);
    }
    let groceries = app.world.list("Groceries");
    let made = raw
        .ask(
            "insert",
            json!({"model": "todos.Todo", "new": {"list_id": groceries, "title": "Eggs", "assigned_to_id": app.world.user("ben")}}),
        )
        .await
        .unwrap();
    let id = made["row"]["id"].as_i64().unwrap();
    answers.push(made);
    let done = json!({"model": "todos.Todo", "pk": id, "changes": {"done": true}});
    let changed = raw.ask("update", done).await.unwrap();
    // a whole row back, as a front's `save` sends it (the row as it is stored now)
    let saved = raw
        .ask(
            "save",
            json!({"model": "todos.Todo", "row": changed["row"]}),
        )
        .await
        .unwrap();
    answers.extend([changed, saved]);
    for (op, keys) in [
        ("delete", json!({"model": "todos.Todo", "pk": id})),
        (
            "expression_values",
            json!({"model": "todos.TodoList", "name": "open_count", "pks": [groceries]}),
        ),
    ] {
        answers.push(raw.ask(op, keys).await.unwrap());
    }
    for answer in &answers {
        for secret in [
            "password",
            "token_hash",
            "password_fingerprint",
            "token",
            "email_of_user",
            "is_staff",
            "is_superuser",
            "is_active",
            "date_joined",
        ] {
            assert!(!has_key(answer, secret), "{secret} in {answer}");
        }
        let text = answer.to_string();
        assert!(
            !text.contains("pbkdf2_sha256") && !text.contains("anna@example.org"),
            "{text}"
        );
    }
}

/// The write rule of a todo names each of the caller's families (an assignee is a member of the
/// todo's own family): it holds for a user of many families too.
#[tokio::test]
async fn a_user_of_many_families_reads_and_writes_in_each() {
    let app = TestApp::start().await;
    let mut ops = Vec::new();
    for n in 0..24 {
        let name = format!("Family {n:02}");
        ops.push(json!({"op": "family", "name": name, "members": [["dora", "child"]]}));
        ops.push(
            json!({"op": "list", "family": name, "title": format!("List {n:02}"), "by": "dora"}),
        );
    }
    let made = app.django(Value::Array(ops)).await;
    let store = app.data("dora").await;
    assert_eq!(list_titles(&store).await.len(), 24);
    for title in ["List 00", "List 23"] {
        let todo = todo::Model::objects(&store)
            .create(todo::New {
                assigned_to_id: Some(app.world.user("dora")),
                ..new_todo(made.lists[title], "Here too")
            })
            .await
            .unwrap();
        let done = todo::Changes {
            done: Some(true),
            ..Default::default()
        };
        assert!(
            store
                .update::<todo::Model>(todo.id, done)
                .await
                .unwrap()
                .done
        );
        assert_eq!(store.delete::<todo::Model>(todo.id).await.unwrap().total, 1);
    }
    // and still nothing of a family she is not in
    let refused = todo::Model::objects(&store)
        .create(new_todo(app.world.list("Groceries"), "Planted"))
        .await
        .unwrap_err();
    assert!(not_allowed(&refused, "todos.Todo"), "{refused:?}");
}
