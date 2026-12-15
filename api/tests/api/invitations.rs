//! Invitations: an organiser creates, lists and revokes them; the email is queued with them and
//! rendered by Django; whoever holds the link and is signed in accepts, once.

use axum::http::{Method, StatusCode, header};
use family_todo_api::config::RateLimit;
use family_todo_api::routes::invitations::MAX_OPEN_INVITATIONS;
use serde_json::{Value, json};

use crate::social::futures;
use crate::support::{Response, TestApp, has_key};

fn invitations_of(app: &TestApp, family: &str) -> String {
    format!("/families/{}/invitations", app.world.family(family))
}

async fn invite(app: &TestApp, token: &str, family: &str, body: Value) -> Response {
    app.call(
        Method::POST,
        &invitations_of(app, family),
        Some(token),
        Some(body),
    )
    .await
}

async fn accept(app: &TestApp, token: &str, link_token: &str) -> Response {
    app.call(
        Method::POST,
        "/invitations/accept",
        Some(token),
        Some(json!({"token": link_token})),
    )
    .await
}

fn refused(r: &Response) -> bool {
    (r.status, r.code()) == (StatusCode::UNPROCESSABLE_ENTITY, "invitation_refused")
}

async fn value(app: &TestApp, op: Value) -> Value {
    app.django(json!([op])).await.values[0].clone()
}

/// Django makes an invitation of the Smiths (by anna) and gives its token.
async fn issued(app: &TestApp, extra: Value) -> String {
    let mut op = json!({"op": "invitation", "family": "Smiths", "by": "anna"});
    op.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    value(app, op).await["token"].as_str().unwrap().to_owned()
}

async fn families_of(app: &TestApp, token: &str) -> Vec<String> {
    let me = app.call(Method::GET, "/me", Some(token), None).await;
    me.body["families"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn an_organiser_invites_and_the_email_with_the_link_is_queued_with_it() {
    let app = TestApp::start().await;
    let anna = app.token("anna").await;
    let r = invite(
        &app,
        &anna,
        "Smiths",
        json!({"email": " Guest@Example.org "}),
    )
    .await;
    assert_eq!(r.status, StatusCode::CREATED, "{:?}", r.body);
    assert_eq!(r.body["email"], "Guest@Example.org");
    assert_eq!(r.body["role"], "child", "Django's default");
    assert_eq!(r.body["family_id"], json!(app.world.family("Smiths")));
    assert_eq!(r.body["invited_by_id"], json!(app.world.user("anna")));
    assert_eq!(r.body["is_open"], true);
    assert_eq!(r.body["accepted_by"], Value::Null);
    // neither the token nor its hash is in the answer
    assert!(
        !has_key(&r.body, "token") && !has_key(&r.body, "token_hash"),
        "{:?}",
        r.body
    );

    // Django sees the row, with its own lifetime, and the mail in the outbox
    let rows = value(&app, json!({"op": "invitations"})).await;
    let row = &rows[0];
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(
        (row["family"].as_str(), row["invited_by"].as_str()),
        (Some("Smiths"), Some("anna"))
    );
    assert_eq!(row["lifetime"], json!(7.0 * 86400.0));
    assert_eq!(
        (row["is_open"].as_bool(), row["is_pending"].as_bool()),
        (Some(true), Some(true))
    );
    let outbox = value(&app, json!({"op": "outbox"})).await;
    let queued = &outbox[0];
    assert_eq!(outbox.as_array().unwrap().len(), 1);
    assert_eq!(
        (queued["to"].as_str(), queued["kind"].as_str()),
        (Some("Guest@Example.org"), Some("invitation"))
    );
    assert_eq!(queued["invitation"], r.body["id"]);
    assert_eq!(queued["sent"], false);
    let link_token = queued["token"].as_str().unwrap().to_owned();
    assert_eq!(link_token.len(), 43);
    assert!(!r.body.to_string().contains(&link_token));
    assert!(
        !r.body
            .to_string()
            .contains(row["token_hash"].as_str().unwrap())
    );

    // Django renders and sends it (into memory): the link, the family, who invites
    let sent = value(&app, json!({"op": "send_outbox"})).await;
    assert_eq!(sent["sent"], 1);
    let mail = &sent["mails"][0];
    assert_eq!(mail["to"], json!(["Guest@Example.org"]));
    let body = mail["body"].as_str().unwrap();
    assert!(
        body.contains(&format!("https://todo.example.org/i/{link_token}")),
        "{body}"
    );
    assert!(body.contains("Smiths") && body.contains("ANNA"));
    // and forgets the token: the database holds only its hash now
    assert_eq!(value(&app, json!({"op": "outbox"})).await[0]["token"], "");

    // the link works: dora, who is in no family, joins the Smiths as a child
    let dora = app.token("dora").await;
    let joined = accept(&app, &dora, &link_token).await;
    assert_eq!(joined.status, StatusCode::OK, "{:?}", joined.body);
    assert_eq!(
        joined.body,
        json!({
            "family": {"id": app.world.family("Smiths"), "name": "Smiths"}, "role": "child", "already_member": false,
        })
    );
    assert_eq!(families_of(&app, &dora).await, ["Smiths"]);

    // the organiser sees who joined
    let list = app
        .call(
            Method::GET,
            &invitations_of(&app, "Smiths"),
            Some(&anna),
            None,
        )
        .await;
    assert_eq!(list.body[0]["accepted_by"]["username"], "dora");
    assert_eq!(
        list.body[0]["accepted_by_id"],
        json!(app.world.user("dora"))
    );
    // /me says who may invite, so no front repeats the rule
    let organiser = |me: &Value| me["families"][0]["organiser"].clone();
    assert_eq!(
        organiser(&app.call(Method::GET, "/me", Some(&anna), None).await.body),
        true
    );
    assert_eq!(
        organiser(&app.call(Method::GET, "/me", Some(&dora), None).await.body),
        false
    );
    assert_eq!(list.body[0]["is_open"], false);
    assert!(!has_key(&list.body, "token_hash") && !has_key(&list.body, "password"));
}

#[tokio::test]
async fn a_role_can_be_given_and_bad_input_is_refused() {
    let app = TestApp::start().await;
    let anna = app.token("anna").await;
    let r = invite(
        &app,
        &anna,
        "Smiths",
        json!({"email": "gran@example.org", "role": "parent"}),
    )
    .await;
    assert_eq!(
        (r.status, r.body["role"].as_str()),
        (StatusCode::CREATED, Some("parent"))
    );
    for (body, code) in [
        (json!({"email": "not an address"}), "validation_failed"),
        (
            json!({"email": "a@example.org\nBcc: b@example.org"}),
            "validation_failed",
        ),
        (
            json!({"email": "a@example.org", "role": "admin"}),
            "validation_failed",
        ),
        (
            json!({"email": "a@example.org", "role": ""}),
            "validation_failed",
        ),
        (
            json!({"email": "a@example.org", "family_id": 1}),
            "invalid_body",
        ),
        (
            json!({"email": "a@example.org", "token_hash": "a"}),
            "invalid_body",
        ),
        (json!({}), "invalid_body"),
    ] {
        let r = invite(&app, &anna, "Smiths", body.clone()).await;
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::UNPROCESSABLE_ENTITY, code),
            "{body}"
        );
    }
    assert_eq!(
        value(&app, json!({"op": "invitations"}))
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        value(&app, json!({"op": "outbox"}))
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn only_an_organiser_reaches_invitations() {
    let app = TestApp::start().await;
    let token = issued(&app, json!({})).await;
    let id = value(&app, json!({"op": "invitations"})).await[0]["id"]
        .as_i64()
        .unwrap();
    let one = format!("{}/{id}", invitations_of(&app, "Smiths"));
    // ben is a member of the Smiths, a child: 403. carl is of another family: 404, as for a
    // family that does not exist (endpoints.rs checks that for every route).
    for (who, status, code) in [
        ("ben", StatusCode::FORBIDDEN, "forbidden"),
        ("carl", StatusCode::NOT_FOUND, "not_found"),
    ] {
        let t = app.token(who).await;
        for (method, uri, body) in [
            (Method::GET, invitations_of(&app, "Smiths"), None),
            (
                Method::POST,
                invitations_of(&app, "Smiths"),
                Some(json!({"email": "x@example.org"})),
            ),
            (Method::DELETE, one.clone(), None),
        ] {
            let r = app.call(method.clone(), &uri, Some(&t), body).await;
            assert_eq!((r.status, r.code()), (status, code), "{who} {method} {uri}");
        }
    }
    // carl, an organiser of his own family, cannot revoke the Smiths' invitation through it
    let carl = app.token("carl").await;
    let cross = format!("{}/{id}", invitations_of(&app, "Joneses"));
    assert_eq!(
        app.call(Method::DELETE, &cross, Some(&carl), None)
            .await
            .status,
        StatusCode::NOT_FOUND
    );
    let rows = value(&app, json!({"op": "invitations"})).await;
    assert_eq!(rows.as_array().unwrap().len(), 1);
    assert_eq!(rows[0]["is_open"], true);
    // and what ben could not see still works for the one who holds the link
    assert_eq!(
        accept(&app, &app.token("dora").await, &token).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn the_list_is_newest_first_and_is_open_is_djangos() {
    let app = TestApp::start().await;
    issued(&app, json!({"email": "open@example.org"})).await;
    issued(
        &app,
        json!({"email": "expired@example.org", "expires_in": -5}),
    )
    .await;
    issued(
        &app,
        json!({"email": "revoked@example.org", "revoked": true}),
    )
    .await;
    issued(
        &app,
        json!({"email": "used@example.org", "accepted_by": "dora"}),
    )
    .await;
    let anna = app.token("anna").await;
    let list = app
        .call(
            Method::GET,
            &invitations_of(&app, "Smiths"),
            Some(&anna),
            None,
        )
        .await;
    let rows = list.body.as_array().unwrap();
    let emails: Vec<&str> = rows.iter().map(|r| r["email"].as_str().unwrap()).collect();
    assert_eq!(
        emails,
        [
            "used@example.org",
            "revoked@example.org",
            "expired@example.org",
            "open@example.org"
        ]
    );
    // the hand-written Rust `is_open` and Django's, on the same rows
    let django = value(&app, json!({"op": "invitations"})).await;
    for row in rows {
        let theirs = django
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["id"] == row["id"])
            .unwrap();
        assert_eq!(row["is_open"], theirs["is_open"], "{}", row["email"]);
        assert_eq!(row["is_open"], json!(row["email"] == "open@example.org"));
    }
}

#[tokio::test]
async fn a_revoked_invitation_is_refused_and_its_unsent_mail_forgets_the_token() {
    let app = TestApp::start().await;
    let anna = app.token("anna").await;
    let created = invite(&app, &anna, "Smiths", json!({"email": "guest@example.org"})).await;
    let link_token = value(&app, json!({"op": "outbox"})).await[0]["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let one = format!("{}/{}", invitations_of(&app, "Smiths"), created.body["id"]);
    for _ in 0..2 {
        assert_eq!(
            app.call(Method::DELETE, &one, Some(&anna), None)
                .await
                .status,
            StatusCode::NO_CONTENT
        );
    }
    assert_eq!(value(&app, json!({"op": "outbox"})).await[0]["token"], "");
    assert_eq!(
        value(&app, json!({"op": "send_outbox"})).await["mails"],
        json!([])
    );
    let dora = app.token("dora").await;
    assert!(refused(&accept(&app, &dora, &link_token).await));
    assert!(families_of(&app, &dora).await.is_empty());
    let list = app
        .call(
            Method::GET,
            &invitations_of(&app, "Smiths"),
            Some(&anna),
            None,
        )
        .await;
    assert!(list.body[0]["revoked_at"].is_string());
    assert_eq!(list.body[0]["is_open"], false);

    // what was accepted is not revoked
    let used = issued(&app, json!({})).await;
    assert_eq!(accept(&app, &dora, &used).await.status, StatusCode::OK);
    let id = value(&app, json!({"op": "invitations"})).await[1]["id"]
        .as_i64()
        .unwrap();
    let r = app
        .call(
            Method::DELETE,
            &format!("{}/{id}", invitations_of(&app, "Smiths")),
            Some(&anna),
            None,
        )
        .await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed")
    );
    assert_eq!(families_of(&app, &dora).await, ["Smiths"]);
}

#[tokio::test]
async fn used_revoked_expired_unknown_and_malformed_links_get_one_answer() {
    let app = TestApp::start().await;
    let dora = app.token("dora").await;
    let used = issued(&app, json!({"accepted_by": "carl"})).await;
    let revoked = issued(&app, json!({"revoked": true})).await;
    let expired = issued(&app, json!({"expires_in": -1})).await;
    let unknown = family_todo_api::auth::token::new_token();
    let mut answers = Vec::new();
    for link in [
        used.as_str(),
        &revoked,
        &expired,
        &unknown,
        "short",
        "",
        &"A".repeat(43),
        &"é".repeat(43),
    ] {
        let r = accept(&app, &dora, link).await;
        assert!(refused(&r), "{link:.8}: {} {:?}", r.status, r.body);
        answers.push((r.status, r.body));
    }
    assert!(answers.windows(2).all(|pair| pair[0] == pair[1]));
    assert!(families_of(&app, &dora).await.is_empty());
    assert_eq!(
        value(&app, json!({"op": "memberships"}))
            .await
            .as_array()
            .unwrap()
            .len(),
        3
    );
    // no token, no acceptance
    let r = app
        .call(
            Method::POST,
            "/invitations/accept",
            None,
            Some(json!({"token": used})),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    let r = app
        .call(
            Method::POST,
            "/invitations/accept",
            Some(&dora),
            Some(json!({"token": used, "family_id": 1})),
        )
        .await;
    assert_eq!(r.code(), "invalid_body");
}

#[tokio::test]
async fn a_link_works_once_also_for_two_people_at_the_same_moment() {
    let (app, _) = TestApp::start_with_providers(RateLimit::default()).await;
    let link = issued(&app, json!({})).await;
    let mut tokens = Vec::new();
    for n in 0..6 {
        tokens.push(app.google_token(&format!("racer-{n}")).await);
    }
    let answers = futures(tokens.len(), |i| accept(&app, &tokens[i], &link)).await;
    let won = answers
        .iter()
        .filter(|r| r.status == StatusCode::OK)
        .count();
    assert_eq!(
        won,
        1,
        "{:?}",
        answers.iter().map(|r| r.status).collect::<Vec<_>>()
    );
    assert!(
        answers
            .iter()
            .all(|r| r.status == StatusCode::OK || refused(r))
    );
    let members = value(&app, json!({"op": "memberships"})).await;
    assert_eq!(
        members
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m[0] == "Smiths")
            .count(),
        3
    );
    // afterwards it is a used link for everybody else
    assert!(refused(
        &accept(&app, &app.token("dora").await, &link).await
    ));
}

#[tokio::test]
async fn accepting_as_a_member_is_a_success_without_a_second_membership() {
    let app = TestApp::start().await;
    let link = issued(&app, json!({"role": "parent"})).await;
    let ben = app.token("ben").await;
    for _ in 0..2 {
        let r = accept(&app, &ben, &link).await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        // ben stays what he was: a child, whatever the invitation offered
        assert_eq!(
            (r.body["already_member"].as_bool(), r.body["role"].as_str()),
            (Some(true), Some("child"))
        );
    }
    let before = json!([
        ["Joneses", "carl", "parent"],
        ["Smiths", "anna", "parent"],
        ["Smiths", "ben", "child"]
    ]);
    assert_eq!(value(&app, json!({"op": "memberships"})).await, before);
    // the invitation was not used up: the person it was meant for still joins, as a parent
    let dora = app.token("dora").await;
    let r = accept(&app, &dora, &link).await;
    assert_eq!(
        (r.body["already_member"].as_bool(), r.body["role"].as_str()),
        (Some(false), Some("parent"))
    );
    // asked again (a retry after a lost answer): still a success, still one membership
    let r = accept(&app, &dora, &link).await;
    assert_eq!(
        (r.status, r.body["already_member"].as_bool()),
        (StatusCode::OK, Some(true))
    );
    assert_eq!(
        value(&app, json!({"op": "memberships"}))
            .await
            .as_array()
            .unwrap()
            .len(),
        4
    );
    // dora, now an organiser, invites in her turn
    assert_eq!(
        invite(&app, &dora, "Smiths", json!({"email": "x@example.org"}))
            .await
            .status,
        StatusCode::CREATED
    );
}

#[tokio::test]
async fn guessing_links_is_limited_as_guessing_passwords_is() {
    let limit = RateLimit {
        per_pair: 3,
        per_address: 50,
        ..RateLimit::default()
    };
    let app = TestApp::start_with(limit).await;
    let link = issued(&app, json!({})).await;
    let dora = app.token("dora").await;
    for _ in 0..3 {
        assert!(refused(
            &accept(&app, &dora, &family_todo_api::auth::token::new_token()).await
        ));
    }
    // now even the right link is not looked at from here
    let r = accept(&app, &dora, &link).await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::TOO_MANY_REQUESTS, "rate_limited")
    );
    assert!(r.headers.contains_key(header::RETRY_AFTER));
    // another user at that address is not held back by it
    assert_eq!(
        accept(&app, &app.token("carl").await, &link).await.status,
        StatusCode::OK
    );
}

#[tokio::test]
async fn a_family_cannot_have_invitations_without_end() {
    let app = TestApp::start().await;
    let anna = app.token("anna").await;
    for n in 0..MAX_OPEN_INVITATIONS {
        let r = invite(
            &app,
            &anna,
            "Smiths",
            json!({"email": format!("guest{n}@example.org")}),
        )
        .await;
        assert_eq!(r.status, StatusCode::CREATED, "{n}");
    }
    let r = invite(
        &app,
        &anna,
        "Smiths",
        json!({"email": "one-more@example.org"}),
    )
    .await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed")
    );
    assert_eq!(
        value(&app, json!({"op": "outbox"}))
            .await
            .as_array()
            .unwrap()
            .len() as u64,
        MAX_OPEN_INVITATIONS
    );
    // another family is not affected
    let carl = app.token("carl").await;
    assert_eq!(
        invite(&app, &carl, "Joneses", json!({"email": "a@example.org"}))
            .await
            .status,
        StatusCode::CREATED
    );
}
