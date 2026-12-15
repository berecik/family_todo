"""The demo stack, and the check of its three layers on the same rows.

    make demo         # python ../scripts/demo.py run, in backend/ under `uv run`
    make demo-check   # python ../scripts/demo.py check

`run` starts the throw-away PostgreSQL (docker compose), migrates, seeds the demo data once
(`seed_demo`: its generated password goes to .demo/credentials.json), starts the Django admin and
the Rust API, prints the URLs and the demo logins, and stops both on Ctrl-C.

`check` does the same on a database of its own (`family_todo_demo_check`, dropped and created
again on every run through `docker compose exec`, so it can never reach another server) and on
ports of its own, then compares the layers on the same rows and prints one line per check:

- django: the models, their `@shared` and `@expression` members, the constraints, the admin;
- models_rs: the rows as SeaOrmStore and MemoryStore read them, the members the generated Rust
  computes, the secrets (never in JSON nor Debug), and the generated tests (smoke, serde, parity);
- api: every endpoint over HTTP, read back in Django: login, me, lists, todos, refusals across
  families, token expiry, logout, a password change in the Django admin.

It exits 1 when any check fails. Passwords and tokens are never printed by `check`; `run` prints
the generated demo password, which is demo-only (seed_demo refuses to run with DEBUG off).
"""

import hashlib
import http.cookiejar
import json
import os
import re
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
CHECK_DB = "family_todo_demo_check"
DB_NAME = re.compile(r"^[a-z][a-z0-9_]{0,62}$")


# --- processes -----------------------------------------------------------------------------------


def environment(db: str) -> dict[str, str]:
    """Django's and the API's settings for the throw-away server, database `db`."""
    env = dict(os.environ)
    env.pop("VIRTUAL_ENV", None)
    env.update(
        DEBUG="1",
        POSTGRES_DB=db,
        POSTGRES_USER="postgres",
        POSTGRES_PASSWORD="postgres",
        POSTGRES_HOST="127.0.0.1",
        POSTGRES_PORT="5455",
        DATABASE_URL=f"postgres://postgres:postgres@127.0.0.1:5455/{db}",
    )
    return env


def sh(args: list[str], cwd: Path, env: dict[str, str], quiet: bool = True) -> str:
    """Runs a command; its output on failure (it never carries a password: none is passed)."""
    done = subprocess.run(args, cwd=cwd, env=env, capture_output=True, text=True, check=False)
    if done.returncode != 0:
        sys.stderr.write(done.stdout[-4000:] + done.stderr[-4000:])
        raise SystemExit(f"failed: {' '.join(args)} (in {cwd.relative_to(ROOT)})")
    if not quiet:
        sys.stdout.write(done.stdout)
    return done.stdout


def manage(env: dict[str, str], *args: str, quiet: bool = True) -> str:
    return sh([sys.executable, "manage.py", *args], BACKEND, env, quiet)


def database_up() -> None:
    sh(["docker", "compose", "up", "-d", "--wait", "db"], ROOT, dict(os.environ))


def psql(sql: str) -> None:
    sh(
        ["docker", "compose", "exec", "-T", "db", "psql", "-U", "postgres", "-v", "ON_ERROR_STOP=1", "-qc", sql],
        ROOT,
        dict(os.environ),
    )


def port_free(addr: str) -> None:
    host, port = addr.rsplit(":", 1)
    with socket.socket() as s:
        # as the servers bind: a port whose last connections are in TIME_WAIT is free
        s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:
            s.bind((host, int(port)))
        except OSError:
            raise SystemExit(f"{addr} is in use: stop what listens there (or choose other addresses)") from None


class Servers:
    """The Django admin (runserver, no reloader) and the Rust API, started and stopped by pid."""

    def __init__(self, env: dict[str, str], admin: str, api: str, logs: Path):
        self.env, self.admin, self.api, self.logs = env, admin, api, logs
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

    def spawn(self, args, cwd, env, name) -> None:
        with open(self.logs / f"{name}.log", "w") as log:  # the child keeps its own descriptor
            self.procs.append(subprocess.Popen(args, cwd=cwd, env=env, stdout=log, stderr=subprocess.STDOUT))

    def wait(self, url: str, what: str) -> None:
        for _ in range(150):
            if any(p.poll() is not None for p in self.procs):
                self.stop()
                raise SystemExit(f"{what} stopped at start: see {self.logs}")
            try:
                urllib.request.urlopen(url, timeout=1)
                return
            except urllib.error.HTTPError:
                return  # it answers
            except OSError:
                time.sleep(0.2)
        self.stop()
        raise SystemExit(f"{what} did not answer on {url}: see {self.logs}")

    def stop(self) -> None:
        for p in self.procs:
            if p.poll() is None:
                p.send_signal(signal.SIGTERM)
        for p in self.procs:
            try:
                p.wait(timeout=10)
            except subprocess.TimeoutExpired:
                p.kill()
        self.procs = []


# --- make demo ------------------------------------------------------------------------------------


def run() -> None:
    db = os.environ.get("POSTGRES_DB", "family_todo")
    admin = os.environ.get("DEMO_ADMIN_BIND", "127.0.0.1:8000")
    api = os.environ.get("BIND", "127.0.0.1:8088")
    env = environment(db)
    credentials = Path(os.environ.get("DEMO_CREDENTIALS_FILE", ROOT / ".demo" / "credentials.json"))
    env["DEMO_CREDENTIALS_FILE"] = str(credentials)

    print("database: docker compose, 127.0.0.1:5455 ...", flush=True)
    database_up()
    manage(env, "migrate", "--no-input")
    seeded = "exists already" not in try_seed(env)
    print("demo data: " + ("seeded now" if seeded else "seeded before, kept"))
    servers = Servers(env, admin, api, ROOT / ".demo" / "logs")
    print("building and starting Django and the API ...", flush=True)
    servers.start()
    print(f"""
Family Todo demo (DEMO ONLY: a throw-away database, demo passwords)

  Django admin  http://{admin}/admin/        login demo_admin (or a superuser of yours: make admin)
  Rust API      http://{api}                 logins demo_mom, demo_dad, demo_kid (Demo family),
                                                     demo_neighbour (Demo neighbours)
  database      {db} on 127.0.0.1:5455
  logs          .demo/logs/""")
    if credentials.exists():
        stored = json.loads(credentials.read_text())
        print(
            f"  password      {stored['password']}   (demo only, from {credentials.relative_to(ROOT)}"
            f"; users: {', '.join(stored['logins'])})"
        )
    else:
        print("  password      the DEMO_PASSWORD you seeded with")
    print(
        f"""
Try it (another terminal):
  TOKEN=$(jq -n --arg p "$(jq -r .password .demo/credentials.json)" '{{username: "demo_mom", password: $p}}' |
    curl -s -X POST http://{api}/auth/login -H 'Content-Type: application/json' -d @- | jq -r .token)
  curl -s http://{api}/me -H "Authorization: Bearer $TOKEN" | jq

Ctrl-C stops Django and the API (the database keeps running: make down).""",
        flush=True,
    )
    try:
        while all(p.poll() is None for p in servers.procs):
            time.sleep(0.5)
        print("a server stopped: see .demo/logs/")
    except KeyboardInterrupt:
        pass
    finally:
        servers.stop()
        print("stopped")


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


def code(answer) -> str:
    status, body = answer
    return f"{status} {(body or {}).get('error', {}).get('code', '') if isinstance(body, dict) else ''}".strip()


def check() -> int:
    db = os.environ.get("DEMO_CHECK_DB", CHECK_DB)
    if not DB_NAME.match(db) or db == "family_todo":
        raise SystemExit(f"DEMO_CHECK_DB={db}: a name of its own (it is dropped on every run), [a-z0-9_]")
    admin_addr = os.environ.get("DEMO_CHECK_ADMIN_BIND", "127.0.0.1:8010")
    api_addr = os.environ.get("DEMO_CHECK_API_BIND", "127.0.0.1:8098")
    work = Path(tempfile.mkdtemp(prefix="family-todo-demo-check-"))
    env = environment(db)
    env.pop("DEMO_PASSWORD", None)
    env["DEMO_CREDENTIALS_FILE"] = str(work / "credentials.json")

    print(f"stack: database {db} (dropped and created again), Django {admin_addr}, API {api_addr}", flush=True)
    database_up()
    psql(f'DROP DATABASE IF EXISTS "{db}" WITH (FORCE)')
    psql(f'CREATE DATABASE "{db}"')
    manage(env, "migrate", "--no-input")
    manage(env, "seed_demo")
    password = json.loads((work / "credentials.json").read_text())["password"]
    sh(["cargo", "build", "--locked", "--quiet", "--example", "layers", "--features", "seaorm"], MODELS, env)

    os.environ.update(
        {
            k: env[k]
            for k in ("DEBUG", "POSTGRES_DB", "POSTGRES_USER", "POSTGRES_PASSWORD", "POSTGRES_HOST", "POSTGRES_PORT")
        }
    )
    os.environ["DJANGO_SETTINGS_MODULE"] = "family_todo.settings"
    sys.path.insert(0, str(BACKEND))
    import django

    django.setup()

    servers = Servers(env, admin_addr, api_addr, work / "logs")
    servers.start()
    checks = Checks()
    try:
        run_checks(checks, env, work, password, Http(f"http://{api_addr}"), f"http://{admin_addr}")
    finally:
        servers.stop()
    (work / "credentials.json").unlink(missing_ok=True)
    print(f"\n{checks.passed} passed, {checks.failed} failed (database {db} kept for a look)")
    if checks.failed:
        print(f"the servers' logs: {work / 'logs'}")
        return 1
    shutil.rmtree(work, ignore_errors=True)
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

    status, lists = api("GET", f"/families/{demo.id}/lists", token=mom)
    expected = list(TodoList.objects.filter(family=demo).values_list("id", flat=True))  # Meta.ordering
    check(
        "api",
        "lists: Django's rows in Django's ordering",
        status == 200 and [x["id"] for x in lists] == expected,
        f"{status} {lists and [x['id'] for x in lists]} {expected}",
    )
    check(
        "api",
        "lists: open_count = Django's @expression",
        status == 200 and all(x["open_count"] == django_open_counts()[x["id"]] for x in lists),
    )

    status, detail = api("GET", f"/lists/{groceries.id}", token=mom)
    rows = rows_by_pk(work, env, "todos.Todo")
    order = list(groceries.todos.values_list("id", flat=True))  # Todo.Meta.ordering
    check(
        "api",
        "list detail: todos in Django's ordering",
        status == 200 and [t["id"] for t in detail["todos"]] == order,
        f"{status}",
    )
    check(
        "api",
        "list detail: each todo is Django's row (JSON form)",
        status == 200 and all(t == rows[t["id"]] for t in detail["todos"]),
    )

    status, made = api("POST", f"/families/{demo.id}/lists", token=mom, body={"title": "  Weekend  "})
    made = made or {}
    in_django = TodoList.objects.filter(pk=made.get("id")).values("title", "created_by_id", "family_id").first()
    check(
        "api",
        "create a list -> 201, Django reads it (title trimmed, created_by)",
        status == 201
        and in_django == {"title": "Weekend", "created_by_id": users["demo_mom"].id, "family_id": demo.id},
        f"{status} {in_django}",
    )
    weekend = made.get("id")

    due = (timezone.localdate() + timedelta(days=3)).isoformat()
    status, todo = api(
        "POST",
        f"/lists/{weekend}/todos",
        token=mom,
        body={"title": "Bake", "due": due, "assigned_to_id": users["demo_kid"].id},
    )
    todo = todo or {}
    bake = Todo.objects.filter(pk=todo.get("id")).first()
    check(
        "api",
        "create a todo -> 201, Django reads due and assignee",
        status == 201
        and bake is not None
        and bake.due.isoformat() == due
        and bake.assigned_to_id == users["demo_kid"].id
        and bake.is_assigned
        and bake.label == "Bake",
        f"{status}",
    )
    check(
        "api",
        "a new list: open_count 1 in the API and in Django",
        api("GET", f"/lists/{weekend}", token=mom)[1]["open_count"] == 1 == django_open_counts()[weekend],
    )

    before = bake.updated if bake else None
    time.sleep(0.01)
    status, _ = api("PATCH", f"/todos/{todo.get('id')}", token=mom, body={"done": True})
    bake = Todo.objects.filter(pk=todo.get("id")).first()
    check(
        "api",
        "PATCH done -> 200; Django: done, label '✓ Bake', open_count 0",
        status == 200
        and bake.done
        and bake.label == "✓ Bake"
        and django_open_counts()[weekend] == 0
        and api("GET", f"/lists/{weekend}", token=mom)[1]["open_count"] == 0,
        f"{status}",
    )
    check(
        "api",
        "PATCH moves Todo.updated on (auto_now)",
        bake is not None and before is not None and bake.updated > before,
        f"{before} -> {bake and bake.updated}",
    )
    no_member = api("PATCH", f"/todos/{todo.get('id')}", token=mom, body={"assigned_to_id": users["demo_neighbour"].id})
    check(
        "api",
        "assigning another family's user -> 422 not_a_family_member",
        code(no_member) == "422 not_a_family_member",
        code(no_member),
    )
    unknown_field = api("PATCH", f"/todos/{todo.get('id')}", token=mom, body={"done": True, "list_id": 1})
    check("api", "an unknown field -> 422 invalid_body", code(unknown_field) == "422 invalid_body", code(unknown_field))
    check(
        "api",
        "PATCH title null -> 422 validation_failed",
        code(api("PATCH", f"/todos/{todo.get('id')}", token=mom, body={"title": None})) == "422 validation_failed",
    )

    # across families
    neighbour = (api("POST", "/auth/login", body={"username": "demo_neighbour", "password": password})[1] or {}).get(
        "token"
    )
    check("api", "login demo_neighbour", bool(neighbour))
    milk = Todo.objects.get(title="Milk")
    garden = TodoList.objects.get(family=neighbours)
    status, own = api("GET", f"/families/{neighbours.id}/lists", token=neighbour)
    check("api", "neighbour: own family's lists", status == 200 and [x["id"] for x in own] == [garden.id], str(status))
    refusals = [
        ("GET", f"/families/{demo.id}/lists", None),
        ("POST", f"/families/{demo.id}/lists", {"title": "Mine now"}),
        ("GET", f"/lists/{groceries.id}", None),
        ("POST", f"/lists/{groceries.id}/todos", {"title": "Mine now"}),
        ("PATCH", f"/todos/{milk.id}", {"done": False}),
        ("DELETE", f"/todos/{milk.id}", None),
        ("DELETE", f"/lists/{groceries.id}", None),
    ]
    snapshot = (TodoList.objects.count(), Todo.objects.count(), Todo.objects.get(pk=milk.id).done)
    for method, path, body in refusals:
        answer = api(method, path, token=neighbour, body=body)
        check("api", f"neighbour: {method} {path} -> 404 not_found", code(answer) == "404 not_found", code(answer))
    check(
        "api",
        "neighbour: nothing of the other family changed in Django",
        (TodoList.objects.count(), Todo.objects.count(), Todo.objects.get(pk=milk.id).done) == snapshot,
    )
    missing = api("GET", "/lists/999999", token=mom)
    check("api", "a missing id -> the same 404", code(missing) == "404 not_found", code(missing))

    # deletes
    check(
        "api",
        "DELETE a todo -> 204, gone in Django",
        api("DELETE", f"/todos/{todo.get('id')}", token=mom)[0] == 204
        and not Todo.objects.filter(pk=todo.get("id")).exists(),
    )
    api("POST", f"/lists/{weekend}/todos", token=mom, body={"title": "Sweep"})
    check(
        "api",
        "DELETE a list -> 204, it and its todos gone in Django",
        api("DELETE", f"/lists/{weekend}", token=mom)[0] == 204
        and not TodoList.objects.filter(pk=weekend).exists()
        and not Todo.objects.filter(list_id=weekend).exists(),
    )

    # tokens
    dad = (api("POST", "/auth/login", body={"username": "demo_dad", "password": password})[1] or {}).get("token", "")
    row = AuthToken.objects.get(token_hash=hashlib.sha256(dad.encode()).hexdigest())
    check(
        "api",
        "Django stores the token's SHA-256 only, bound to the password",
        row.user.username == "demo_dad" and row.is_valid_for_password,
    )
    check("api", "dad's token works", api("GET", "/me", token=dad)[0] == 200)
    AuthToken.objects.filter(pk=row.pk).update(expires=timezone.now() - timedelta(seconds=1))
    check("api", "an expired token -> 401", code(api("GET", "/me", token=dad)) == "401 unauthorized")
    out = manage(env, "purge_expired_tokens")
    check("api", "purge_expired_tokens deletes it", not AuthToken.objects.filter(pk=row.pk).exists(), out.strip())

    kid = (api("POST", "/auth/login", body={"username": "demo_kid", "password": password})[1] or {}).get("token", "")
    check("api", "logout -> 204", api("POST", "/auth/logout", token=kid)[0] == 204)
    check(
        "api",
        "after logout the token -> 401, its row gone",
        code(api("GET", "/me", token=kid)) == "401 unauthorized"
        and not AuthToken.objects.filter(token_hash=hashlib.sha256(kid.encode()).hexdigest()).exists(),
    )

    dad = (api("POST", "/auth/login", body={"username": "demo_dad", "password": password})[1] or {}).get("token", "")
    User.objects.filter(username="demo_dad").update(password=make_password(password + "-new"))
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

    # secrets in everything the API answered
    hashes = list(AuthToken.objects.values_list("token_hash", "password_fingerprint"))
    stored = list(User.objects.values_list("password", flat=True))
    leaked = [
        body
        for body in api.bodies
        if re.search(r'"(password|token_hash|password_fingerprint)"|pbkdf2', body)
        or any(h in body for pair in hashes for h in pair)
        or any(p in body for p in stored)
    ]
    check("api", f"no secret in any of the {len(api.bodies)} answers", not leaked, f"{len(leaked)} answer(s)")

    # --- models_rs again, on the rows the API changed ---
    model_layers(check, env, work, "after the API's writes", django_open_counts)


def rows_by_pk(work: Path, env, label: str) -> dict:
    manage(env, "orm_bridge", "parity", "--out", str(work / "parity.json"), "--rows", str(work / "rows.json"))
    return {e["row"]["id"]: e["row"] for e in json.loads((work / "rows.json").read_text()) if e["model"] == label}


def model_layers(check: Checks, env, work: Path, when: str, django_open_counts) -> None:
    """The generated Rust on the rows Django wrote: both stores, the members, the secrets."""
    from todos.models import Todo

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
    for store in ("seaorm", "memory"):
        view = rust[store]
        same = {
            label: {json.dumps(r["id"]): r for r in got} == django_rows.get(label, {})
            for label, got in view["rows"].items()
        }
        check(
            layer,
            f"{store}: every row equals Django's (JSON form), {len(rows)} rows",
            all(same.values()),
            str([k for k, v in same.items() if not v]),
        )
        todos = {str(t.id): {"label": t.label, "is_assigned": t.is_assigned} for t in Todo.objects.all()}
        check(
            layer,
            f"{store}: @shared label and is_assigned = Django's on {len(todos)} todos",
            view["todos"] == todos,
            diff(view["todos"], todos),
        )
        counts = {str(k): {"open_count": v} for k, v in django_open_counts().items()}
        check(
            layer,
            f"{store}: @expression open_count = Django's on {len(counts)} lists",
            view["lists"] == counts,
            diff(view["lists"], counts),
        )
    from todos.models import TodoList

    ordered = list(
        TodoList.objects.annotate(n=TodoList.open_count.expr)
        .filter(n__gt=0)
        .order_by("-n", "id")
        .values_list("id", flat=True)
    )
    check(
        layer,
        "filter and order by open_count: both stores = Django",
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
    action = sys.argv[1] if len(sys.argv) > 1 else ""
    if action == "run":
        run()
    elif action == "check":
        sys.exit(check())
    else:
        sys.exit(__doc__)
