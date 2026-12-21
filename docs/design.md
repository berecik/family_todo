# Family Todo: design

Date: 2026-12-15. A small, complete application that shows the layered design of
[django_orm_bridge](https://github.com/berecik/django_orm_bridge) end to end, and is useful
by itself: a family shares todo lists.

## What it is for

- **A real consumer of the library.** It uses the released packages (`django-orm-bridge`
  from PyPI, `django_orm_bridge` from crates.io), not a copy: what works here works for anyone.
- **A reference to copy from**, for people and for coding agents: one small domain, every
  layer, tested.
- **The first application on the bridge's data API**: the service serves the models with the
  bridge's `serve`, and both fronts hold its `RemoteStore`, through one Rust provider crate of
  the app's (`front/provider`). What the app had to work around went into the library
  (django_orm_bridge 0.5.1, then 0.6: the caller read before each request, the limits, the
  upgrade contract, the update rule after, rules of patterns written once).

## The layers

```
front   front/      one Rust provider for a React web app (WebAssembly) and a Flutter app:
                    login, the family's lists, todos           (README, "The front layer")
           |  the bridge's RemoteStore, over a WebSocket (GET /ws)
API     api/        Rust (axum): authentication; the bridge's data API (serve) under the policy
           |  generated models (models_rs/), SeaOrmStore
data    backend/    Django: users, families, lists, todos, tokens; migrations; admin
```

**Django manages users.** Users, families and memberships are created and changed in Django
(its admin, and management commands). Django owns every table, including the one that holds
login tokens.

**Rust authenticates.** The Rust service verifies a sign-in (a provider's ID token, or a
password against the hash Django stored, `auth_user.password`), gives out a token, and checks the
token on every request. It never writes a usable password; it creates a user in one case only,
the first sign-in of a provider's identity ("Invitations and sign-in with a provider" below).

**The fronts sign in.** A member signs in with Google, Apple or Facebook: the app gives the
provider's token to the Rust service once. Password login is staff's (`PASSWORD_LOGIN=staff`,
the default; `all` only for the demo and the tests, under `DEBUG`), and a front shows a password
form only when `/auth/config` says `password_login`. The Flutter app keeps the service's token in
the platform's secure storage, the web app in the tab's session storage, and both use it from
then on.

## Data (Django models)

| Model | Fields | Notes |
| --- | --- | --- |
| `auth.User` | Django's own | managed in Django only |
| `families.Family` | `name` | |
| `families.Membership` | `family`, `user`, `role` (`parent` / `child`), unique together | a user can be in several families |
| `todos.TodoList` | `family`, `title`, `created_by`, `created` | `@expression open_count`: todos not done |
| `todos.Todo` | `list`, `title`, `done`, `due` (date, nullable), `assigned_to` (user, nullable), `created_by`, `created`, `updated` | `@shared label`: title with a mark when done; `@shared is_assigned` |
| `accounts.AuthToken` | `user`, `token_hash` (unique), `password_fingerprint`, `created`, `expires`, `last_used` | written by Rust; schema by Django |

The app's models derive from the bridge's `SharedModel` (bridge 0.4; no migration). The hashes
(`auth.User.password`, `AuthToken.token_hash`, `AuthToken.password_fingerprint`) are the bridge's
secret fields: never in the JSON form of the Rust models, nor in their `Debug` output. So is
everything of `auth.User` but the id and the names (`email`, `is_staff`, `is_superuser`,
`is_active`, `date_joined`): the data API shows a user to the members of their families, and a
secret field is how a field stays in the service. `last_login`, which the service never reads, is
left out at export (`EXCLUDE_FIELDS`): no struct has it.

What a row may be is said in Django too, for every writer (a front writes rows directly): a title
has no space at its ends, shows something and has no control character (`todos/titles.py`: THE
rule: its `@shared` members `cleaned_title` and `title_problem` are generated into the Rust
models for the service and the fronts, and the check constraints and `clean()` are made from the
same patterns; a test runs the generated members and Django's on the same titles), a due date is one
Django reads back; an assignee is a member of the todo's family: a write is refused that GIVES
another one (the Rust policy for the data API, `Todo.clean()` for the admin), a todo that already
has one stays changeable, and when a membership ends the database unassigns (a trigger, made by a
Django migration: one rule for Django, the Rust service and a script).

## Authentication

- `POST /auth/login {username, password}`: the service reads the user through the generated
  model, refuses an inactive user, verifies the password against Django's hash
  (`pbkdf2_sha256$<iterations>$<salt>$<hash>`, Django's default; other hashers, unusable and
  malformed values are refused rather than guessed: clearly in the server's log, with the same
  answer as a wrong password to the client), and returns a random 256-bit token once
  (base64url). Only the SHA-256 of the token is stored (`AuthToken.token_hash`, hex), with an
  expiry (30 days, `TOKEN_TTL_DAYS`). A wrong name and a wrong password give the same answer
  and take the same time: every attempt does `max(stored count, Django's current count)` PBKDF2
  rounds, topping up with a dummy run where needed (the current count is a constant of the
  service, compared with Django's by a test). Stored counts above 20 000 000 are refused.
- A token is bound to the password it was issued under: the row stores
  `password_fingerprint`, the hex SHA-256 of the user's whole `password` value (the encoded
  hash string) at issue time.
- Every other request carries `Authorization: Bearer <token>`. The service hashes it, finds
  the token row, checks expiry, that the user is still active, and that the fingerprint equals
  the SHA-256 of the user's current `password` value, and updates `last_used` (at most once a
  minute per token). Any refusal is the same 401.
- `POST /auth/logout` deletes the token. A changed password therefore logs every device out by
  construction, also when it is changed without Django's signals (`QuerySet.update()`,
  `bulk_update`). A Django signal additionally deletes the tokens of a user whose password
  changes or who is deactivated (after the commit), as cleanup, not as the boundary.
- A hash upgrade by Django (more iterations after a Django upgrade, rewritten when the user
  logs in through Django) changes the stored value too and so invalidates the tokens; this
  costs one fresh login.
- Failed logins are limited per client address (an IPv6 address by its /64) and per pair of user
  name and address, never per user name alone (which would let anyone lock a user out); a
  success clears the pair; requests without a known address share one bucket. Failures for one
  name from anywhere only slow its logins down (capped), never refuse them. An attempt reserves
  its slot before the password is verified; only failures whose password was verified count.
  Password hashing is bounded: one PBKDF2 run per CPU at a time (a run keeps its permit until it
  ends, also when its client hangs up) and a short queue, beyond which a login is answered 503.
  The limiter is small and in memory: not enough for several service instances nor against
  guessing spread over many addresses. Behind a proxy the client address comes from a configured
  header only (`TRUSTED_PROXY_HEADER`).
- Expired tokens are refused by the service and deleted by Django (`purge_expired_tokens`).
- Passwords, tokens, their hashes and fingerprints are never logged.

## Who may do what (the policy, in the Rust layer)

A user reaches only the families they are a member of: their lists and todos, and the names
of the other members. Any member may add, complete, change and delete todos, and add and delete
lists, of their family. Nobody reaches tokens, the outbox, other families or their members. In
this version a child has the same rights as a parent for lists and todos; invitations are an
organiser's. A row the user may not reach is answered as a missing one; a user id sent by a
client (`assigned_to_id`) that is not a member of the todo's family is refused, and a todo does
not move from one family into another. The rules live in
one place, `api/src/policy.rs`: `policy::data()` is the bridge's `Policy` (nothing is allowed
that it does not name), evaluated for what the service knows about the caller, never for what a
client sends.

## The API

**Endpoints, for what is not data**: `POST /auth/login`, `POST /auth/logout`, `GET /me` (who am
I), and those of phase A below (sign-in with a provider, invitations, leaving a family). Errors
are `{"error": {"code": ..., "message": ..., "request_id": ...}}` with stable codes
([api/README.md](../api/README.md)); input through small request types that refuse unknown fields.

## The data API

**The data is the models themselves**, served by the bridge: `GET /ws` is a WebSocket on which a
front's `RemoteStore` asks what a store is asked (`get`, `list`, `count`, `insert`, `update`,
`delete`, `expression_values`: protocol 2 of django_orm_bridge), and the service answers through
`serve_with(Axum(socket), &store, &Models, &policy, &session, limits)`. No endpoint is written per
model.
The lists and todos endpoints of the first version are gone.

- **The token is on the upgrade request, never in the address**, and the upgrade is the
  library's contract with the fronts, kept by the library itself
  (`remote::axum::DataUpgrade`, which the service gives its check and its caller): the
  `Authorization` header (a native client), or, as a browser's WebSocket sets no header, the
  token's subprotocol entry (`orm-bridge.token.` and the token in base64url, offered beside
  `orm-bridge.data.2`, which the service selects; it never echoes the token); the header wins. A
  refused token is the 401 of every route for a native client, and for a page an accepted upgrade
  closed with 4401; too many connections 429 or 4429; a token that could not be checked 503 or
  1013.
- **A session that ends, ends the connection.** Before every request, the connection's caller
  (`data::Session`, the bridge's `remote::Caller`) checks the session again, as a request does: a
  logout, an expired token, a changed password or a deactivated user end the connection with
  close code 4401 before that request. A connection is also closed when its token expires. The
  caller's families are read again for every request too: an invitation accepted, or a family
  left, holds from the next request on. A check that cannot be made refuses that request
  `unavailable` and keeps the session.
- **What one user may take**: at most 8 open connections, an idle one closed after 5 minutes,
  100 frames at once and 50 a second on one connection, each configurable
  ([api/README.md](../api/README.md#the-limits-of-the-data-api)).
- **The handshake** compares the schema hash of the generated crate: the service and the fronts
  are built from the same `models_rs/`.
- **A front tells "session over" from "offline"** by the close code its connection ended with
  (`RemoteStore::closed_with`): 4401 is the first; another code (1000 `idle`; 1003, 1009: a frame
  the service would not read; 1008: over the rate, and the frame has no request id) is about the
  connection only. A connection that ended without a close frame (the network) makes it ask
  `GET /me`: a 401 is "session over".

## The fronts on the generated code (django_orm_bridge 0.6)

What a front of Family Todo writes itself, line by line, and where it goes:

| What | In 0.6 | Next |
| --- | --- | --- |
| The models' types, queries, reads and writes | generated: the provider's `src/generated/`, `front/web/src/generated/` (hooks), `front/mobile/lib/generated/` (notifiers); `--check` fails on a drift or an extra file | |
| A per-function hook or state layer | gone: screens use `useQuery`/`useCall`/`useWrite` and `QueryListing`/`Call`/`DataState.writes` | |
| The upgrade contract in the service | the library's `DataUpgrade`; the service keeps its check, its caller and its error bodies | |
| The token of an own call | the session's own (`DataSession::token`, `in_session`): no `Account::begin`, a front gives no token but to `start` | |
| The title rule of typed text | the generated `@shared` members of a row to insert (`New`, `Data::new_todo_title_problem`) | |
| Signing out on a session's end | the generated hooks and notifiers, on `sessionEnded` only (the service's 401 of an own call is `ProviderError::session_end`) | |
| Who is signed in (the kept token, the sign-in, the link's question): `account.tsx`, `account.dart` | the app's | 0.7: sign-in and invitations in the library |
| The account side in the provider (`account.rs`: endpoints, the link that waits) | the app's, held by `Data` (`Data::hold`) | 0.7 |
| `people` (members and invitations of a family, `app.rs`) | the app's, on the generated models | 0.7: access rules in the library |
| The tests' stand-ins | web: the provider itself on rows in memory, behind a stand-in of what rows in memory cannot give (the account side, `open_count`, a new row's defaults, a network's faults); Flutter: a stand-in of the generated `Data`, since the provider answers outside a widget test's clock | when the library's rows in memory give those |

## Order of delivery

| Step | Result | Needs |
| --- | --- | --- |
| 1 | `backend/`: the Django project, models, migrations, admin, the token model, tests | bridge 0.2 (decorators) |
| 2 | `models_rs/` generated; `api/`: authentication and the todo API on `SeaOrmStore`, tests against a throw-away PostgreSQL; `make` targets; CI | bridge 0.3 released |
| 3 | The models become `SharedModel`s; logic that the API duplicates moves into shared members | bridge 0.4 |
| 4 | The API serves the models through the bridge's data API (`serve`) with the policy above; the lists and todos endpoints are removed. On 0.6: `serve_with`, the library's limits, upgrade contract and after rule | bridge 0.5, 0.6 |
| 5 | `front/`: one Rust provider crate, the React web app (WebAssembly) and the Flutter app (login, lists, todos, members and invitations), on the remote store of step 4; offline later | bridge 0.5 |

## Invitations and sign-in with a provider (phase A of docs/product-design.md)

Added to the above, with the same layering: `families.Invitation` and the outbox
`accounts.OutgoingEmail` in Django (which also renders and sends the email); in the Rust service
`GET /auth/config`, `POST /auth/provider` (a provider's token verified, the user found by provider
and subject id in allauth's table or created with it, never linked by email) and the invitation
endpoints (an organiser's; accepting is single use); in the fronts the provider crate's
`sign_in_with`, the link that waits through the sign-in, and the screen "Members and
invitations". Password login stays for the users Django made (staff, the demo's). The details
are in [api/README.md](../api/README.md) and [backend/README.md](../backend/README.md).

## Not in it

Password reset from the app, creating a family from the app, notifications, recurring todos,
attachments.
