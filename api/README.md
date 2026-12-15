# api: the Rust service

Family Todo's API: it logs users in against the password hashes Django stored and serves the
families' lists and todos. It is written with axum on the models generated from the Django models
(`../models_rs`, by [django_orm_bridge](https://github.com/berecik/django_orm_bridge)), through
their Django-style interface (`Todo::objects(&store).filter(..)`) on `SeaOrmStore`. It defines no
table and never writes a password or creates a user: Django does that. The design is
[../docs/design.md](../docs/design.md).

At start it checks that the database has exactly the Django migrations the models were generated
from (`ensure_schema`), and refuses to start otherwise.

## How authentication works

1. `POST /auth/login` verifies the password against `auth_user.password` (Django's
   `pbkdf2_sha256$<iterations>$<salt>$<hash>`; any other hasher, an unusable or malformed value,
   or an inactive user is refused the same way). Every attempt does the same PBKDF2 work, at least
   Django's current count (`CURRENT_DJANGO_ITERATIONS`, checked against Django by a test).
2. It returns a random 256-bit token once; the table `accounts_authtoken` keeps only its SHA-256,
   the expiry (30 days) and the SHA-256 of the user's stored password value.
3. Every other request sends `Authorization: Bearer <token>`; the token is refused when it is
   unknown, expired, the user is inactive, or the stored password changed since it was issued.
4. `POST /auth/logout` deletes the token. Failed logins are limited (below).
5. Passwords, tokens, hashes and fingerprints are never logged.

## Endpoints

Errors are `{"error": {"code": "...", "message": "..."}}` with these codes: `unauthorized` (401),
`invalid_credentials` (401), `not_found` (404: also for anything of a family you are not in),
`method_not_allowed` (405), `payload_too_large` (413), `unsupported_media_type` (415),
`validation_failed`, `not_a_family_member`, `invalid_body` (422: also for unknown fields),
`rate_limited` (429, with `Retry-After`), `invalid_json` (400), `internal` (500).
Rows are in the models' JSON form (the keys are Django's `attname`s, such as `family_id`).

```sh
API=http://127.0.0.1:8088
```

| Endpoint | What it does |
| --- | --- |
| `POST /auth/login` | `{username, password}` → `{token, expires}` |
| `POST /auth/logout` | deletes the token → 204 |
| `GET /me` | the user (`id`, `username`, `first_name`, `last_name`) and their families, with their role and the members |
| `GET /families/{id}/lists` | the family's lists, with `open_count` (todos not done) |
| `POST /families/{id}/lists` | `{title}` → 201, the list |
| `GET /lists/{id}` | the list with its `todos` |
| `DELETE /lists/{id}` | deletes the list and its todos → 204 |
| `POST /lists/{id}/todos` | `{title, due?, assigned_to_id?}` → 201, the todo |
| `PATCH /todos/{id}` | any of `{title, done, due, assigned_to_id}` (`null` clears `due` and `assigned_to_id`) → the todo |
| `DELETE /todos/{id}` | → 204 |

```sh
# log in (the password from a file of yours, so it stays out of the shell history)
TOKEN=$(curl -s -X POST $API/auth/login -H 'Content-Type: application/json' -d @login.json | jq -r .token)
curl -s -X POST $API/auth/logout -H "Authorization: Bearer $TOKEN"
curl -s $API/me -H "Authorization: Bearer $TOKEN"
curl -s $API/families/1/lists -H "Authorization: Bearer $TOKEN"
curl -s -X POST $API/families/1/lists -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' -d '{"title": "Weekend"}'
curl -s $API/lists/1 -H "Authorization: Bearer $TOKEN"
curl -s -X DELETE $API/lists/3 -H "Authorization: Bearer $TOKEN"
curl -s -X POST $API/lists/1/todos -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' -d '{"title": "Eggs", "due": "2026-12-24", "assigned_to_id": 4}'
curl -s -X PATCH $API/todos/6 -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' -d '{"done": true}'
curl -s -X DELETE $API/todos/6 -H "Authorization: Bearer $TOKEN"
```

Titles are trimmed and must have 1 to 200 characters; `due` is a date (`2026-12-24`); an
`assigned_to_id` must be a member of the list's family. In this version a child has the same
rights as a parent (the role is shown in `/me`).

## Configuration

From the environment; **nothing reads a `.env` file** (see [../.env.example](../.env.example)).

| Variable | Default | |
| --- | --- | --- |
| `DATABASE_URL` | `postgres://postgres:postgres@127.0.0.1:5455/family_todo` | the database Django migrated |
| `BIND` | `127.0.0.1:8088` | address and port to listen on |
| `TOKEN_TTL_DAYS` | `30` | 1 to 365 |
| `ALLOWED_ORIGINS` | empty: no CORS | origins separated by commas, for the Flutter web build |
| `RUST_LOG` | `family_todo_api=info,tower_http=info` | log levels |

| `TRUSTED_PROXY_HEADER` | empty: the connection's peer | behind a reverse proxy: the header it writes the client address in (such as `X-Real-IP`) |

## The login limiter

In memory, three mechanisms (constants in `src/config.rs`; a window is 5 minutes):

| Key | Limit | Then |
| --- | --- | --- |
| client address (IPv6: its /64) | 30 failed logins | 429 with `Retry-After` |
| user name + client address | 10 failed logins; a success clears it | 429 with `Retry-After` |
| user name, from anywhere | over 20 failed logins | every login for the name, right or wrong, answers 250 ms later per failure over 20, at most 5 s; never refused; a success does not clear it |

Never a hard limit per user name alone: wrong passwords sent from anywhere cannot lock a user out.
An attempt reserves its slot before the password is verified, so parallel requests cannot pass
the check together. Requests whose address is unknown share one bucket (30).

Each map keeps at most 50 000 windows, so the limiter cannot be made to eat memory, and it fails
closed: when a map is full, expired windows go first, then the oldest window still below its
limit; a window at its limit (or a name past its slow-down threshold) is never evicted, so
nobody can flush their own block by creating new keys. If nothing can go, new keys share one
overflow bucket per map (10 failures in the window, then 429; for names, the bucket's delay),
and the service logs once per window that the limiter is saturated. Filling a map with windows
at their limit takes at least 500 000 failed logins in 5 minutes (`src/config.rs` has the
arithmetic), far beyond what the service can verify.

What it does not cover:

- several instances of the service each count on their own (a shared store would be needed);
- a large distributed attack (many addresses, many names) is only slowed down per name: strong
  passwords and limits in front of the service are what stop it;
- behind a reverse proxy every client has the proxy's address, so one client can exhaust the
  address bucket for all. Set `TRUSTED_PROXY_HEADER` to the header the proxy writes (the last
  entry of a list is taken) and make sure the proxy overwrites it. It is off by default:
  `X-Forwarded-For` and the like are never read unless configured, as any client can send them.

## Run and test

From the repository root:

```sh
make up && make migrate      # the throw-away PostgreSQL, migrated by Django
make run-api                 # http://127.0.0.1:8088
make test-api                # cargo test in api/ (needs `make up` and uv)
```

In `api/`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.

The tests (`tests/api/`) run each case on its own database, a copy of a template that Django
migrated once (`family_todo_template_<hash of the migrations>`, kept between runs; the copies are
dropped). Users, families, lists and todos are created by Django itself (`tests/api/fixture.py`
through `manage.py shell`), so the password hashes are real Django hashes, and password changes
and deactivations are made the ways Django makes them (`save()`, and `QuerySet.update()`, which
skips the signals). The suite takes about half a minute. The server is the throw-away one on
127.0.0.1:5455, or `TEST_POSTGRES_HOST`, `TEST_POSTGRES_PORT`, `TEST_POSTGRES_USER`,
`TEST_POSTGRES_PASSWORD` (deliberately not `POSTGRES_*`, which a shell may point at a real
database).
