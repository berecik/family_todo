//! A provider for the tests: RSA keys generated in this process, tokens signed with them, and a
//! fake of the only network the verifier has (its `Fetch`): the JWKS documents and Facebook's
//! Graph `debug_token`. Nothing here leaves the process.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use family_todo_api::auth::identity::{
    Fetch, FetchFailed, Fetched, Graph, Oidc, Providers, Verifier, nonce_claim,
};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use rsa::pkcs1::EncodeRsaPrivateKey;
use rsa::pkcs8::EncodePublicKey;
use rsa::traits::PublicKeyParts;
use serde_json::{Value, json};

pub const GOOGLE_JWKS: &str = "https://google.test/certs";
pub const APPLE_JWKS: &str = "https://apple.test/keys";
pub const FACEBOOK_JWKS: &str = "https://facebook.test/jwks";
pub const GRAPH: &str = "https://graph.test/debug_token";
pub const GOOGLE_ISS: &str = "https://accounts.google.com";
pub const APPLE_ISS: &str = "https://appleid.apple.com";
pub const FACEBOOK_ISS: &str = "https://www.facebook.com";
pub const GOOGLE_AUD: &str = "our-web.apps.googleusercontent.com";
pub const GOOGLE_IOS_AUD: &str = "our-ios.apps.googleusercontent.com";
pub const APPLE_AUD: &str = "org.example.todo.web";
pub const FACEBOOK_APP: &str = "1234567890";
/// Made up for the run; it must never appear in a log or an answer.
pub fn app_secret() -> &'static str {
    static SECRET: OnceLock<String> = OnceLock::new();
    SECRET.get_or_init(|| format!("fbsecret{}", crate::support::random_hex(12)))
}

pub struct TestKey {
    pub kid: String,
    private: rsa::RsaPrivateKey,
}

impl TestKey {
    fn generate(kid: &str) -> TestKey {
        let private = rsa::RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 2048).unwrap();
        TestKey {
            kid: kid.to_owned(),
            private,
        }
    }

    pub fn jwk(&self) -> Value {
        let public = self.private.to_public_key();
        json!({
            "kty": "RSA", "use": "sig", "alg": "RS256", "kid": self.kid,
            "n": URL_SAFE_NO_PAD.encode(public.n().to_bytes_be()),
            "e": URL_SAFE_NO_PAD.encode(public.e().to_bytes_be()),
        })
    }

    /// A token signed by this key (RS256), with this key's `kid`.
    pub fn sign(&self, claims: &Value) -> String {
        self.sign_as(&self.kid, claims)
    }

    pub fn sign_as(&self, kid: &str, claims: &Value) -> String {
        let der = self.private.to_pkcs1_der().unwrap();
        let mut header = Header::new(Algorithm::RS256);
        header.kid = Some(kid.to_owned());
        jsonwebtoken::encode(&header, claims, &EncodingKey::from_rsa_der(der.as_bytes())).unwrap()
    }

    /// A token signed by this key with a header of the caller's making (`jku`, `x5u`, ...).
    pub fn sign_with_header(&self, header: &Header, claims: &Value) -> String {
        let der = self.private.to_pkcs1_der().unwrap();
        jsonwebtoken::encode(header, claims, &EncodingKey::from_rsa_der(der.as_bytes())).unwrap()
    }

    /// The attack: an HS256 token whose HMAC key is this key's public key (PEM), which a verifier
    /// that lets the token choose its algorithm would accept.
    pub fn sign_hs256_with_the_public_key(&self, claims: &Value) -> String {
        let pem = self
            .private
            .to_public_key()
            .to_public_key_pem(rsa::pkcs8::LineEnding::LF)
            .unwrap();
        let mut header = Header::new(Algorithm::HS256);
        header.kid = Some(self.kid.clone());
        jsonwebtoken::encode(
            &header,
            claims,
            &EncodingKey::from_secret(pem.as_bytes()).unwrap(),
        )
        .unwrap()
    }
}

/// `{"alg": "none"}` and no signature.
pub fn unsigned(kid: &str, claims: &Value) -> String {
    let part = |v: &Value| URL_SAFE_NO_PAD.encode(v.to_string());
    format!(
        "{}.{}.",
        part(&json!({"alg": "none", "typ": "JWT", "kid": kid})),
        part(claims)
    )
}

/// Three keys, generated once per test run: the provider's current key, the one it rotates to,
/// and an attacker's own.
pub struct Keys {
    pub current: TestKey,
    pub next: TestKey,
    pub attacker: TestKey,
}

pub fn keys() -> &'static Keys {
    static KEYS: OnceLock<Keys> = OnceLock::new();
    KEYS.get_or_init(|| Keys {
        current: TestKey::generate("key-1"),
        next: TestKey::generate("key-2"),
        attacker: TestKey::generate("key-1"), // the same kid as the real key, on purpose
    })
}

pub fn jwks(keys: &[&TestKey]) -> Vec<u8> {
    json!({"keys": keys.iter().map(|k| k.jwk()).collect::<Vec<_>>()})
        .to_string()
        .into_bytes()
}

type Answer = Result<(u16, Vec<u8>, Option<Duration>), ()>;

/// The verifier's network: answers by URL (for the Graph: by the URL without its query), and
/// remembers what was asked.
#[derive(Default)]
pub struct FakeNet {
    answers: Mutex<HashMap<String, Answer>>,
    pub asked: Mutex<Vec<String>>,
}

impl FakeNet {
    pub fn set(&self, url: &str, body: Vec<u8>) {
        self.set_with(url, 200, body, None);
    }

    pub fn set_with(&self, url: &str, status: u16, body: Vec<u8>, max_age: Option<Duration>) {
        self.answers
            .lock()
            .unwrap()
            .insert(url.to_owned(), Ok((status, body, max_age)));
    }

    pub fn fail(&self, url: &str) {
        self.answers.lock().unwrap().insert(url.to_owned(), Err(()));
    }

    pub fn asked(&self, url: &str) -> usize {
        let asked = self.asked.lock().unwrap();
        asked
            .iter()
            .filter(|u| u.split('?').next() == Some(url))
            .count()
    }
}

impl Fetch for FakeNet {
    fn get<'a>(
        &'a self,
        url: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Fetched, FetchFailed>> + Send + 'a>> {
        Box::pin(async move {
            self.asked.lock().unwrap().push(url.to_owned());
            let key = url.split('?').next().unwrap();
            match self.answers.lock().unwrap().get(key) {
                Some(Ok((status, body, max_age))) => Ok(Fetched {
                    status: *status,
                    body: body.clone(),
                    max_age: *max_age,
                }),
                // a URL nobody set up is a network that does not answer
                Some(Err(())) | None => Err(FetchFailed),
            }
        })
    }
}

pub fn providers() -> Providers {
    Providers {
        google: Some(Oidc {
            issuers: vec![GOOGLE_ISS.into(), "accounts.google.com".into()],
            audiences: vec![GOOGLE_AUD.into(), GOOGLE_IOS_AUD.into()],
            jwks_url: GOOGLE_JWKS.into(),
        }),
        apple: Some(Oidc {
            issuers: vec![APPLE_ISS.into()],
            audiences: vec![APPLE_AUD.into()],
            jwks_url: APPLE_JWKS.into(),
        }),
        facebook: Some(Oidc {
            issuers: vec![FACEBOOK_ISS.into()],
            audiences: vec![FACEBOOK_APP.into()],
            jwks_url: FACEBOOK_JWKS.into(),
        }),
        facebook_graph: Some(Graph {
            app_id: FACEBOOK_APP.into(),
            app_secret: app_secret().into(),
            debug_token_url: GRAPH.into(),
        }),
        ..Providers::default()
    }
}

/// A verifier on a fake network where every provider publishes the current key.
pub fn verifier() -> (Arc<Verifier>, Arc<FakeNet>) {
    let net = Arc::new(FakeNet::default());
    for url in [GOOGLE_JWKS, APPLE_JWKS, FACEBOOK_JWKS] {
        net.set(url, jwks(&[&keys().current]));
    }
    (Arc::new(Verifier::new(providers(), net.clone())), net)
}

pub const NONCE: &str = "nonce-of-this-sign-in-0123456789";

/// The claims of a good Google token for `sub`, valid around `now` (seconds). Every call is
/// another token (its `jti`): a provider's token is accepted once.
pub fn google_claims(sub: &str, now: i64) -> Value {
    json!({
        "iss": GOOGLE_ISS, "aud": GOOGLE_AUD, "sub": sub, "jti": crate::support::random_hex(8),
        "iat": now - 10, "exp": now + 3600, "nonce": nonce_claim(NONCE),
        "email": format!("{sub}@example.org"), "email_verified": true,
        "given_name": "Greta", "family_name": "Example",
    })
}

pub fn with(mut claims: Value, key: &str, value: Value) -> Value {
    claims[key] = value;
    claims
}

pub fn without(mut claims: Value, key: &str) -> Value {
    claims.as_object_mut().unwrap().remove(key);
    claims
}
