"""The demo stack, and the check of its three layers on the same rows.

    make demo         # python ../scripts/demo.py run, in backend/ under `uv run`
    make demo-reset   # python ../scripts/demo.py reset
    make demo-check   # python ../scripts/demo.py check

All three work only on the throw-away PostgreSQL of this repository's docker compose file
(127.0.0.1:5455; `DOCKER_HOST`, `DOCKER_CONTEXT`, `COMPOSE_PROJECT_NAME` and `COMPOSE_FILE` are
removed for the docker calls), and only on databases they made themselves: each such database
carries a marker (`COMMENT ON DATABASE`), and nothing is dropped without it.

`run` creates the demo database `family_todo_demo` (marker "family_todo demo") when it is
missing, migrates, seeds the demo data once (`seed_demo`: the generated password goes to
.demo/credentials.json), starts the Django admin and the Rust API, checks that the stored
password logs in, and prints the URLs, the logins and the path of the credentials file, never the
password. It also runs Django's `send_outbox`: an invitation made through the API is mailed
by printing its email, link included, to this console (DEMO ONLY: Django's console mail backend;
nothing is sent). Ctrl-C, SIGTERM or SIGHUP stop the servers.

`reset` drops the demo database (only with its marker), creates, migrates and seeds it again.

`check` creates a database of its own per run, `family_todo_demo_check_<run id>` (marker
"family_todo demo-check pid=<pid> host=<host>"), drops those of earlier runs whose process is
gone, starts the servers on ports of its own, compares the layers on the same rows and prints one
line per check:

- django: the models, their `@shared` and `@expression` members, the constraints, the admin;
- models_rs: the rows as SeaOrmStore and MemoryStore give them, the members the generated Rust
  computes, the secrets (never in JSON nor Debug), and the generated tests (smoke, serde, parity);
- api: every endpoint over HTTP, read back in Django: login, me, lists, todos, refusals across
  families, token expiry, logout, a password change in the Django admin; the invitations (an
  organiser invites, Django renders the mail into a file, the link is previewed and accepted
  once, a member leaves; used, revoked, expired and unknown links get one answer; `is_open` as
  Rust says it is Django's), and that no sign-in provider is configured or accepted.

The demo's API runs as a development service (`DEBUG=1 PASSWORD_LOGIN=all`): the demo users are
members with passwords. A deployment sets neither, and only staff log in with a password.

It exits 1 when any check fails; its database is dropped after a run that passed and kept after
one that failed (until the next run). Passwords and tokens are never printed.
"""

import base64
import hashlib
import http.cookiejar
import json
import os
import re
import secrets
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
from datetime import timedelta
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BACKEND = ROOT / "backend"
API = ROOT / "api"
MODELS = ROOT / "models_rs"
COMPOSE_FILE = ROOT / "docker-compose.yml"

DEMO_DB = "family_todo_demo"
DEMO_DB_NAME = re.compile(r"^family_todo_demo(_(?!check)[a-z0-9]+)?$")
DEMO_MARK = "family_todo demo"
CHECK_DB_NAME = re.compile(r"^family_todo_demo_check(_[a-z0-9]+)?$")
CHECK_MARK = re.compile(r"^family_todo demo-check pid=(\d+) host=([A-Za-z0-9.-]+)$")
LOOPBACK = {"127.0.0.1", "localhost", "::1", "[::1]"}


# --- signals --------------------------------------------------------------------------------------


class Stopped(BaseException):
    """SIGINT, SIGTERM or SIGHUP: unwinds through every `finally`, which stops the servers. A
    BaseException, so that no `except Exception` of a check swallows it."""

    def __init__(self, signum: int):
        super().__init__(signal.Signals(signum).name)
        self.signum = signum


def stop_on_signals() -> None:
    def handler(signum, frame):
        # Only the first signal unwinds; later ones must not interrupt the cleanup.
        for s in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
            signal.signal(s, signal.SIG_IGN)
        raise Stopped(signum)

    for s in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(s, handler)


# --- processes -----------------------------------------------------------------------------------


def environment(db: str) -> dict[str, str]:
    """Django's and the API's settings for the throw-away server, database `db` (a checked name)."""
    if not (DEMO_DB_NAME.match(db) or CHECK_DB_NAME.match(db)):
        raise SystemExit(f"{db}: not a demo database name")
    env = dict(os.environ)
    env.pop("VIRTUAL_ENV", None)
    env.update(
        DEBUG="1",
        # the demo users are members with passwords: the API lets every user log in with one
        # only as a development service (DEBUG=1 beside it)
        PASSWORD_LOGIN="all",
        POSTGRES_DB=db,
        POSTGRES_USER="postgres",
        POSTGRES_PASSWORD="postgres",
        POSTGRES_HOST="127.0.0.1",
        POSTGRES_PORT="5455",
        DATABASE_URL=f"postgres://postgres:postgres@127.0.0.1:5455/{db}",
    )
    return env


def sh(args: list[str], cwd: Path, env: dict[str, str]) -> str:
    """Runs a command; its output on failure (it never carries a password: none is passed)."""
    done = subprocess.run(args, cwd=cwd, env=env, capture_output=True, text=True, check=False)
    if done.returncode != 0:
        sys.stderr.write(done.stdout[-4000:] + done.stderr[-4000:])
        raise SystemExit(f"failed: {' '.join(args[:6])} (in {cwd.relative_to(ROOT)})")
    return done.stdout


def manage(env: dict[str, str], *args: str) -> str:
    return sh([sys.executable, "manage.py", *args], BACKEND, env)


def compose(*args: str) -> str:
    """docker compose on this repository's file and project only: whatever the environment says
    about another daemon, context, project or file is removed."""
    env = {
        k: v
        for k, v in os.environ.items()
        if k not in {"DOCKER_HOST", "DOCKER_CONTEXT", "COMPOSE_PROJECT_NAME", "COMPOSE_FILE"}
    }
    base = ["docker", "compose", "--project-directory", str(ROOT), "-f", str(COMPOSE_FILE)]
    return sh([*base, *args], ROOT, env)


def database_up() -> None:
    compose("up", "-d", "--wait", "db")


def psql(sql: str) -> str:
    return compose(
        "exec", "-T", "db", "psql", "-U", "postgres", "-d", "postgres", "-v", "ON_ERROR_STOP=1", "-Atqc", sql
    )


def marker(db: str) -> str | None:
    """The comment of database `db` ("" without one), None when there is no such database."""
    out = psql(f"SELECT coalesce(shobj_description(oid, 'pg_database'), '') FROM pg_database WHERE datname = '{db}'")
    return None if out == "" else out.rstrip("\n")


def create_database(db: str, mark: str) -> None:
    psql(f'CREATE DATABASE "{db}"')
    try:
        psql(f"COMMENT ON DATABASE \"{db}\" IS '{mark}'")
    except SystemExit:
        psql(f'DROP DATABASE "{db}"')  # just made, unmarked: never left behind
        raise


def drop_database(db: str, allowed) -> None:
    """Drops `db` only when its marker is one `allowed(marker)` accepts."""
    mark = marker(db)
    if mark is None:
        return
    if not allowed(mark):
        raise SystemExit(f"{db}: not made by this script, or its run is still going (comment {mark!r}): not dropped")
    psql(f'DROP DATABASE "{db}" WITH (FORCE)')


def this_host() -> str:
    return re.sub(r"[^A-Za-z0-9.-]", "-", socket.gethostname())[:60] or "host"


def stale_check_mark(mark: str) -> bool:
    """A demo-check database whose run is over: made on this host by a process that is gone."""
    found = CHECK_MARK.match(mark)
    if not found or found.group(2) != this_host():
        return False
    try:
        os.kill(int(found.group(1)), 0)
    except ProcessLookupError:
        return True
    except PermissionError:
        return False
    return False


def loopback(addr: str, what: str) -> str:
    host = addr.rsplit(":", 1)[0]
    if host not in LOOPBACK:
        raise SystemExit(f"{what}={addr}: the demo (known passwords) listens on a loopback address only")
    return addr


def port_free(addr: str) -> None:
    host, port = addr.rsplit(":", 1)
    with socket.socket(socket.AF_INET6 if ":" in host.strip("[]") else socket.AF_INET) as s:
        # as the servers bind: a port whose last connections are in TIME_WAIT is free
        s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:
            s.bind((host.strip("[]"), int(port)))
        except OSError:
            raise SystemExit(f"{addr} is in use: stop what listens there (or choose other addresses)") from None


class Servers:
    """The Django admin (runserver, no reloader) and the Rust API. Each runs in a process group of
    its own and is stopped by that group (SIGTERM, then SIGKILL after 10 s): never by name."""

    def __init__(self, env: dict[str, str], admin: str, api: str, logs: Path, outbox: bool = False):
        self.env, self.admin, self.api, self.logs, self.outbox = env, admin, api, logs, outbox
        self.procs: list[subprocess.Popen] = []

    def start(self) -> None:
        port_free(self.admin)
        port_free(self.api)
        sh(["cargo", "build", "--locked", "--quiet"], API, self.env)
        self.logs.mkdir(parents=True, exist_ok=True)
        api_env = dict(self.env, BIND=self.api)
        self.spawn([sys.executable, "manage.py", "runserver", "--noreload", self.admin], BACKEND, self.env, "django")
        self.spawn([str(API / "target" / "debug" / "family-todo-api")], API, api_env, "api")
        self.wait(f"http://{self.admin}/admin/login/", "Django")
        self.wait(f"http://{self.api}/me", "the API")
        if self.outbox:
            # The demo's mail: Django drains the outbox every two seconds and its console backend
            # prints each email here (stdout is this console, never a log file: an invitation's
            # link is in it). DEMO ONLY; nothing is sent anywhere.
            worker = dict(self.env, PYTHONUNBUFFERED="1")
            args = [sys.executable, "manage.py", "send_outbox", "--loop", "2"]
            self.spawn(args, BACKEND, worker, "outbox", console=True)

    def spawn(self, args, cwd, env, name, console: bool = False) -> None:
        with open(self.logs / f"{name}.log", "w") as log:  # the child keeps its own descriptor
            out = None if console else log
            self.procs.append(
                subprocess.Popen(args, cwd=cwd, env=env, stdout=out, stderr=log, start_new_session=True)
            )

    def wait(self, url: str, what: str) -> None:
        for _ in range(150):
            if any(p.poll() is not None for p in self.procs):
                raise SystemExit(f"{what} stopped at start: see {self.logs}")
            try:
                urllib.request.urlopen(url, timeout=1)
                return
            except urllib.error.HTTPError:
                return  # it answers
            except OSError:
                time.sleep(0.2)
        raise SystemExit(f"{what} did not answer on {url}: see {self.logs}")

    def alive(self) -> bool:
        return bool(self.procs) and all(p.poll() is None for p in self.procs)

    def stop(self) -> None:
        for p in self.procs:
            group(p, signal.SIGTERM)
        for p in self.procs:
            try:
                p.wait(timeout=10)
            except subprocess.TimeoutExpired:
                group(p, signal.SIGKILL)
                p.wait()
        self.procs = []


def group(p: subprocess.Popen, sig: int) -> None:
    """Signals the process group the child leads (start_new_session), also its own children."""
    try:
        os.killpg(p.pid, sig)
    except ProcessLookupError:
        pass


# --- make demo / make demo-reset -------------------------------------------------------------------


def demo_settings() -> tuple[str, str, str, Path]:
    db = os.environ.get("DEMO_DB", DEMO_DB)
    if not DEMO_DB_NAME.match(db):
        raise SystemExit(f"DEMO_DB={db}: must match {DEMO_DB_NAME.pattern}")
    admin = loopback(os.environ.get("DEMO_ADMIN_BIND", "127.0.0.1:8000"), "DEMO_ADMIN_BIND")
    api = loopback(os.environ.get("DEMO_API_BIND", "127.0.0.1:8088"), "DEMO_API_BIND")
    credentials = ROOT / ".demo" / "credentials.json"
    return db, admin, api, credentials


def run() -> int:
    stop_on_signals()
    db, admin, api, credentials = demo_settings()
    env = dict(environment(db), DEMO_CREDENTIALS_FILE=str(credentials))
    port_free(admin)
    port_free(api)
    print("database: docker compose, 127.0.0.1:5455 ...", flush=True)
    database_up()
    mark = marker(db)
    if mark is None:
        create_database(db, DEMO_MARK)
    elif mark != DEMO_MARK:
        raise SystemExit(f"{db} exists and was not made by make demo (comment {mark!r}): choose DEMO_DB")
    manage(env, "migrate", "--no-input")
    seeded = "exists already" not in try_seed(env)
    print("demo data: " + ("seeded now" if seeded else "seeded before, kept"), flush=True)
    servers = Servers(env, admin, api, ROOT / ".demo" / "logs", outbox=True)
    try:
        print("building and starting Django and the API ...", flush=True)
        servers.start()
        logins = verify_credentials(credentials, db, f"http://{api}")
        print(
            f"""
Family Todo demo (DEMO ONLY: a throw-away database, demo passwords)

  Django admin  http://{admin}/admin/        login demo_admin
  Rust API      http://{api}                 logins demo_mom, demo_dad, demo_kid (Demo family),
                                                     demo_neighbour (Demo neighbours)
  database      {db} on 127.0.0.1:5455
  logs          .demo/logs/
  {logins}

Try it (another terminal, from the repository root):
  TOKEN=$(jq -n --arg p "$(jq -r .password .demo/credentials.json)" '{{username: "demo_mom", password: $p}}' |
    curl -s -X POST http://{api}/auth/login -H 'Content-Type: application/json' -d @- | jq -r .token)
  curl -s http://{api}/me -H "Authorization: Bearer $TOKEN" | jq

Invite somebody (demo_mom is an organiser of family 1). DEMO ONLY: the email, with its link, is
printed HERE within two seconds and nothing is sent; the link opens the web app of `make front-web`:
  curl -s -X POST http://{api}/families/1/invitations -H "Authorization: Bearer $TOKEN" \\
    -H 'Content-Type: application/json' -d '{{"email": "guest@example.org"}}' | jq
Sign-in with Google, Apple and Facebook is not configured in the demo (README, "Sign-in
providers"):
  curl -s http://{api}/auth/config | jq

Ctrl-C stops Django, the API and the mail worker (the database keeps running: make down stops it).""",
            flush=True,
        )
        while servers.alive():
            time.sleep(0.5)
        print("a server stopped: see .demo/logs/")
        return 1
    except Stopped:
        return 0
    finally:
        servers.stop()
        print("stopped", flush=True)


def verify_credentials(credentials: Path, db: str, api: str) -> str:
    """The line about the password: where it is, after a login with it worked. Never the value."""
    stale = (
        f"password      STALE: {credentials.relative_to(ROOT)} does not log in to {db}; make demo-reset seeds it again"
    )
    if not credentials.exists():
        return (
            f"password      no {credentials.relative_to(ROOT)} (seeded with DEMO_PASSWORD?); make demo-reset makes one"
        )
    stored = json.loads(credentials.read_text())
    if stored.get("database") != db or not stored.get("logins"):
        return stale
    body = json.dumps({"username": stored["logins"][0], "password": stored["password"]}).encode()
    request = urllib.request.Request(f"{api}/auth/login", data=body, method="POST")
    request.add_header("Content-Type", "application/json")
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            token = json.loads(response.read())["token"]
    except (urllib.error.HTTPError, KeyError, ValueError):
        return stale
    logout = urllib.request.Request(f"{api}/auth/logout", method="POST")
    logout.add_header("Authorization", f"Bearer {token}")
    urllib.request.urlopen(logout, timeout=30).close()
    return (
        f"password      in {credentials.relative_to(ROOT)} (demo only; checked: it logs in), "
        f"for {', '.join(stored['logins'])}"
    )


def reset() -> int:
    stop_on_signals()
    db, _, _, credentials = demo_settings()
    env = dict(environment(db), DEMO_CREDENTIALS_FILE=str(credentials))
    database_up()
    drop_database(db, lambda mark: mark == DEMO_MARK)
    create_database(db, DEMO_MARK)
    manage(env, "migrate", "--no-input")
    if credentials.exists() and json.loads(credentials.read_text()).get("database") == db:
        credentials.unlink()
    out = try_seed(env)
    print(
        f"{db}: created again, migrated, seeded ({'password in ' + str(credentials.relative_to(ROOT)) if 'DEMO ONLY' in out else 'DEMO_PASSWORD'})."
    )
    print("make demo starts it.")
    return 0


def try_seed(env: dict[str, str]) -> str:
    done = subprocess.run(
        [sys.executable, "manage.py", "seed_demo"], cwd=BACKEND, env=env, capture_output=True, text=True, check=False
    )
    if done.returncode != 0 and "exists already" not in done.stderr:
        sys.stderr.write(done.stderr)
        raise SystemExit("seed_demo failed")
    return done.stdout + done.stderr


# --- make demo-check ------------------------------------------------------------------------------


class Checks:
    def __init__(self):
        self.passed = self.failed = 0

    def __call__(self, layer: str, name: str, ok: bool, detail: str = "") -> bool:
        if ok:
            self.passed += 1
            print(f"ok    {layer:<9} {name}", flush=True)
        else:
            self.failed += 1
            detail = detail if len(detail) <= 600 else detail[:600] + " ..."
            print(f"FAIL  {layer:<9} {name}" + (f": {detail}" if detail else ""), flush=True)
        return ok

    def run(self, layer: str, name: str, fn) -> None:
        """A check whose body may raise: an exception is a failure, named, never a crash."""
        try:
            ok, detail = fn()
        except Exception as error:  # noqa: BLE001 - every error is reported as the check's failure
            ok, detail = False, f"{type(error).__name__}: {error}"
        self(layer, name, ok, detail)


class Http:
    """JSON over HTTP; every body seen is kept, to look for secrets in them at the end."""

    def __init__(self, base: str):
        self.base = base
        self.bodies: list[str] = []

    def __call__(self, method: str, path: str, token: str | None = None, body=None, raw: bytes | None = None):
        data = raw if raw is not None else (None if body is None else json.dumps(body).encode())
        request = urllib.request.Request(self.base + path, data=data, method=method)
        if data is not None:
            request.add_header("Content-Type", "application/json")
        if token is not None:
            request.add_header("Authorization", f"Bearer {token}")
        try:
            with urllib.request.urlopen(request, timeout=30) as response:
                status, text = response.status, response.read().decode()
        except urllib.error.HTTPError as error:
            status, text = error.code, error.read().decode()
        self.bodies.append(text)
        return status, (json.loads(text) if text else None)


class Closed(Exception):
    """A connection of the data API that the service closed; `code` is the close frame's."""

    def __init__(self, code: int | None):
        super().__init__(f"closed ({code})")
        self.code = code


def bridge_protocol() -> int:
    """The number of the data API's protocol, `remote::protocol::PROTOCOL` of the support crate the
    models crate builds on (wherever Cargo takes it from)."""
    metadata = json.loads(
        subprocess.run(
            ["cargo", "metadata", "--format-version", "1", "--locked", "--manifest-path", str(MODELS / "Cargo.toml")],
            check=True, capture_output=True, text=True,
        ).stdout
    )
    crate = next(p for p in metadata["packages"] if p["name"] == "django_orm_bridge")
    source = (Path(crate["manifest_path"]).parent / "src" / "remote" / "protocol.rs").read_text()
    return int(re.search(r"pub const PROTOCOL: u32 = (\d+);", source).group(1))


class Data:
    """One connection of the service's data API (`GET /ws`), spoken by hand: a WebSocket
    (RFC 6455, the standard library has no client) carrying django_orm_bridge's protocol
    (`PROTOCOL`) as JSON text. The check asks the service what a front's `RemoteStore` asks,
    without any of the front's code: `ask("list", model="todos.Todo", query={...})` gives
    `("ok", answer)` or `("error", error)`. Every message received is kept in `bodies` (the same
    list as `Http`'s), to look for secrets in them at the end. It is a native front: its token is
    in the `Authorization` header."""

    SCHEMA = re.search(r'pub const SCHEMA: &str = "([0-9a-f]+)";', (MODELS / "src" / "remote.rs").read_text()).group(1)
    PROTOCOL = bridge_protocol()

    def __init__(self, api: Http, token: str | None, greet: bool = True):
        self.bodies = api.bodies
        self.next = 0
        url = urllib.parse.urlsplit(api.base)
        self.socket = socket.create_connection((url.hostname, url.port), timeout=30)
        key = base64.b64encode(secrets.token_bytes(16)).decode()
        lines = [
            "GET /ws HTTP/1.1",
            f"Host: {url.netloc}",
            "Upgrade: websocket",
            "Connection: Upgrade",
            f"Sec-WebSocket-Key: {key}",
            "Sec-WebSocket-Version: 13",
        ]
        if token is not None:
            # as on every request; never in the address
            lines.append(f"Authorization: Bearer {token}")
        self.socket.sendall(("\r\n".join(lines) + "\r\n\r\n").encode())
        head = b""
        while b"\r\n\r\n" not in head:
            more = self.socket.recv(1)
            if not more:
                break
            head += more
        self.status = int(head.split(b" ", 2)[1]) if head.startswith(b"HTTP/1.1 ") else 0
        self.welcome = self.closing = None
        if self.status == 101 and greet:
            self.send({"hello": {"protocol": self.PROTOCOL, "schema": self.SCHEMA}})
            self.welcome = self.receive()

    @classmethod
    def refused(cls, api: Http, token: str | None) -> int:
        """The status of an upgrade request with this token (101: accepted)."""
        connection = cls(api, token)
        connection.close()
        return connection.status

    def send(self, message) -> None:
        payload = json.dumps(message).encode()
        mask = secrets.token_bytes(4)
        size = len(payload)
        if size < 126:
            head = bytes([0x81, 0x80 | size])
        elif size < 1 << 16:
            head = bytes([0x81, 0x80 | 126]) + size.to_bytes(2, "big")
        else:
            head = bytes([0x81, 0x80 | 127]) + size.to_bytes(8, "big")
        self.socket.sendall(head + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(payload)))

    def read(self, count: int) -> bytes:
        data = b""
        while len(data) < count:
            more = self.socket.recv(count - len(data))
            if not more:
                raise Closed(None)
            data += more
        return data

    def receive(self):
        """The next message, as JSON. `Closed` when the service closed the connection (its last
        word, `{"closing": reason}`, is kept in `closing` and the close frame read after it)."""
        text = b""
        while True:
            first, second = self.read(2)
            size = second & 0x7F
            if size == 126:
                size = int.from_bytes(self.read(2), "big")
            elif size == 127:
                size = int.from_bytes(self.read(8), "big")
            payload = self.read(size)
            opcode = first & 0x0F
            if opcode == 0x8:
                raise Closed(int.from_bytes(payload[:2], "big") if len(payload) >= 2 else None)
            if opcode in (0x9, 0xA):  # ping, pong
                continue
            text += payload
            if first & 0x80:
                self.bodies.append(text.decode())
                message = json.loads(text)
                if isinstance(message, dict) and set(message) == {"closing"}:
                    self.closing, text = message["closing"], b""
                    continue
                return message

    def ask(self, op: str, **keys):
        self.next += 1
        self.send({"id": self.next, "op": op, **keys})
        answer = self.receive()
        if answer.get("id") != self.next:
            raise RuntimeError(f"the data API answered request {answer.get('id')}, not {self.next}")
        return ("ok", answer["ok"]) if "ok" in answer else ("error", answer["error"])

    def rows(self, model: str, **where) -> list[dict]:
        """The rows of `model` whose fields equal `where`, in the model's own ordering."""
        conds = [{"lookup": {"field": field, "op": "exact", "value": value}} for field, value in where.items()]
        query = {} if not conds else {"filter": conds[0] if len(conds) == 1 else {"and": conds}}
        kind, answer = self.ask("list", model=model, query=query)
        return answer["rows"] if kind == "ok" else []

    def open_count(self, list_id):
        kind, answer = self.ask("expression_values", model="todos.TodoList", name="open_count", pks=[list_id])
        values = dict(map(tuple, answer["values"])) if kind == "ok" else {}
        return values.get(list_id)

    def close(self) -> None:
        try:
            self.socket.close()
        except OSError:
            pass


NOT_ALLOWED = lambda label: ("error", {"kind": "refused", "message": f"{label}: not allowed"})  # noqa: E731


def code(answer) -> str:
    status, body = answer
    return f"{status} {(body or {}).get('error', {}).get('code', '') if isinstance(body, dict) else ''}".strip()


def check() -> int:
    stop_on_signals()
    db = os.environ.get("DEMO_CHECK_DB") or f"family_todo_demo_check_{secrets.token_hex(4)}"
    if not CHECK_DB_NAME.match(db):
        raise SystemExit(f"DEMO_CHECK_DB={db}: must match {CHECK_DB_NAME.pattern}")
    admin_addr = loopback(os.environ.get("DEMO_CHECK_ADMIN_BIND", "127.0.0.1:8010"), "DEMO_CHECK_ADMIN_BIND")
    api_addr = loopback(os.environ.get("DEMO_CHECK_API_BIND", "127.0.0.1:8098"), "DEMO_CHECK_API_BIND")
    port_free(admin_addr)
    port_free(api_addr)
    work = Path(tempfile.mkdtemp(prefix="family-todo-demo-check-"))
    env = environment(db)
    env.pop("DEMO_PASSWORD", None)
    env["DEMO_CREDENTIALS_FILE"] = str(work / "credentials.json")
    servers = Servers(env, admin_addr, api_addr, work / "logs")
    checks = Checks()
    created = finished = False
    try:
        print(f"stack: database {db} (made for this run), Django {admin_addr}, API {api_addr}", flush=True)
        database_up()
        for old in psql("SELECT datname FROM pg_database").split():
            if CHECK_DB_NAME.match(old) and old != db:
                mark = marker(old)
                if mark is not None and stale_check_mark(mark):
                    drop_database(old, stale_check_mark)
                    print(f"dropped {old}, left by an earlier run", flush=True)
        if marker(db) is not None:
            drop_database(db, stale_check_mark)  # refused unless an earlier, finished run made it
        create_database(db, f"family_todo demo-check pid={os.getpid()} host={this_host()}")
        created = True
        manage(env, "migrate", "--no-input")
        manage(env, "seed_demo")
        password = json.loads((work / "credentials.json").read_text())["password"]
        (work / "credentials.json").unlink()
        sh(["cargo", "build", "--locked", "--quiet", "--example", "layers", "--features", "seaorm"], MODELS, env)

        for key in ("DEBUG", "POSTGRES_DB", "POSTGRES_USER", "POSTGRES_PASSWORD", "POSTGRES_HOST", "POSTGRES_PORT"):
            os.environ[key] = env[key]
        os.environ["DJANGO_SETTINGS_MODULE"] = "family_todo.settings"
        sys.path.insert(0, str(BACKEND))
        import django

        django.setup()

        servers.start()
        try:
            run_checks(checks, env, work, password, Http(f"http://{api_addr}"), f"http://{admin_addr}")
        except Exception as error:  # noqa: BLE001 - a check that could not go on is a failure, not a traceback
            checks("check", "the checks ran to the end", False, f"{type(error).__name__}: {error}")
        finished = True
    except Stopped as stop:
        print(f"stopped by {stop}", flush=True)
        checks.failed += 1
        return 128 + stop.signum
    finally:
        servers.stop()
        # nothing of this run stays behind but a failed run's database (for a look, until the next run)
        logs = work / "logs"
        kept = Path(tempfile.gettempdir()) / f"{db}-logs"
        if not (finished and not checks.failed) and logs.exists():
            shutil.rmtree(kept, ignore_errors=True)
            shutil.move(str(logs), kept)
        shutil.rmtree(work, ignore_errors=True)
        if created and finished and not checks.failed:
            from django.db import connections

            connections.close_all()
            drop_database(db, lambda mark: mark == f"family_todo demo-check pid={os.getpid()} host={this_host()}")
    print(f"\n{checks.passed} passed, {checks.failed} failed")
    if checks.failed:
        print(f"kept for a look until the next run: database {db}, the servers' logs in {kept}")
        return 1
    return 0


def run_checks(check: Checks, env, work: Path, password: str, api: Http, admin_url: str) -> None:
    from accounts.models import AuthToken
    from django.contrib.auth import get_user_model
    from django.contrib.auth.hashers import make_password
    from django.db import IntegrityError, transaction
    from django.utils import timezone
    from families.models import Family, Membership
    from todos.models import Todo, TodoList

    User = get_user_model()
    users = {u.username: u for u in User.objects.all()}
    demo = Family.objects.get(name="Demo family")
    neighbours = Family.objects.get(name="Demo neighbours")
    groceries = TodoList.objects.get(family=demo, title="Groceries")

    def django_open_counts() -> dict[int, int]:
        return dict(TodoList.objects.annotate(n=TodoList.open_count.expr).values_list("id", "n"))

    # --- django ---
    def migrations():
        out = manage(env, "makemigrations", "--check", "--dry-run")
        return "No changes detected" in out, out.strip()

    check.run("django", "migrations are complete (makemigrations --check)", migrations)
    counts = (User.objects.count(), Family.objects.count(), TodoList.objects.count(), Todo.objects.count())
    check("django", "seed: 5 users, 2 families, 3 lists, 6 todos", counts == (5, 2, 3, 6), str(counts))
    labels = {t.title: t.label for t in Todo.objects.all()}
    check(
        "django",
        "@shared Todo.label marks a done todo",
        labels["Milk"] == "✓ Milk" and labels["Bread"] == "Bread",
        str(labels),
    )
    assigned = {t.title: t.is_assigned for t in Todo.objects.all()}
    check("django", "@shared Todo.is_assigned", assigned["Apples"] and not assigned["Milk"], str(assigned))
    by_hand = {lst.id: lst.todos.filter(done=False).count() for lst in TodoList.objects.all()}
    check(
        "django",
        "@expression TodoList.open_count = todos not done",
        django_open_counts() == by_hand,
        f"{django_open_counts()} != {by_hand}",
    )
    check(
        "django",
        "open_count differs from the list size somewhere",
        any(by_hand[lst.id] != lst.todos.count() for lst in TodoList.objects.all()),
    )

    def unique_membership():
        try:
            with transaction.atomic():
                Membership.objects.create(family=demo, user=users["demo_mom"], role="child")
        except IntegrityError:
            return True, ""
        return False, "a second membership was accepted"

    check.run("django", "constraint unique_membership", unique_membership)

    def token_constraint():
        try:
            with transaction.atomic():
                AuthToken.objects.create(
                    user=users["demo_mom"], token_hash="short", password_fingerprint="x" * 64, expires=timezone.now()
                )
        except IntegrityError:
            return True, ""
        return False, "a 5-character token hash was accepted"

    check.run("django", "constraint token_hashes_are_64_characters", token_constraint)
    for bad in ("demo_mom", "demo_neighbour", "demo_kid", "demo_dad"):
        check("django", f"{bad} is not staff (only demo_admin is)", not users[bad].is_staff)

    browser = admin_session(admin_url, "demo_admin", password)
    check("django", "admin: demo_admin logs in", browser is not None)
    if browser is not None:
        for page in (
            "families/family/",
            "todos/todolist/",
            "auth/user/",
            "accounts/authtoken/",
            f"todos/todolist/{groceries.id}/change/",
            f"families/family/{demo.id}/change/",
            f"auth/user/{users['demo_mom'].id}/change/",
        ):
            status, html = browser.get(f"/admin/{page}")
            check("django", f"admin: /admin/{page} answers 200", status == 200, str(status))
        status, html = browser.get("/admin/todos/todolist/")
        check("django", "admin: the list page shows open_count", "column-open_count" in html)
    check("django", "admin: demo_mom (not staff) is refused", admin_session(admin_url, "demo_mom", password) is None)

    # --- api, before any write: a token exists for the model checks ---
    login = api("POST", "/auth/login", body={"username": "demo_mom", "password": password})
    check(
        "api",
        "login demo_mom -> 200 with token and expires",
        login[0] == 200 and {"token", "expires"} <= set(login[1] or {}),
        code(login),
    )
    mom = (login[1] or {}).get("token", "")

    # --- models_rs on the rows Django wrote ---
    model_layers(check, env, work, "after the seed", django_open_counts)

    # --- api ---
    wrong = api("POST", "/auth/login", body={"username": "demo_mom", "password": password + "x"})
    unknown = api("POST", "/auth/login", body={"username": "nobody_here", "password": password})
    check("api", "wrong password -> 401 invalid_credentials", code(wrong) == "401 invalid_credentials", code(wrong))
    check("api", "unknown user -> the same answer", code(unknown) == code(wrong), code(unknown))
    check("api", "no token -> 401 unauthorized", code(api("GET", "/me")) == "401 unauthorized")
    check("api", "a made-up token -> 401", code(api("GET", "/me", token="x" * 43)) == "401 unauthorized")

    status, me = api("GET", "/me", token=mom)
    me = me or {}
    fam = {f["name"]: f for f in me.get("families", [])}
    check(
        "api",
        "/me: the user, the family, role and members",
        status == 200
        and me.get("user", {}).get("username") == "demo_mom"
        and set(fam) == {"Demo family"}
        and fam["Demo family"]["role"] == "parent"
        and {m["username"] for m in fam["Demo family"]["members"]} == {"demo_mom", "demo_dad", "demo_kid"},
        f"{status} {sorted(fam)}",
    )
    check(
        "api",
        "/me: a user is id, username, first_name, last_name only",
        set(me.get("user", {})) == {"id", "username", "first_name", "last_name"},
        str(sorted(me.get("user", {}))),
    )

    # --- the data API: the models through GET /ws, asked as a front's RemoteStore asks ---
    check("api", "data API: no token -> the upgrade is refused, 401", Data.refused(api, None) == 401)
    check("api", "data API: a made-up token -> 401", Data.refused(api, "x" * 43) == 401)
    data = Data(api, mom)
    check(
        "api",
        "data API: the token on the upgrade, then the handshake on the generated crate's schema hash",
        data.status == 101 and (data.welcome or {}).get("welcome", {}).get("schema") == Data.SCHEMA,
        f"{data.status} {data.welcome}",
    )
    for what, first_message in [
        ("a request before the hello", {"id": 1, "op": "count", "model": "todos.Todo", "query": {}}),
        ("a hello of other models", {"hello": {"protocol": Data.PROTOCOL, "schema": "0" * 64}}),
    ]:
        ungreeted = Data(api, mom, greet=False)
        ungreeted.send(first_message)
        try:
            first = ungreeted.receive()
        except Closed:
            first = {}
        check(
            "api",
            f"data API: {what} is not served",
            not ({"ok", "welcome"} & set(first)),
            str(first)[:100],
        )
        ungreeted.close()

    families = data.rows("families.Family")
    check("api", "families: the user's own, Django's rows", families == [{"id": demo.id, "name": demo.name}], str(families))
    memberships = data.rows("families.Membership", family_id=demo.id)
    people = {u["id"]: u for u in data.rows("auth.User")}
    members = {(people.get(m["user_id"], {}).get("username"), m["role"]) for m in memberships}
    check(
        "api",
        "members: the family's memberships and their users, as rows",
        members == {(m.user.username, m.role) for m in Membership.objects.filter(family=demo)},
        str(sorted(members, key=str)),
    )
    check(
        "api",
        "a user on the wire is id and names only (last_login is left out at export); the neighbour is not shown",
        bool(people)
        and all(set(u) == {"id", "username", "first_name", "last_name"} for u in people.values())
        and users["demo_neighbour"].id not in people,
        str(sorted({k for u in people.values() for k in u})),
    )

    lists = data.rows("todos.TodoList", family_id=demo.id)
    expected = list(TodoList.objects.filter(family=demo).values_list("id", flat=True))  # Meta.ordering
    check(
        "api",
        "lists: Django's rows in Django's ordering",
        [x["id"] for x in lists] == expected,
        f"{lists and [x['id'] for x in lists]} {expected}",
    )
    kind, counts = data.ask("expression_values", model="todos.TodoList", name="open_count", pks=expected)
    check(
        "api",
        "lists: open_count = Django's @expression",
        kind == "ok" and dict(map(tuple, counts["values"])) == {pk: django_open_counts()[pk] for pk in expected},
        str(counts)[:120],
    )

    detail_todos = data.rows("todos.Todo", list_id=groceries.id)
    rows = rows_by_pk(work, env, "todos.Todo")
    order = list(groceries.todos.values_list("id", flat=True))  # Todo.Meta.ordering
    check("api", "a list's todos in Django's ordering", [t["id"] for t in detail_todos] == order)
    check(
        "api",
        "each todo is Django's row (JSON form)",
        bool(detail_todos) and all(t == rows.get(t["id"]) for t in detail_todos),
    )

    untrimmed = data.ask("insert", model="todos.TodoList", new={"family_id": demo.id, "title": "  Weekend  "})
    check(
        "api",
        "a title with spaces at its ends is refused by the database's rule (Django's constraint), with no words of it",
        untrimmed[0] == "error" and untrimmed[1].get("kind") == "constraint" and "title" not in str(untrimmed)
        and not TodoList.objects.filter(title__contains="Weekend").exists(),
        str(untrimmed),
    )
    kind, made = data.ask(
        "insert", model="todos.TodoList", new={"family_id": demo.id, "title": "Weekend", "created_by_id": users["demo_kid"].id}
    )
    made = made.get("row") or {} if kind == "ok" else {}
    in_django = TodoList.objects.filter(pk=made.get("id")).values("title", "created_by_id", "family_id").first()
    check(
        "api",
        "create a list: Django reads it; created_by is the caller, whatever the request says",
        kind == "ok"
        and in_django == {"title": "Weekend", "created_by_id": users["demo_mom"].id, "family_id": demo.id},
        f"{kind} {in_django}",
    )
    weekend = made.get("id")

    due = (timezone.localdate() + timedelta(days=3)).isoformat()
    kind, todo = data.ask(
        "insert",
        model="todos.Todo",
        new={"list_id": weekend, "title": "Bake", "due": due, "assigned_to_id": users["demo_kid"].id},
    )
    todo = todo.get("row") or {} if kind == "ok" else {}
    bake = Todo.objects.filter(pk=todo.get("id")).first()
    check(
        "api",
        "create a todo: Django reads due, assignee and who made it",
        kind == "ok"
        and bake is not None
        and bake.due.isoformat() == due
        and bake.assigned_to_id == users["demo_kid"].id
        and bake.created_by_id == users["demo_mom"].id
        and bake.is_assigned
        and bake.label == "Bake",
        f"{kind}",
    )
    check(
        "api",
        "a new list: open_count 1 in the data API and in Django",
        data.open_count(weekend) == 1 == django_open_counts().get(weekend),
    )

    before = bake.updated if bake else None
    time.sleep(0.01)
    kind, _ = data.ask("update", model="todos.Todo", pk=todo.get("id"), changes={"done": True})
    bake = Todo.objects.filter(pk=todo.get("id")).first()
    check(
        "api",
        "update done; Django: done, label '✓ Bake', open_count 0",
        kind == "ok"
        and bake is not None
        and bake.done
        and bake.label == "✓ Bake"
        and django_open_counts().get(weekend) == 0
        and data.open_count(weekend) == 0,
        f"{kind}",
    )
    check(
        "api",
        "an update moves Todo.updated on (auto_now)",
        bake is not None and before is not None and bake.updated > before,
        f"{before} -> {bake and bake.updated}",
    )
    no_member = data.ask(
        "update", model="todos.Todo", pk=todo.get("id"), changes={"assigned_to_id": users["demo_neighbour"].id}
    )
    check(
        "api",
        "assigning another family's user -> refused, and still assigned to the kid in Django",
        no_member == NOT_ALLOWED("todos.Todo")
        and Todo.objects.get(pk=todo.get("id")).assigned_to_id == users["demo_kid"].id,
        str(no_member),
    )
    # a todo whose assignee is no member (made by Django, where nothing looked): still the
    # family's to change; only a NEW assignee must be a member
    stray = Todo.objects.create(list_id=weekend, title="Stray", assigned_to=users["demo_neighbour"])
    completed = data.ask("update", model="todos.Todo", pk=stray.id, changes={"done": True, "title": "Stray no more"})
    regiven = data.ask("update", model="todos.Todo", pk=stray.id, changes={"assigned_to_id": users["demo_admin"].id})
    cleared = data.ask("update", model="todos.Todo", pk=stray.id, changes={"assigned_to_id": None})
    stray.refresh_from_db()
    check(
        "api",
        "a todo assigned to a non-member is completed, renamed and unassigned; another non-member is refused",
        completed[0] == "ok"
        and regiven == NOT_ALLOWED("todos.Todo")
        and cleared[0] == "ok"
        and (stray.done, stray.title, stray.assigned_to_id) == (True, "Stray no more", None),
        f"{completed[0]} {regiven} {cleared[0]}",
    )
    stray.delete()
    moved_out = data.ask("update", model="todos.Todo", pk=todo.get("id"), changes={"list_id": 999999})
    check("api", "a todo does not move to a list that is not the family's", moved_out == NOT_ALLOWED("todos.Todo"), str(moved_out))
    for title, why in [("Bake\u00a0", "a no-break space at its end"), ("\u200b", "only a zero-width character")]:
        refused = data.ask("update", model="todos.Todo", pk=todo.get("id"), changes={"title": title})
        check(
            "api",
            f"a title with {why} is refused by Django's rule in the database",
            refused[0] == "error" and refused[1].get("kind") == "constraint" and Todo.objects.get(pk=todo.get("id")).title == "Bake",
            str(refused),
        )
    unknown_field = data.ask("update", model="todos.Todo", pk=todo.get("id"), changes={"done": True, "colour": "red"})
    check(
        "api",
        "an unknown field -> refused (bad_json)",
        unknown_field[0] == "error" and unknown_field[1].get("error", {}).get("kind") == "bad_json",
        str(unknown_field),
    )
    for field, value in [("created_by_id", users["demo_dad"].id), ("updated", "2020-01-01T00:00:00+00:00")]:
        fixed = data.ask("update", model="todos.Todo", pk=todo.get("id"), changes={field: value})
        check("api", f"{field} is not a client's to change", fixed == NOT_ALLOWED(f"todos.Todo.{field}"), str(fixed))
    data.ask("update", model="todos.Todo", pk=todo.get("id"), changes={"title": None})
    check(
        "api",
        "a null title never reaches the row (Django: still 'Bake')",
        Todo.objects.get(pk=todo.get("id")).title == "Bake",
    )
    for label in ["accounts.AuthToken", "accounts.OutgoingEmail"]:
        denied = data.ask("list", model=label, query={})
        check("api", f"{label} is not served", denied == NOT_ALLOWED(label), str(denied))
    joining = data.ask(
        "insert",
        model="families.Membership",
        new={"family_id": neighbours.id, "user_id": users["demo_mom"].id, "role": "parent"},
    )
    check(
        "api",
        "a membership is not written through the data API (joining is by invitation)",
        joining == NOT_ALLOWED("families.Membership")
        and not Membership.objects.filter(family=neighbours, user=users["demo_mom"]).exists(),
        str(joining),
    )
    by_password = data.ask(
        "list",
        model="auth.User",
        query={"filter": {"lookup": {"field": "password", "op": "startswith", "value": "pbkdf2"}}},
    )
    check(
        "api",
        "a secret field cannot be asked about",
        by_password[0] == "error" and by_password[1].get("error", {}).get("kind") == "secret",
        str(by_password),
    )

    # across families
    neighbour = (api("POST", "/auth/login", body={"username": "demo_neighbour", "password": password})[1] or {}).get(
        "token"
    )
    check("api", "login demo_neighbour", bool(neighbour))
    theirs = Data(api, neighbour)
    milk = Todo.objects.get(title="Milk")
    garden = TodoList.objects.get(family=neighbours)
    own = theirs.rows("todos.TodoList")
    check("api", "neighbour: every list they read is their own family's", [x["id"] for x in own] == [garden.id], str(own))
    snapshot = (TodoList.objects.count(), Todo.objects.count(), Todo.objects.get(pk=milk.id).done)
    nothing = {"total": 0, "by_model": []}
    via_todos = {"filter": {"via": {"relation": "todos", "cond": {"lookup": {"field": "title", "op": "exact", "value": "Milk"}}}}}
    attempts = [
        ("the other family's lists by a query", ("list", {"model": "todos.TodoList", "query": {"filter": {"lookup": {"field": "family_id", "op": "exact", "value": demo.id}}}}), ("ok", {"rows": []})),
        ("a list of theirs by its key", ("get", {"model": "todos.TodoList", "pk": groceries.id}), ("ok", {"row": None})),
        ("a todo of theirs by its key", ("get", {"model": "todos.Todo", "pk": milk.id}), ("ok", {"row": None})),
        ("their lists through a condition on the todos", ("count", {"model": "todos.TodoList", "query": via_todos}), ("ok", {"count": 0})),
        ("the count of a list of theirs", ("expression_values", {"model": "todos.TodoList", "name": "open_count", "pks": [groceries.id]}), ("ok", {"values": []})),
        ("a list into their family", ("insert", {"model": "todos.TodoList", "new": {"family_id": demo.id, "title": "Mine now"}}), NOT_ALLOWED("todos.TodoList")),
        ("a todo into their list", ("insert", {"model": "todos.Todo", "new": {"list_id": groceries.id, "title": "Mine now"}}), NOT_ALLOWED("todos.Todo")),
        ("a change of their todo", ("update", {"model": "todos.Todo", "pk": milk.id, "changes": {"done": False}}), ("error", {"kind": "does_not_exist", "model": "todos.Todo"})),
        ("a delete of their todo", ("delete", {"model": "todos.Todo", "pk": milk.id}), ("ok", {"deleted": nothing})),
        ("a delete of their list", ("delete", {"model": "todos.TodoList", "pk": groceries.id}), ("ok", {"deleted": nothing})),
        ("a bulk delete of every todo named Milk", ("delete_where", {"model": "todos.Todo", "query": {"filter": {"lookup": {"field": "title", "op": "exact", "value": "Milk"}}}}), ("ok", {"deleted": nothing})),
    ]
    for what, (op, keys), expected_answer in attempts:
        answer = theirs.ask(op, **keys)
        check("api", f"neighbour: {what} -> as if it were not there", answer == expected_answer, str(answer)[:120])
    moved = theirs.rows("todos.Todo")
    if moved:
        out = theirs.ask("update", model="todos.Todo", pk=moved[0]["id"], changes={"list_id": groceries.id})
        check(
            "api",
            "neighbour: moving a todo of their own into the other family's list -> refused, undone",
            out == NOT_ALLOWED("todos.Todo") and Todo.objects.get(pk=moved[0]["id"]).list_id == garden.id,
            str(out),
        )
    check(
        "api",
        "neighbour: nothing of the other family changed in Django",
        (TodoList.objects.count(), Todo.objects.count(), Todo.objects.get(pk=milk.id).done) == snapshot,
    )
    missing = theirs.ask("update", model="todos.Todo", pk=999999, changes={"done": False})
    check(
        "api",
        "a missing id -> the same answer as another family's",
        missing == ("error", {"kind": "does_not_exist", "model": "todos.Todo"}),
        str(missing),
    )
    theirs.close()

    # deletes
    gone = data.ask("delete", model="todos.Todo", pk=todo.get("id"))
    check(
        "api",
        "delete a todo: gone in Django",
        gone == ("ok", {"deleted": {"total": 1, "by_model": [["todos.Todo", 1]]}})
        and not Todo.objects.filter(pk=todo.get("id")).exists(),
        str(gone),
    )
    sweep = data.ask("insert", model="todos.Todo", new={"list_id": weekend, "title": "Sweep"})
    had = Todo.objects.filter(list_id=weekend).exists()
    kind, cascade = data.ask("delete", model="todos.TodoList", pk=weekend)
    check(
        "api",
        "delete a list with a todo: it and its todos gone in Django (CASCADE)",
        sweep[0] == "ok"
        and had
        and kind == "ok"
        and cascade["deleted"]["total"] == 2
        and sorted(map(tuple, cascade["deleted"]["by_model"])) == [("todos.Todo", 1), ("todos.TodoList", 1)]
        and not TodoList.objects.filter(pk=weekend).exists()
        and not Todo.objects.filter(list_id=weekend).exists(),
        str(cascade),
    )

    def ended(connection: Data) -> str:
        """What a connection whose session ended answers to its next request."""
        try:
            return str(connection.ask("count", model="todos.Todo", query={}))
        except Closed as closed:
            return f"closed {closed.code}"
        finally:
            connection.close()

    # tokens
    dad = (api("POST", "/auth/login", body={"username": "demo_dad", "password": password})[1] or {}).get("token", "")
    row = AuthToken.objects.filter(token_hash=hashlib.sha256(dad.encode()).hexdigest()).first()
    if not check(
        "api",
        "Django stores the token's SHA-256 only, bound to the password",
        row is not None and row.user.username == "demo_dad" and row.is_valid_for_password,
    ):
        raise RuntimeError("no token row for demo_dad's login: the token checks cannot go on")
    check("api", "dad's token works", api("GET", "/me", token=dad)[0] == 200)
    dads = Data(api, dad)
    check("api", "dad's data connection answers", dads.ask("count", model="todos.Todo", query={})[0] == "ok")
    AuthToken.objects.filter(pk=row.pk).update(expires=timezone.now() - timedelta(seconds=1))
    check("api", "an expired token -> 401", code(api("GET", "/me", token=dad)) == "401 unauthorized")
    answered = ended(dads)
    check(
        "api",
        "an expired token: the open data connection is closed at its next request (4401), a new one refused (401)",
        answered == "closed 4401" and Data.refused(api, dad) == 401,
        answered,
    )
    out = manage(env, "purge_expired_tokens")
    check("api", "purge_expired_tokens deletes it", not AuthToken.objects.filter(pk=row.pk).exists(), out.strip())

    kid = (api("POST", "/auth/login", body={"username": "demo_kid", "password": password})[1] or {}).get("token", "")
    kids = Data(api, kid)
    check("api", "logout -> 204", api("POST", "/auth/logout", token=kid)[0] == 204)
    answered = ended(kids)
    check("api", "after logout the open data connection is closed (4401)", answered == "closed 4401", answered)
    check(
        "api",
        "after logout the token -> 401, its row gone",
        code(api("GET", "/me", token=kid)) == "401 unauthorized"
        and not AuthToken.objects.filter(token_hash=hashlib.sha256(kid.encode()).hexdigest()).exists(),
    )

    dad = (api("POST", "/auth/login", body={"username": "demo_dad", "password": password})[1] or {}).get("token", "")
    dads = Data(api, dad)
    User.objects.filter(username="demo_dad").update(password=make_password(password + "-new"))
    answered = ended(dads)
    check(
        "api",
        "a password changed by QuerySet.update: the open data connection is closed (4401), a new one refused (401)",
        answered == "closed 4401" and Data.refused(api, dad) == 401,
        answered,
    )
    check(
        "api",
        "a password changed by QuerySet.update (no signal): the token row stays, the API refuses it",
        AuthToken.objects.filter(user__username="demo_dad").exists()
        and code(api("GET", "/me", token=dad)) == "401 unauthorized",
    )

    # the password change in the Django admin
    new_password = password + "-changed"
    changed = browser is not None and browser.change_password(users["demo_mom"].id, new_password)
    mom_user = User.objects.get(username="demo_mom")
    check("django", "admin: change demo_mom's password", changed and mom_user.check_password(new_password))
    check(
        "api",
        "after the admin's change: mom's tokens are deleted (signal)",
        not AuthToken.objects.filter(user=mom_user).exists(),
    )
    check(
        "api",
        "after the admin's change: the old token -> 401",
        code(api("GET", "/me", token=mom)) == "401 unauthorized",
    )
    answered = ended(data)
    check(
        "api",
        "after the admin's change: mom's open data connection is closed (4401), a new one refused (401)",
        answered == "closed 4401" and Data.refused(api, mom) == 401,
        answered,
    )
    old = api("POST", "/auth/login", body={"username": "demo_mom", "password": password})
    check("api", "after the admin's change: the old password -> 401", code(old) == "401 invalid_credentials", code(old))
    new = api("POST", "/auth/login", body={"username": "demo_mom", "password": new_password})
    check("api", "after the admin's change: the new password logs in", new[0] == 200, code(new))

    User.objects.filter(username="demo_kid").update(is_active=False)
    kid_login = api("POST", "/auth/login", body={"username": "demo_kid", "password": password})
    check(
        "api",
        "an inactive user -> 401 invalid_credentials",
        code(kid_login) == "401 invalid_credentials",
        code(kid_login),
    )

    # --- invitations and sign-in providers ---
    links = invitation_checks(check, env, work, api, password, (new[1] or {}).get("token", ""))

    # secrets in everything the API answered
    hashes = list(AuthToken.objects.values_list("token_hash", "password_fingerprint"))
    hashes += [(link, hashlib.sha256(link.encode()).hexdigest()) for link in links]
    stored = list(User.objects.values_list("password", flat=True))
    leaked = [
        body
        for body in api.bodies
        if re.search(r'"(password|token_hash|password_fingerprint|app_secret|is_staff|is_superuser|date_joined)"\s*:|pbkdf2', body)
        or any(h in body for pair in hashes for h in pair)
        or any(p in body for p in stored)
    ]
    check(
        "api",
        f"no secret in any of the {len(api.bodies)} answers (the endpoints' and the data API's)",
        not leaked,
        f"{len(leaked)} answer(s)",
    )

    # --- models_rs again, on the rows the API changed ---
    model_layers(check, env, work, "after the API's writes", django_open_counts)


def invitation_checks(check: Checks, env, work: Path, api: Http, password: str, mom: str) -> list[str]:
    """Invitations end to end, and the sign-in providers of a stack that configures none. The
    link tokens it saw (for the check that no answer carries one)."""
    from accounts.models import OutgoingEmail
    from allauth.socialaccount.models import SocialAccount
    from django.contrib.auth import get_user_model
    from django.utils import timezone
    from families.models import Family, Invitation, Membership

    User = get_user_model()
    demo = Family.objects.get(name="Demo family")
    base = f"/families/{demo.id}/invitations"

    def token_of(username: str, pw: str = password) -> str:
        return (api("POST", "/auth/login", body={"username": username, "password": pw})[1] or {}).get("token", "")

    # no provider is configured here, the API says so and accepts none
    status, config = api("GET", "/auth/config")
    check(
        "api",
        "/auth/config: no sign-in provider is configured in the demo; password login is offered (DEBUG, all)",
        status == 200
        and [config[p]["configured"] for p in ("google", "apple", "facebook")] == [False] * 3
        and config["password_login"] is True,
        f"{status} {config}",
    )
    refused = [
        code(api("POST", "/auth/provider", body={"provider": p, "id_token": "x.y.z", "nonce": "n" * 32}))
        for p in ("google", "apple", "facebook")
    ]
    check(
        "api",
        "a provider that is not configured is refused: 422 provider_not_configured",
        refused == ["422 provider_not_configured"] * 3 and not SocialAccount.objects.exists(),
        str(refused),
    )

    # an organiser invites: the row and its mail, in one transaction
    made = api("POST", base, token=mom, body={"email": "guest@example.org"})
    body = made[1] or {}
    invitation = Invitation.objects.filter(pk=body.get("id")).first()
    queued = OutgoingEmail.objects.filter(invitation=invitation).first() if invitation else None
    check(
        "api",
        "an organiser invites -> 201, without the token or its hash",
        made[0] == 201 and body.get("is_open") is True and not {"token", "token_hash"} & set(body),
        code(made),
    )
    if invitation is None or queued is None:
        check("django", "the invitation and its mail are rows", False, "missing")
        return []
    link = queued.token
    check(
        "django",
        "the invitation: open, 7 days, by demo_mom; only the SHA-256 of the link's token is stored",
        invitation.is_open(timezone.now())
        and invitation.expires - invitation.created == Invitation.LIFETIME
        and invitation.invited_by.username == "demo_mom"
        and invitation.token_hash == Invitation.hash_token(link)
        and len(link) == 43,
    )

    # only an organiser: a child of the family is forbidden, another family's member finds nothing
    User.objects.filter(username="demo_kid").update(is_active=True)
    kid, neighbour = token_of("demo_kid"), token_of("demo_neighbour")
    answers = [
        code(api("POST", base, token=kid, body={"email": "x@example.org"})),
        code(api("GET", base, token=kid)),
        code(api("POST", base, token=neighbour, body={"email": "x@example.org"})),
        code(api("GET", base, token=neighbour)),
    ]
    check(
        "api",
        "invitations are the organisers': a child -> 403 forbidden, another family -> 404",
        answers == ["403 forbidden", "403 forbidden", "404 not_found", "404 not_found"]
        and Invitation.objects.count() == 1,
        str(answers),
    )

    # Django renders and "sends" the mail: into a file here, nothing leaves the machine
    mail = work / "mail"
    outbox_env = dict(env, EMAIL_FILE_PATH=str(mail), WEB_BASE_URL="https://todo.example.org")
    first = manage(outbox_env, "send_outbox")
    texts = [f.read_text() for f in mail.iterdir()] if mail.exists() else []
    queued.refresh_from_db()
    check(
        "django",
        "send_outbox: the mail (fixed wording, no name anybody chose) has the link; the token is forgotten",
        "1 sent" in first
        and len(texts) == 1
        and "guest@example.org" in texts[0]
        and f"https://todo.example.org/i/{link}" in texts[0]
        and "You have been invited to join a family on Family Todo" in texts[0]
        and "Demo family" not in texts[0]
        and "demo_mom" not in texts[0]
        and queued.token == ""
        and queued.sent_at is not None
        and link not in first,
        first.strip(),
    )
    again = manage(outbox_env, "send_outbox")
    check("django", "send_outbox again sends nothing", "0 sent" in again and len(list(mail.iterdir())) == 1, again.strip())

    # the fronts ask before anybody joins: the preview says which family and who invited
    asked = api("POST", "/invitations/preview", token=neighbour, body={"token": link})
    check(
        "api",
        "a link is previewed without being used: the family, who invited, and nobody joined",
        asked[0] == 200
        and asked[1] == {"family_name": "Demo family", "invited_by": "demo_mom"}
        and not Membership.objects.filter(family=demo, user__username="demo_neighbour").exists()
        and Invitation.objects.get(pk=invitation.pk).is_open(timezone.now()),
        code(asked),
    )

    # the link is the authorisation, once
    member = api("POST", "/invitations/accept", token=kid, body={"token": link})
    check(
        "api",
        "a member who opens the link: 200 already_member, no second membership, the link still open",
        member[0] == 200
        and (member[1] or {}).get("already_member") is True
        and Membership.objects.filter(family=demo, user__username="demo_kid").count() == 1
        and Invitation.objects.get(pk=invitation.pk).is_open(timezone.now()),
        code(member),
    )
    joined = api("POST", "/invitations/accept", token=neighbour, body={"token": link})
    invitation.refresh_from_db()
    check(
        "api",
        "the link is accepted -> 200, a member of the family with the invitation's role (read in Django)",
        joined[0] == 200
        and (joined[1] or {}).get("family", {}).get("name") == "Demo family"
        and Membership.objects.filter(family=demo, user__username="demo_neighbour", role=invitation.role).count() == 1
        and invitation.accepted_by.username == "demo_neighbour"
        and not invitation.is_open(timezone.now()),
        code(joined),
    )
    # one data connection, kept through the leave below: the family's rows are the new member's
    # to read now, and no longer at the first request after leaving, on the same connection
    joined_data = Data(api, neighbour)
    lists = joined_data.rows("todos.TodoList", family_id=demo.id)
    check("api", "the new member reads the family's lists (data API)", len(lists) == 2, str(len(lists)))

    # a join is the person's to undo; a family keeps an organiser
    left = api("POST", f"/families/{demo.id}/leave", token=neighbour)
    again = api("POST", f"/families/{demo.id}/leave", token=neighbour)
    check(
        "api",
        "a member leaves -> 204, the membership is gone (read in Django); leaving again -> 404",
        left[0] == 204
        and not Membership.objects.filter(family=demo, user__username="demo_neighbour").exists()
        and code(again) == "404 not_found",
        code(left),
    )
    check(
        "api",
        "after leaving, the same data connection shows nothing of the family at the next request",
        joined_data.rows("todos.TodoList", family_id=demo.id) == []
        and joined_data.ask("get", model="families.Family", pk=demo.id) == ("ok", {"row": None}),
    )
    joined_data.close()
    home = Family.objects.get(name="Demo neighbours")
    last = api("POST", f"/families/{home.id}/leave", token=neighbour)
    check(
        "api",
        "the last organiser of a family cannot leave it -> 422, and stays",
        code(last) == "422 validation_failed"
        and "last organiser" in (last[1] or {}).get("error", {}).get("message", "")
        and Membership.objects.filter(family=home, user__username="demo_neighbour").exists(),
        code(last),
    )

    # used, revoked, expired, unknown: one answer
    revoked = api("POST", base, token=mom, body={"email": "revoked@example.org", "role": "parent"})
    revoked_id = (revoked[1] or {}).get("id")
    revoked_link = OutgoingEmail.objects.get(invitation_id=revoked_id).token
    gone = api("DELETE", f"{base}/{revoked_id}", token=mom)
    check(
        "api",
        "an organiser revokes -> 204; the unsent mail forgets its token",
        gone[0] == 204
        and Invitation.objects.get(pk=revoked_id).revoked_at is not None
        and OutgoingEmail.objects.get(invitation_id=revoked_id).token == "",
        code(gone),
    )
    expired = api("POST", base, token=mom, body={"email": "late@example.org"})
    expired_id = (expired[1] or {}).get("id")
    expired_link = OutgoingEmail.objects.get(invitation_id=expired_id).token
    Invitation.objects.filter(pk=expired_id).update(expires=timezone.now() - timedelta(seconds=1))
    admin = token_of("demo_admin")
    before = Membership.objects.count()
    unknown = secrets.token_urlsafe(32)
    refusals = [
        api("POST", "/invitations/accept", token=admin, body={"token": t})
        for t in (link, revoked_link, expired_link, unknown, "short")
    ]
    previews = [
        api("POST", "/invitations/preview", token=admin, body={"token": t}) for t in (link, revoked_link, unknown)
    ]
    check(
        "api",
        "a used, a revoked, an expired, an unknown and a malformed link -> one answer, accepted or previewed",
        {code(r) for r in refusals + previews} == {"422 invitation_refused"}
        and len({json.dumps((r[1] or {}).get("error", {}).get("message")) for r in refusals + previews}) == 1
        and Membership.objects.count() == before,
        str([code(r) for r in refusals]),
    )
    check(
        "api",
        "accepting needs a session: no token -> 401",
        code(api("POST", "/invitations/accept", body={"token": link})) == "401 unauthorized",
    )

    # the organiser's list: who joined, and `is_open` as the Rust member says it is Django's
    listed = api("GET", base, token=mom)
    rows = {row["id"]: row for row in (listed[1] or [])}
    now = timezone.now()
    django_open = {i.pk: i.is_open(now) for i in Invitation.objects.all()}
    check(
        "api",
        "the list: newest first, who joined, and is_open (Rust, by hand) = Invitation.is_open (Django) on every row",
        listed[0] == 200
        and [row["email"] for row in listed[1]] == ["late@example.org", "revoked@example.org", "guest@example.org"]
        and {pk: row["is_open"] for pk, row in rows.items()} == django_open
        and sorted(django_open.values()) == [False, False, False]
        and rows[invitation.pk]["accepted_by"]["username"] == "demo_neighbour",
        code(listed),
    )
    still = api("POST", base, token=mom, body={"email": "open@example.org"})
    open_id = (still[1] or {}).get("id")
    check(
        "api",
        "an open invitation is open in both layers",
        (still[1] or {}).get("is_open") is True and Invitation.objects.get(pk=open_id).is_open(timezone.now()),
    )
    open_link = OutgoingEmail.objects.get(invitation_id=open_id).token
    return [link, revoked_link, expired_link, open_link]


def rows_by_pk(work: Path, env, label: str) -> dict:
    manage(env, "orm_bridge", "parity", "--out", str(work / "parity.json"), "--rows", str(work / "rows.json"))
    return {e["row"]["id"]: e["row"] for e in json.loads((work / "rows.json").read_text()) if e["model"] == label}


def model_layers(check: Checks, env, work: Path, when: str, django_open_counts) -> None:
    """The generated Rust on the rows Django wrote: both stores, the members, the secrets."""
    from todos.models import Todo, TodoList

    layer = "models_rs"
    parity, rows_file = work / "parity.json", work / "rows.json"
    manage(env, "orm_bridge", "parity", "--out", str(parity), "--rows", str(rows_file))
    rows = json.loads(rows_file.read_text())
    test_env = dict(env, BRIDGE_ROWS_FILE=str(rows_file), BRIDGE_PARITY_FILE=str(parity))
    tests = subprocess.run(
        ["cargo", "test", "--locked", "--quiet", "--features", "seaorm", "--", "--nocapture"],
        cwd=MODELS,
        env=test_env,
        capture_output=True,
        text=True,
        check=False,
    )
    ran = re.findall(r"(parity: compared \d+ values|serde: compared \d+ rows)", tests.stdout)
    check(
        layer,
        f"generated tests: smoke, serde, parity ({when})",
        tests.returncode == 0,
        (tests.stdout + tests.stderr)[-1500:],
    )
    check(
        layer,
        f"generated tests compared rows: {', '.join(ran) or 'nothing'}",
        len(ran) == 2 and all(not r.endswith(" 0 values") and not r.endswith(" 0 rows") for r in ran),
    )

    done = subprocess.run(
        [str(MODELS / "target" / "debug" / "examples" / "layers")],
        cwd=MODELS,
        env=dict(env, BRIDGE_ROWS_FILE=str(rows_file)),
        capture_output=True,
        text=True,
        check=False,
    )
    if not check(
        layer, f"read every row through SeaOrmStore and MemoryStore ({when})", done.returncode == 0, done.stderr[-1500:]
    ):
        return
    rust = json.loads(done.stdout)
    django_rows: dict[str, dict] = {}
    for e in rows:
        django_rows.setdefault(e["model"], {})[json.dumps(e["row"]["id"])] = e["row"]
    # What each comparison proves differs per store: SeaOrmStore reads the database itself;
    # MemoryStore is filled from Django's export (rows.json), so its rows line is a round trip of
    # that export, and its open_count values are SeaOrmStore's, loaded (it computes no @expression).
    names = {
        "seaorm": ("SeaOrmStore", "read from the database", "computed in SQL"),
        "memory": (
            "MemoryStore",
            "loaded from Django's export and read back (a round trip, not a database read)",
            "loaded from SeaOrmStore (equal to its line by construction)",
        ),
    }
    for store in ("seaorm", "memory"):
        view = rust[store]
        name, rows_how, count_how = names[store]
        same = {
            label: {json.dumps(r["id"]): r for r in got} == django_rows.get(label, {})
            for label, got in view["rows"].items()
        }
        check(
            layer,
            f"{name}: {len(rows)} rows {rows_how} = Django's JSON form",
            all(same.values()),
            str([k for k, v in same.items() if not v]),
        )
        todos = {
            str(t.id): {
                "label": t.label,
                "is_assigned": t.is_assigned,
                "cleaned_title": t.cleaned_title,
                "title_problem": t.title_problem,
            }
            for t in Todo.objects.all()
        }
        check(
            layer,
            f"{name}: @shared label, is_assigned and the title rule computed in Rust = Django's on {len(todos)} todos",
            view["todos"] == todos,
            diff(view["todos"], todos),
        )
        titles = {l.pk: (l.cleaned_title, l.title_problem) for l in TodoList.objects.all()}
        counts = {
            str(k): {"open_count": v, "cleaned_title": titles[k][0], "title_problem": titles[k][1]}
            for k, v in django_open_counts().items()
        }
        check(
            layer,
            f"{name}: @expression open_count {count_how}, and the title rule, = Django's on {len(counts)} lists",
            view["lists"] == counts,
            diff(view["lists"], counts),
        )
    ordered = list(
        TodoList.objects.annotate(n=TodoList.open_count.expr)
        .filter(n__gt=0)
        .order_by("-n", "id")
        .values_list("id", flat=True)
    )
    check(
        layer,
        "filter and order by open_count: SeaOrmStore (SQL) and MemoryStore (on the loaded values) = Django",
        rust["seaorm"]["lists_with_open_todos"] == rust["memory"]["lists_with_open_todos"] == ordered,
        f"{rust['seaorm']['lists_with_open_todos']} {rust['memory']['lists_with_open_todos']} {ordered}",
    )
    secrets = rust["secrets"]
    tokens = [s for s in secrets if s["model"] == "accounts.AuthToken"]
    check(
        layer,
        f"secrets read from the database: {len(secrets)} ({len(tokens)} of tokens)",
        bool(tokens) and all(s["read"] for s in secrets),
    )
    check(
        layer,
        "no secret in the JSON form",
        not any(s["in_json"] for s in secrets),
        str([(s["model"], s["pk"], s["field"]) for s in secrets if s["in_json"]]),
    )
    check(
        layer,
        "no secret in Debug, '<secret>' in its place",
        not any(s["in_debug"] for s in secrets) and all(s["debug_marked"] for s in secrets),
    )
    leaked = [e for e in rows if set(e["row"]) & {"password", "token_hash", "password_fingerprint"}]
    check(layer, "no secret in Django's rows file (parity --rows)", not leaked)


def diff(a: dict, b: dict) -> str:
    return "; ".join(f"{k}: rust {a.get(k)} django {b.get(k)}" for k in sorted(set(a) | set(b)) if a.get(k) != b.get(k))


class Browser:
    """The Django admin through its forms, with a session cookie and CSRF tokens."""

    def __init__(self, base: str):
        self.base = base
        self.jar = http.cookiejar.CookieJar()
        self.opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(self.jar))

    def get(self, path: str) -> tuple[int, str]:
        try:
            with self.opener.open(self.base + path, timeout=30) as response:
                return response.status, response.read().decode()
        except urllib.error.HTTPError as error:
            return error.code, error.read().decode()

    def post(self, path: str, fields: dict[str, str]) -> tuple[int, str, str]:
        csrf = next((c.value for c in self.jar if c.name == "csrftoken"), "")
        data = urllib.parse.urlencode(dict(fields, csrfmiddlewaretoken=csrf)).encode()
        request = urllib.request.Request(self.base + path, data=data, method="POST")
        request.add_header("Referer", self.base + path)
        with self.opener.open(request, timeout=30) as response:  # follows the redirect
            return response.status, response.geturl(), response.read().decode()

    def change_password(self, user_id: int, password: str) -> bool:
        path = f"/admin/auth/user/{user_id}/password/"
        if self.get(path)[0] != 200:
            return False
        status, url, _ = self.post(path, {"password1": password, "password2": password, "usable_password": "true"})
        return status == 200 and urllib.parse.urlsplit(url).path == f"/admin/auth/user/{user_id}/change/"


def admin_session(base: str, username: str, password: str) -> Browser | None:
    browser = Browser(base)
    browser.get("/admin/login/")
    _, url, _ = browser.post("/admin/login/?next=/admin/", {"username": username, "password": password})
    return browser if urllib.parse.urlsplit(url).path == "/admin/" else None


if __name__ == "__main__":
    actions = {"run": run, "reset": reset, "check": check}
    action = actions.get(sys.argv[1] if len(sys.argv) > 1 else "")
    sys.exit(action() if action else __doc__)
