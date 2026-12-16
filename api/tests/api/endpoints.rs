//! Every endpoint: the happy path, no token, another family's member, validation.

use axum::http::{Method, StatusCode};
use family_todo_models::todos::{todo, todo_list};
use serde_json::{Value, json};

use crate::support::{Response, TestApp, has_key};

fn titles(items: &Value) -> Vec<&str> {
    items
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["title"].as_str().unwrap())
        .collect()
}

/// Every route, with the ids of the Smiths' data.
fn routes(app: &TestApp) -> Vec<(Method, String, Option<Value>)> {
    let (family, list, todo) = (
        app.world.family("Smiths"),
        app.world.list("Groceries"),
        app.world.todo("Milk"),
    );
    vec![
        (Method::GET, "/me".into(), None),
        (Method::POST, "/auth/logout".into(), None),
        (Method::GET, format!("/families/{family}/lists"), None),
        (
            Method::POST,
            format!("/families/{family}/lists"),
            Some(json!({"title": "New"})),
        ),
        (Method::GET, format!("/lists/{list}"), None),
        (Method::DELETE, format!("/lists/{list}"), None),
        (
            Method::POST,
            format!("/lists/{list}/todos"),
            Some(json!({"title": "New"})),
        ),
        (
            Method::PATCH,
            format!("/todos/{todo}"),
            Some(json!({"done": true})),
        ),
        (Method::DELETE, format!("/todos/{todo}"), None),
        (Method::GET, format!("/families/{family}/invitations"), None),
        (
            Method::POST,
            format!("/families/{family}/invitations"),
            Some(json!({"email": "guest@example.org"})),
        ),
        (
            Method::DELETE,
            format!("/families/{family}/invitations/1"),
            None,
        ),
        (
            Method::POST,
            "/invitations/accept".into(),
            Some(json!({"token": "A".repeat(43)})),
        ),
        (
            Method::POST,
            "/invitations/preview".into(),
            Some(json!({"token": "A".repeat(43)})),
        ),
        (Method::POST, format!("/families/{family}/leave"), None),
    ]
}

#[tokio::test]
async fn every_route_but_login_needs_a_token() {
    let app = TestApp::start().await;
    for (method, uri, body) in routes(&app) {
        let r = app.call(method.clone(), &uri, None, body).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::UNAUTHORIZED, "unauthorized"),
            "{method} {uri}"
        );
    }
    // nothing changed
    assert_eq!(todo::Model::objects(app.store()).count().await.unwrap(), 3);
    assert_eq!(
        todo_list::Model::objects(app.store())
            .count()
            .await
            .unwrap(),
        3
    );
}

#[tokio::test]
async fn another_family_s_member_gets_404_for_every_route_with_an_id() {
    let app = TestApp::start().await;
    let carl = app.token("carl").await;
    let missing = |r: &Response| (r.status, r.code()) == (StatusCode::NOT_FOUND, "not_found");
    for (method, uri, body) in routes(&app)
        .into_iter()
        .filter(|(_, uri, _)| uri.contains(char::is_numeric))
    {
        let r = app
            .call(method.clone(), &uri, Some(&carl), body.clone())
            .await;
        assert!(missing(&r), "{method} {uri}: {} {:?}", r.status, r.body);
        // the same answer as for an id that does not exist
        let absent: Vec<&str> = uri
            .split('/')
            .map(|part| {
                if part.parse::<i64>().is_ok() {
                    "987654321"
                } else {
                    part
                }
            })
            .collect();
        let absent = absent.join("/");
        let r2 = app.call(method.clone(), &absent, Some(&carl), body).await;
        assert_eq!(
            (r2.status, &r2.body),
            (r.status, &r.body),
            "{method} {absent}"
        );
    }
    // nothing of the Smiths changed
    let smiths = app.token("anna").await;
    let list = app
        .call(
            Method::GET,
            &format!("/lists/{}", app.world.list("Groceries")),
            Some(&smiths),
            None,
        )
        .await;
    assert_eq!(titles(&list.body["todos"]), ["Milk", "Bread"]);
    assert_eq!(list.body["todos"][0]["done"], false);
    let lists = app
        .call(
            Method::GET,
            &format!("/families/{}/lists", app.world.family("Smiths")),
            Some(&smiths),
            None,
        )
        .await;
    assert_eq!(titles(&lists.body), ["Chores", "Groceries"]);

    // and carl's own answers carry nothing of theirs
    let me = app.call(Method::GET, "/me", Some(&carl), None).await;
    let text = me.body.to_string();
    for word in ["Smiths", "anna", "ben", "Groceries"] {
        assert!(!text.contains(word), "{word} in {text}");
    }
    let own = app
        .call(
            Method::GET,
            &format!("/families/{}/lists", app.world.family("Joneses")),
            Some(&carl),
            None,
        )
        .await;
    assert_eq!(titles(&own.body), ["Secret"]);
}

#[tokio::test]
async fn ids_that_do_not_parse_are_404() {
    let app = TestApp::start().await;
    let anna = app.token("anna").await;
    for uri in [
        "/families/abc/lists",
        "/lists/1.5",
        "/lists/-",
        "/todos/99999999999999999999999",
        "/lists/%20",
    ] {
        let r = app.call(Method::GET, uri, Some(&anna), None).await;
        let r = if r.status == StatusCode::METHOD_NOT_ALLOWED {
            app.call(Method::DELETE, uri, Some(&anna), None).await
        } else {
            r
        };
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::NOT_FOUND, "not_found"),
            "{uri}"
        );
    }
    let r = app
        .call(Method::GET, "/nothing/here", Some(&anna), None)
        .await;
    assert_eq!((r.status, r.code()), (StatusCode::NOT_FOUND, "not_found"));
    let r = app.call(Method::PUT, "/me", Some(&anna), None).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed")
    );
}

#[tokio::test]
async fn me_shows_the_user_and_their_families_without_secrets() {
    let app = TestApp::start().await;
    let ben = app.token("ben").await;
    let r = app.call(Method::GET, "/me", Some(&ben), None).await;
    assert_eq!(r.status, StatusCode::OK);
    let (smiths, anna, ben_id) = (
        app.world.family("Smiths"),
        app.world.user("anna"),
        app.world.user("ben"),
    );
    assert_eq!(
        r.body,
        json!({
            "user": {"id": ben_id, "username": "ben", "first_name": "BEN", "last_name": ""},
            "families": [{
                "id": smiths, "name": "Smiths", "role": "child", "organiser": false,
                "members": [
                    {"id": anna, "username": "anna", "first_name": "ANNA", "last_name": "", "role": "parent"},
                    {"id": ben_id, "username": "ben", "first_name": "BEN", "last_name": "", "role": "child"},
                ],
            }],
        })
    );
    for secret in [
        "password",
        "token_hash",
        "password_fingerprint",
        "email",
        "is_superuser",
    ] {
        assert!(!has_key(&r.body, secret), "{secret}");
    }
    let text = r.body.to_string();
    assert!(!text.contains("pbkdf2_sha256"));

    // dora belongs to no family
    let dora = app.token("dora").await;
    let r = app.call(Method::GET, "/me", Some(&dora), None).await;
    assert_eq!(r.body["families"], json!([]));
}

#[tokio::test]
async fn me_lists_families_in_djangos_order() {
    let app = TestApp::start().await;
    // made after the Smiths, so the keys do not give the order: Family.Meta.ordering does
    app.django(json!([
        {"op": "family", "name": "Zebras", "members": [["ben", "parent"]]},
        {"op": "family", "name": "Alphas", "members": [["ben", "child"]]},
    ]))
    .await;
    let ben = app.token("ben").await;
    let r = app.call(Method::GET, "/me", Some(&ben), None).await;
    let names: Vec<&str> = r.body["families"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Alphas", "Smiths", "Zebras"]);
}

#[tokio::test]
async fn lists_of_a_family() {
    let app = TestApp::start().await;
    let anna = app.token("anna").await;
    let smiths = app.world.family("Smiths");
    let r = app
        .call(
            Method::GET,
            &format!("/families/{smiths}/lists"),
            Some(&anna),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    // TodoList.Meta.ordering (title); open_count is the @expression member
    assert_eq!(titles(&r.body), ["Chores", "Groceries"]);
    let groceries = &r.body[1];
    assert_eq!(groceries["id"], app.world.list("Groceries"));
    assert_eq!(groceries["family_id"], smiths);
    assert_eq!(groceries["created_by_id"], app.world.user("anna"));
    assert_eq!(groceries["open_count"], 2);
    assert_eq!(r.body[0]["open_count"], 0);
    assert!(
        groceries["created"].as_str().unwrap().ends_with("+00:00"),
        "Django's JSON form"
    );
}

#[tokio::test]
async fn create_a_list() {
    let app = TestApp::start().await;
    let ben = app.token("ben").await; // a child may, in this version
    let uri = format!("/families/{}/lists", app.world.family("Smiths"));
    let r = app
        .call(
            Method::POST,
            &uri,
            Some(&ben),
            Some(json!({"title": "  Holidays  "})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    assert_eq!(r.body["title"], "Holidays");
    assert_eq!(r.body["created_by_id"], app.world.user("ben"));
    assert_eq!(r.body["open_count"], 0);
    let made = todo_list::Model::objects(app.store())
        .get(todo_list::fields::ID.exact(r.body["id"].as_i64().unwrap()))
        .await
        .unwrap();
    assert_eq!(made.family_id, app.world.family("Smiths"));

    for (body, code) in [
        (json!({"title": ""}), "validation_failed"),
        (json!({"title": "   "}), "validation_failed"),
        (json!({"title": "x".repeat(201)}), "validation_failed"),
        (json!({"title": "a\u{0}b"}), "validation_failed"),
        (json!({"title": 5}), "invalid_body"),
        (json!({}), "invalid_body"),
        (json!({"title": "ok", "family_id": 1}), "invalid_body"),
    ] {
        let r = app
            .call(Method::POST, &uri, Some(&ben), Some(body.clone()))
            .await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::UNPROCESSABLE_ENTITY, code),
            "{body}"
        );
    }
    let r = app
        .call(
            Method::POST,
            &uri,
            Some(&ben),
            Some(json!({"title": "x".repeat(200)})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED);
}

#[tokio::test]
async fn a_list_with_its_todos() {
    let app = TestApp::start().await;
    let anna = app.token("anna").await;
    let r = app
        .call(
            Method::GET,
            &format!("/lists/{}", app.world.list("Groceries")),
            Some(&anna),
            None,
        )
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.body["title"], "Groceries");
    assert_eq!(r.body["open_count"], 2);
    // Todo.Meta.ordering: done, due, created, id
    assert_eq!(titles(&r.body["todos"]), ["Milk", "Bread"]);
    let milk = &r.body["todos"][0];
    let keys: Vec<&String> = milk.as_object().unwrap().keys().collect();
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
    assert_eq!(milk["assigned_to_id"], app.world.user("ben"));
    assert_eq!(milk["due"], Value::Null);
}

#[tokio::test]
async fn delete_a_list_and_its_todos() {
    let app = TestApp::start().await;
    let anna = app.token("anna").await;
    let list = app.world.list("Groceries");
    let r = app
        .call(Method::DELETE, &format!("/lists/{list}"), Some(&anna), None)
        .await;
    assert_eq!((r.status, &r.body), (StatusCode::NO_CONTENT, &Value::Null));
    assert_eq!(
        app.call(Method::GET, &format!("/lists/{list}"), Some(&anna), None)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    let milk = app.world.todo("Milk");
    assert_eq!(
        app.call(
            Method::PATCH,
            &format!("/todos/{milk}"),
            Some(&anna),
            Some(json!({"done": true}))
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    // CASCADE: Milk and Bread went with it; the Joneses' todo stayed
    let left = todo::Model::objects(app.store())
        .values_list(todo::fields::TITLE)
        .await
        .unwrap();
    assert_eq!(left, ["Hidden"]);
}

#[tokio::test]
async fn create_a_todo() {
    let app = TestApp::start().await;
    let anna = app.token("anna").await;
    let uri = format!("/lists/{}/todos", app.world.list("Groceries"));
    let ben = app.world.user("ben");
    let r = app
        .call(
            Method::POST,
            &uri,
            Some(&anna),
            Some(json!({"title": " Eggs ", "due": "2026-12-24", "assigned_to_id": ben})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    assert_eq!(r.body["title"], "Eggs");
    assert_eq!(r.body["due"], "2026-12-24");
    assert_eq!(r.body["assigned_to_id"], ben);
    assert_eq!(r.body["done"], false);
    assert_eq!(r.body["created_by_id"], app.world.user("anna"));
    assert_eq!(r.body["list_id"], app.world.list("Groceries"));

    let r = app
        .call(
            Method::POST,
            &uri,
            Some(&anna),
            Some(json!({"title": "Tea"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED);
    assert_eq!(
        (r.body["due"].clone(), r.body["assigned_to_id"].clone()),
        (Value::Null, Value::Null)
    );

    // assigning to someone outside the family: carl (another family), dora (none), no such user
    for user in [app.world.user("carl"), app.world.user("dora"), 999_999] {
        let r = app
            .call(
                Method::POST,
                &uri,
                Some(&anna),
                Some(json!({"title": "x", "assigned_to_id": user})),
            )
            .await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::UNPROCESSABLE_ENTITY, "not_a_family_member"),
            "{user}"
        );
    }
    for (body, code) in [
        (json!({"title": ""}), "validation_failed"),
        (json!({"title": "x".repeat(201)}), "validation_failed"),
        (json!({"title": "x", "due": "10000-01-01"}), "invalid_body"),
        (json!({"title": "x", "due": "2026-13-01"}), "invalid_body"),
        (json!({"title": "x", "due": "tomorrow"}), "invalid_body"),
        (
            json!({"title": "x", "assigned_to_id": 4_294_967_296_i64}),
            "invalid_body",
        ),
        (json!({"title": "x", "assigned_to_id": "1"}), "invalid_body"),
        (json!({"title": "x", "done": true}), "invalid_body"),
        (json!({"title": "x", "list_id": 1}), "invalid_body"),
    ] {
        let r = app
            .call(Method::POST, &uri, Some(&anna), Some(body.clone()))
            .await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::UNPROCESSABLE_ENTITY, code),
            "{body}"
        );
    }
    assert_eq!(todo::Model::objects(app.store()).count().await.unwrap(), 5);
}

#[tokio::test]
async fn change_a_todo() {
    let app = TestApp::start().await;
    let anna = app.token("anna").await;
    let milk = app.world.todo("Milk");
    let uri = format!("/todos/{milk}");
    let before = todo::Model::objects(app.store())
        .get(todo::fields::ID.exact(milk))
        .await
        .unwrap();

    let r = app
        .call(
            Method::PATCH,
            &uri,
            Some(&anna),
            Some(json!({"done": true, "title": " Oat milk ", "due": "2027-01-02"})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    assert_eq!(
        (r.body["done"].clone(), r.body["title"].clone()),
        (json!(true), json!("Oat milk"))
    );
    assert_eq!(r.body["due"], "2027-01-02");
    assert_eq!(
        r.body["assigned_to_id"],
        app.world.user("ben"),
        "absent fields stay"
    );
    let after = todo::Model::objects(app.store())
        .get(todo::fields::ID.exact(milk))
        .await
        .unwrap();
    assert!(after.updated > before.updated, "auto_now: updated is set");
    assert_eq!(after.created, before.created);

    // null clears; anna herself is a member
    let r = app
        .call(
            Method::PATCH,
            &uri,
            Some(&anna),
            Some(json!({"due": null, "assigned_to_id": app.world.user("anna")})),
        )
        .await;
    assert_eq!(
        (r.body["due"].clone(), r.body["assigned_to_id"].clone()),
        (Value::Null, json!(app.world.user("anna")))
    );
    let r = app
        .call(
            Method::PATCH,
            &uri,
            Some(&anna),
            Some(json!({"assigned_to_id": null})),
        )
        .await;
    assert_eq!(r.body["assigned_to_id"], Value::Null);
    // nothing to change
    let r = app
        .call(Method::PATCH, &uri, Some(&anna), Some(json!({})))
        .await;
    assert_eq!(
        (r.status, r.body["title"].clone()),
        (StatusCode::OK, json!("Oat milk"))
    );

    let r = app
        .call(
            Method::PATCH,
            &uri,
            Some(&anna),
            Some(json!({"assigned_to_id": app.world.user("carl")})),
        )
        .await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::UNPROCESSABLE_ENTITY, "not_a_family_member")
    );
    for (body, code) in [
        (json!({"title": "  "}), "validation_failed"),
        (json!({"due": "2026-02-30"}), "invalid_body"),
        (json!({"done": "yes"}), "invalid_body"),
        (json!({"list_id": app.world.list("Secret")}), "invalid_body"),
        (json!({"id": 1}), "invalid_body"),
        (
            json!({"updated": "2026-01-01T00:00:00+00:00"}),
            "invalid_body",
        ),
    ] {
        let r = app
            .call(Method::PATCH, &uri, Some(&anna), Some(body.clone()))
            .await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::UNPROCESSABLE_ENTITY, code),
            "{body}"
        );
    }
    let last = todo::Model::objects(app.store())
        .get(todo::fields::ID.exact(milk))
        .await
        .unwrap();
    assert_eq!(
        (last.list_id, last.assigned_to_id, last.title.as_str()),
        (app.world.list("Groceries"), None, "Oat milk")
    );
}

#[tokio::test]
async fn delete_a_todo() {
    let app = TestApp::start().await;
    let ben = app.token("ben").await;
    let bread = app.world.todo("Bread");
    let r = app
        .call(Method::DELETE, &format!("/todos/{bread}"), Some(&ben), None)
        .await;
    assert_eq!(r.status, StatusCode::NO_CONTENT);
    let r = app
        .call(Method::DELETE, &format!("/todos/{bread}"), Some(&ben), None)
        .await;
    assert_eq!(r.status, StatusCode::NOT_FOUND);
    let left = todo::Model::objects(app.store())
        .values_list(todo::fields::TITLE)
        .await
        .unwrap();
    assert_eq!(left.len(), 2);
}

/// No successful answer of any route carries a secret, at any depth: a future handler that
/// returns a generated `auth.User` or `AuthToken` directly fails here.
#[tokio::test]
async fn no_successful_answer_carries_a_secret() {
    let app = TestApp::start().await;
    let login = app.login_as("anna", &app.world.passwords["anna"]).await;
    let token = login.body["token"].as_str().unwrap().to_owned();
    let t = Some(token.as_str());
    let family = app.world.family("Smiths");
    let list = app.world.list("Groceries");
    let ben = app.world.user("ben");
    let mut answers = vec![("POST /auth/login", login)];
    answers.push(("GET /me", app.call(Method::GET, "/me", t, None).await));
    let path = format!("/families/{family}/lists");
    answers.push(("GET lists", app.call(Method::GET, &path, t, None).await));
    let made = app
        .call(Method::POST, &path, t, Some(json!({"title": "New"})))
        .await;
    let new_list = made.body["id"].as_i64().unwrap();
    answers.push(("POST lists", made));
    answers.push((
        "GET list",
        app.call(Method::GET, &format!("/lists/{list}"), t, None)
            .await,
    ));
    let todo = app
        .call(
            Method::POST,
            &format!("/lists/{list}/todos"),
            t,
            Some(json!({"title": "Eggs", "assigned_to_id": ben})),
        )
        .await;
    let todo_id = todo.body["id"].as_i64().unwrap();
    answers.push(("POST todos", todo));
    answers.push((
        "PATCH todo",
        app.call(
            Method::PATCH,
            &format!("/todos/{todo_id}"),
            t,
            Some(json!({"done": true})),
        )
        .await,
    ));
    answers.push((
        "DELETE todo",
        app.call(Method::DELETE, &format!("/todos/{todo_id}"), t, None)
            .await,
    ));
    answers.push((
        "DELETE list",
        app.call(Method::DELETE, &format!("/lists/{new_list}"), t, None)
            .await,
    ));
    answers.push((
        "POST /auth/logout",
        app.call(Method::POST, "/auth/logout", t, None).await,
    ));
    assert_eq!(answers.len(), 10, "the ten routes of the design");
    for (route, r) in &answers {
        assert!(r.status.is_success(), "{route}: {}", r.status);
        for secret in ["password", "token_hash", "password_fingerprint"] {
            assert!(!has_key(&r.body, secret), "{route} answers a {secret}");
        }
        assert!(!r.body.to_string().contains("pbkdf2_sha256"), "{route}");
    }
}

#[tokio::test]
async fn null_is_refused_for_fields_that_cannot_be_null() {
    let app = TestApp::start().await;
    let anna = app.token("anna").await;
    let uri = format!("/todos/{}", app.world.todo("Milk"));
    for body in [
        json!({"done": null}),
        json!({"title": null}),
        json!({"title": null, "done": true}),
    ] {
        let r = app
            .call(Method::PATCH, &uri, Some(&anna), Some(body.clone()))
            .await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed"),
            "{body}"
        );
    }
    let milk = todo::Model::objects(app.store())
        .get(todo::fields::ID.exact(app.world.todo("Milk")))
        .await
        .unwrap();
    assert_eq!(
        (milk.title.as_str(), milk.done),
        ("Milk", false),
        "nothing changed"
    );
}
