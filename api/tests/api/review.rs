//! The reproductions of the review of the data API (fix round 1), kept: a todo whose assignee
//! is not a member, a move between two families, and what one user and one connection may take
//! of the service.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use django_orm_bridge::remote::transport::Transport;
use family_todo_models::todos::todo;
use serde_json::{Value, json};

use crate::support::{TestApp, new_password};

fn not_allowed(label: &str) -> Value {
    json!({"kind": "refused", "message": format!("{label}: not allowed")})
}

async fn stored(app: &TestApp, id: i64) -> todo::Model {
    todo::Model::objects(app.store())
        .get(todo::fields::ID.exact(id))
        .await
        .unwrap()
}

/// Review, Important 1 (T1a to T1f). A todo assigned to somebody who is not a member of its
/// family (made where no rule looked: a fixture, a script) is still the family's to complete,
/// rename, unassign and assign to a member. The rule about an assignee is about the NEW value
/// of a write, never about the stored one.
#[tokio::test]
async fn a_todo_with_a_stray_assignee_stays_fully_changeable() {
    let app = TestApp::start().await;
    let made = app
        .django(json!([
            {"op": "family", "name": "Annas", "members": [["anna", "parent"], ["ben", "child"]]},
            {"op": "list", "family": "Annas", "title": "AL", "by": "anna"},
            {"op": "todo", "list": "AL", "title": "Stale", "assigned_to": "dora"},
            {"op": "todo", "list": "AL", "title": "Stale too", "assigned_to": "dora"},
        ]))
        .await;
    let (stale, other) = (made.todos["Stale"], made.todos["Stale too"]);
    let (dora, ben, carl) = (
        app.world.user("dora"),
        app.world.user("ben"),
        app.world.user("carl"),
    );
    let anna = app.token("anna").await;
    let mut raw = app.raw(&anna).await;
    let update = |changes: Value| json!({"model": "todos.Todo", "pk": stale, "changes": changes});

    let shown = raw
        .ask("get", json!({"model": "todos.Todo", "pk": stale}))
        .await
        .unwrap();
    assert_eq!(shown["row"]["assigned_to_id"], dora, "T1a: it is read");
    // T1b: completed, the stray assignee untouched
    let done = raw.ask("update", update(json!({"done": true}))).await;
    assert_eq!(done.unwrap()["row"]["done"], true);
    assert_eq!(stored(&app, stale).await.assigned_to_id, Some(dora));
    // renamed
    let renamed = raw.ask("update", update(json!({"title": "Fresh"}))).await;
    assert_eq!(renamed.unwrap()["row"]["title"], "Fresh");
    // the stored value may be sent back as it is (a front's whole-row save does)
    let same = raw
        .ask(
            "update",
            update(json!({"assigned_to_id": dora, "done": false})),
        )
        .await;
    assert_eq!(same.unwrap()["row"]["assigned_to_id"], dora);
    // T1d: a bulk change reaches it too
    let bulk = raw
        .ask(
            "update_where",
            json!({"model": "todos.Todo", "changes": {"done": true},
                   "query": {"filter": {"lookup": {"field": "id", "op": "exact", "value": other}}}}),
        )
        .await;
    assert_eq!(bulk.unwrap(), json!({"count": 1}));
    // but a NEW assignee must be a member: another stranger is refused, also in bulk, and
    // also the stray user of the other todo is no member for this one
    for stranger in [carl, 999_999] {
        let refused = raw
            .ask("update", update(json!({"assigned_to_id": stranger})))
            .await;
        assert_eq!(
            refused.unwrap_err(),
            not_allowed("todos.Todo"),
            "{stranger}"
        );
    }
    let refused = raw
        .ask(
            "update_where",
            json!({"model": "todos.Todo", "changes": {"assigned_to_id": carl},
                   "query": {"filter": {"lookup": {"field": "id", "op": "exact", "value": other}}}}),
        )
        .await;
    assert_eq!(refused.unwrap_err(), not_allowed("todos.Todo"));
    assert_eq!(stored(&app, stale).await.assigned_to_id, Some(dora));
    assert_eq!(stored(&app, other).await.assigned_to_id, Some(dora));
    // T1c: unassigned
    let cleared = raw
        .ask("update", update(json!({"assigned_to_id": null})))
        .await;
    assert_eq!(cleared.unwrap()["row"]["assigned_to_id"], Value::Null);
    // once it is nobody's, the stranger it had is a stranger like any other
    let back = raw
        .ask("update", update(json!({"assigned_to_id": dora})))
        .await;
    assert_eq!(back.unwrap_err(), not_allowed("todos.Todo"));
    // and assigned to a member
    let assigned = raw
        .ask("update", update(json!({"assigned_to_id": ben})))
        .await;
    assert_eq!(assigned.unwrap()["row"]["assigned_to_id"], ben);
    // the other one straight from the stranger to a member
    let moved = raw
        .ask(
            "update",
            json!({"model": "todos.Todo", "pk": other, "changes": {"assigned_to_id": ben}}),
        )
        .await;
    assert_eq!(moved.unwrap()["row"]["assigned_to_id"], ben);
    // an insert never takes a stranger
    let planted = raw
        .ask(
            "insert",
            json!({"model": "todos.Todo", "new": {"list_id": made.lists["AL"], "title": "x", "assigned_to_id": dora}}),
        )
        .await;
    assert_eq!(planted.unwrap_err(), not_allowed("todos.Todo"));
}

/// Review, Minor 1 (T6a to T6e). A user of two families moves a todo between lists of one
/// family, never from one family into the other: who it is assigned to, who made it and who
/// reads it would go stray.
#[tokio::test]
async fn a_todo_does_not_move_between_two_families() {
    let app = TestApp::start().await;
    let password = new_password();
    let made = app
        .django(json!([
            {"op": "user", "username": "erin", "password": password, "iterations": 1000},
            {"op": "family", "name": "Both1", "members": [["erin", "child"], ["ben", "child"]]},
            {"op": "list", "family": "Both1", "title": "B1", "by": "erin"},
            {"op": "list", "family": "Both1", "title": "B2", "by": "erin"},
            {"op": "invitation", "family": "Joneses", "by": "carl"},
        ]))
        .await;
    let erin = app.login_as("erin", &password).await.body["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let link = made.values[0]["token"].as_str().unwrap();
    let joined = app
        .call(
            Method::POST,
            "/invitations/accept",
            Some(&erin),
            Some(json!({"token": link})),
        )
        .await;
    assert_eq!(joined.status, StatusCode::OK);
    let (b1, b2, secret, hidden) = (
        made.lists["B1"],
        made.lists["B2"],
        app.world.list("Secret"),
        app.world.todo("Hidden"),
    );
    let mut raw = app.raw(&erin).await;
    let note = raw
        .ask(
            "insert",
            json!({"model": "todos.Todo", "new": {"list_id": b1, "title": "Both1's private note", "assigned_to_id": app.world.user("ben")}}),
        )
        .await
        .unwrap()["row"]["id"]
        .as_i64()
        .unwrap();
    for (what, pk, changes) in [
        (
            "T6c: into the other family",
            note,
            json!({"list_id": secret}),
        ),
        (
            "T6d: with the assignee cleared in the same write",
            note,
            json!({"list_id": secret, "assigned_to_id": null}),
        ),
        (
            "T6e: the other family's todo out of it",
            hidden,
            json!({"list_id": b1, "assigned_to_id": null}),
        ),
        (
            "a list that does not exist",
            note,
            json!({"list_id": 987_654_321}),
        ),
    ] {
        let refused = raw
            .ask(
                "update",
                json!({"model": "todos.Todo", "pk": pk, "changes": changes}),
            )
            .await;
        assert_eq!(refused.unwrap_err(), not_allowed("todos.Todo"), "{what}");
    }
    let bulk = raw
        .ask(
            "update_where",
            json!({"model": "todos.Todo", "changes": {"list_id": secret}, "query": {}}),
        )
        .await;
    assert_eq!(bulk.unwrap_err(), not_allowed("todos.Todo"));
    assert_eq!(
        (
            stored(&app, note).await.list_id,
            stored(&app, hidden).await.list_id
        ),
        (b1, secret)
    );
    // within one family it moves, its assignee with it
    let moved = raw
        .ask(
            "update",
            json!({"model": "todos.Todo", "pk": note, "changes": {"list_id": b2}}),
        )
        .await
        .unwrap();
    assert_eq!(
        (
            moved["row"]["list_id"].clone(),
            moved["row"]["assigned_to_id"].clone()
        ),
        (json!(b2), json!(app.world.user("ben")))
    );
}

/// Review, Important 3 (Z1). One user holds at most `DATA_CONNECTIONS_PER_USER` data
/// connections: the next upgrade is refused (429), no older connection is closed for it, and a
/// closed one makes room.
#[tokio::test]
async fn a_user_holds_at_most_the_configured_data_connections() {
    let app = TestApp::start_tuned(|config| config.data.connections_per_user = 3).await;
    let carl = app.token("carl").await;
    let bearer = format!("Bearer {carl}");
    let mut open = Vec::new();
    for _ in 0..3 {
        open.push(app.raw(&carl).await);
    }
    for _ in 0..5 {
        let refused = app
            .upgrade(&[("Authorization", &bearer)])
            .await
            .err()
            .unwrap();
        assert!(refused.contains("429"), "{refused}");
    }
    let plain = app.call(Method::GET, "/ws", Some(&carl), None).await;
    assert_eq!(
        (plain.status, plain.code()),
        (StatusCode::TOO_MANY_REQUESTS, "too_many_connections")
    );
    // the three that are open still answer, and another user is not counted with him
    for raw in &mut open {
        let answered = raw
            .ask("count", json!({"model": "todos.Todo", "query": {}}))
            .await;
        assert_eq!(answered.unwrap(), json!({"count": 1}));
    }
    let anna = app.token("anna").await;
    let _annas = app.raw(&anna).await;
    // one closed: one more may be opened (the service notices the close in a moment)
    drop(open.pop());
    let mut again = None;
    for _ in 0..50 {
        match app.upgrade(&[("Authorization", &bearer)]).await {
            Ok(socket) => {
                again = Some(socket);
                break;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    }
    assert!(again.is_some(), "a closed connection made no room");
    // the default is 8
    assert_eq!(
        family_todo_api::Config::from_lookup(|_| None)
            .unwrap()
            .data
            .connections_per_user,
        8
    );
}

/// Review, Important 3. A data connection that asks nothing for `DATA_IDLE_TIMEOUT_SECS` is
/// closed by the service, with the reason; one that keeps asking is not.
#[tokio::test]
async fn an_idle_data_connection_is_closed() {
    let app =
        TestApp::start_tuned(|config| config.data.idle_timeout = Duration::from_millis(600)).await;
    let carl = app.token("carl").await;
    let mut busy = app.raw(&carl).await;
    let mut idle = app.raw(&carl).await;
    for _ in 0..6 {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let answered = busy
            .ask("count", json!({"model": "todos.Todo", "query": {}}))
            .await;
        assert_eq!(answered.unwrap(), json!({"count": 1}));
    }
    let last = tokio::time::timeout(Duration::from_secs(5), idle.socket.recv())
        .await
        .expect("the idle connection was not closed");
    let text = last.unwrap().expect("the reason, before the close");
    assert!(text.contains("closing"), "{text}");
    // the default is five minutes
    assert_eq!(
        family_todo_api::Config::from_lookup(|_| None)
            .unwrap()
            .data
            .idle_timeout,
        Duration::from_secs(300)
    );
}

/// Review, Important 3 (Z3). A connection may send `DATA_REQUESTS_BURST` requests at once and
/// `DATA_REQUESTS_PER_SECOND` after that; a request over it is refused with an error to retry
/// after, is not carried out, and the connection stays.
#[tokio::test]
async fn requests_over_the_rate_are_refused_and_the_connection_stays() {
    let app = TestApp::start_tuned(|config| {
        config.data.requests_burst = 20;
        config.data.requests_per_second = 10;
    })
    .await;
    let carl = app.token("carl").await;
    let mut raw = app.raw(&carl).await;
    let secret = app.world.list("Secret");
    // 60 inserts at once: about the first 20 are carried out, the rest refused
    for id in 1..=60 {
        let insert = json!({"id": id, "op": "insert", "model": "todos.Todo",
                            "new": {"list_id": secret, "title": format!("Flood {id}")}});
        raw.socket.send(insert.to_string()).await.unwrap();
    }
    let (mut made, mut refused) = (0, 0);
    for _ in 0..60 {
        let text = raw
            .socket
            .recv()
            .await
            .unwrap()
            .expect("an answer to every request");
        let answer: Value = serde_json::from_str(&text).unwrap();
        if answer.get("ok").is_some() {
            made += 1;
        } else {
            assert_eq!(answer["error"]["kind"], "unavailable", "{answer}");
            assert!(
                answer["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("too many requests"),
                "{answer}"
            );
            refused += 1;
        }
    }
    assert!((20..=24).contains(&made), "{made} carried out");
    assert_eq!(made + refused, 60);
    // a refused request wrote nothing
    let flood = todo::Model::objects(app.store())
        .filter(todo::fields::TITLE.startswith("Flood"))
        .count()
        .await
        .unwrap();
    assert_eq!(flood, made);
    // the connection stays, and answers again after a moment
    tokio::time::sleep(Duration::from_millis(1100)).await;
    for id in 61..=65 {
        let count = json!({"id": id, "op": "count", "model": "todos.Todo", "query": {}});
        raw.socket.send(count.to_string()).await.unwrap();
        let text = raw.socket.recv().await.unwrap().unwrap();
        let answer: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(answer["ok"]["count"], 1 + made, "{answer}");
    }
    let defaults = family_todo_api::Config::from_lookup(|_| None).unwrap().data;
    assert_eq!(
        (defaults.requests_burst, defaults.requests_per_second),
        (100, 50)
    );
}

/// Review, Important 3. Before every request a connection checks its session and reads the
/// caller's families again; that is ONE statement, whoever the caller is.
#[tokio::test]
async fn the_check_before_a_request_is_one_statement() {
    let app = TestApp::start().await;
    app.django(
        json!([{"op": "invitation", "family": "Smiths", "by": "anna", "accepted_by": "dora"}]),
    )
    .await;
    for user in ["anna", "ben", "dora"] {
        let token = app.token(user).await;
        let mut raw = app.raw(&token).await;
        let count = json!({"model": "todos.Todo", "query": {}});
        // the first request of a token also writes `last_used`; measure the ones after it
        raw.ask("count", count.clone()).await.unwrap();
        let before = app.statements();
        for _ in 0..5 {
            raw.ask("count", count.clone()).await.unwrap();
        }
        // five requests: five checks and five counts
        assert_eq!(app.statements() - before, 10, "{user}");
    }
}
