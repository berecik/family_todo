//! The test harness: a fresh PostgreSQL database per test, cloned from a template that Django
//! migrated once; users, families, lists and todos created by Django (real Django hashes); the
//! router driven without a socket.
//!
//! The server is the repository's throw-away PostgreSQL (`make up`, 127.0.0.1:5455), or the one
//! of `TEST_POSTGRES_HOST`, `TEST_POSTGRES_PORT`, `TEST_POSTGRES_USER`, `TEST_POSTGRES_PASSWORD`
//! (CI). Deliberately not `POSTGRES_*`: a shell may point those at a real database.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use django_orm_bridge::remote::RemoteStore;
use django_orm_bridge::remote::protocol::PROTOCOL;
use django_orm_bridge::remote::transport::Transport;
use family_todo_api::config::RateLimit;
use family_todo_api::{AppState, Config, app};
use http_body_util::BodyExt;
use sea_orm::{ConnectionTrait, Database, DatabaseConnection};
use serde_json::{Value, json};
use tokio::sync::{Mutex, OnceCell};
use tower::ServiceExt;

struct Server {
    host: String,
    port: String,
    user: String,
    password: String,
}

fn server() -> Server {
    let var =
        |name: &str, default: &str| std::env::var(name).unwrap_or_else(|_| default.to_owned());
    Server {
        host: var("TEST_POSTGRES_HOST", "127.0.0.1"),
        port: var("TEST_POSTGRES_PORT", "5455"),
        user: var("TEST_POSTGRES_USER", "postgres"),
        password: var("TEST_POSTGRES_PASSWORD", "postgres"),
    }
}

pub fn database_url(name: &str) -> String {
    let s = server();
    format!(
        "postgres://{}:{}@{}:{}/{name}",
        s.user, s.password, s.host, s.port
    )
}

async fn admin() -> DatabaseConnection {
    let mut options = sea_orm::ConnectOptions::new(database_url("postgres"));
    options.sqlx_logging(false).max_connections(1);
    Database::connect(options)
        .await
        .expect("cannot reach the test PostgreSQL: run `make up` (127.0.0.1:5455)")
}

pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).unwrap();
    hex::encode(buf)
}

/// A password made up for one test; never a constant.
pub fn new_password() -> String {
    format!("Pw-{}", random_hex(12))
}

fn backend_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../backend")
}

/// `uv run python manage.py <args>` in `backend/` on the database `db`; its stdout.
pub async fn manage(db: &str, args: &[&str], env: &[(&str, &str)]) -> String {
    let s = server();
    let output = tokio::process::Command::new("uv")
        .args(["run", "--quiet", "python", "manage.py"])
        .args(args)
        .current_dir(backend_dir())
        .env_remove("VIRTUAL_ENV")
        .env("DEBUG", "1")
        .env("POSTGRES_DB", db)
        .env("POSTGRES_HOST", &s.host)
        .env("POSTGRES_PORT", &s.port)
        .env("POSTGRES_USER", &s.user)
        .env("POSTGRES_PASSWORD", &s.password)
        .envs(env.iter().copied())
        .output()
        .await
        .expect("cannot run uv: is it installed?");
    assert!(
        output.status.success(),
        "manage.py {args:?} failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

/// The template database, migrated by Django once per migration state and reused by later runs:
/// its name carries the hash of the migrations the models were generated from.
async fn template() -> &'static str {
    static TEMPLATE: OnceCell<String> = OnceCell::const_new();
    TEMPLATE
        .get_or_init(|| async {
            let name = format!(
                "family_todo_template_{}",
                &family_todo_models::SCHEMA_VERSION.hash[..16]
            );
            let admin = admin().await;
            if database_exists(&admin, &name).await {
                return name;
            }
            // The migrations changed: the templates of other migration states go.
            let stale = admin
                .query_all(sea_orm::Statement::from_string(
                    sea_orm::DatabaseBackend::Postgres,
                    "SELECT datname FROM pg_database WHERE datname LIKE 'family\\_todo\\_template\\_%'",
                ))
                .await
                .unwrap();
            for row in stale {
                let old: String = row.try_get("", "datname").unwrap();
                if old != name {
                    let _ = admin
                        .execute_unprepared(&format!("DROP DATABASE IF EXISTS {old} WITH (FORCE)"))
                        .await;
                }
            }
            // Migrate under another name and rename when done, so a template is never half made.
            let building = format!("family_todo_build_{}", random_hex(6));
            admin
                .execute_unprepared(&format!("CREATE DATABASE {building}"))
                .await
                .unwrap();
            manage(&building, &["migrate", "--no-input"], &[]).await;
            let renamed = admin
                .execute_unprepared(&format!("ALTER DATABASE {building} RENAME TO {name}"))
                .await;
            if renamed.is_err() {
                // another test run made it in the meantime
                admin
                    .execute_unprepared(&format!("DROP DATABASE {building} WITH (FORCE)"))
                    .await
                    .unwrap();
            }
            name
        })
        .await
}

async fn database_exists(admin: &DatabaseConnection, name: &str) -> bool {
    let row = admin
        .query_one(sea_orm::Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT 1 FROM pg_database WHERE datname = $1",
            [name.into()],
        ))
        .await
        .unwrap();
    row.is_some()
}

/// A database of one test, dropped when the value is.
pub struct TestDb {
    pub name: String,
}

impl TestDb {
    /// A copy of the migrated template.
    pub async fn migrated() -> TestDb {
        // PostgreSQL refuses to copy a template while another copy of it is being made.
        static CLONING: Mutex<()> = Mutex::const_new(());
        let template = template().await;
        let name = format!("family_todo_test_{}", random_hex(6));
        let admin = admin().await;
        let _guard = CLONING.lock().await;
        let mut tries = 0;
        loop {
            match admin
                .execute_unprepared(&format!("CREATE DATABASE {name} TEMPLATE {template}"))
                .await
            {
                Ok(_) => break,
                Err(error)
                    if tries < 20
                        && error.to_string().contains("being accessed by other users") =>
                {
                    tries += 1;
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                Err(error) => panic!("cannot copy the template database: {error}"),
            }
        }
        TestDb { name }
    }

    /// An empty database: Django never migrated it.
    pub async fn empty() -> TestDb {
        let name = format!("family_todo_test_{}", random_hex(6));
        admin()
            .await
            .execute_unprepared(&format!("CREATE DATABASE {name}"))
            .await
            .unwrap();
        TestDb { name }
    }

    pub fn url(&self) -> String {
        database_url(&self.name)
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        let name = self.name.clone();
        // Drop runs outside any runtime that could still await: use a thread with its own.
        let _ = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let _ = admin()
                    .await
                    .execute_unprepared(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))
                    .await;
            });
        })
        .join();
    }
}

/// What a fixture run made: ids by name, and the values asked for.
#[derive(Debug, Default)]
pub struct Made {
    pub users: HashMap<String, i32>,
    pub families: HashMap<String, i64>,
    pub lists: HashMap<String, i64>,
    pub todos: HashMap<String, i64>,
    pub values: Vec<Value>,
}

/// Runs `fixture.py` (Django) with `ops` on `db`.
pub async fn django(db: &str, ops: Value) -> Made {
    let script = include_str!("fixture.py");
    let spec = ops.to_string();
    let stdout = manage(
        db,
        &["shell", "--no-imports", "-c", script],
        &[("FIXTURE_SPEC", &spec)],
    )
    .await;
    let line = stdout
        .lines()
        .find_map(|l| l.strip_prefix("FIXTURE:"))
        .unwrap_or_else(|| panic!("no FIXTURE line in:\n{stdout}"));
    let out: Value = serde_json::from_str(line).unwrap();
    let map = |key: &str| -> HashMap<String, i64> {
        out[key]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.as_i64().unwrap()))
            .collect()
    };
    Made {
        users: map("users")
            .into_iter()
            .map(|(k, v)| (k, v as i32))
            .collect(),
        families: map("families"),
        lists: map("lists"),
        todos: map("todos"),
        values: out["values"].as_array().unwrap().clone(),
    }
}

/// PBKDF2 iterations for the test users: a real Django hash, cheap enough to log in often.
pub const TEST_ITERATIONS: u32 = 1000;

/// The world of most tests: the Smiths (anna, a parent; ben, a child) with a list "Groceries"
/// (Milk assigned to ben, Bread) and an empty list "Chores"; the Joneses (carl) with a list
/// "Secret" (todo "Hidden"); dora, who belongs to no family.
pub struct World {
    pub passwords: HashMap<&'static str, String>,
    pub made: Made,
}

impl World {
    pub fn user(&self, name: &str) -> i32 {
        self.made.users[name]
    }
    pub fn family(&self, name: &str) -> i64 {
        self.made.families[name]
    }
    pub fn list(&self, name: &str) -> i64 {
        self.made.lists[name]
    }
    pub fn todo(&self, name: &str) -> i64 {
        self.made.todos[name]
    }
}

/// The client's end of a WebSocket of the data API.
pub type DataSocket = django_orm_bridge::remote::tokio::WebSocket<
    tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
>;

/// A welcomed connection of the data API, spoken by hand (the protocol of the bridge, `PROTOCOL`).
pub struct Raw {
    pub socket: DataSocket,
    next: u64,
}

impl Raw {
    /// Sends `{"id": n, "op": op, ...keys}` and returns the response's `ok` or `error`.
    pub async fn ask(&mut self, op: &str, keys: Value) -> Result<Value, Value> {
        self.next += 1;
        let mut request = serde_json::Map::new();
        request.insert("id".into(), self.next.into());
        request.insert("op".into(), op.into());
        request.extend(keys.as_object().unwrap().clone());
        self.socket
            .send(Value::Object(request).to_string())
            .await
            .unwrap();
        let text = self.socket.recv().await.unwrap().expect("an answer");
        let mut answer: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(answer["id"], self.next, "{answer}");
        match answer.get_mut("ok") {
            Some(ok) => Ok(ok.take()),
            None => Err(answer["error"].take()),
        }
    }
}

pub struct TestApp {
    pub state: AppState,
    router: Router,
    served: OnceCell<SocketAddr>,
    statements: Arc<std::sync::atomic::AtomicU64>,
    net: Arc<crate::idp::FakeNet>,
    pub world: World,
    // last: dropped after the pool of `state` is no longer used
    pub db: TestDb,
}

pub struct Response {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Value,
}

impl Response {
    pub fn code(&self) -> &str {
        self.body["error"]["code"].as_str().unwrap_or("")
    }
}

pub const CLIENT: SocketAddr = SocketAddr::new(
    std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 1)),
    50000,
);

impl TestApp {
    pub async fn start() -> TestApp {
        TestApp::start_with(RateLimit::default()).await
    }

    pub async fn start_with(limit: RateLimit) -> TestApp {
        TestApp::start_custom(limit, None).await
    }

    /// With `permits` hashing permits (and the queue that goes with them) instead of one per CPU.
    pub async fn start_custom(limit: RateLimit, permits: Option<usize>) -> TestApp {
        TestApp::start_configured(limit, permits, None, "all").await
    }

    /// As a deployment runs: `PASSWORD_LOGIN` at its default, only staff log in by password.
    pub async fn start_staff_only() -> TestApp {
        TestApp::start_configured(RateLimit::default(), None, None, "staff").await
    }

    pub async fn start_staff_only_with_providers() -> (TestApp, Arc<crate::idp::FakeNet>) {
        let (_, net) = crate::idp::verifier();
        let limit = RateLimit::default();
        (
            TestApp::start_configured(limit, None, Some(net.clone()), "staff").await,
            net,
        )
    }

    /// With the providers of `idp.rs` configured, on its fake network: no request leaves the
    /// process. The second value is that network, to change what the providers answer.
    pub async fn start_with_providers(limit: RateLimit) -> (TestApp, Arc<crate::idp::FakeNet>) {
        let (_, net) = crate::idp::verifier();
        let app = TestApp::start_configured(limit, None, Some(net.clone()), "all").await;
        (app, net)
    }

    /// The usual service with its configuration changed by `tune` (the data API's limits).
    pub async fn start_tuned(tune: impl FnOnce(&mut Config)) -> TestApp {
        TestApp::start_built(RateLimit::default(), None, None, "all", tune).await
    }

    async fn start_configured(
        limit: RateLimit,
        permits: Option<usize>,
        providers: Option<Arc<crate::idp::FakeNet>>,
        password_login: &str,
    ) -> TestApp {
        TestApp::start_built(limit, permits, providers, password_login, |_| {}).await
    }

    async fn start_built(
        limit: RateLimit,
        permits: Option<usize>,
        providers: Option<Arc<crate::idp::FakeNet>>,
        password_login: &str,
        tune: impl FnOnce(&mut Config),
    ) -> TestApp {
        let db = TestDb::migrated().await;
        let names = ["anna", "ben", "carl", "dora"];
        let passwords: HashMap<&'static str, String> =
            names.iter().map(|n| (*n, new_password())).collect();
        let mut ops: Vec<Value> = names
            .iter()
            .map(|n| {
                json!({"op": "user", "username": n, "password": passwords[n], "iterations": TEST_ITERATIONS,
                       "first_name": n.to_uppercase(), "email": format!("{n}@example.org")})
            })
            .collect();
        ops.extend([
            json!({"op": "family", "name": "Smiths", "members": [["anna", "parent"], ["ben", "child"]]}),
            json!({"op": "family", "name": "Joneses", "members": [["carl", "parent"]]}),
            json!({"op": "list", "family": "Smiths", "title": "Groceries", "by": "anna"}),
            json!({"op": "list", "family": "Smiths", "title": "Chores", "by": "ben"}),
            json!({"op": "list", "family": "Joneses", "title": "Secret", "by": "carl"}),
            json!({"op": "todo", "list": "Groceries", "title": "Milk", "assigned_to": "ben"}),
            json!({"op": "todo", "list": "Groceries", "title": "Bread"}),
            json!({"op": "todo", "list": "Secret", "title": "Hidden", "assigned_to": "carl"}),
        ]);
        let made = django(&db.name, Value::Array(ops)).await;

        let url = db.url();
        // The tests' users are Django-made members with passwords: the service runs as the demo
        // does (DEBUG=1 PASSWORD_LOGIN=all) unless a test asks for a deployment's default.
        let mut config = Config::from_lookup(|name| match name {
            "DATABASE_URL" => Some(url.clone()),
            "DEBUG" => Some("1".to_owned()),
            "PASSWORD_LOGIN" => Some(password_login.to_owned()),
            _ => None,
        })
        .unwrap();
        config.login_limit = limit;
        tune(&mut config);
        let (store, statements) = family_todo_api::connect_counted(&config.database_url)
            .await
            .unwrap();
        // Without providers the network is still a fake: one that never answers, and that a
        // test can ask whether anything was fetched.
        let net = providers.clone().unwrap_or_default();
        if providers.is_some() {
            config.providers = crate::idp::providers();
        }
        let mut state = AppState::with_fetch(store, config, net.clone());
        if let Some(permits) = permits {
            state.hashing = std::sync::Arc::new(tokio::sync::Semaphore::new(permits));
            state.login_queue = std::sync::Arc::new(tokio::sync::Semaphore::new(
                permits * family_todo_api::MAX_QUEUED_LOGINS_PER_PERMIT,
            ));
        }
        TestApp {
            router: app(state.clone()),
            served: OnceCell::new(),
            statements,
            net,
            state,
            world: World { passwords, made },
            db,
        }
    }

    /// Django operations on this test's database.
    pub async fn django(&self, ops: Value) -> Made {
        django(&self.db.name, ops).await
    }

    pub async fn call(
        &self,
        method: Method,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> Response {
        self.call_from(CLIENT, method, uri, token, body).await
    }

    pub async fn call_from(
        &self,
        from: SocketAddr,
        method: Method,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> Response {
        let mut request = Request::builder().method(method).uri(uri);
        if let Some(token) = token {
            request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let request = match body {
            Some(body) => request
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string())),
            None => request.body(Body::empty()),
        }
        .unwrap();
        self.send_from(from, request).await
    }

    pub async fn send(&self, request: Request<Body>) -> Response {
        self.send_from(CLIENT, request).await
    }

    pub async fn send_from(&self, from: SocketAddr, mut request: Request<Body>) -> Response {
        request.extensions_mut().insert(ConnectInfo(from));
        self.send_unaddressed(request).await
    }

    /// Without a client address, as a server that does not know it.
    pub async fn send_unaddressed(&self, request: Request<Body>) -> Response {
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let mut body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| panic!("not JSON: {}", String::from_utf8_lossy(&bytes)))
        };
        // Every answer has a request id; an error carries it in its body too. Checked here, then
        // taken out of the body, so tests compare what does not change between requests.
        let header_id = headers
            .get("x-request-id")
            .expect("x-request-id")
            .to_str()
            .unwrap()
            .to_owned();
        assert_eq!(header_id.len(), 16);
        if let Some(error) = body.get_mut("error").and_then(Value::as_object_mut) {
            let id = error
                .remove("request_id")
                .expect("request_id in the error body");
            assert_eq!(
                id,
                Value::from(header_id),
                "the error's request_id is the header's"
            );
        }
        Response {
            status,
            headers,
            body,
        }
    }

    pub async fn login_as(&self, username: &str, password: &str) -> Response {
        self.call(
            Method::POST,
            "/auth/login",
            None,
            Some(json!({"username": username, "password": password})),
        )
        .await
    }

    /// A token for a user of the world.
    pub async fn token(&self, username: &str) -> String {
        let r = self
            .login_as(username, &self.world.passwords[username])
            .await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        r.body["token"].as_str().unwrap().to_owned()
    }

    /// The service on a socket of its own (127.0.0.1, a free port), for the data API: the address
    /// of `GET /ws`. The server lives as long as the test's runtime.
    pub async fn ws_url(&self) -> String {
        let address = self
            .served
            .get_or_init(|| async {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let address = listener.local_addr().unwrap();
                let service = self
                    .router
                    .clone()
                    .into_make_service_with_connect_info::<SocketAddr>();
                tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });
                address
            })
            .await;
        format!("ws://{address}/ws")
    }

    /// The upgrade request of the data API with these headers: the transport, or why not.
    pub async fn upgrade(&self, headers: &[(&str, &str)]) -> Result<DataSocket, String> {
        let url = self.ws_url().await;
        django_orm_bridge::remote::tokio::connect(&url, headers.iter().copied())
            .await
            .map_err(|e| e.to_string())
    }

    /// A front's store for `token`: `RemoteStore` over a real WebSocket, the token in the
    /// `Authorization` header of the upgrade, the schema hash of the generated crate.
    pub async fn data_as(&self, token: &str) -> RemoteStore {
        let bearer = format!("Bearer {token}");
        let transport = self.upgrade(&[("Authorization", &bearer)]).await.unwrap();
        let (store, driver) = RemoteStore::connect(transport, family_todo_models::remote::SCHEMA)
            .await
            .unwrap();
        tokio::spawn(driver);
        // a test never waits half a minute for an answer that does not come
        store.with_timeout(Duration::from_secs(10))
    }

    /// The same for a user of the world, logged in for it.
    pub async fn data(&self, username: &str) -> RemoteStore {
        self.data_as(&self.token(username).await).await
    }

    /// The protocol by hand, for what a typed client cannot send: a connection of `token` that
    /// was welcomed.
    pub async fn raw(&self, token: &str) -> Raw {
        let bearer = format!("Bearer {token}");
        let mut socket = self.upgrade(&[("Authorization", &bearer)]).await.unwrap();
        let hello =
            json!({"hello": {"protocol": PROTOCOL, "schema": family_todo_models::remote::SCHEMA}});
        socket.send(hello.to_string()).await.unwrap();
        let welcome: Value = serde_json::from_str(&socket.recv().await.unwrap().unwrap()).unwrap();
        assert!(welcome.get("welcome").is_some(), "{welcome}");
        Raw { socket, next: 0 }
    }

    /// How many statements the service has sent to the database so far.
    pub fn statements(&self) -> u64 {
        self.statements.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The router, for requests sent from tasks of their own.
    pub fn router(&self) -> Router {
        self.router.clone()
    }

    /// The same service with other providers configured (on the same fake network).
    pub fn replace_providers(&mut self, providers: family_todo_api::auth::identity::Providers) {
        self.state.verifier = Arc::new(family_todo_api::auth::identity::Verifier::new(
            providers,
            self.net.clone(),
        ));
        self.router = app(self.state.clone());
    }

    /// Signs in with a provider's ID token (and the nonce of `idp.rs`).
    pub async fn sign_in_with(&self, provider: &str, id_token: &str) -> Response {
        self.call(
            Method::POST,
            "/auth/provider",
            None,
            Some(json!({"provider": provider, "id_token": id_token, "nonce": crate::idp::NONCE})),
        )
        .await
    }

    /// A token of the service for the Google user `sub` (a new user at their first sign-in).
    pub async fn google_token(&self, sub: &str) -> String {
        let claims = crate::idp::google_claims(sub, chrono::Utc::now().timestamp());
        let r = self
            .sign_in_with("google", &crate::idp::keys().current.sign(&claims))
            .await;
        assert_eq!(r.status, StatusCode::OK, "{:?}", r.body);
        r.body["token"].as_str().unwrap().to_owned()
    }

    pub fn store(&self) -> &django_orm_bridge::SeaOrmStore {
        &self.state.store
    }
}

/// Whether `key` appears anywhere in `value`, at any depth.
pub fn has_key(value: &Value, key: &str) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(k, v)| k == key || has_key(v, key)),
        Value::Array(items) => items.iter().any(|v| has_key(v, key)),
        _ => false,
    }
}
