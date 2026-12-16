//! The fix round of the security review: who may log in with a password, a provider's token used
//! once and not too old, providers that do not hold each other up, and the attacks of the review
//! that are worth keeping.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use chrono::{TimeDelta, Utc};
use family_todo_api::Config;
use family_todo_api::auth::identity::{
    Credential, Fetch, FetchFailed, Fetched, MAX_TOKEN_AGE_SECS, Provider, Reason, Refused,
    Verifier, nonce_claim,
};
use family_todo_api::config::{PasswordLogin, RateLimit};
use serde_json::{Value, json};

use crate::idp::*;
use crate::support::{TestApp, new_password};

// --- I1: who may log in with a password

fn config(vars: &[(&str, &str)]) -> Result<Config, family_todo_api::config::ConfigError> {
    Config::from_lookup(|name| {
        vars.iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| (*v).to_owned())
    })
}

#[test]
fn password_login_is_for_staff_unless_a_debug_service_says_all() {
    let default = config(&[]).unwrap();
    assert_eq!(
        (default.password_login, default.debug),
        (PasswordLogin::Staff, false)
    );
    assert_eq!(
        config(&[("PASSWORD_LOGIN", "staff")])
            .unwrap()
            .password_login,
        PasswordLogin::Staff
    );
    let all = config(&[("PASSWORD_LOGIN", "all"), ("DEBUG", "1")]).unwrap();
    assert_eq!((all.password_login, all.debug), (PasswordLogin::All, true));
    // DEBUG alone opens nothing
    assert_eq!(
        config(&[("DEBUG", "1")]).unwrap().password_login,
        PasswordLogin::Staff
    );
    // `all` without DEBUG: the service does not start, and says which two variables
    for vars in [
        vec![("PASSWORD_LOGIN", "all")],
        vec![("PASSWORD_LOGIN", "all"), ("DEBUG", "0")],
    ] {
        let refused = config(&vars).unwrap_err().to_string();
        assert!(
            refused.contains("PASSWORD_LOGIN") && refused.contains("DEBUG"),
            "{refused}"
        );
    }
    assert!(config(&[("PASSWORD_LOGIN", "everyone"), ("DEBUG", "1")]).is_err());
}

#[tokio::test]
async fn the_binary_refuses_to_start_with_all_and_no_debug() {
    let mut server = tokio::process::Command::new(env!("CARGO_BIN_EXE_family-todo-api"))
        .env("PASSWORD_LOGIN", "all")
        .env_remove("DEBUG")
        .env("BIND", "127.0.0.1:0")
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let status = tokio::time::timeout(Duration::from_secs(30), server.wait())
        .await
        .expect("it started")
        .unwrap();
    assert!(!status.success());
    let mut out = String::new();
    tokio::io::AsyncReadExt::read_to_string(&mut server.stdout.take().unwrap(), &mut out)
        .await
        .unwrap();
    assert!(
        out.contains("PASSWORD_LOGIN") && out.contains("DEBUG"),
        "{out}"
    );
}

fn work(app: &TestApp) -> (u64, u64) {
    let c = &app.state.counters;
    (
        c.attempts.load(Ordering::Relaxed),
        c.real_iterations.load(Ordering::Relaxed) + c.dummy_iterations.load(Ordering::Relaxed),
    )
}

#[tokio::test]
async fn in_staff_mode_only_staff_log_in_and_a_member_is_refused_as_a_wrong_password_is() {
    let app = TestApp::start_staff_only().await;
    let staff_password = new_password();
    app.django(json!([{"op": "user", "username": "clerk", "password": staff_password, "iterations": 1000, "staff": true}]))
        .await;

    // anna is an active member with the right password: refused
    let before = work(&app);
    let member = app.login_as("anna", &app.world.passwords["anna"]).await;
    let after_member = work(&app);
    // a wrong password for the same member, and one for a staff user
    let wrong = app.login_as("anna", "not her password").await;
    let after_wrong = work(&app);
    let wrong_staff = app.login_as("clerk", "not the password").await;
    let after_wrong_staff = work(&app);

    assert_eq!(
        (member.status, member.code()),
        (StatusCode::UNAUTHORIZED, "invalid_credentials")
    );
    assert_eq!(
        (member.status, &member.body),
        (wrong.status, &wrong.body),
        "the same answer"
    );
    assert_eq!(
        (member.status, &member.body),
        (wrong_staff.status, &wrong_staff.body)
    );
    assert_eq!(
        member.headers.keys().collect::<Vec<_>>().len(),
        wrong.headers.keys().collect::<Vec<_>>().len()
    );
    // the same work: one attempt each, the same number of PBKDF2 rounds
    let rounds = |a: (u64, u64), b: (u64, u64)| (b.0 - a.0, b.1 - a.1);
    assert_eq!(
        rounds(before, after_member),
        rounds(after_member, after_wrong)
    );
    assert_eq!(
        rounds(before, after_member),
        rounds(after_wrong, after_wrong_staff)
    );
    assert_eq!(rounds(before, after_member).0, 1);

    // staff log in with their password
    let clerk = app.login_as("clerk", &staff_password).await;
    assert_eq!(clerk.status, StatusCode::OK, "{:?}", clerk.body);
    let me = app
        .call(Method::GET, "/me", clerk.body["token"].as_str(), None)
        .await;
    assert_eq!(me.body["user"]["username"], "clerk");

    // /auth/config tells the fronts not to offer a password form
    let config = app.call(Method::GET, "/auth/config", None, None).await;
    assert_eq!(config.body["password_login"], false);
}

#[tokio::test]
async fn in_all_mode_every_active_user_with_a_password_logs_in_and_config_says_so() {
    let app = TestApp::start().await; // the tests' service: DEBUG=1 PASSWORD_LOGIN=all
    assert_eq!(app.state.config.password_login, PasswordLogin::All);
    assert_eq!(
        app.login_as("anna", &app.world.passwords["anna"])
            .await
            .status,
        StatusCode::OK
    );
    let config = app.call(Method::GET, "/auth/config", None, None).await;
    assert_eq!(config.body["password_login"], true);
}

#[tokio::test]
async fn in_staff_mode_a_provider_still_signs_members_in() {
    let (app, _) = TestApp::start_staff_only_with_providers().await;
    let token = app.google_token("g-member").await;
    assert_eq!(
        app.call(Method::GET, "/me", Some(&token), None)
            .await
            .status,
        StatusCode::OK
    );
}

// --- M1: a provider's token is accepted once

#[tokio::test]
async fn a_provider_token_is_accepted_once() {
    let (app, _net) = TestApp::start_with_providers(RateLimit::default()).await;
    let id_token = keys()
        .current
        .sign(&google_claims("victim-sub", Utc::now().timestamp()));
    let first = app.sign_in_with("google", &id_token).await;
    assert_eq!(first.status, StatusCode::OK);
    // whoever saw the request (token and nonce) sends it again
    let second = app.sign_in_with("google", &id_token).await;
    assert_eq!(
        (second.status, second.code()),
        (StatusCode::UNAUTHORIZED, "provider_refused")
    );
    // the person themselves signs in again with a new token of the provider
    app.google_token("victim-sub").await;
}

fn now() -> chrono::DateTime<Utc> {
    Utc::now()
}

async fn check(verifier: &Verifier, token: &str, at: chrono::DateTime<Utc>) -> Result<(), Refused> {
    let credential = Credential::IdToken {
        token,
        nonce: NONCE,
    };
    verifier
        .verify(Provider::Google, credential, at)
        .await
        .map(|_| ())
}

#[tokio::test]
async fn the_replay_cache_goes_by_jti_or_by_the_token_and_forgets_at_expiry() {
    let (verifier, _) = verifier();
    let t = now().timestamp();
    // the same jti in another token (signed again): still the same token to us
    let claims = with(google_claims("g-1", t), "jti", json!("one-jti"));
    check(&verifier, &keys().current.sign(&claims), now())
        .await
        .unwrap();
    let again = with(claims.clone(), "iat", json!(t - 1));
    assert_eq!(
        check(&verifier, &keys().current.sign(&again), now()).await,
        Err(Refused::Invalid(Reason::Replayed))
    );
    // without a jti (Apple has none): the token itself
    let plain = keys()
        .current
        .sign(&without(google_claims("g-2", t), "jti"));
    check(&verifier, &plain, now()).await.unwrap();
    assert_eq!(
        check(&verifier, &plain, now()).await,
        Err(Refused::Invalid(Reason::Replayed))
    );
    // another token of the same person is another token
    check(
        &verifier,
        &keys()
            .current
            .sign(&without(google_claims("g-2", t - 2), "jti")),
        now(),
    )
    .await
    .unwrap();
    // a refused token is not remembered: it was never used
    let bad = keys()
        .current
        .sign(&with(google_claims("g-3", t), "aud", json!("other")));
    for _ in 0..2 {
        assert_eq!(
            check(&verifier, &bad, now()).await,
            Err(Refused::Invalid(Reason::Audience))
        );
    }
    // past its expiry the entry is gone, and the token is refused for being expired anyway
    assert_eq!(verifier.remembered(now()), 3);
    assert_eq!(verifier.remembered(now() + TimeDelta::hours(2)), 0);
}

// --- M8: a provider's token is fresh

#[tokio::test]
async fn a_token_issued_more_than_ten_minutes_ago_is_refused() {
    let (verifier, _) = verifier();
    assert_eq!(MAX_TOKEN_AGE_SECS, 600);
    let t = now().timestamp();
    let aged = |age: i64| {
        keys()
            .current
            .sign(&with(google_claims("g-1", t), "iat", json!(t - age)))
    };
    check(&verifier, &aged(9 * 60), now()).await.unwrap();
    assert_eq!(
        check(&verifier, &aged(12 * 60), now()).await,
        Err(Refused::Invalid(Reason::TooOld))
    );
    // the review's token: issued a year ago, "expires" in ten years
    let old = with(
        with(google_claims("g-1", t), "iat", json!(t - 365 * 86400)),
        "exp",
        json!(t + 3650 * 86400),
    );
    assert_eq!(
        check(&verifier, &keys().current.sign(&old), now()).await,
        Err(Refused::Invalid(Reason::TooOld))
    );
    // a token that does not say when it was issued cannot be shown to be fresh
    let undated = keys()
        .current
        .sign(&without(google_claims("g-1", t), "iat"));
    assert_eq!(
        check(&verifier, &undated, now()).await,
        Err(Refused::Invalid(Reason::TooOld))
    );
}

// --- M2: one provider's slow keys do not hold up another's sign-ins

struct SlowNet {
    inner: Arc<FakeNet>,
    slow_url: &'static str,
    delay: Duration,
}

impl Fetch for SlowNet {
    fn get<'a>(
        &'a self,
        url: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Fetched, FetchFailed>> + Send + 'a>> {
        Box::pin(async move {
            if url == self.slow_url && self.inner.asked(url) > 0 {
                tokio::time::sleep(self.delay).await;
            }
            self.inner.get(url).await
        })
    }
}

async fn stalled_by(slow_url: &'static str, attack: Provider, claims: Value) -> Duration {
    let (_, net) = verifier();
    let slow = Arc::new(SlowNet {
        inner: net.clone(),
        slow_url,
        delay: Duration::from_millis(1500),
    });
    let verifier = Arc::new(Verifier::new(providers(), slow));
    let at = now() + TimeDelta::seconds(120); // past the refetch limit after the warm-up below
    let t = now().timestamp();
    // both providers' keys are cached (the first fetch of each is fast)
    check(
        &verifier,
        &keys().current.sign(&google_claims("warm", t)),
        now(),
    )
    .await
    .unwrap();
    let apple = with(
        with(google_claims("warm", t), "iss", json!(APPLE_ISS)),
        "aud",
        json!(APPLE_AUD),
    );
    let credential = Credential::IdToken {
        token: &keys().current.sign(&apple),
        nonce: NONCE,
    };
    verifier
        .verify(Provider::Apple, credential, now())
        .await
        .unwrap();
    // an outsider's token with a made-up kid makes one provider's keys be fetched again, slowly
    let attacker = keys().attacker.sign_as("made-up", &claims);
    let slowed = verifier.clone();
    let stall = tokio::spawn(async move {
        let credential = Credential::IdToken {
            token: &attacker,
            nonce: NONCE,
        };
        let _ = slowed.verify(attack, credential, at).await;
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    // meanwhile a Google sign-in whose key is cached
    let token = keys()
        .current
        .sign(&with(google_claims("g-1", t), "iat", json!(at.timestamp())));
    let started = Instant::now();
    check(&verifier, &token, at).await.unwrap();
    let waited = started.elapsed();
    stall.await.unwrap();
    waited
}

#[tokio::test]
async fn a_slow_provider_does_not_hold_up_the_sign_ins_of_another() {
    let t = now().timestamp() + 120;
    let apple = json!({"iss": APPLE_ISS, "aud": APPLE_AUD, "sub": "x", "iat": t, "exp": t + 600, "nonce": nonce_claim(NONCE)});
    let waited = stalled_by(APPLE_JWKS, Provider::Apple, apple).await;
    assert!(
        waited < Duration::from_millis(500),
        "held up for {waited:?}"
    );
}

#[tokio::test]
async fn a_slow_refetch_does_not_hold_up_sign_ins_whose_key_is_cached() {
    let waited = stalled_by(
        GOOGLE_JWKS,
        Provider::Google,
        google_claims("x", now().timestamp() + 120),
    )
    .await;
    assert!(
        waited < Duration::from_millis(500),
        "held up for {waited:?}"
    );
}

// --- the review's attacks that held, kept

#[tokio::test]
async fn a_token_cannot_name_where_its_keys_are() {
    let (verifier, net) = verifier();
    let mut header = jsonwebtoken::Header::new(jsonwebtoken::Algorithm::RS256);
    header.kid = Some("evil-kid".into());
    header.jku = Some("https://evil.test/jwks".into());
    header.x5u = Some("https://evil.test/x5u".into());
    let token = keys()
        .attacker
        .sign_with_header(&header, &google_claims("s1", now().timestamp()));
    assert_eq!(
        check(&verifier, &token, now()).await,
        Err(Refused::Invalid(Reason::UnknownKey))
    );
    let asked = net.asked.lock().unwrap().clone();
    assert_eq!(
        asked,
        [GOOGLE_JWKS],
        "only the configured address is ever fetched"
    );
}

#[tokio::test]
async fn lookalike_issuers_and_audience_lists_are_refused_and_azp_does_not_matter() {
    let (verifier, _) = verifier();
    let claims = || google_claims("s1", now().timestamp());
    for issuer in [
        "https://accounts.google.com.evil.test",
        "https://accounts.google.com/",
        "http://accounts.google.com",
        "https://ACCOUNTS.google.com",
        APPLE_ISS,
    ] {
        let token = keys().current.sign(&with(claims(), "iss", json!(issuer)));
        assert_eq!(
            check(&verifier, &token, now()).await,
            Err(Refused::Invalid(Reason::Issuer)),
            "{issuer}"
        );
    }
    for audience in [
        json!([GOOGLE_AUD, "other"]),
        json!([GOOGLE_AUD, GOOGLE_AUD]),
        json!(["other"]),
        json!([]),
    ] {
        let token = keys()
            .current
            .sign(&with(claims(), "aud", audience.clone()));
        assert_eq!(
            check(&verifier, &token, now()).await,
            Err(Refused::Invalid(Reason::Audience)),
            "{audience}"
        );
    }
    // Google's Android flow: the audience is ours, the authorised party another client of ours
    let token = keys()
        .current
        .sign(&with(claims(), "azp", json!("the-android-client")));
    check(&verifier, &token, now()).await.unwrap();
}
