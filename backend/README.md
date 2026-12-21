# backend: the Django layer

Django owns the users and every table of Family Todo, and the migrations. The Rust service
(`api/`) reads the same database through models generated from these ones by
[django-orm-bridge](https://github.com/berecik/django_orm_bridge); the design is in
[../docs/design.md](../docs/design.md).

## What is here

| Path | Content |
| --- | --- |
| `family_todo/` | project: settings (environment driven), urls, wsgi |
| `families/` | `Family`, `Membership`, `Invitation` (its email's template, its admin pages); commands `create_family`, `seed_demo` |
| `todos/` | `TodoList`, `Todo`, with the bridge members |
| `accounts/` | `AuthToken`; the signal that revokes tokens; command `purge_expired_tokens`; the outbox `OutgoingEmail` and its command `send_outbox` |
| `tests/` | pytest-django tests against the throw-away PostgreSQL |

## Commands

From the repository root (`make` sets `DEBUG=1`, the development defaults):

```sh
make up            # the throw-away PostgreSQL (docker compose, 127.0.0.1:5455)
make migrate
make admin         # create a superuser
make run-backend   # http://127.0.0.1:8000/admin/
make test-backend
make seed          # the demo data (DEMO_PASSWORD=... to choose the password)
make demo          # all of it, with the Rust API (see ../README.md)
make down          # stops the database (shared by every checkout; its data stays)
```

Without `make`, run `uv` in `backend/` with `DEBUG=1` in the environment (`uv run pytest`
needs nothing: the tests use `family_todo.test_settings`). Without `DEBUG`, Django refuses to
start unless `SECRET_KEY` and `POSTGRES_PASSWORD` are set.

All variables are listed in [../.env.example](../.env.example). **Nothing loads a `.env` file
automatically**: export the variables, use your process manager, or run
`uv run --env-file ../.env ...`.

Behind a TLS-terminating proxy, also set `SECURE_PROXY_SSL_HEADER` in the settings, or the SSL
redirect loops. Before a deployment run `manage.py check --deploy` (with `DEBUG` unset and the
real environment): it prints what is still open, such as `ALLOWED_HOSTS`.

## Users

Users are created and changed only in Django (the one exception: the Rust service creates the
user of a provider's identity at its first sign-in, [below](#sign-in-providers)):

- **Admin** (`/admin/`): users with their memberships, families with members and lists, lists
  with todos. Tokens are read-only; the action "Revoke selected tokens" deletes them.
- **Commands**:
  - `python manage.py createsuperuser`
  - `python manage.py create_family "Smiths" --parent anna --parent ben --child cleo`:
    the users must exist already.
  - `python manage.py seed_demo` (**demo only**, refused with `DEBUG` off): the family "Demo
    family" (`demo_mom`, `demo_dad` parents, `demo_kid` child) with the lists Groceries and Chores,
    the family "Demo neighbours" (`demo_neighbour`) with the list Garden, and `demo_admin` (staff,
    superuser, in no family). One todo is done and two have a due date, so the demo rows take every
    branch of the bridge members. The users it creates get `DEMO_PASSWORD`, or else a generated
    password, written to `DEMO_CREDENTIALS_FILE` (default `../.demo/credentials.json`, mode 0600,
    git-ignored) and never printed. It is refused when "Demo family" exists already.
  - `python manage.py purge_expired_tokens` (`make purge-tokens`): deletes expired login tokens.
    The Rust service refuses them anyway; run it daily in a deployment (cron, a scheduled job).

Passwords use Django's default PBKDF2-SHA256, the format the Rust service verifies. Change
passwords and deactivate users through `save()`, the admin or the commands: that deletes the
user's tokens. A token is also bound to the password it was issued under
(`AuthToken.password_fingerprint`), so a bulk `update()` of the password, which skips the signal,
still locks the old tokens out in the Rust layer, as does the `is_active` check there. `seed_demo`
runs only with `DEBUG` on, and keeps the password of demo users that exist already.

## Models

| Model | Fields | Bridge members |
| --- | --- | --- |
| `families.Family` | `name` | |
| `families.Membership` | `family`, `user`, `role` (`parent` / `child`); unique per family and user | `is_organiser` (shared): the role is `parent` |
| `todos.TodoList` | `family`, `title`, `created_by`, `created` | `open_count` (expression): todos not done; `cleaned_title`, `title_problem` (shared: the title rule, `todos/titles.py`) |
| `todos.Todo` | `list`, `title`, `done`, `due`, `assigned_to`, `created_by`, `created`, `updated` | `label` (shared): title, with "✓ " when done; `is_assigned` (shared); `cleaned_title`, `title_problem` (shared: the title rule, `todos/titles.py`) |
| `accounts.AuthToken` | `user`, `token_hash` (unique), `password_fingerprint`, `created`, `expires`, `last_used` | |
| `families.Invitation` | `family`, `email`, `role`, `invited_by`, `token_hash` (unique, secret), `created`, `expires` (7 days, a database default), `accepted_by`, `accepted_at`, `revoked_at` | `is_pending` (shared): neither accepted nor revoked. `is_open(now)` is a plain method on it (the bridge, 0.6 too, translates no member with a parameter; the Rust line is in `models_rs/src/custom/families/invitation.rs`) |
| `accounts.OutgoingEmail` | `kind`, `to`, `invitation`, `token` (secret, emptied when sent), `created`, `sent_at`, `attempts`, `retry_at`, `last_error` | |

The models derive from django_orm_bridge's `SharedModel` (an abstract model without fields).
`AuthToken` marks `token_hash` and `password_fingerprint` secret (`ORM_BRIDGE_SECRET_FIELDS`), as
`auth.User.password` is by default: the Rust models never serialise or print them. What is
exported, and the samples of the generated smoke test, are in `ORM_BRIDGE` in
`family_todo/settings.py`. So are the secret fields of `auth.User` beyond its password (`email`,
`is_staff`, `is_superuser`, `is_active`, `date_joined`): the Rust service's data API shows a
user's row to the members of their families, and of a user that is the id and the names.
`last_login` is left out at export (`EXCLUDE_FIELDS`: the Rust service never reads it).
`ORM_BRIDGE["FRONT"]` names the models a generated front gets a view of.

**The rules of a row are the database's.** The fronts write rows through the Rust service's data
API, so what a value may be is a constraint here, for every writer. A title (`TodoList`, `Todo`):
`todos/titles.py` is the one rule (no space at either end, a no-break space being one; something
to show, not only zero-width characters; no control character; at most `MAX_LENGTH`): its
`@shared` members (`Titled`: `cleaned_title`, what was typed as it is stored, and
`title_problem`, why a title cannot be stored) are generated into the Rust models for the
service and the fronts, and the constraints and the models' `clean()` are made from the same
patterns (which end with `\Z`, never `$`). `Todo.due` is a date Django reads back (years 1 to
9999).

The migrations that brought them: `todos.0003_clean_titles` trims the titles that only need
trimming and stops, changing nothing, with the table and the ids of the rows it cannot make
right; `0004` adds the constraints; `0005` makes the database unassign (below); `0006` writes the
end of a title `\Z` where it was `$` (the same constraint in PostgreSQL).

## Invitations and their email

The Rust API creates an invitation and, in the same transaction, a row of the outbox
(`accounts.OutgoingEmail`). `manage.py send_outbox` (cron, or `--loop SECONDS`) renders each from
ONE template, `families/templates/families/invitation_email.txt` (its first line is the subject),
with the link `<WEB_BASE_URL>/i/<token>`. **The wording is fixed: the mail carries no text a user
chose**, neither the inviter's name nor the family's (both are whatever somebody typed, and the
mail goes from the service's own address to any address an organiser names); only the link and
its expiry vary. Who invited and into which family is shown in the app after sign-in, where the
person is asked before joining. `send_outbox` sends it through Django's mail (`MAILERS`): printed
to the console under `DEBUG`, SMTP with `EMAIL_HOST` (`.env.example`). A row is locked while it
is sent and marked in the same transaction, so two workers never send one mail twice and a crash
sends it again rather than never. A mail that fails is tried again after 1, 4, 16 and 64 minutes
(`retry_at`), five times in all, then given up. The link's token is stored in clear only in that
outbox row (a bridge secret field, on no admin page), and is emptied when the mail is sent or
given up on, and when the invitation is accepted, revoked or has expired (by the API at once, and
by every `send_outbox` run, also where no mail service is configured); rows are deleted after 30
days. The invitation keeps the token's SHA-256. With `DEBUG` off the mailer is always SMTP, from the
environment only; without `WEB_BASE_URL`, `EMAIL_HOST` or `DEFAULT_FROM_EMAIL` the command fails,
naming what is missing, and leaves the outbox as it is for a later run.

The admin can create an invitation too (the link is shown once, on the page that answers the
form: not in a message, which Django would put in a cookie, and the page is not stored) and
revoke (which empties the unsent mail's token); nothing of an invitation is editable and its hash is on no page.

## Sign-in providers

`django-allauth`'s `socialaccount` is installed with the Google, Apple and Facebook providers, so
that identities live in its tables (`SocialAccount`: provider and uid per user; the admin shows
them). Its pages are not mounted: the fronts sign in through the Rust API, which verifies the
provider's token and reads and writes `socialaccount_socialaccount`. These tables are kept out of
the bridge export (`ORM_BRIDGE["EXCLUDE"]`): they hold the providers' tokens and app secrets.

Deleting a user deletes their memberships and tokens; their lists and todos stay, with
`created_by` / `assigned_to` set to null. Deleting a family deletes its lists and todos.

**An assignee is a member of the todo's family.** No constraint can say it (it is about two
other tables), so it is said where a todo is assigned and where a membership ends:

- `Todo.clean()` refuses an assignee who is no member of the list's family, and so does the
  admin's form; the Rust layer's policy refuses the same of every write through the data API.
  Both are about the assignee a todo is GIVEN: one it already has stays, so a todo made where
  nothing looked (a fixture, a script) can still be changed.
- When a membership ends, the database makes what was assigned to that member in that family
  nobody's (a trigger on `families_membership`, migration `todos.0005`): for the admin, a delete,
  the cascade of a user or a family, the Rust service's `POST /families/{id}/leave`, and plain SQL. Timestamps have database defaults (`now()`), so any writer may omit them.

For the Rust layer: Django's user ids are 32-bit integers (`auth_user.id` is an `AutoField`),
while this app's own tables use 64-bit keys.
