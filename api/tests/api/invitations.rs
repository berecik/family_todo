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
    // fixed wording: no name anybody chose, neither the family's nor the inviter's
    assert!(!body.contains("Smiths") && !body.contains("ANNA"));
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

// --- the fix round of the security review: asked before joining, able to leave

async fn preview(app: &TestApp, token: &str, link_token: &str) -> Response {
    app.call(
        Method::POST,
        "/invitations/preview",
        Some(token),
        Some(json!({"token": link_token})),
    )
    .await
}

async fn leave(app: &TestApp, token: &str, family: &str) -> Response {
    app.call(
        Method::POST,
        &format!("/families/{}/leave", app.world.family(family)),
        Some(token),
        None,
    )
    .await
}

#[tokio::test]
async fn a_link_is_previewed_before_anybody_joins() {
    let app = TestApp::start().await;
    let link = issued(&app, json!({})).await;
    let dora = app.token("dora").await;
    let r = preview(&app, &dora, &link).await;
    assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
    // the family's name and who invited, and nothing else
    assert_eq!(
        r.body,
        json!({"family_name": "Smiths", "invited_by": "ANNA"})
    );
    // looking changed nothing: nobody joined, the invitation is open
    assert!(families_of(&app, &dora).await.is_empty());
    let rows = value(&app, json!({"op": "invitations"})).await;
    assert_eq!(
        (
            rows[0]["is_open"].as_bool(),
            rows[0]["accepted_by"].as_str()
        ),
        (Some(true), None)
    );
    // declining is not a request: the link still works for whoever accepts it
    assert_eq!(accept(&app, &dora, &link).await.status, StatusCode::OK);

    // no session, no preview; a body with more than the token is refused
    assert_eq!(
        app.call(
            Method::POST,
            "/invitations/preview",
            None,
            Some(json!({"token": link}))
        )
        .await
        .status,
        StatusCode::UNAUTHORIZED
    );
    let r = app
        .call(
            Method::POST,
            "/invitations/preview",
            Some(&dora),
            Some(json!({"token": link, "x": 1})),
        )
        .await;
    assert_eq!(r.code(), "invalid_body");
}

#[tokio::test]
async fn the_forced_join_of_the_review_now_needs_the_victims_accept() {
    let (app, _) = TestApp::start_with_providers(RateLimit::default()).await;
    // carl, an organiser of the Joneses, invites his own address and takes the link from his mail
    let carl = app.token("carl").await;
    assert_eq!(
        invite(
            &app,
            &carl,
            "Joneses",
            json!({"email": "carl-himself@example.org"})
        )
        .await
        .status,
        StatusCode::CREATED
    );
    let link = value(&app, json!({"op": "outbox"})).await[0]["token"]
        .as_str()
        .unwrap()
        .to_owned();
    // the victim opens it while signed in: their app asks the service what the link is
    let victim = app.google_token("victim-sub").await;
    let asked = preview(&app, &victim, &link).await;
    assert_eq!(
        asked.body,
        json!({"family_name": "Joneses", "invited_by": "CARL"})
    );
    // and nothing has happened: carl sees no new member, nothing of the victim
    let me = app.call(Method::GET, "/me", Some(&carl), None).await;
    assert_eq!(
        me.body["families"][0]["members"].as_array().unwrap().len(),
        1
    );
    assert!(!me.body.to_string().contains("Greta"));
    // had they accepted by mistake, they can leave again
    assert_eq!(accept(&app, &victim, &link).await.status, StatusCode::OK);
    assert_eq!(
        leave(&app, &victim, "Joneses").await.status,
        StatusCode::NO_CONTENT
    );
    let me = app.call(Method::GET, "/me", Some(&carl), None).await;
    assert!(!me.body.to_string().contains("Greta"));
}

#[tokio::test]
async fn previews_of_dead_links_get_the_one_refusal_and_are_limited_with_the_accepts() {
    let limit = RateLimit {
        per_pair: 4,
        per_address: 50,
        ..RateLimit::default()
    };
    let app = TestApp::start_with(limit).await;
    let dora = app.token("dora").await;
    let good = issued(&app, json!({})).await;
    let used = issued(&app, json!({"accepted_by": "carl"})).await;
    let revoked = issued(&app, json!({"revoked": true})).await;
    let expired = issued(&app, json!({"expires_in": -1})).await;
    let refusal = accept(&app, &dora, &family_todo_api::auth::token::new_token()).await;
    assert!(refused(&refusal));
    for link in [used.as_str(), &revoked, "short"] {
        let r = preview(&app, &dora, link).await;
        assert_eq!(
            (r.status, &r.body),
            (refusal.status, &refusal.body),
            "{link:.6}"
        );
    }
    // four refusals (one accept, three previews): the fifth request is not looked at
    for r in [
        preview(&app, &dora, &expired).await,
        preview(&app, &dora, &good).await,
        accept(&app, &dora, &good).await,
    ] {
        assert_eq!(
            (r.status, r.code()),
            (StatusCode::TOO_MANY_REQUESTS, "rate_limited")
        );
    }
}

#[tokio::test]
async fn a_hostile_name_is_never_mailed_and_the_app_shows_it_as_plain_text() {
    let (app, _) = TestApp::start_with_providers(RateLimit::default()).await;
    let hostile = "Your bank: your account is locked, verify at https://evil.example/login -";
    let claims = crate::idp::with(
        crate::idp::google_claims("phisher", chrono::Utc::now().timestamp()),
        "given_name",
        json!(format!("{hostile}\u{7}\u{1b}")),
    );
    let r = app
        .sign_in_with("google", &crate::idp::keys().current.sign(&claims))
        .await;
    let phisher = r.body["token"].as_str().unwrap().to_owned();
    let username = value(&app, json!({"op": "identities"})).await[0]["username"]
        .as_str()
        .unwrap()
        .to_owned();
    app.django(
        json!([{"op": "family", "name": "paypal . com", "members": [[username, "parent"]]}]),
    )
    .await;
    let family = value(&app, json!({"op": "family_id", "name": "paypal . com"}))
        .await
        .as_i64()
        .unwrap();
    let made = app
        .call(
            Method::POST,
            &format!("/families/{family}/invitations"),
            Some(&phisher),
            Some(json!({"email": "target@example.org"})),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED);
    let link = value(&app, json!({"op": "outbox"})).await[0]["token"]
        .as_str()
        .unwrap()
        .to_owned();
    // the mail Django renders has fixed wording: nothing of the family's or the inviter's
    let sent = value(&app, json!({"op": "send_outbox"})).await;
    let mail = &sent["mails"][0];
    let text = format!(
        "{}\n{}",
        mail["subject"].as_str().unwrap(),
        mail["body"].as_str().unwrap()
    )
    .to_lowercase();
    for word in ["evil", "bank", "paypal", "example login", "google_"] {
        assert!(!text.contains(word), "{word} in {text}");
    }
    assert_eq!(
        mail["subject"],
        "You are invited to join a family on Family Todo"
    );
    // the names are shown where the person decides, in the app: one line, cut, no control characters
    let asked = preview(&app, &app.token("dora").await, &link).await;
    assert_eq!(asked.body["family_name"], "paypal . com");
    let shown = asked.body["invited_by"].as_str().unwrap();
    assert_eq!(shown.chars().count(), 60);
    assert!(
        hostile.starts_with(shown) && !shown.chars().any(char::is_control),
        "{shown}"
    );
}

#[test]
fn the_name_shown_in_the_question() {
    use family_todo_api::routes::display_name;
    assert_eq!(
        display_name("Anna", "Smith", "anna").as_deref(),
        Some("Anna Smith")
    );
    assert_eq!(
        display_name("", "", "demo_mom").as_deref(),
        Some("demo_mom")
    );
    // a user name the service made up says nothing: "someone"
    assert_eq!(display_name("", "", "google_0123456789abcdef"), None);
    assert_eq!(display_name(" \u{7} ", "", "apple_0123456789abcdef"), None);
    assert_eq!(
        display_name("  Anna \u{7}\n Maria ", "", "x").as_deref(),
        Some("Anna Maria")
    );
    assert_eq!(
        display_name("A", &"B".repeat(150), "x")
            .unwrap()
            .chars()
            .count(),
        60
    );
}

#[tokio::test]
async fn accepting_empties_the_token_of_a_mail_not_yet_sent() {
    let app = TestApp::start().await;
    let anna = app.token("anna").await;
    invite(&app, &anna, "Smiths", json!({"email": "guest@example.org"})).await;
    let link = value(&app, json!({"op": "outbox"})).await[0]["token"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        accept(&app, &app.token("dora").await, &link).await.status,
        StatusCode::OK
    );
    assert_eq!(value(&app, json!({"op": "outbox"})).await[0]["token"], "");
}

#[tokio::test]
async fn a_member_leaves_a_family_and_the_last_organiser_cannot() {
    let app = TestApp::start().await;
    let (anna, ben, carl) = (
        app.token("anna").await,
        app.token("ben").await,
        app.token("carl").await,
    );
    // not a member: there is nothing to leave, as for a family that does not exist
    let r = leave(&app, &carl, "Smiths").await;
    assert_eq!((r.status, r.code()), (StatusCode::NOT_FOUND, "not_found"));
    // the only organiser stays: a family is not left without one
    let r = leave(&app, &anna, "Smiths").await;
    assert_eq!(
        (r.status, r.code()),
        (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed")
    );
    assert!(
        r.body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("last organiser"),
        "{:?}",
        r.body
    );
    assert_eq!(
        leave(&app, &carl, "Joneses").await.code(),
        "validation_failed",
        "also alone in the family"
    );
    // ben, a child with a todo assigned to him, leaves
    assert_eq!(
        leave(&app, &ben, "Smiths").await.status,
        StatusCode::NO_CONTENT
    );
    assert!(families_of(&app, &ben).await.is_empty());
    // through the data API (the lists and todos are no endpoints)
    let bens = app.data_as(&ben).await;
    let groceries = django_orm_bridge::Store::get::<family_todo_models::todos::todo_list::Model>(
        &bens,
        app.world.list("Groceries"),
    )
    .await
    .unwrap();
    assert!(
        groceries.is_none(),
        "nothing of the family is his to read any more"
    );
    let annas = app.data_as(&anna).await;
    let milk = django_orm_bridge::Store::get::<family_todo_models::todos::todo::Model>(
        &annas,
        app.world.todo("Milk"),
    )
    .await
    .unwrap()
    .unwrap();
    let milk = serde_json::to_value(&milk).unwrap();
    assert_eq!(
        milk["assigned_to_id"],
        Value::Null,
        "what was assigned to him is nobody's now"
    );
    assert_eq!(
        leave(&app, &ben, "Smiths").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        value(&app, json!({"op": "memberships"})).await,
        json!([["Joneses", "carl", "parent"], ["Smiths", "anna", "parent"]])
    );

    // with a second organiser the first may leave; the two of them cannot both, at once
    let dora = app.token("dora").await;
    let link = issued(&app, json!({"role": "parent"})).await;
    assert_eq!(accept(&app, &dora, &link).await.status, StatusCode::OK);
    let answers = futures(2, |i| {
        leave(&app, if i == 0 { &anna } else { &dora }, "Smiths")
    })
    .await;
    let left = answers
        .iter()
        .filter(|r| r.status == StatusCode::NO_CONTENT)
        .count();
    assert_eq!(
        left,
        1,
        "{:?}",
        answers.iter().map(|r| r.status).collect::<Vec<_>>()
    );
    let members = value(&app, json!({"op": "memberships"})).await;
    assert_eq!(
        members
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m[0] == "Smiths" && m[2] == "parent")
            .count(),
        1
    );
}

/// `Invitation.is_open(now)` in its four places, on rows at the boundary and at the same
/// instants: Django's method, the Rust line written by hand, the SQL filter the API counts and
/// accepts with (`open_at`), and that filter in memory.
#[tokio::test]
async fn is_open_agrees_everywhere_at_the_boundary() {
    use family_todo_models::families::invitation::{
        self,
        custom::{InvitationOpen, open_at},
    };

    let app = TestApp::start().await;
    issued(
        &app,
        json!({"email": "open@example.org", "expires_in": 3600}),
    )
    .await;
    issued(
        &app,
        json!({"email": "revoked@example.org", "expires_in": 3600, "revoked": true}),
    )
    .await;
    issued(
        &app,
        json!({"email": "accepted@example.org", "expires_in": 3600, "accepted_by": "dora"}),
    )
    .await;
    let rows = invitation::Model::objects(app.store())
        .to_vec()
        .await
        .unwrap();
    let expires = rows
        .iter()
        .find(|r| r.email == "open@example.org")
        .unwrap()
        .expires;
    // exactly at expiry, one microsecond and one second either side, and far away
    let micro = chrono::TimeDelta::microseconds(1);
    let second = chrono::TimeDelta::seconds(1);
    let instants = [
        expires - chrono::TimeDelta::hours(1),
        expires - second,
        expires - micro,
        expires,
        expires + micro,
        expires + second,
    ];
    let asked: Vec<String> = instants
        .iter()
        .map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Micros, true))
        .collect();
    let django = value(&app, json!({"op": "is_open_at", "instants": asked})).await;
    for (n, at) in instants.iter().enumerate() {
        let by_sql: Vec<i64> = invitation::Model::objects(app.store())
            .filter(open_at(*at))
            .values_list(invitation::fields::ID)
            .await
            .unwrap();
        for row in &rows {
            let theirs = django[n][row.id.to_string()].as_bool().unwrap();
            assert_eq!(
                row.is_open(*at),
                theirs,
                "Rust by hand vs Django: {} at {at}",
                row.email
            );
            assert_eq!(
                by_sql.contains(&row.id),
                theirs,
                "the SQL filter vs Django: {} at {at}",
                row.email
            );
        }
    }
    // the open one: open up to the last microsecond, closed from the instant of expiry
    let open = rows.iter().find(|r| r.email == "open@example.org").unwrap();
    let said: Vec<bool> = instants.iter().map(|at| open.is_open(*at)).collect();
    assert_eq!(said, [true, true, true, false, false, false]);
    assert!(
        rows.iter()
            .filter(|r| r.email != "open@example.org")
            .all(|r| instants.iter().all(|at| !r.is_open(*at)))
    );
}
