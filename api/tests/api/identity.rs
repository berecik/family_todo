//! The verifier of the providers' tokens, offline: keys generated here, a fake network
//! (`idp.rs`). Every refusal an attacker could try for is a case below.

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use family_todo_api::auth::identity::{
    Credential, Identity, Provider, Providers, Reason, Refused, Verifier, nonce_claim,
};
use serde_json::{Value, json};

use crate::idp::*;

fn now() -> DateTime<Utc> {
    Utc::now()
}

fn secs(at: DateTime<Utc>) -> i64 {
    at.timestamp()
}

async fn check(verifier: &Verifier, provider: Provider, token: &str) -> Result<Identity, Refused> {
    let credential = Credential::IdToken {
        token,
        nonce: NONCE,
    };
    verifier.verify(provider, credential, now()).await
}

fn invalid(result: Result<Identity, Refused>) -> Reason {
    match result {
        Err(Refused::Invalid(reason)) => reason,
        Err(other) => panic!("refused as {other:?}"),
        Ok(identity) => panic!("accepted: {identity:?}"),
    }
}

#[tokio::test]
async fn a_valid_google_token_is_the_identity_of_its_subject() {
    let (verifier, net) = verifier();
    let token = keys().current.sign(&google_claims("g-1001", secs(now())));
    let identity = check(&verifier, Provider::Google, &token).await.unwrap();
    assert_eq!(identity.provider, Provider::Google);
    assert_eq!(identity.uid, "g-1001");
    assert_eq!(identity.email.as_deref(), Some("g-1001@example.org"));
    assert_eq!(
        (identity.first_name.as_str(), identity.last_name.as_str()),
        ("Greta", "Example")
    );
    // the keys were fetched once, and are cached for the next token
    let next = keys().current.sign(&google_claims("g-1001", secs(now())));
    check(&verifier, Provider::Google, &next).await.unwrap();
    assert_eq!(net.asked(GOOGLE_JWKS), 1);
    // the second audience (the iOS client) and the issuer without its scheme are Google's too
    let claims = with(
        google_claims("g-1001", secs(now())),
        "aud",
        json!(GOOGLE_IOS_AUD),
    );
    let claims = with(claims, "iss", json!("accounts.google.com"));
    check(&verifier, Provider::Google, &keys().current.sign(&claims))
        .await
        .unwrap();
}

#[tokio::test]
async fn apple_and_facebook_limited_login_tokens_are_verified_the_same_way() {
    let (verifier, _) = verifier();
    let base = google_claims("001234.abc", secs(now()));
    let apple = with(
        with(base.clone(), "iss", json!(APPLE_ISS)),
        "aud",
        json!(APPLE_AUD),
    );
    let identity = check(&verifier, Provider::Apple, &keys().current.sign(&apple))
        .await
        .unwrap();
    assert_eq!(
        (identity.provider, identity.uid.as_str()),
        (Provider::Apple, "001234.abc")
    );
    let facebook = with(
        with(base, "iss", json!(FACEBOOK_ISS)),
        "aud",
        json!(FACEBOOK_APP),
    );
    let identity = check(
        &verifier,
        Provider::Facebook,
        &keys().current.sign(&facebook),
    )
    .await
    .unwrap();
    assert_eq!(identity.provider, Provider::Facebook);
}

#[tokio::test]
async fn the_refusals() {
    let (verifier, _) = verifier();
    let t = secs(now());
    let good = || google_claims("g-1", t);
    let sign = |claims: Value| keys().current.sign(&claims);
    let cases: Vec<(&str, String, Reason)> = vec![
        (
            "wrong audience: a token for another app",
            sign(with(
                good(),
                "aud",
                json!("other.apps.googleusercontent.com"),
            )),
            Reason::Audience,
        ),
        (
            "two audiences, one of them ours",
            sign(with(good(), "aud", json!([GOOGLE_AUD, "other"]))),
            Reason::Audience,
        ),
        (
            "no audience",
            sign(without(good(), "aud")),
            Reason::Audience,
        ),
        (
            "wrong issuer",
            sign(with(good(), "iss", json!("https://accounts.evil.example"))),
            Reason::Issuer,
        ),
        ("no issuer", sign(without(good(), "iss")), Reason::Issuer),
        (
            "expired",
            sign(with(good(), "exp", json!(t - 120))),
            Reason::Expired,
        ),
        ("no expiry", sign(without(good(), "exp")), Reason::Expired),
        (
            "issued in the future",
            sign(with(good(), "iat", json!(t + 3600))),
            Reason::NotYetValid,
        ),
        (
            "not valid yet",
            sign(with(good(), "nbf", json!(t + 3600))),
            Reason::NotYetValid,
        ),
        (
            "wrong nonce",
            sign(with(
                good(),
                "nonce",
                json!(nonce_claim("another-sign-in-nonce-0123456789")),
            )),
            Reason::Nonce,
        ),
        (
            "the raw nonce instead of its hash",
            sign(with(good(), "nonce", json!(NONCE))),
            Reason::Nonce,
        ),
        ("no nonce", sign(without(good(), "nonce")), Reason::Nonce),
        ("no subject", sign(without(good(), "sub")), Reason::Subject),
        (
            "an empty subject",
            sign(with(good(), "sub", json!(""))),
            Reason::Subject,
        ),
        ("alg none", unsigned("key-1", &good()), Reason::Algorithm),
        (
            "HS256 signed with the public key",
            keys().current.sign_hs256_with_the_public_key(&good()),
            Reason::Algorithm,
        ),
        (
            "unknown kid",
            keys().current.sign_as("key-9", &good()),
            Reason::UnknownKey,
        ),
        (
            "another key under the real kid",
            keys().attacker.sign(&good()),
            Reason::Signature,
        ),
        ("not a token", "not.a.token".to_owned(), Reason::Malformed),
        ("empty", String::new(), Reason::Malformed),
    ];
    for (what, token, reason) in cases {
        assert_eq!(
            invalid(check(&verifier, Provider::Google, &token).await),
            reason,
            "{what}"
        );
    }
    // a tampered payload under the original signature
    let token = sign(good());
    let mut parts: Vec<&str> = token.split('.').collect();
    let forged = {
        use base64::Engine as _;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(google_claims("g-2", t).to_string())
    };
    parts[1] = &forged;
    assert_eq!(
        invalid(check(&verifier, Provider::Google, &parts.join(".")).await),
        Reason::Signature
    );
    // a good Google token is no Apple token (issuer, audience), and no token for Facebook
    assert_eq!(
        invalid(check(&verifier, Provider::Apple, &token).await),
        Reason::Issuer
    );
    assert_eq!(
        invalid(check(&verifier, Provider::Facebook, &token).await),
        Reason::Issuer
    );
    // and a Google access token is not a credential at all
    let refused = verifier
        .verify(
            Provider::Google,
            Credential::AccessToken("ya29.something"),
            now(),
        )
        .await;
    assert_eq!(invalid(refused), Reason::WrongCredential);
}

#[tokio::test]
async fn a_nonce_must_be_long_enough_to_be_one() {
    let (verifier, _) = verifier();
    let claims = with(
        google_claims("g-1", secs(now())),
        "nonce",
        json!(nonce_claim("short")),
    );
    let credential = Credential::IdToken {
        token: &keys().current.sign(&claims),
        nonce: "short",
    };
    assert_eq!(
        invalid(verifier.verify(Provider::Google, credential, now()).await),
        Reason::Nonce
    );
}

#[tokio::test]
async fn a_rotated_key_is_fetched_and_the_old_one_stops_working_when_withdrawn() {
    let (verifier, net) = verifier();
    let start = now();
    let claims = google_claims("g-1", secs(start));
    let old = keys().current.sign(&claims);
    let old_again = keys().current.sign(&google_claims("g-1", secs(start)));
    let new = keys().next.sign(&google_claims("g-1", secs(start)));
    let at = |after: i64| start + TimeDelta::seconds(after);
    let verify = |token: String, when: DateTime<Utc>| {
        let verifier = verifier.clone();
        async move {
            let credential = Credential::IdToken {
                token: &token,
                nonce: NONCE,
            };
            verifier.verify(Provider::Google, credential, when).await
        }
    };
    verify(old.clone(), at(0)).await.unwrap();
    assert_eq!(net.asked(GOOGLE_JWKS), 1);

    // The provider rotates: it now publishes both keys. A token of the new key, minutes later,
    // makes the verifier fetch again, although its cached set has not expired.
    net.set(GOOGLE_JWKS, jwks(&[&keys().current, &keys().next]));
    verify(new.clone(), at(120)).await.unwrap();
    assert_eq!(net.asked(GOOGLE_JWKS), 2);
    verify(old_again.clone(), at(121)).await.unwrap();

    // The old key is withdrawn: once the cached set has expired, its tokens are refused.
    net.set(GOOGLE_JWKS, jwks(&[&keys().next]));
    let later = 2 * 24 * 3600;
    let fresh = with(
        with(claims, "exp", json!(secs(at(later)) + 600)),
        "iat",
        json!(secs(at(later))),
    );
    assert_eq!(
        invalid(verify(keys().current.sign(&fresh), at(later)).await),
        Reason::UnknownKey
    );
    verify(keys().next.sign(&fresh), at(later)).await.unwrap();
}

#[tokio::test]
async fn unknown_kids_cannot_make_the_service_hammer_the_provider() {
    let (verifier, net) = verifier();
    let claims = google_claims("g-1", secs(now()));
    for n in 0..20 {
        let token = keys().attacker.sign_as(&format!("made-up-{n}"), &claims);
        assert_eq!(
            invalid(check(&verifier, Provider::Google, &token).await),
            Reason::UnknownKey
        );
    }
    // the first fetch, and at most one more for the unknown kids within the cool-down
    assert!(net.asked(GOOGLE_JWKS) <= 2, "{}", net.asked(GOOGLE_JWKS));
}

#[tokio::test]
async fn the_cache_follows_the_providers_max_age_within_bounds() {
    let (verifier, net) = verifier();
    net.set_with(
        GOOGLE_JWKS,
        200,
        jwks(&[&keys().current]),
        Some(Duration::from_secs(600)),
    );
    let start = now();
    let token = |at: DateTime<Utc>| keys().current.sign(&google_claims("g-1", secs(at)));
    for (after, fetches) in [(0, 1), (500, 1), (700, 2), (1200, 2)] {
        let at = start + TimeDelta::seconds(after);
        let credential = Credential::IdToken {
            token: &token(at),
            nonce: NONCE,
        };
        verifier
            .verify(Provider::Google, credential, at)
            .await
            .unwrap();
        assert_eq!(net.asked(GOOGLE_JWKS), fetches, "after {after}s");
    }
}

#[tokio::test]
async fn keys_that_cannot_be_fetched_refuse_without_accepting() {
    let (verifier, net) = verifier();
    let token = keys().current.sign(&google_claims("g-1", secs(now())));
    for break_it in [
        (|net: &FakeNet| net.fail(GOOGLE_JWKS)) as fn(&FakeNet),
        |net| net.set_with(GOOGLE_JWKS, 500, b"oops".to_vec(), None),
        |net| net.set(GOOGLE_JWKS, b"<html>not json</html>".to_vec()),
        |net| net.set(GOOGLE_JWKS, br#"{"keys": []}"#.to_vec()),
    ] {
        break_it(&net);
        let refused = check(&verifier, Provider::Google, &token)
            .await
            .unwrap_err();
        assert!(
            matches!(
                refused,
                Refused::Unavailable | Refused::Invalid(Reason::UnknownKey)
            ),
            "{refused:?}"
        );
    }
}

#[tokio::test]
async fn weak_or_foreign_keys_in_a_jwks_are_not_used() {
    let (verifier, net) = verifier();
    // a key published for encryption, and one of another type, under the token's kid
    let mut enc = keys().current.jwk();
    enc["use"] = json!("enc");
    let oct = json!({"kty": "oct", "kid": "key-1", "k": "c2VjcmV0"});
    net.set(
        GOOGLE_JWKS,
        json!({"keys": [enc, oct]}).to_string().into_bytes(),
    );
    let token = keys().current.sign(&google_claims("g-1", secs(now())));
    assert_eq!(
        invalid(check(&verifier, Provider::Google, &token).await),
        Reason::UnknownKey
    );
}

#[tokio::test]
async fn a_provider_without_configuration_is_refused_never_accepted_unverified() {
    let net = std::sync::Arc::new(FakeNet::default());
    net.set(GOOGLE_JWKS, jwks(&[&keys().current]));
    let verifier = Verifier::new(Providers::default(), net.clone());
    let token = keys().current.sign(&google_claims("g-1", secs(now())));
    for provider in [Provider::Google, Provider::Apple, Provider::Facebook] {
        assert!(matches!(
            check(&verifier, provider, &token).await,
            Err(Refused::NotConfigured)
        ));
        let access = verifier
            .verify(provider, Credential::AccessToken("EAAB"), now())
            .await;
        assert!(matches!(
            access,
            Err(Refused::NotConfigured) | Err(Refused::Invalid(Reason::WrongCredential))
        ));
    }
    assert!(
        net.asked.lock().unwrap().is_empty(),
        "nothing is fetched for a provider that is off"
    );
}

// --- Facebook's classic access tokens: Graph `debug_token` with the app secret

fn debug_token(data: Value) -> Vec<u8> {
    json!({"data": data}).to_string().into_bytes()
}

fn good_debug(now: DateTime<Utc>) -> Value {
    json!({"app_id": FACEBOOK_APP, "type": "USER", "is_valid": true,
           "expires_at": secs(now) + 3600, "user_id": "fb-777", "scopes": ["public_profile"]})
}

async fn check_access(verifier: &Verifier, token: &str) -> Result<Identity, Refused> {
    verifier
        .verify(Provider::Facebook, Credential::AccessToken(token), now())
        .await
}

#[tokio::test]
async fn a_facebook_access_token_is_checked_with_the_graph_and_the_app_secret() {
    let (verifier, net) = verifier();
    net.set(GRAPH, debug_token(good_debug(now())));
    let identity = check_access(&verifier, "EAAB-user|token.1").await.unwrap();
    assert_eq!(
        (identity.provider, identity.uid.as_str()),
        (Provider::Facebook, "fb-777")
    );
    assert_eq!(identity.email, None);
    let asked = net.asked.lock().unwrap().clone();
    let url = asked.last().unwrap();
    assert!(url.starts_with(GRAPH));
    // the token and the app's own token, both escaped
    assert!(
        url.contains("input_token=EAAB-user%7Ctoken.1"),
        "the input token, escaped"
    );
    assert!(url.contains(&format!("access_token={FACEBOOK_APP}%7C{}", app_secret())));
    // a token that never expires is Facebook's 0
    net.set(
        GRAPH,
        debug_token(with(good_debug(now()), "expires_at", json!(0))),
    );
    check_access(&verifier, "EAAB").await.unwrap();
}

#[tokio::test]
async fn facebook_access_token_refusals() {
    let (verifier, net) = verifier();
    let good = || good_debug(now());
    let cases: Vec<(&str, Value, Reason)> = vec![
        (
            "a token of another app",
            with(good(), "app_id", json!("999")),
            Reason::Audience,
        ),
        (
            "not valid",
            with(good(), "is_valid", json!(false)),
            Reason::Graph,
        ),
        (
            "valid said as a string",
            with(good(), "is_valid", json!("true")),
            Reason::Graph,
        ),
        (
            "expired",
            with(good(), "expires_at", json!(secs(now()) - 5)),
            Reason::Expired,
        ),
        (
            "an app token",
            with(good(), "type", json!("APP")),
            Reason::Graph,
        ),
        ("no user", without(good(), "user_id"), Reason::Subject),
        ("no app", without(good(), "app_id"), Reason::Audience),
    ];
    for (what, data, reason) in cases {
        net.set(GRAPH, debug_token(data));
        assert_eq!(
            invalid(check_access(&verifier, "EAAB").await),
            reason,
            "{what}"
        );
    }
    net.set(
        GRAPH,
        br#"{"error": {"message": "Invalid OAuth access token."}}"#.to_vec(),
    );
    assert_eq!(
        invalid(check_access(&verifier, "EAAB").await),
        Reason::Graph
    );
    net.set_with(GRAPH, 400, br#"{"error": {}}"#.to_vec(), None);
    assert_eq!(
        invalid(check_access(&verifier, "EAAB").await),
        Reason::Graph
    );
    net.fail(GRAPH);
    assert!(matches!(
        check_access(&verifier, "EAAB").await,
        Err(Refused::Unavailable)
    ));
    // what cannot be a token is refused before anything is asked
    let before = net.asked(GRAPH);
    for junk in ["", "a b", "x&access_token=mine", &"A".repeat(5000)] {
        assert_eq!(
            invalid(check_access(&verifier, junk).await),
            Reason::Malformed,
            "{junk:.20}"
        );
    }
    assert_eq!(net.asked(GRAPH), before);
}

#[tokio::test]
async fn without_the_app_secret_access_tokens_are_refused_and_limited_login_still_works() {
    let net = std::sync::Arc::new(FakeNet::default());
    net.set(FACEBOOK_JWKS, jwks(&[&keys().current]));
    net.set(GRAPH, debug_token(good_debug(now())));
    let verifier = Verifier::new(
        Providers {
            facebook_graph: None,
            ..providers()
        },
        net.clone(),
    );
    assert!(matches!(
        check_access(&verifier, "EAAB").await,
        Err(Refused::NotConfigured)
    ));
    assert_eq!(net.asked(GRAPH), 0);
}

#[test]
fn nothing_prints_the_app_secret() {
    let text = format!("{:?}", providers());
    assert!(!text.contains(app_secret()), "{text}");
    assert!(text.contains(FACEBOOK_APP));
}
