//! Who a provider says the user is: Google, Apple and Facebook tokens, verified.
//!
//! - **OIDC ID tokens** (Google, Apple, Facebook Limited Login) are JWTs: the signature is checked
//!   against the provider's published keys (its JWKS, fetched over HTTPS, cached per provider,
//!   refetched when a token names a key the cache does not have, at most once a minute per
//!   provider), then `iss`, `aud` (one of our client ids, and no other audience), `exp`,
//!   `iat`/`nbf`, that it was issued in the last 10 minutes, `nonce`, and that it was not
//!   accepted before (a token signs in once). Only RS256 is accepted, whatever the token's
//!   header asks for: `none`, and HS256 keyed with the public key, are refused before any key is
//!   used.
//! - **Facebook's classic access tokens** (the web and Android SDKs) are opaque: Facebook's Graph
//!   `debug_token` is asked, with the app's own token (id and secret), whether the token is valid,
//!   for our app, of a user, and not expired.
//!
//! The nonce: the front makes a random nonce per sign-in, gives the provider its SHA-256 (hex) and
//! sends the nonce itself with the token; the token's `nonce` claim must be that hash. A token
//! that leaks without the nonce it was asked with is of no use here.
//!
//! The network is one trait, [`Fetch`]: the service gives [`HttpsFetch`], the tests a fake, so
//! every test runs offline against keys it generated. The clock is a parameter. A provider
//! without configuration is [`Refused::NotConfigured`]: nothing is fetched, nothing is accepted.
//! Neither a token, a nonce nor the app secret is ever logged; [`Reason`] is what the log gets.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, TimeDelta, Utc};
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::config::ConfigError;

pub const GOOGLE_ISSUERS: [&str; 2] = ["https://accounts.google.com", "accounts.google.com"];
pub const GOOGLE_JWKS_URL: &str = "https://www.googleapis.com/oauth2/v3/certs";
pub const APPLE_ISSUER: &str = "https://appleid.apple.com";
pub const APPLE_JWKS_URL: &str = "https://appleid.apple.com/auth/keys";
/// Facebook Limited Login (its documentation; check both when the app is configured).
pub const FACEBOOK_ISSUERS: [&str; 2] =
    ["https://www.facebook.com", "https://limited.facebook.com"];
pub const FACEBOOK_JWKS_URL: &str = "https://limited.facebook.com/.well-known/oauth/openid/jwks/";
pub const FACEBOOK_DEBUG_TOKEN_URL: &str = "https://graph.facebook.com/debug_token";

/// A fetched key set is used this long when the provider names no `max-age`,
const DEFAULT_KEYS_TTL: TimeDelta = TimeDelta::hours(1);
/// and a `max-age` it names is kept within these bounds.
const MIN_KEYS_TTL: TimeDelta = TimeDelta::minutes(5);
const MAX_KEYS_TTL: TimeDelta = TimeDelta::hours(24);
/// A token naming a key the cache does not have makes the keys be fetched again (a rotation),
/// but not more often than this: made-up key ids cannot make the service hammer the provider.
const MIN_REFETCH: TimeDelta = TimeDelta::seconds(60);
/// After a fetch that failed, the next one waits this long.
const FAILED_FETCH_PAUSE: TimeDelta = TimeDelta::seconds(10);
/// Clock skew allowed on `exp`, `nbf` and `iat`.
const LEEWAY_SECS: i64 = 60;
/// An ID token is used right after the provider made it: one whose `iat` is older than this
/// (10 minutes, plus the skew) is refused, whatever its `exp` says. A token without `iat` is
/// refused too (all three providers set it).
pub const MAX_TOKEN_AGE_SECS: i64 = 10 * 60;
/// ID tokens remembered as used, at most. Only tokens that passed every check are remembered,
/// each until its `exp`, so this many valid sign-ins within a token's life are needed to fill
/// it; a full memory refuses new sign-ins (503) rather than forget a used token.
pub const MAX_REMEMBERED_TOKENS: usize = 200_000;
const NONCE_CHARS: std::ops::RangeInclusive<usize> = 16..=200;
/// allauth's `SocialAccount.uid` holds 191 characters.
const MAX_UID_CHARS: usize = 191;
const MAX_ID_TOKEN_BYTES: usize = 8 * 1024;
const MAX_ACCESS_TOKEN_BYTES: usize = 1024;
/// RSA keys shorter than this are not used.
const MIN_RSA_MODULUS_BYTES: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Provider {
    Google,
    Apple,
    Facebook,
    /// The test identity provider of the fronts' end-to-end tests. Only in test builds
    /// (`--features test-idp`): a release build has no such provider.
    #[cfg(feature = "test-idp")]
    Test,
}

impl Provider {
    /// The provider's id, as allauth stores it in `SocialAccount.provider`.
    pub fn as_str(self) -> &'static str {
        match self {
            Provider::Google => "google",
            Provider::Apple => "apple",
            Provider::Facebook => "facebook",
            #[cfg(feature = "test-idp")]
            Provider::Test => "test",
        }
    }

    pub fn parse(text: &str) -> Option<Provider> {
        match text {
            "google" => Some(Provider::Google),
            "apple" => Some(Provider::Apple),
            "facebook" => Some(Provider::Facebook),
            #[cfg(feature = "test-idp")]
            "test" => Some(Provider::Test),
            _ => None,
        }
    }
}

/// What an ID token of a provider must say, and where its keys are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Oidc {
    pub issuers: Vec<String>,
    /// Our client ids at the provider: the token's audience must be one of them.
    pub audiences: Vec<String>,
    pub jwks_url: String,
}

/// Facebook's Graph, for access tokens.
#[derive(Clone, PartialEq, Eq)]
pub struct Graph {
    pub app_id: String,
    /// Never logged (see the `Debug` impl), never answered.
    pub app_secret: String,
    pub debug_token_url: String,
}

impl fmt::Debug for Graph {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Graph")
            .field("app_id", &self.app_id)
            .field("app_secret", &"<redacted>")
            .field("debug_token_url", &self.debug_token_url)
            .finish()
    }
}

/// The public ids the fronts need to start a sign-in (`GET /auth/config`). Nothing secret.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PublicIds {
    pub google_web_client_id: Option<String>,
    pub google_ios_client_id: Option<String>,
    pub apple_services_id: Option<String>,
    pub apple_bundle_id: Option<String>,
    pub facebook_app_id: Option<String>,
    #[cfg(feature = "test-idp")]
    pub test_client_id: Option<String>,
}

/// The providers' configuration; `None` is "not configured".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Providers {
    pub google: Option<Oidc>,
    pub apple: Option<Oidc>,
    /// Facebook Limited Login (iOS): ID tokens.
    pub facebook: Option<Oidc>,
    /// Facebook's access tokens (web, Android): needs the app secret.
    pub facebook_graph: Option<Graph>,
    #[cfg(feature = "test-idp")]
    pub test: Option<Oidc>,
    pub public: PublicIds,
}

impl Providers {
    /// From the environment (`.env.example`): `GOOGLE_WEB_CLIENT_ID`, `GOOGLE_IOS_CLIENT_ID`,
    /// `APPLE_SERVICES_ID`, `APPLE_BUNDLE_ID`, `FACEBOOK_APP_ID` with `FACEBOOK_APP_SECRET`.
    /// A provider none of whose variables is set is not configured.
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Providers, ConfigError> {
        let id = |name: &'static str| -> Result<Option<String>, ConfigError> {
            match get(name).map(|v| v.trim().to_owned()) {
                Some(v)
                    if v.chars()
                        .any(|c| c.is_whitespace() || c.is_control() || c == ',') =>
                {
                    Err(ConfigError::Invalid {
                        name,
                        problem: "expected one id, without spaces or commas".into(),
                    })
                }
                other => Ok(other),
            }
        };
        let some = |ids: [&Option<String>; 2]| -> Vec<String> {
            ids.into_iter().flatten().cloned().collect()
        };
        let oidc = |audiences: Vec<String>, issuers: &[&str], jwks_url: &str| {
            (!audiences.is_empty()).then(|| Oidc {
                issuers: issuers.iter().map(|i| (*i).to_owned()).collect(),
                audiences,
                jwks_url: jwks_url.to_owned(),
            })
        };

        let public = PublicIds {
            google_web_client_id: id("GOOGLE_WEB_CLIENT_ID")?,
            google_ios_client_id: id("GOOGLE_IOS_CLIENT_ID")?,
            apple_services_id: id("APPLE_SERVICES_ID")?,
            apple_bundle_id: id("APPLE_BUNDLE_ID")?,
            facebook_app_id: id("FACEBOOK_APP_ID")?,
            #[cfg(feature = "test-idp")]
            test_client_id: id("TEST_IDP_CLIENT_ID")?,
        };
        let app_secret = id("FACEBOOK_APP_SECRET")?;
        let facebook_graph = match (&public.facebook_app_id, app_secret) {
            (Some(app_id), Some(app_secret)) => Some(Graph {
                app_id: app_id.clone(),
                app_secret,
                debug_token_url: FACEBOOK_DEBUG_TOKEN_URL.to_owned(),
            }),
            (None, None) => None,
            _ => {
                return Err(ConfigError::Invalid {
                    name: "FACEBOOK_APP_ID",
                    problem: "set FACEBOOK_APP_ID and FACEBOOK_APP_SECRET together, or neither"
                        .into(),
                });
            }
        };
        Ok(Providers {
            google: oidc(
                some([&public.google_web_client_id, &public.google_ios_client_id]),
                &GOOGLE_ISSUERS,
                GOOGLE_JWKS_URL,
            ),
            apple: oidc(
                some([&public.apple_services_id, &public.apple_bundle_id]),
                &[APPLE_ISSUER],
                APPLE_JWKS_URL,
            ),
            facebook: oidc(
                some([&public.facebook_app_id, &None]),
                &FACEBOOK_ISSUERS,
                FACEBOOK_JWKS_URL,
            ),
            facebook_graph,
            #[cfg(feature = "test-idp")]
            test: test_idp(&get, &public)?,
            public,
        })
    }

    /// Whether `provider` can sign anybody in.
    pub fn configured(&self, provider: Provider) -> bool {
        match provider {
            Provider::Google => self.google.is_some(),
            Provider::Apple => self.apple.is_some(),
            Provider::Facebook => self.facebook.is_some() || self.facebook_graph.is_some(),
            #[cfg(feature = "test-idp")]
            Provider::Test => self.test.is_some(),
        }
    }

    fn oidc(&self, provider: Provider) -> Option<&Oidc> {
        match provider {
            Provider::Google => self.google.as_ref(),
            Provider::Apple => self.apple.as_ref(),
            Provider::Facebook => self.facebook.as_ref(),
            #[cfg(feature = "test-idp")]
            Provider::Test => self.test.as_ref(),
        }
    }
}

/// The test identity provider (test builds only): `TEST_IDP_ISSUER`, `TEST_IDP_JWKS_URL`,
/// `TEST_IDP_CLIENT_ID`, all three or none. Its keys may only be on this machine.
#[cfg(feature = "test-idp")]
fn test_idp(
    get: &impl Fn(&str) -> Option<String>,
    public: &PublicIds,
) -> Result<Option<Oidc>, ConfigError> {
    let invalid = |problem: &str| ConfigError::Invalid {
        name: "TEST_IDP_JWKS_URL",
        problem: problem.into(),
    };
    match (
        get("TEST_IDP_ISSUER"),
        get("TEST_IDP_JWKS_URL"),
        &public.test_client_id,
    ) {
        (None, None, None) => Ok(None),
        (Some(issuer), Some(jwks_url), Some(client_id)) => {
            if !is_loopback_http(&jwks_url) {
                return Err(invalid(
                    "the test provider's keys must be on http://127.0.0.1",
                ));
            }
            Ok(Some(Oidc {
                issuers: vec![issuer.trim().to_owned()],
                audiences: vec![client_id.clone()],
                jwks_url: jwks_url.trim().to_owned(),
            }))
        }
        _ => Err(invalid(
            "set TEST_IDP_ISSUER, TEST_IDP_JWKS_URL and TEST_IDP_CLIENT_ID together, or none",
        )),
    }
}

#[cfg(feature = "test-idp")]
fn is_loopback_http(url: &str) -> bool {
    url.trim()
        .strip_prefix("http://127.0.0.1:")
        .is_some_and(|rest| {
            rest.split('/')
                .next()
                .is_some_and(|p| p.parse::<u16>().is_ok())
        })
}

/// An HTTP answer, as much of it as the verifier reads.
pub struct Fetched {
    pub status: u16,
    pub body: Vec<u8>,
    /// `Cache-Control: max-age`, when the answer names one.
    pub max_age: Option<Duration>,
}

/// The request did not get an answer. Carries nothing: a URL may hold the app secret.
#[derive(Debug)]
pub struct FetchFailed;

/// The verifier's whole network: one GET. An implementation must not log the URL (the Graph's
/// carries the app secret and the user's token).
pub trait Fetch: Send + Sync + 'static {
    fn get<'a>(
        &'a self,
        url: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Fetched, FetchFailed>> + Send + 'a>>;
}

/// The credential a front got from a provider's SDK.
#[derive(Clone, Copy)]
pub enum Credential<'a> {
    /// An OIDC ID token, and the nonce of this sign-in (whose SHA-256 the token must carry).
    IdToken { token: &'a str, nonce: &'a str },
    /// A Facebook access token.
    AccessToken(&'a str),
}

/// A verified identity. `uid` with the provider is who the user is; the rest is contact data and
/// never decides which user it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub provider: Provider,
    pub uid: String,
    pub email: Option<String>,
    pub first_name: String,
    pub last_name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The provider (or this kind of credential for it) has no configuration.
    NotConfigured,
    /// The credential is not acceptable; the reason is for the log only.
    Invalid(Reason),
    /// The provider's keys or its Graph could not be asked: try again later. Never an acceptance.
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Malformed,
    /// Not RS256.
    Algorithm,
    /// The provider publishes no usable key under the token's `kid`.
    UnknownKey,
    Signature,
    Issuer,
    Audience,
    Expired,
    NotYetValid,
    Nonce,
    Subject,
    /// This kind of credential is not one the provider gives.
    WrongCredential,
    /// Issued more than [`MAX_TOKEN_AGE_SECS`] ago, or it does not say when.
    TooOld,
    /// This token was accepted before: a provider's ID token signs in once.
    Replayed,
    /// Facebook's Graph says the access token is not a valid user token.
    Graph,
}

/// What an ID token's `nonce` claim must be for the sign-in's `nonce`: its SHA-256, in hex.
pub fn nonce_claim(nonce: &str) -> String {
    hex::encode(Sha256::digest(nonce.as_bytes()))
}

struct KeySet {
    keys: HashMap<String, DecodingKey>,
    fetched: DateTime<Utc>,
    fresh_until: DateTime<Utc>,
}

/// One provider's keys. The cache is read and written under a short lock that is never held
/// across the network; `fetching` lets one fetch at a time run for this provider, and only
/// those who need that fetch wait for it. Another provider has its own, so a slow or failing
/// provider delays nobody else, and a sign-in whose key is cached waits for nothing.
#[derive(Default)]
struct ProviderKeys {
    cache: std::sync::Mutex<KeyCache>,
    fetching: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct KeyCache {
    set: Option<KeySet>,
    failed: Option<DateTime<Utc>>,
}

enum Cached {
    Key(DecodingKey),
    Refused(Refused),
    /// Not in a fresh set, and a fetch is allowed now.
    Fetch,
}

impl KeyCache {
    fn look(&self, kid: &str, now: DateTime<Utc>) -> Cached {
        if let Some(set) = &self.set
            && now >= set.fetched
            && now < set.fresh_until
        {
            if let Some(key) = set.keys.get(kid) {
                return Cached::Key(key.clone());
            }
            // an unknown kid: the provider may have rotated, but it is asked at most once per
            // MIN_REFETCH (per provider), whatever kids are made up
            if now - set.fetched < MIN_REFETCH {
                return Cached::Refused(Refused::Invalid(Reason::UnknownKey));
            }
        }
        if self
            .failed
            .is_some_and(|at| now >= at && now - at < FAILED_FETCH_PAUSE)
        {
            return Cached::Refused(Refused::Unavailable);
        }
        Cached::Fetch
    }
}

pub struct Verifier {
    providers: Providers,
    fetch: Arc<dyn Fetch>,
    /// By JWKS URL; only the configured ones ever get an entry.
    keys: std::sync::Mutex<HashMap<String, Arc<ProviderKeys>>>,
    /// The ID tokens accepted, each until its expiry (seconds): see [`Verifier::first_use`].
    used: std::sync::Mutex<HashMap<[u8; 32], i64>>,
}

#[derive(Deserialize)]
struct TokenHeader {
    alg: String,
    #[serde(default)]
    kid: Option<String>,
}

#[derive(Deserialize)]
struct Claims {
    #[serde(default)]
    iss: Option<String>,
    #[serde(default)]
    aud: Option<Value>,
    #[serde(default)]
    sub: Option<String>,
    #[serde(default)]
    exp: Option<f64>,
    #[serde(default)]
    iat: Option<f64>,
    #[serde(default)]
    nbf: Option<f64>,
    #[serde(default)]
    nonce: Option<String>,
    #[serde(default)]
    jti: Option<String>,
    /// Contact data only. `email_verified` is deliberately not read: nothing is ever found,
    /// linked or decided by an email here, verified or not (`auth/social.rs`); before anything
    /// is (a mail to this address, say), store it only when the provider says it is verified.
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    given_name: Option<String>,
    #[serde(default)]
    family_name: Option<String>,
}

#[derive(Deserialize)]
struct Jwk {
    kty: String,
    #[serde(default)]
    kid: Option<String>,
    #[serde(default, rename = "use")]
    usage: Option<String>,
    #[serde(default)]
    alg: Option<String>,
    #[serde(default)]
    n: Option<String>,
    #[serde(default)]
    e: Option<String>,
}

#[derive(Deserialize)]
struct JwkSet {
    keys: Vec<Value>,
}

impl Verifier {
    pub fn new(providers: Providers, fetch: Arc<dyn Fetch>) -> Verifier {
        Verifier {
            providers,
            fetch,
            keys: std::sync::Mutex::default(),
            used: std::sync::Mutex::default(),
        }
    }

    pub fn providers(&self) -> &Providers {
        &self.providers
    }

    /// The identity `credential` proves at `now`, or why not.
    pub async fn verify(
        &self,
        provider: Provider,
        credential: Credential<'_>,
        now: DateTime<Utc>,
    ) -> Result<Identity, Refused> {
        if !self.providers.configured(provider) {
            return Err(Refused::NotConfigured);
        }
        match credential {
            Credential::IdToken { token, nonce } => {
                let oidc = self
                    .providers
                    .oidc(provider)
                    .ok_or(Refused::NotConfigured)?;
                self.id_token(provider, oidc, token, nonce, now).await
            }
            Credential::AccessToken(token) => {
                if provider != Provider::Facebook {
                    return Err(Refused::Invalid(Reason::WrongCredential));
                }
                let graph = self
                    .providers
                    .facebook_graph
                    .as_ref()
                    .ok_or(Refused::NotConfigured)?;
                self.facebook_access_token(graph, token, now).await
            }
        }
    }

    async fn id_token(
        &self,
        provider: Provider,
        oidc: &Oidc,
        token: &str,
        nonce: &str,
        now: DateTime<Utc>,
    ) -> Result<Identity, Refused> {
        let invalid = |reason| Refused::Invalid(reason);
        if !NONCE_CHARS.contains(&nonce.chars().count()) {
            return Err(invalid(Reason::Nonce));
        }
        if token.is_empty() || token.len() > MAX_ID_TOKEN_BYTES {
            return Err(invalid(Reason::Malformed));
        }
        // The header, read by us: the algorithm is ours to choose, never the token's.
        let mut parts = token.split('.');
        let (Some(header), Some(_), Some(_), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err(invalid(Reason::Malformed));
        };
        let header: TokenHeader = URL_SAFE_NO_PAD
            .decode(header)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .ok_or(invalid(Reason::Malformed))?;
        if header.alg != "RS256" {
            return Err(invalid(Reason::Algorithm));
        }
        let kid = header
            .kid
            .filter(|kid| !kid.is_empty() && kid.len() <= 200)
            .ok_or(invalid(Reason::UnknownKey))?;
        let key = self.key(&oidc.jwks_url, &kid, now).await?;

        // The signature. Everything about the claims is checked below, against `now`.
        let mut validation = Validation::new(Algorithm::RS256);
        validation.required_spec_claims.clear();
        validation.validate_exp = false;
        validation.validate_nbf = false;
        validation.validate_aud = false;
        let claims: Claims = match jsonwebtoken::decode(token, &key, &validation) {
            Ok(data) => data.claims,
            Err(error) => {
                use jsonwebtoken::errors::ErrorKind;
                return Err(invalid(match error.kind() {
                    ErrorKind::InvalidSignature => Reason::Signature,
                    ErrorKind::InvalidAlgorithm => Reason::Algorithm,
                    _ => Reason::Malformed,
                }));
            }
        };

        if !claims
            .iss
            .as_ref()
            .is_some_and(|iss| oidc.issuers.contains(iss))
        {
            return Err(invalid(Reason::Issuer));
        }
        // One audience, ours. A token made for several audiences is not made for us alone.
        let audience = match &claims.aud {
            Some(Value::String(aud)) => Some(aud),
            Some(Value::Array(auds)) if auds.len() == 1 => match &auds[0] {
                Value::String(aud) => Some(aud),
                _ => None,
            },
            _ => None,
        };
        if !audience.is_some_and(|aud| oidc.audiences.contains(aud)) {
            return Err(invalid(Reason::Audience));
        }
        let at = now.timestamp() as f64;
        let leeway = LEEWAY_SECS as f64;
        if !claims.exp.is_some_and(|exp| at < exp + leeway) {
            return Err(invalid(Reason::Expired));
        }
        if claims.nbf.is_some_and(|nbf| at + leeway < nbf)
            || claims.iat.is_some_and(|iat| at + leeway < iat)
        {
            return Err(invalid(Reason::NotYetValid));
        }
        if !claims
            .iat
            .is_some_and(|iat| at - iat <= MAX_TOKEN_AGE_SECS as f64 + leeway)
        {
            return Err(invalid(Reason::TooOld));
        }
        let expected = nonce_claim(nonce);
        if !claims
            .nonce
            .as_ref()
            .is_some_and(|got| bool::from(got.as_bytes().ct_eq(expected.as_bytes())))
        {
            return Err(invalid(Reason::Nonce));
        }
        let uid = claims
            .sub
            .filter(|sub| acceptable_uid(sub))
            .ok_or(invalid(Reason::Subject))?;
        // Last, when everything else holds: this token signs in once. Whoever saw it on its
        // way (with its nonce) cannot use it again.
        let expires = claims.exp.unwrap_or(at) as i64 + LEEWAY_SECS;
        self.first_use(provider, claims.jti.as_deref(), token, expires, now)?;
        Ok(Identity {
            provider,
            uid,
            email: claims.email.and_then(contact_email),
            first_name: name(claims.given_name),
            last_name: name(claims.family_name),
        })
    }

    /// Remembers an accepted ID token until it expires, and refuses one remembered already.
    /// The token is known by its `jti` (signed, so not the sender's to change) or, without one,
    /// by its own hash. In memory: enough for one instance of the service; several instances
    /// need this in a store they share. Facebook's access tokens are not remembered: its SDK
    /// gives the same token again while it lives, so a second sign-in with it is ordinary.
    fn first_use(
        &self,
        provider: Provider,
        jti: Option<&str>,
        token: &str,
        expires: i64,
        now: DateTime<Utc>,
    ) -> Result<(), Refused> {
        let mut hasher = Sha256::new();
        hasher.update(provider.as_str().as_bytes());
        match jti.filter(|jti| !jti.is_empty()) {
            Some(jti) => hasher.update([b"\0jti\0", jti.as_bytes()].concat()),
            None => hasher.update([b"\0tok\0", token.as_bytes()].concat()),
        }
        let key: [u8; 32] = hasher.finalize().into();
        let mut used = self.used.lock().unwrap_or_else(|e| e.into_inner());
        if used.get(&key).is_some_and(|until| now.timestamp() < *until) {
            return Err(Refused::Invalid(Reason::Replayed));
        }
        if used.len() >= MAX_REMEMBERED_TOKENS {
            used.retain(|_, until| now.timestamp() < *until);
            if used.len() >= MAX_REMEMBERED_TOKENS {
                tracing::error!("the memory of used provider tokens is full");
                return Err(Refused::Unavailable);
            }
        }
        used.insert(key, expires);
        Ok(())
    }

    /// How many used tokens are remembered at `now` (the expired ones are dropped first).
    pub fn remembered(&self, now: DateTime<Utc>) -> usize {
        let mut used = self.used.lock().unwrap_or_else(|e| e.into_inner());
        used.retain(|_, until| now.timestamp() < *until);
        used.len()
    }

    /// The provider's key `kid`, from the cache or fetched.
    async fn key(
        &self,
        jwks_url: &str,
        kid: &str,
        now: DateTime<Utc>,
    ) -> Result<DecodingKey, Refused> {
        let provider = {
            let mut keys = self.keys.lock().unwrap_or_else(|e| e.into_inner());
            keys.entry(jwks_url.to_owned()).or_default().clone()
        };
        let look = || {
            let cache = provider.cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.look(kid, now)
        };
        match look() {
            Cached::Key(key) => return Ok(key),
            Cached::Refused(refused) => return Err(refused),
            Cached::Fetch => {}
        }
        // One fetch at a time for this provider; whoever waited looks again at what it brought.
        let _fetching = provider.fetching.lock().await;
        match look() {
            Cached::Key(key) => return Ok(key),
            Cached::Refused(refused) => return Err(refused),
            Cached::Fetch => {}
        }
        let fetched = self.fetch_keys(jwks_url, now).await;
        let mut cache = provider.cache.lock().unwrap_or_else(|e| e.into_inner());
        match fetched {
            Some(set) => {
                let key = set.keys.get(kid).cloned();
                cache.failed = None;
                cache.set = Some(set);
                key.ok_or(Refused::Invalid(Reason::UnknownKey))
            }
            None => {
                // What was cached is not used past its time: no keys, no sign-in.
                tracing::warn!("a provider's keys could not be fetched");
                cache.failed = Some(now);
                if cache.set.as_ref().is_some_and(|set| now >= set.fresh_until) {
                    cache.set = None;
                }
                Err(Refused::Unavailable)
            }
        }
    }

    async fn fetch_keys(&self, jwks_url: &str, now: DateTime<Utc>) -> Option<KeySet> {
        let fetched = self.fetch.get(jwks_url).await.ok()?;
        if fetched.status != 200 {
            return None;
        }
        let set: JwkSet = serde_json::from_slice(&fetched.body).ok()?;
        let keys = set
            .keys
            .into_iter()
            .filter_map(|jwk| serde_json::from_value::<Jwk>(jwk).ok())
            .filter_map(signing_key)
            .collect();
        let ttl = fetched
            .max_age
            .and_then(|age| TimeDelta::from_std(age).ok())
            .map_or(DEFAULT_KEYS_TTL, |age| {
                age.clamp(MIN_KEYS_TTL, MAX_KEYS_TTL)
            });
        Some(KeySet {
            keys,
            fetched: now,
            fresh_until: now + ttl,
        })
    }

    async fn facebook_access_token(
        &self,
        graph: &Graph,
        token: &str,
        now: DateTime<Utc>,
    ) -> Result<Identity, Refused> {
        let invalid = |reason| Refused::Invalid(reason);
        let plausible = !token.is_empty()
            && token.len() <= MAX_ACCESS_TOKEN_BYTES
            && token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.~|".contains(&b));
        if !plausible {
            return Err(invalid(Reason::Malformed));
        }
        let url = format!(
            "{}?input_token={}&access_token={}",
            graph.debug_token_url,
            percent_encode(token),
            percent_encode(&format!("{}|{}", graph.app_id, graph.app_secret)),
        );
        let fetched = self
            .fetch
            .get(&url)
            .await
            .map_err(|FetchFailed| Refused::Unavailable)?;
        if fetched.status >= 500 {
            return Err(Refused::Unavailable);
        }
        if fetched.status != 200 {
            return Err(invalid(Reason::Graph));
        }
        let body: Value =
            serde_json::from_slice(&fetched.body).map_err(|_| Refused::Unavailable)?;
        let data = body
            .get("data")
            .filter(|data| data.is_object())
            .ok_or(invalid(Reason::Graph))?;
        let text = |key: &str| match data.get(key) {
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Number(n)) => Some(n.to_string()),
            _ => None,
        };
        // Facebook answers with the app the token was made for: ours, or the token is another
        // app's and its user never chose to sign in here.
        if text("app_id").as_deref() != Some(graph.app_id.as_str()) {
            return Err(invalid(Reason::Audience));
        }
        if data.get("is_valid") != Some(&Value::Bool(true))
            || data.get("type").and_then(Value::as_str) != Some("USER")
        {
            return Err(invalid(Reason::Graph));
        }
        // 0: a token that does not expire.
        match data.get("expires_at").and_then(Value::as_i64) {
            Some(0) => {}
            Some(expires) if now.timestamp() < expires => {}
            _ => return Err(invalid(Reason::Expired)),
        }
        let uid = text("user_id")
            .filter(|uid| acceptable_uid(uid))
            .ok_or(invalid(Reason::Subject))?;
        Ok(Identity {
            provider: Provider::Facebook,
            uid,
            email: None,
            first_name: String::new(),
            last_name: String::new(),
        })
    }
}

/// A JWK as a key that may sign ID tokens: RSA, for signatures, RS256, long enough.
fn signing_key(jwk: Jwk) -> Option<(String, DecodingKey)> {
    if jwk.kty != "RSA"
        || jwk.usage.as_deref().is_some_and(|usage| usage != "sig")
        || jwk.alg.as_deref().is_some_and(|alg| alg != "RS256")
    {
        return None;
    }
    let (kid, n, e) = (jwk.kid?, jwk.n?, jwk.e?);
    let modulus = URL_SAFE_NO_PAD.decode(&n).ok()?;
    let significant = modulus.iter().skip_while(|b| **b == 0).count();
    if significant < MIN_RSA_MODULUS_BYTES {
        return None;
    }
    Some((kid, DecodingKey::from_rsa_components(&n, &e).ok()?))
}

fn acceptable_uid(uid: &str) -> bool {
    !uid.is_empty() && uid.chars().count() <= MAX_UID_CHARS && !uid.chars().any(char::is_control)
}

/// The provider's email as contact data: kept when it can be one, else left out.
fn contact_email(email: String) -> Option<String> {
    let email = email.trim();
    (email.len() <= 254
        && email.contains('@')
        && !email.chars().any(|c| c.is_whitespace() || c.is_control()))
    .then(|| email.to_owned())
}

/// A name for `auth_user.first_name` / `last_name` (150 characters), without control characters.
fn name(name: Option<String>) -> String {
    name.unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(150)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The service's network: HTTPS only, no redirects, a short timeout, a bounded body. It logs
/// nothing about a request.
pub struct HttpsFetch {
    client: reqwest::Client,
}

const FETCH_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_FETCHED_BYTES: usize = 256 * 1024;

impl HttpsFetch {
    pub fn new() -> Result<HttpsFetch, reqwest::Error> {
        let client = reqwest::Client::builder()
            .timeout(FETCH_TIMEOUT)
            .connect_timeout(FETCH_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("family-todo-api")
            .build()?;
        Ok(HttpsFetch { client })
    }

    fn allowed(url: &str) -> bool {
        #[cfg(feature = "test-idp")]
        if is_loopback_http(url) {
            return true;
        }
        url.starts_with("https://")
    }
}

impl Fetch for HttpsFetch {
    fn get<'a>(
        &'a self,
        url: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Fetched, FetchFailed>> + Send + 'a>> {
        Box::pin(async move {
            if !HttpsFetch::allowed(url) {
                return Err(FetchFailed);
            }
            // Errors are dropped, not logged: reqwest's name the URL.
            let mut response = self.client.get(url).send().await.map_err(|_| FetchFailed)?;
            let status = response.status().as_u16();
            let max_age = response
                .headers()
                .get(reqwest::header::CACHE_CONTROL)
                .and_then(|value| value.to_str().ok())
                .and_then(max_age);
            let mut body = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| FetchFailed)? {
                if body.len() + chunk.len() > MAX_FETCHED_BYTES {
                    return Err(FetchFailed);
                }
                body.extend_from_slice(&chunk);
            }
            Ok(Fetched {
                status,
                body,
                max_age,
            })
        })
    }
}

/// `max-age` of a `Cache-Control` value.
fn max_age(cache_control: &str) -> Option<Duration> {
    cache_control.split(',').find_map(|directive| {
        let seconds = directive.trim().strip_prefix("max-age=")?;
        seconds.trim().parse().ok().map(Duration::from_secs)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn providers(vars: &[(&str, &str)]) -> Result<Providers, ConfigError> {
        Providers::from_lookup(|name| {
            vars.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| (*v).to_owned())
        })
    }

    #[test]
    fn nothing_is_configured_by_default() {
        let none = providers(&[]).unwrap();
        assert_eq!(none, Providers::default());
        for provider in [Provider::Google, Provider::Apple, Provider::Facebook] {
            assert!(!none.configured(provider));
        }
    }

    #[test]
    fn each_provider_is_configured_by_its_own_ids() {
        let p = providers(&[
            ("GOOGLE_WEB_CLIENT_ID", "web.apps"),
            ("GOOGLE_IOS_CLIENT_ID", "ios.apps"),
        ])
        .unwrap();
        let google = p.google.clone().unwrap();
        assert_eq!(google.audiences, ["web.apps", "ios.apps"]);
        assert_eq!(google.jwks_url, GOOGLE_JWKS_URL);
        assert!(p.configured(Provider::Google) && !p.configured(Provider::Apple));

        let p = providers(&[("APPLE_BUNDLE_ID", "org.example.todo")]).unwrap();
        assert_eq!(p.apple.unwrap().audiences, ["org.example.todo"]);

        let p = providers(&[
            ("FACEBOOK_APP_ID", "123"),
            ("FACEBOOK_APP_SECRET", "s3cret-value"),
        ])
        .unwrap();
        assert_eq!(p.facebook.as_ref().unwrap().audiences, ["123"]);
        assert_eq!(p.facebook_graph.as_ref().unwrap().app_id, "123");
        assert!(!format!("{p:?}").contains("s3cret-value"));
    }

    #[test]
    fn half_a_facebook_configuration_and_ids_with_spaces_are_refused() {
        assert!(providers(&[("FACEBOOK_APP_ID", "123")]).is_err());
        assert!(providers(&[("FACEBOOK_APP_SECRET", "x")]).is_err());
        assert!(providers(&[("GOOGLE_WEB_CLIENT_ID", "a, b")]).is_err());
    }

    #[test]
    fn provider_names() {
        for provider in [Provider::Google, Provider::Apple, Provider::Facebook] {
            assert_eq!(Provider::parse(provider.as_str()), Some(provider));
        }
        assert_eq!(Provider::parse("Google"), None);
        assert_eq!(Provider::parse(""), None);
        #[cfg(not(feature = "test-idp"))]
        assert_eq!(
            Provider::parse("test"),
            None,
            "no test provider in a release build"
        );
    }

    #[cfg(feature = "test-idp")]
    #[test]
    fn the_test_provider_keeps_its_keys_on_this_machine() {
        let ok = [
            ("TEST_IDP_ISSUER", "http://127.0.0.1:9911"),
            ("TEST_IDP_JWKS_URL", "http://127.0.0.1:9911/jwks"),
            ("TEST_IDP_CLIENT_ID", "family-todo-tests"),
        ];
        assert!(providers(&ok).unwrap().configured(Provider::Test));
        assert!(providers(&ok[..2]).is_err());
        for elsewhere in [
            "https://idp.example.org/jwks",
            "http://127.0.0.1.evil.example/jwks",
            "http://localhost:1/jwks",
        ] {
            let mut vars = ok;
            vars[1].1 = elsewhere;
            assert!(providers(&vars).is_err(), "{elsewhere}");
        }
        assert!(HttpsFetch::allowed("http://127.0.0.1:9911/jwks"));
        assert!(!HttpsFetch::allowed("http://example.org/jwks"));
    }

    #[cfg(not(feature = "test-idp"))]
    #[test]
    fn only_https_is_fetched() {
        assert!(HttpsFetch::allowed(GOOGLE_JWKS_URL));
        assert!(!HttpsFetch::allowed("http://127.0.0.1:9911/jwks"));
        assert!(!HttpsFetch::allowed("file:///etc/passwd"));
    }

    #[test]
    fn cache_control_and_escaping() {
        assert_eq!(
            max_age("public, max-age=19204, must-revalidate"),
            Some(Duration::from_secs(19204))
        );
        assert_eq!(max_age("no-store"), None);
        assert_eq!(percent_encode("12|ab c&d=e"), "12%7Cab%20c%26d%3De");
    }
}
