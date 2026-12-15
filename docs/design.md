# Family Todo: design

Date: 2026-12-15. A small, complete application that shows the layered design of
[django_orm_bridge](https://github.com/berecik/django_orm_bridge) end to end, and is useful
by itself: a family shares todo lists.

## What it is for

- **A real consumer of the library.** It uses the released packages (`django-orm-bridge`
  from PyPI, `django_orm_bridge` from crates.io), not a copy: what works here works for anyone.
- **A reference to copy from**, for people and for coding agents: one small domain, every
  layer, tested.
- **The first application on the later layers**: when the bridge gets its remote store and its
  Flutter data provider, this app is where they are first used.

## The layers

```
front   app/        Flutter: login, the family's lists, todos            (after bridge phases 6-7)
           |  the bridge's remote store (WebSocket), Rust inside Flutter
API     api/        Rust (axum): authentication, the todo API, policy
           |  generated models (models_rs/), SeaOrmStore
data    backend/    Django: users, families, lists, todos, tokens; migrations; admin
```

**Django manages users.** Users, families and memberships are created and changed in Django
(its admin, and management commands). Django owns every table, including the one that holds
login tokens.

**Rust authenticates.** The Rust service checks a password against the hash Django stored
(`auth_user.password`), gives out a token, and checks the token on every request. It never
writes a password and never creates a user.

**Flutter logs in.** The app sends name and password to the Rust service once, keeps the
token in the platform's secure storage, and uses it from then on.

## Data (Django models)

| Model | Fields | Notes |
| --- | --- | --- |
| `auth.User` | Django's own | managed in Django only |
| `families.Family` | `name` | |
| `families.Membership` | `family`, `user`, `role` (`parent` / `child`), unique together | a user can be in several families |
| `todos.TodoList` | `family`, `title`, `created_by`, `created` | `@expression open_count`: todos not done |
| `todos.Todo` | `list`, `title`, `done`, `due` (date, nullable), `assigned_to` (user, nullable), `created_by`, `created`, `updated` | `@shared label`: title with a mark when done; `@shared is_assigned` |
| `accounts.AuthToken` | `user`, `token_hash` (unique), `password_fingerprint`, `created`, `expires`, `last_used` | written by Rust; schema by Django |

The shared models derive from the bridge's `SharedModel` once that exists (bridge 0.4).

## Authentication

- `POST /auth/login {username, password}`: the service reads the user through the generated
  model, refuses an inactive user, verifies the password against Django's hash
  (`pbkdf2_sha256$<iterations>$<salt>$<hash>`, Django's default; other hashers are refused with
  a clear error rather than guessed), and returns a random 256-bit token once. Only the
  SHA-256 of the token is stored (`AuthToken.token_hash`), with an expiry (30 days).
  A wrong name and a wrong password give the same answer and take the same time.
- A token is bound to the password it was issued under: the row stores
  `password_fingerprint`, the hex SHA-256 of the user's whole `password` value (the encoded
  hash string) at issue time.
- Every other request carries `Authorization: Bearer <token>`. The service hashes it, finds
  the token row, checks expiry, that the user is still active, and that the fingerprint equals
  the SHA-256 of the user's current `password` value, and updates `last_used`.
- `POST /auth/logout` deletes the token. A changed password therefore logs every device out by
  construction, also when it is changed without Django's signals (`QuerySet.update()`,
  `bulk_update`). A Django signal additionally deletes the tokens of a user whose password
  changes or who is deactivated (after the commit), as cleanup, not as the boundary.
- A hash upgrade by Django (more iterations after a Django upgrade, rewritten when the user
  logs in through Django) changes the stored value too and so invalidates the tokens; this
  costs one fresh login.
- Login attempts are limited per user name and per address (a small in-memory limiter in the
  first version; noted as not enough for several service instances).
- Passwords and tokens are never logged.

## Who may do what (the policy, in the Rust layer)

A user reaches only the families they are a member of: their lists and todos, and the names
of the other members. Any member may add, change, complete and delete todos and lists of
their family. Nobody reaches users, tokens, or other families through the API.

## The API (first version, until the remote store replaces most of it)

`POST /auth/login`, `POST /auth/logout`, `GET /me` (the user and their families),
`GET /families/{id}/lists`, `POST /families/{id}/lists`, `GET /lists/{id}` (with todos),
`POST /lists/{id}/todos`, `PATCH /todos/{id}`, `DELETE /todos/{id}`, `DELETE /lists/{id}`.
JSON in the bridge's JSON form of the models. Handlers are written with the generated
Django-style interface (`Todo::objects(&store).filter(...)`), so the same code can later run
against another store.

## Order of delivery

| Step | Result | Needs |
| --- | --- | --- |
| 1 | `backend/`: the Django project, models, migrations, admin, the token model, tests | bridge 0.2 (decorators) |
| 2 | `models_rs/` generated; `api/`: authentication and the todo API on `SeaOrmStore`, tests against a throw-away PostgreSQL; `make` targets; CI | bridge 0.3 released |
| 3 | The models become `SharedModel`s; logic that the API duplicates moves into shared members | bridge 0.4 |
| 4 | The API serves the bridge's remote store with the policy above | bridge remote store |
| 5 | `app/`: the Flutter app (login, lists, todos) on the bridge's Flutter data provider; offline later | bridge Flutter provider |

## Not in it

Registration and password reset from the app (users are managed in Django), notifications,
recurring todos, attachments.
