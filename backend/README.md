# backend: the Django layer

Django owns the users and every table of Family Todo, and the migrations. The Rust service
(`api/`, later) reads the same database through models generated from these ones by
[django-orm-bridge](https://github.com/berecik/django_orm_bridge); the design is in
[../docs/design.md](../docs/design.md).

## What is here

| Path | Content |
| --- | --- |
| `family_todo/` | project: settings (environment driven), urls, wsgi |
| `families/` | `Family`, `Membership`; commands `create_family`, `seed_demo` |
| `todos/` | `TodoList`, `Todo`, with the bridge members |
| `accounts/` | `AuthToken`; the signal that revokes tokens |
| `tests/` | pytest-django tests against the throw-away PostgreSQL |

## Commands

From the repository root (`make` sets `DEBUG=1`, the development defaults):

```sh
make up            # the throw-away PostgreSQL (docker compose, 127.0.0.1:5455)
make migrate
make admin         # create a superuser
make run-backend   # http://127.0.0.1:8000/admin/
make test-backend
DEMO_PASSWORD=... make seed
make down
```

Without `make`, run `uv` in `backend/` with `DEBUG=1` in the environment. Without `DEBUG`,
`SECRET_KEY` must be set to a real secret, or Django refuses to start. All variables are
listed in [../.env.example](../.env.example).

## Users

Users are created and changed only in Django:

- **Admin** (`/admin/`): users with their memberships, families with members and lists, lists
  with todos. Tokens are read-only; the action "Revoke selected tokens" deletes them.
- **Commands**:
  - `python manage.py createsuperuser`
  - `python manage.py create_family "Smiths" --parent anna --parent ben --child cleo`:
    the users must exist already.
  - `python manage.py seed_demo`: a demo family, two parents and a child, with the password
    from `DEMO_PASSWORD` (refused without it).

Passwords use Django's default PBKDF2-SHA256, the format the Rust service verifies. Changing a
user's password, or deactivating the user, deletes their tokens: every device is logged out.

## Models

| Model | Fields | Bridge members |
| --- | --- | --- |
| `families.Family` | `name` | |
| `families.Membership` | `family`, `user`, `role` (`parent` / `child`); unique per family and user | |
| `todos.TodoList` | `family`, `title`, `created_by`, `created` | `open_count` (expression): todos not done |
| `todos.Todo` | `list`, `title`, `done`, `due`, `assigned_to`, `created_by`, `created`, `updated` | `label` (shared): title, with "✓ " when done; `is_assigned` (shared) |
| `accounts.AuthToken` | `user`, `token_hash` (unique), `created`, `expires`, `last_used` | |

Deleting a user deletes their memberships and tokens; their lists and todos stay, with
`created_by` / `assigned_to` set to null. Deleting a family deletes its lists and todos.
