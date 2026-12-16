//! Every endpoint that is not data: no token, another family's member, ids that do not parse,
//! `/me`. The lists and todos are no endpoints any more: their cases are in `data.rs`, asked
//! through the data API (`GET /ws`), which is in the loops here as the one route it is.

use axum::http::{Method, StatusCode};
use family_todo_models::todos::{todo, todo_list};
use serde_json::{Value, json};

use crate::support::{Response, TestApp, has_key};

/// Every route, with the ids of the Smiths' data.
fn routes(app: &TestApp) -> Vec<(Method, String, Option<Value>)> {
    let family = app.world.family("Smiths");
    vec![
        (Method::GET, "/me".into(), None),
        (Method::POST, "/auth/logout".into(), None),
        (Method::GET, "/ws".into(), None),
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
    let made = app
        .django(json!([{"op": "memberships"}, {"op": "invitations"}]))
        .await;
    assert_eq!(
        made.values[0],
        json!([
            ["Joneses", "carl", "parent"],
            ["Smiths", "anna", "parent"],
            ["Smiths", "ben", "child"]
        ])
    );
    assert_eq!(made.values[1], json!([]));

    // and carl's own answers carry nothing of theirs
    let me = app.call(Method::GET, "/me", Some(&carl), None).await;
    let text = me.body.to_string();
    for word in ["Smiths", "anna", "ben", "Groceries"] {
        assert!(!text.contains(word), "{word} in {text}");
    }
}

#[tokio::test]
async fn ids_that_do_not_parse_are_404() {
    let app = TestApp::start().await;
    let anna = app.token("anna").await;
    for uri in [
        "/families/abc/invitations",
        "/families/1.5/invitations",
        "/families/-/leave",
        "/families/99999999999999999999999/invitations",
        "/families/%20/invitations",
        "/families/1/invitations/x",
        // the first API's routes of the lists and todos are gone
        "/families/1/lists",
        "/lists/1",
        "/todos/1",
    ] {
        let r = app.call(Method::GET, uri, Some(&anna), None).await;
        let r = match r.status {
            StatusCode::METHOD_NOT_ALLOWED if uri.ends_with("/leave") => {
                app.call(Method::POST, uri, Some(&anna), None).await
            }
            StatusCode::METHOD_NOT_ALLOWED => {
                app.call(Method::DELETE, uri, Some(&anna), None).await
            }
            _ => r,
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

/// No successful answer of any route carries a secret, at any depth: a future handler that
/// returns a generated `auth.User` or `AuthToken` directly fails here. (The data API's answers:
/// `data.rs`, `no_answer_of_the_data_api_carries_a_secret`.)
#[tokio::test]
async fn no_successful_answer_carries_a_secret() {
    let app = TestApp::start().await;
    let login = app.login_as("anna", &app.world.passwords["anna"]).await;
    let token = login.body["token"].as_str().unwrap().to_owned();
    let t = Some(token.as_str());
    let family = app.world.family("Smiths");
    let mut answers = vec![("POST /auth/login", login)];
    answers.push(("GET /me", app.call(Method::GET, "/me", t, None).await));
    let path = format!("/families/{family}/invitations");
    let invited = app
        .call(
            Method::POST,
            &path,
            t,
            Some(json!({"email": "guest@example.org"})),
        )
        .await;
    let invitation = invited.body["id"].as_i64().unwrap();
    answers.push(("POST invitations", invited));
    answers.push((
        "GET invitations",
        app.call(Method::GET, &path, t, None).await,
    ));
    answers.push((
        "DELETE invitation",
        app.call(Method::DELETE, &format!("{path}/{invitation}"), t, None)
            .await,
    ));
    answers.push((
        "GET /auth/config",
        app.call(Method::GET, "/auth/config", None, None).await,
    ));
    answers.push((
        "POST /auth/logout",
        app.call(Method::POST, "/auth/logout", t, None).await,
    ));
    for (route, r) in &answers {
        assert!(r.status.is_success(), "{route}: {}", r.status);
        for secret in ["password", "token_hash", "password_fingerprint"] {
            assert!(!has_key(&r.body, secret), "{route} answers a {secret}");
        }
        assert!(!r.body.to_string().contains("pbkdf2_sha256"), "{route}");
    }
}
