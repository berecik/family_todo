//! The reproductions of the review of the data API (fix round 1), kept: a todo whose assignee
//! is not a member, a move between two families, and what one user and one connection may take
//! of the service.

use std::time::Duration;

use axum::http::{Method, StatusCode};
use django_orm_bridge::remote::protocol::PROTOCOL;
use django_orm_bridge::remote::transport::Transport;
use django_orm_bridge::remote::{Rate, close};
use family_todo_models::todos::todo;
use serde_json::{Value, json};

use crate::support::{TestApp, new_password};

/// `retry_after_ms` of a refusal over a rate of 0: no request ever comes back (2^53 - 1, the
/// largest number every client reads exactly).
const NEVER_BACK: u64 = (1 << 53) - 1;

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
    for _ in 0..600 {
        match app.upgrade(&[("Authorization", &bearer)]).await {
            Ok(socket) => {
                again = Some(socket);
                break;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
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
///
/// Made so that the machine's speed does not decide it. The test waits for the close as long as
/// it takes (up to two minutes) and asserts only that it did not come early. The other
/// connection asks without a pause for all that time: the timeout runs only while a connection
/// has no request in hand, so it is closed only if this test itself stalls for two whole
/// seconds between an answer and the next request.
#[tokio::test]
async fn an_idle_data_connection_is_closed() {
    const IDLE: Duration = Duration::from_secs(2);
    let app = TestApp::start_tuned(|config| {
        // the busy connection asks as fast as it can, for as long as the other takes to close
        config.data.served = config.data.served.idle_timeout(IDLE).requests(100_000, 50);
    })
    .await;
    let carl = app.token("carl").await;
    let mut busy = app.raw(&carl).await;
    let mut idle = app.raw(&carl).await;
    let opened = std::time::Instant::now();
    let count = json!({"model": "todos.Todo", "query": {}});
    let mut asked = 0;
    let last = {
        let closing = idle.socket.recv();
        tokio::pin!(closing);
        loop {
            let waited = tokio::time::timeout(Duration::from_millis(1), closing.as_mut());
            if let Ok(last) = waited.await {
                break last;
            }
            assert!(
                opened.elapsed() < Duration::from_secs(120),
                "the idle connection was not closed"
            );
            let answered = busy.ask("count", count.clone()).await;
            assert_eq!(
                answered.unwrap(),
                json!({"count": 1}),
                "the busy connection, request {asked}"
            );
            asked += 1;
        }
    };
    assert!(
        opened.elapsed() >= IDLE,
        "closed early, after {:?}",
        opened.elapsed()
    );
    let text = last.unwrap().expect("the reason, before the close");
    let closing: Value = serde_json::from_str(&text).unwrap();
    assert!(
        closing["closing"].is_string(),
        "the bridge's closing message: {text}"
    );
    // then the close frame: the service's own end, 1000 `idle` (a front opens a new connection
    // at its next call), not a network loss
    assert!(matches!(idle.socket.recv().await, Ok(None)));
    let closed = idle.socket.closed_with().expect("a close frame");
    assert_eq!(
        (closed.close_code(), closed.close_reason()),
        (Some(close::NORMAL), Some("idle"))
    );
    // the one that kept asking is still there
    assert!(asked > 0);
    assert_eq!(busy.ask("count", count).await.unwrap(), json!({"count": 1}));
    // the default is five minutes
    assert_eq!(
        family_todo_api::Config::from_lookup(|_| None)
            .unwrap()
            .data
            .served
            .idle_timeout,
        Some(Duration::from_secs(300))
    );
}

/// Review, Important 3 (Z3). A connection may send `DATA_REQUESTS_BURST` frames at once; a
/// request over it is refused `rate_limited` with the time to wait (the library's limiter,
/// `Limits::requests`), is not carried out, and the connection stays.
///
/// The allowance of this test never comes back (a rate of 0, which only code can set), so the
/// numbers are exact on a machine of any speed: of a burst of 20 the hello took one, 19 requests
/// are carried out, and every one after is refused. That it comes back with time on a real
/// connection is `the_allowance_of_a_connection_comes_back`.
#[tokio::test]
async fn requests_over_the_rate_are_refused_and_the_connection_stays() {
    let app =
        TestApp::start_tuned(|config| config.data.served = config.data.served.requests(20, 0))
            .await;
    let carl = app.token("carl").await;
    let mut raw = app.raw(&carl).await;
    let secret = app.world.list("Secret");
    // 60 inserts at once
    for id in 1..=60 {
        let insert = json!({"id": id, "op": "insert", "model": "todos.Todo",
                            "new": {"list_id": secret, "title": format!("Flood {id}")}});
        raw.socket.send(insert.to_string()).await.unwrap();
    }
    let (mut made, mut refused) = (Vec::new(), Vec::new());
    for _ in 0..60 {
        let text = raw
            .socket
            .recv()
            .await
            .unwrap()
            .expect("an answer to every request");
        let answer: Value = serde_json::from_str(&text).unwrap();
        let id = answer["id"].as_u64().unwrap();
        if answer.get("ok").is_some() {
            made.push(id);
        } else {
            // the library's answer: not carried out, and when to send it again (with a rate
            // of 0, never: the largest time the wire carries)
            assert_eq!(
                answer["error"],
                json!({"kind": "rate_limited", "retry_after_ms": NEVER_BACK}),
                "{answer}"
            );
            refused.push(id);
        }
    }
    made.sort_unstable();
    refused.sort_unstable();
    // exactly the first 19 (the frames are taken in the order they were sent), the rest refused
    assert_eq!(made, (1..=19).collect::<Vec<u64>>());
    assert_eq!(refused, (20..=60).collect::<Vec<u64>>());
    // a refused request wrote nothing: the rows are the 19
    let mut flood: Vec<String> = todo::Model::objects(app.store())
        .filter(todo::fields::TITLE.startswith("Flood"))
        .values_list(todo::fields::TITLE)
        .await
        .unwrap();
    flood.sort();
    let mut expected: Vec<String> = (1..=19).map(|id| format!("Flood {id}")).collect();
    expected.sort();
    assert_eq!(flood, expected);
    // the connection stays: it still answers, each further request with the same refusal
    for id in 61..=65 {
        let count = json!({"id": id, "op": "count", "model": "todos.Todo", "query": {}});
        raw.socket.send(count.to_string()).await.unwrap();
        let text = raw.socket.recv().await.unwrap().expect("still connected");
        let answer: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            (answer["id"].as_u64(), &answer["error"]["kind"]),
            (Some(id), &json!("rate_limited"))
        );
    }
    let defaults = family_todo_api::Config::from_lookup(|_| None).unwrap().data;
    assert_eq!(
        defaults.served.rate,
        Some(Rate {
            burst: 100,
            per_second: 50
        })
    );
}

/// The allowance comes back with time, on a real connection. Only what more time cannot break
/// is asserted: after a pause of at least a second, at one frame a second, a request is carried
/// out again, however many were refused before (on a fast machine: all of them).
#[tokio::test]
async fn the_allowance_of_a_connection_comes_back() {
    let app =
        TestApp::start_tuned(|config| config.data.served = config.data.served.requests(1, 1)).await;
    let carl = app.token("carl").await;
    // the hello took the one frame of the burst
    let mut raw = app.raw(&carl).await;
    let count = json!({"model": "todos.Todo", "query": {}});
    for _ in 0..5 {
        // refused, unless the machine took a second over it: either way the connection stays
        let _ = raw.ask("count", count.clone()).await;
    }
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(raw.ask("count", count).await.unwrap(), json!({"count": 1}));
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

/// A raw WebSocket of `token`, welcomed: for what the bridge's transport does not show (a
/// close frame's code).
async fn welcomed(
    app: &TestApp,
    token: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut request = app.ws_url().await.into_client_request().unwrap();
    request
        .headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse().unwrap());
    let (mut stream, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    let hello =
        json!({"hello": {"protocol": PROTOCOL, "schema": family_todo_models::remote::SCHEMA}});
    stream.send(Message::text(hello.to_string())).await.unwrap();
    assert!(stream.next().await.unwrap().unwrap().is_text());
    stream
}

/// Security finding of fix round 1. The allowance is taken for EVERY frame. A frame over it
/// whose id cannot be read cannot be answered, and is never handed on: the connection is closed
/// as a policy violation (1008), and the store is not asked anything for it, however many come.
#[tokio::test]
async fn frames_over_the_rate_that_cannot_be_answered_close_the_connection_and_reach_no_store() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    for unanswerable in [
        // a request without an id, which the limiter of the first cut handed on
        json!({"op": "insert", "model": "todos.Todo", "new": {"list_id": 3, "title": "Unlimited"}})
            .to_string(),
        // an id that is none (the library reads a whole number)
        json!({"id": "7", "op": "count", "model": "todos.Todo", "query": {}}).to_string(),
        json!({"id": -1, "op": "count", "model": "todos.Todo", "query": {}}).to_string(),
        json!({"id": 1.5, "op": "count", "model": "todos.Todo", "query": {}}).to_string(),
        "not json at all".to_owned(),
        "[1, 2, 3]".to_owned(),
        json!({"hello": {"protocol": PROTOCOL, "schema": "x"}}).to_string(),
    ] {
        // an allowance that never comes back: the fifth frame is over it on any machine
        let app =
            TestApp::start_tuned(|config| config.data.served = config.data.served.requests(4, 0))
                .await;
        let carl = app.token("carl").await;
        let mut stream = welcomed(&app, &carl).await;
        // the allowance: the hello was one frame, three requests are left
        for id in 1..=3 {
            let count = json!({"id": id, "op": "count", "model": "todos.Todo", "query": {}});
            stream.send(Message::text(count.to_string())).await.unwrap();
            let answer = stream.next().await.unwrap().unwrap();
            assert!(answer.to_text().unwrap().contains("\"ok\""), "{answer:?}");
        }
        let todos = todo::Model::objects(app.store()).count().await.unwrap();
        let before = app.statements();
        // a flood of them, sent at once: the first closes the connection
        for _ in 0..200 {
            if stream
                .send(Message::text(unanswerable.clone()))
                .await
                .is_err()
            {
                break;
            }
        }
        // the library's last word (`closing`), and nothing else, then the close frame
        let mut said = Vec::new();
        let closed = loop {
            match tokio::time::timeout(Duration::from_secs(5), stream.next()).await {
                Ok(Some(Ok(Message::Close(frame)))) => break frame,
                Ok(Some(Ok(Message::Text(text)))) => said.push(text.to_string()),
                Ok(Some(Ok(other))) => panic!("{unanswerable}: answered {other:?}"),
                Ok(Some(Err(_)) | None) => panic!("{unanswerable}: ended without a close frame"),
                Err(_) => panic!("{unanswerable}: the connection stayed"),
            }
        };
        assert_eq!(said, [r#"{"closing":"over the rate"}"#], "{unanswerable}");
        let frame = closed.expect("a close frame with its code");
        assert_eq!(
            (u16::from(frame.code), frame.reason.as_str()),
            (close::POLICY, "over the rate"),
            "{unanswerable}"
        );
        // The connection is closed: the service read its last frame. Nothing was asked of the
        // database for any of them: not the session, not the request.
        assert_eq!(app.statements() - before, 0, "{unanswerable}");
        assert_eq!(
            todo::Model::objects(app.store()).count().await.unwrap(),
            todos,
            "{unanswerable}"
        );
    }
}

/// The other half: over the rate, whatever has an id the library would read is answered with
/// the refusal to retry, also when it is no request the library would carry out, and the
/// connection stays.
#[tokio::test]
async fn frames_over_the_rate_with_an_id_are_refused_and_the_connection_stays() {
    // an allowance that never comes back: every frame after the third is over it
    let app =
        TestApp::start_tuned(|config| config.data.served = config.data.served.requests(3, 0)).await;
    let carl = app.token("carl").await;
    let mut raw = app.raw(&carl).await;
    let count = json!({"model": "todos.Todo", "query": {}});
    // the hello was one frame of the three
    for _ in 0..2 {
        raw.ask("count", count.clone()).await.unwrap();
    }
    let before = app.statements();
    let over = [
        json!({"id": 10, "op": "count", "model": "todos.Todo", "query": {}}),
        json!({"id": 11, "op": "insert", "model": "todos.Todo", "new": {"list_id": 3, "title": "Over"}}),
        // with an id, and nothing the library would carry out: an unknown operation, no
        // operation, an unknown key (each was handed on by the limiter of the first cut)
        json!({"id": 12, "op": "drop_table", "model": "todos.Todo"}),
        json!({"id": 13}),
        json!({"id": 14, "op": "count", "model": "todos.Todo", "query": {}, "extra": 1}),
        json!({"id": 15, "hello": {"protocol": PROTOCOL, "schema": "x"}}),
    ];
    for frame in &over {
        raw.socket.send(frame.to_string()).await.unwrap();
    }
    for frame in &over {
        let text = raw.socket.recv().await.unwrap().expect("an answer to each");
        let answer: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            answer,
            json!({"id": frame["id"], "error": {"kind": "rate_limited", "retry_after_ms": NEVER_BACK}}),
            "{frame}"
        );
    }
    assert_eq!(
        app.statements() - before,
        0,
        "none of them reached the database"
    );
    // the connection stays: it answers the next frame too (with the refusal: nothing comes back)
    let again = raw.ask("count", count).await.unwrap_err();
    assert_eq!(again["kind"], "rate_limited");
}

/// And under the rate nothing changed: a frame without a readable id is the library's to
/// answer, with its own protocol error, as before.
#[tokio::test]
async fn under_the_rate_a_frame_without_an_id_gets_the_library_s_protocol_error() {
    let app = TestApp::start().await;
    let carl = app.token("carl").await;
    let mut raw = app.raw(&carl).await;
    let no_id = json!({"op": "count", "model": "todos.Todo", "query": {}});
    raw.socket.send(no_id.to_string()).await.unwrap();
    let text = raw
        .socket
        .recv()
        .await
        .unwrap()
        .expect("the library's last word");
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap(),
        json!({"closing": "a message that is not a request of protocol 2 (no id)"})
    );
    // with an id and no sense, it is answered in turn and the connection stays
    let mut raw = app.raw(&carl).await;
    let refused = raw.ask("drop_table", json!({"model": "todos.Todo"})).await;
    assert_eq!(refused.unwrap_err()["kind"], "refused");
    let count = raw
        .ask("count", json!({"model": "todos.Todo", "query": {}}))
        .await;
    assert_eq!(count.unwrap(), json!({"count": 1}));
}

/// A page reads no status of an upgrade that did not open: one connection over a user's most,
/// asked by a browser (the token as a subprotocol), is accepted and closed at once with 4429
/// (`close::TOO_MANY_CONNECTIONS`), before anything of it is read; a native front gets 429. The
/// closed connection holds no place of the user's.
#[tokio::test]
async fn a_browsers_connection_over_the_users_most_is_closed_with_4429() {
    use django_orm_bridge::remote::protocol::{DATA_SUBPROTOCOL, token_subprotocol};
    let app = TestApp::start_tuned(|config| config.data.connections_per_user = 1).await;
    let carl = app.token("carl").await;
    let mut open = app.raw(&carl).await;
    let url = app.ws_url().await;
    let entry = token_subprotocol(&carl);
    for _ in 0..3 {
        let mut page = django_orm_bridge::remote::tokio::connect_with_protocols(
            &url,
            [],
            [DATA_SUBPROTOCOL, entry.as_str()],
        )
        .await
        .unwrap();
        let hello =
            json!({"hello": {"protocol": PROTOCOL, "schema": family_todo_models::remote::SCHEMA}});
        let _ = page.send(hello.to_string()).await;
        assert!(matches!(page.recv().await, Ok(None) | Err(_)), "welcomed");
        let closed = page.closed_with().expect("a close frame");
        assert_eq!(
            (closed.close_code(), closed.close_reason()),
            (
                Some(close::TOO_MANY_CONNECTIONS),
                Some("too many connections")
            )
        );
    }
    let bearer = format!("Bearer {carl}");
    let native = app
        .upgrade(&[("Authorization", &bearer)])
        .await
        .err()
        .unwrap();
    assert!(native.contains("429"), "{native}");
    // the open one still answers: the refused pages took no place of it
    let count = json!({"model": "todos.Todo", "query": {}});
    assert_eq!(open.ask("count", count).await.unwrap(), json!({"count": 1}));
}

/// A token that cannot be checked (the database does not answer the session's statement) is no
/// refusal of the session: the upgrade is 503 for a native front, an accepted upgrade closed with
/// 1013 (`close::TRY_AGAIN_LATER`) for a page, and a request of an open connection is refused
/// `unavailable`, the connection kept. Nothing of the database's error reaches the front.
#[tokio::test]
async fn a_session_that_cannot_be_checked_is_not_ended() {
    use django_orm_bridge::remote::protocol::{DATA_SUBPROTOCOL, token_subprotocol};
    let app = TestApp::start().await;
    let carl = app.token("carl").await;
    let mut open = app.raw(&carl).await;
    let count = json!({"model": "todos.Todo", "query": {}});
    assert_eq!(
        open.ask("count", count.clone()).await.unwrap(),
        json!({"count": 1})
    );
    // the session's statement fails as when the database is away (a missing table)
    let db = app.store().connection();
    sea_orm::ConnectionTrait::execute_unprepared(
        db,
        "ALTER TABLE accounts_authtoken RENAME TO accounts_authtoken_away",
    )
    .await
    .unwrap();
    let refused = open.ask("count", count.clone()).await.unwrap_err();
    assert_eq!(
        refused,
        json!({"kind": "unavailable", "message": "the session could not be checked: try again"})
    );
    let bearer = format!("Bearer {carl}");
    let native = app
        .upgrade(&[("Authorization", &bearer)])
        .await
        .err()
        .unwrap();
    assert!(native.contains("503"), "{native}");
    let url = app.ws_url().await;
    let entry = token_subprotocol(&carl);
    let mut page = django_orm_bridge::remote::tokio::connect_with_protocols(
        &url,
        [],
        [DATA_SUBPROTOCOL, entry.as_str()],
    )
    .await
    .unwrap();
    assert!(matches!(page.recv().await, Ok(None) | Err(_)), "welcomed");
    let closed = page.closed_with().expect("a close frame");
    assert_eq!(
        (closed.close_code(), closed.close_reason()),
        (
            Some(close::TRY_AGAIN_LATER),
            Some("the session could not be checked")
        )
    );
    // the database is back: the same connection is served again, the session stood
    sea_orm::ConnectionTrait::execute_unprepared(
        db,
        "ALTER TABLE accounts_authtoken_away RENAME TO accounts_authtoken",
    )
    .await
    .unwrap();
    assert_eq!(open.ask("count", count).await.unwrap(), json!({"count": 1}));
}

/// A connection of the data API whose caller is `checked`, fixed: what the check before a
/// request read, served after the database changed (a loopback, the service's own serving).
async fn served_as(
    app: &TestApp,
    checked: family_todo_api::policy::Member,
) -> django_orm_bridge::remote::RemoteStore {
    use django_orm_bridge::remote::transport::loopback;
    use django_orm_bridge::remote::{Fixed, Limits, RemoteStore};
    use family_todo_api::data::serve_connection;
    use std::sync::Arc;

    let (client, server) = loopback();
    let caller = Fixed(Arc::new(checked));
    let state = app.state.clone();
    tokio::spawn(async move {
        let _ = serve_connection(&state, server, &caller, Limits::unbounded()).await;
    });
    let (store, driver) = RemoteStore::connect(client, family_todo_models::remote::SCHEMA)
        .await
        .unwrap();
    tokio::spawn(driver);
    store.with_timeout(Duration::from_secs(10))
}

/// What anna's check read before her request: the Smiths, anna and ben.
fn annas_check(app: &TestApp) -> family_todo_api::policy::Member {
    use family_todo_api::policy::{Member, MemberFamily};
    let (anna, ben) = (app.world.user("anna"), app.world.user("ben"));
    Member {
        user: anna,
        families: vec![MemberFamily {
            id: app.world.family("Smiths"),
            organiser: true,
            members: vec![anna, ben],
        }],
        joined_by_invitation: Vec::new(),
    }
}

fn refused_as_not_allowed<T: std::fmt::Debug>(
    what: &str,
    answer: Result<T, django_orm_bridge::StoreError>,
) {
    assert!(
        matches!(&answer, Err(django_orm_bridge::StoreError::Refused(t)) if t == "todos.Todo: not allowed"),
        "{what}: {answer:?}"
    );
}

/// Review of Task 18: the check before a request reads the caller's families and their lists,
/// and the write comes after it. An admin who moves a list to another family in between (Django
/// admin; the data API cannot) must not let a todo be moved into that list, now another
/// family's: whether a move stays in its family is asked inside the write's unit, of the lists
/// as they are then, never of the lists the check read.
#[tokio::test]
async fn a_list_moved_after_the_check_takes_no_todo_across_families() {
    use django_orm_bridge::{Query, Store};
    use family_todo_models::todos::todo_list;

    let app = TestApp::start().await;
    let (groceries, chores) = (app.world.list("Groceries"), app.world.list("Chores"));
    let milk = app.world.todo("Milk");
    // ... and then, before her write, an admin gives Chores to the Joneses
    app.store()
        .update::<todo_list::Model>(
            chores,
            todo_list::Changes {
                family_id: Some(app.world.family("Joneses")),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let store = served_as(&app, annas_check(&app)).await;

    let moved = todo::Changes {
        list_id: Some(chores),
        ..Default::default()
    };
    refused_as_not_allowed(
        "update",
        store.update::<todo::Model>(milk, moved.clone()).await,
    );
    let mut row = stored(&app, milk).await;
    row.list_id = chores;
    refused_as_not_allowed("save", store.save(row).await);
    let one = Query::<todo::Model>::all()
        .filter(todo::fields::ID.exact(milk))
        .unwrap();
    refused_as_not_allowed("update_where", store.update_where(one, moved).await);
    assert_eq!(stored(&app, milk).await.list_id, groceries);
}

/// Review of Task 18 (I-2): the same window for an assignee. Ben leaves the Smiths after anna's
/// check read him as a member (the database unassigns his todos as his membership ends), and
/// anna's write then gives him a todo: refused, because whether the new assignee is a member is
/// asked inside the write's unit, of the memberships as they are then.
#[tokio::test]
async fn a_member_who_left_after_the_check_is_assigned_nothing() {
    use django_orm_bridge::{Query, Store};
    use family_todo_models::families::membership;

    let app = TestApp::start().await;
    let (ben, bread) = (app.world.user("ben"), app.world.todo("Bread"));
    let store = served_as(&app, annas_check(&app)).await;
    // ben leaves, after the check
    let left = app
        .store()
        .delete_where(
            Query::<membership::Model>::all()
                .filter(membership::fields::USER_ID.exact(ben))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(left.total, 1);

    let assigned = todo::Changes {
        assigned_to_id: Some(Some(ben)),
        ..Default::default()
    };
    refused_as_not_allowed(
        "update",
        store.update::<todo::Model>(bread, assigned.clone()).await,
    );
    let mut row = stored(&app, bread).await;
    row.assigned_to_id = Some(ben);
    refused_as_not_allowed("save", store.save(row).await);
    let one = Query::<todo::Model>::all()
        .filter(todo::fields::ID.exact(bread))
        .unwrap();
    refused_as_not_allowed("update_where", store.update_where(one, assigned).await);
    assert_eq!(stored(&app, bread).await.assigned_to_id, None);
    let new =
        todo::New::new(app.world.list("Groceries"), "Eggs".to_owned()).with_assigned_to_id(ben);
    refused_as_not_allowed("insert", store.insert::<todo::Model>(new).await);
    // nor does a todo keep him: the database unassigned Milk when he left
    assert_eq!(
        stored(&app, app.world.todo("Milk")).await.assigned_to_id,
        None
    );
}

/// Review of Task 18 (bulk path of `Ruled`): an `update_where` that moves todos is checked row by
/// row, and writes ONLY the rows it checked. A row that starts to match the query between the
/// check and the write (renamed by somebody else meanwhile) is not written by this call: the
/// rows are taken locked, and the write names their keys, never the query again.
#[tokio::test]
async fn a_bulk_write_writes_only_the_rows_it_checked() {
    use django_orm_bridge::{
        AtomicUnit, BridgeModel, Deleted, Query, SeaOrmStore, Store, StoreError,
    };
    use family_todo_api::policy::Ruled;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// The service's store, on which Milk is renamed "Bread" right after the first list of todos.
    struct RenamedMeanwhile<'a> {
        store: &'a SeaOrmStore,
        milk: i64,
        done: AtomicBool,
    }

    impl Store for RenamedMeanwhile<'_> {
        async fn get<M: BridgeModel>(&self, pk: M::Pk) -> Result<Option<M>, StoreError> {
            self.store.get::<M>(pk).await
        }
        async fn list<M: BridgeModel>(&self, query: Query<M>) -> Result<Vec<M>, StoreError> {
            let rows = self.store.list(query).await?;
            if M::LABEL == todo::Model::LABEL && !self.done.swap(true, Ordering::SeqCst) {
                let renamed = todo::Changes {
                    title: Some("Bread".to_owned()),
                    ..Default::default()
                };
                self.store.update::<todo::Model>(self.milk, renamed).await?;
            }
            Ok(rows)
        }
        async fn count<M: BridgeModel>(&self, query: Query<M>) -> Result<u64, StoreError> {
            self.store.count(query).await
        }
        async fn insert<M: BridgeModel>(&self, new: M::New) -> Result<M, StoreError> {
            self.store.insert::<M>(new).await
        }
        async fn update<M: BridgeModel>(
            &self,
            pk: M::Pk,
            changes: M::Changes,
        ) -> Result<M, StoreError> {
            self.store.update::<M>(pk, changes).await
        }
        async fn save<M: BridgeModel>(&self, row: M) -> Result<M, StoreError> {
            self.store.save(row).await
        }
        async fn delete<M: BridgeModel>(&self, pk: M::Pk) -> Result<Deleted, StoreError> {
            self.store.delete::<M>(pk).await
        }
        async fn expression_values<M: BridgeModel>(
            &self,
            name: &str,
            pks: Vec<M::Pk>,
        ) -> Result<Vec<(M::Pk, Value)>, StoreError> {
            self.store.expression_values::<M>(name, pks).await
        }
        async fn update_where<M: BridgeModel>(
            &self,
            query: Query<M>,
            changes: M::Changes,
        ) -> Result<u64, StoreError> {
            self.store.update_where(query, changes).await
        }
        async fn delete_where<M: BridgeModel>(
            &self,
            query: Query<M>,
        ) -> Result<Deleted, StoreError> {
            self.store.delete_where(query).await
        }
        async fn atomic<U: AtomicUnit>(&self, unit: U) -> Result<U::Output, StoreError> {
            self.store.atomic(unit).await
        }
    }

    let app = TestApp::start().await;
    let (milk, bread) = (app.world.todo("Milk"), app.world.todo("Bread"));
    let (groceries, chores) = (app.world.list("Groceries"), app.world.list("Chores"));
    let meanwhile = RenamedMeanwhile {
        store: app.store(),
        milk,
        done: AtomicBool::new(false),
    };
    let breads = Query::<todo::Model>::all()
        .filter(todo::fields::TITLE.exact("Bread"))
        .unwrap();
    let moved = todo::Changes {
        list_id: Some(chores),
        ..Default::default()
    };
    let written = Ruled::new(&meanwhile)
        .update_where(breads, moved)
        .await
        .unwrap();
    assert_eq!(written, 1, "the row checked, and no other");
    assert_eq!(stored(&app, bread).await.list_id, chores);
    let milk = stored(&app, milk).await;
    assert_eq!((milk.title.as_str(), milk.list_id), ("Bread", groceries));
}

/// Review of Task 19 (M7): a bulk write takes its locks in one order whatever its rows are. The
/// lists of every row (and the target) are read locked ONCE, in the order of their keys, and the
/// new assignee's memberships of those families once: never per row, in the rows' order, where
/// two bulk writes over the same rows in another order would wait on each other.
#[tokio::test]
async fn a_bulk_write_locks_its_lists_and_memberships_once_in_key_order() {
    use django_orm_bridge::{
        AtomicUnit, BridgeModel, Deleted, Query, SeaOrmStore, Store, StoreError,
    };
    use family_todo_api::policy::Ruled;
    use family_todo_models::families::membership;
    use family_todo_models::todos::todo_list;
    use std::sync::Mutex;

    /// The service's store, counting the reads of each model.
    struct Counted<'a> {
        store: &'a SeaOrmStore,
        reads: Mutex<Vec<&'static str>>,
    }

    impl Store for Counted<'_> {
        async fn get<M: BridgeModel>(&self, pk: M::Pk) -> Result<Option<M>, StoreError> {
            self.reads.lock().unwrap().push(M::LABEL);
            self.store.get::<M>(pk).await
        }
        async fn list<M: BridgeModel>(&self, query: Query<M>) -> Result<Vec<M>, StoreError> {
            self.reads.lock().unwrap().push(M::LABEL);
            self.store.list(query).await
        }
        async fn count<M: BridgeModel>(&self, query: Query<M>) -> Result<u64, StoreError> {
            self.store.count(query).await
        }
        async fn insert<M: BridgeModel>(&self, new: M::New) -> Result<M, StoreError> {
            self.store.insert::<M>(new).await
        }
        async fn update<M: BridgeModel>(
            &self,
            pk: M::Pk,
            changes: M::Changes,
        ) -> Result<M, StoreError> {
            self.store.update::<M>(pk, changes).await
        }
        async fn save<M: BridgeModel>(&self, row: M) -> Result<M, StoreError> {
            self.store.save(row).await
        }
        async fn delete<M: BridgeModel>(&self, pk: M::Pk) -> Result<Deleted, StoreError> {
            self.store.delete::<M>(pk).await
        }
        async fn expression_values<M: BridgeModel>(
            &self,
            name: &str,
            pks: Vec<M::Pk>,
        ) -> Result<Vec<(M::Pk, Value)>, StoreError> {
            self.store.expression_values::<M>(name, pks).await
        }
        async fn update_where<M: BridgeModel>(
            &self,
            query: Query<M>,
            changes: M::Changes,
        ) -> Result<u64, StoreError> {
            self.store.update_where(query, changes).await
        }
        async fn delete_where<M: BridgeModel>(
            &self,
            query: Query<M>,
        ) -> Result<Deleted, StoreError> {
            self.store.delete_where(query).await
        }
        async fn atomic<U: AtomicUnit>(&self, unit: U) -> Result<U::Output, StoreError> {
            self.store.atomic(unit).await
        }
    }

    let app = TestApp::start().await;
    let counted = Counted {
        store: app.store(),
        reads: Mutex::new(Vec::new()),
    };
    let (milk, bread) = (app.world.todo("Milk"), app.world.todo("Bread"));
    let chores = app.world.list("Chores");
    let both = Query::<todo::Model>::all()
        .filter(todo::fields::ID.is_in([milk, bread]))
        .unwrap();
    // both rows move to Chores and get anna, a new assignee of each
    let changes = todo::Changes {
        list_id: Some(chores),
        assigned_to_id: Some(Some(app.world.user("anna"))),
        ..Default::default()
    };
    let written = Ruled::new(&counted)
        .update_where(both.clone(), changes)
        .await
        .unwrap();
    assert_eq!(written, 2);
    let reads = counted.reads.lock().unwrap().clone();
    let of = |label: &str| reads.iter().filter(|read| **read == label).count();
    assert_eq!(
        (
            of(todo::Model::LABEL),
            of(todo_list::Model::LABEL),
            of(membership::Model::LABEL)
        ),
        (1, 1, 1),
        "{reads:?}"
    );
    // carl is no Smith: refused for both, and nothing written
    let to_carl = todo::Changes {
        assigned_to_id: Some(Some(app.world.user("carl"))),
        ..Default::default()
    };
    let refused = Ruled::new(&counted).update_where(both, to_carl).await;
    assert!(
        matches!(refused, Err(StoreError::Refused(_))),
        "{refused:?}"
    );
    assert_eq!(
        stored(&app, milk).await.assigned_to_id,
        Some(app.world.user("anna"))
    );
}
