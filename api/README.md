# api: the Rust service

Family Todo's API: it logs users in against the password hashes Django stored and serves the
families' data. It is written with axum on the models generated from the Django models
(`../models_rs`, by [django_orm_bridge](https://github.com/berecik/django_orm_bridge)) on
`SeaOrmStore`: the models are served through the bridge's data API ([The data API](#the-data-api)),
and the endpoints use their Django-style interface (`Invitation::objects(&store).filter(..)`). It defines no
table and never writes a usable password; it creates a user in one case only, the first sign-in
of a provider's identity ([below](#sign-in-with-google-apple-and-facebook)): everything else of a
user is Django's. The design is
[../docs/design.md](../docs/design.md).

At start it checks that the database has exactly the Django migrations the models were generated
from (`ensure_schema`), and refuses to start otherwise. The models include `auth.User` (without its
groups and permissions, left out by `ORM_BRIDGE["EXCLUDE_FIELDS"]`, so no `Group`, `Permission` or
`ContentType`), and the check covers the migrations of `auth`, `families`, `todos` and `accounts`:
a Django upgrade that adds a migration to `auth` makes the service refuse to start until
`make bridge` has regenerated `models_rs/` and the service is rebuilt and redeployed.

`auth.User.password`, `AuthToken.token_hash` and `AuthToken.password_fingerprint` are secret fields
of the models, and so is everything of `auth.User` but its id and names (`email`, `is_staff`,
`is_superuser`, `is_active`, `date_joined`: a user's row is shown to the members of their
families): `Option<String>` on a row read from the store (`None` would
mean "not read", which the service treats as an error, never as a match), a plain `String` in
`New`, never in the models' JSON form, `<secret>` in their `Debug` output.

## How authentication works

1. `POST /auth/login` verifies the password against `auth_user.password` (Django's
   `pbkdf2_sha256$<iterations>$<salt>$<hash>`; any other hasher, an unusable or malformed value,
   or an inactive user is refused the same way). Every attempt does the same PBKDF2 work, at least
   Django's current count (`CURRENT_DJANGO_ITERATIONS`, checked against Django by a test).
2. It returns a random 256-bit token once; the table `accounts_authtoken` keeps only its SHA-256,
   the expiry (30 days) and the SHA-256 of the user's stored password value.
3. Every other request sends `Authorization: Bearer <token>`; the token is refused when it is
   unknown, expired, the user is inactive, or the stored password changed since it was issued.
4. `POST /auth/logout` deletes the token. Expired tokens are refused; Django deletes them with
   `manage.py purge_expired_tokens` (`make purge-tokens`; run it daily in a deployment).
5. Failed logins are limited (below). Hashing is bounded: one PBKDF2 run per CPU at a time, also
   when clients hang up (the run keeps its permit until it ends), and at most 4 logins per CPU
   waiting or hashing; more are answered 503 `busy` with `Retry-After` at once.
6. Passwords, tokens, hashes and fingerprints are never logged.

## Endpoints

Errors are `{"error": {"code": "...", "message": "...", "request_id": "..."}}` with these codes:
`unauthorized` (401), `invalid_credentials` (401), `provider_refused` (401: a sign-in with a
provider's token, whatever the reason), `forbidden` (403: a member who is not an organiser, on a
family's invitations), `not_found` (404: also for anything of a family
you are not in, with the same queries as for a missing id), `method_not_allowed` (405),
`payload_too_large` (413), `unsupported_media_type` (415), `validation_failed`,
`invalid_body` (422: also for unknown fields), `provider_not_configured`
and `invitation_refused` (422: a link that is unknown, used, revoked or expired, always the same
answer), `rate_limited` (429, with
`Retry-After`), `too_many_connections` (429: the upgrade of `GET /ws` over a user's
[limit](#the-limits-of-the-data-api)), `invalid_json` (400), `busy` and `timeout` (503; every request is answered within
30 s), `internal` (500). Every answer has an `x-request-id` header; the same id is in the error
body and on the service's log lines for that request, so a report can be matched to the log.
Rows are in the models' JSON form (the keys are Django's `attname`s, such as `family_id`).

```sh
API=http://127.0.0.1:8088
```

| Endpoint | What it does |
| --- | --- |
| `POST /auth/login` | `{username, password}` → `{token, expires}` |
| `POST /auth/logout` | deletes the token → 204 |
| `GET /me` | the user (`id`, `username`, `first_name`, `last_name`) and their families, with their role and the members |
| `GET /ws` | a WebSocket: the data API, below |
| `GET /auth/config` | no token: which of Google, Apple and Facebook are configured, and the public ids their SDKs need |
| `POST /auth/provider` | `{provider, id_token, nonce}` or `{provider: "facebook", access_token}` → `{token, expires}`, as `/auth/login` answers |
| `GET /families/{id}/invitations` | an organiser's: the family's invitations, newest first, with who joined and `is_open` |
| `POST /families/{id}/invitations` | an organiser's: `{email, role?}` → 201, the invitation (never its token); its email is queued with it |
| `DELETE /families/{id}/invitations/{invitation_id}` | an organiser's: revokes an invitation that was not accepted → 204 |
| `POST /invitations/preview` | `{token}` → `{family_name, invited_by}`: what the link offers, without using it (the fronts ask the person before anything else) |
| `POST /invitations/accept` | `{token}` (of the link) → `{family, role, already_member}`: the user is a member |
| `POST /families/{id}/leave` | the user is no longer a member → 204; 422 for the family's last organiser |

```sh
# log in (the password from a file of yours, so it stays out of the shell history; jq reads the token)
TOKEN=$(curl -s -X POST $API/auth/login -H 'Content-Type: application/json' -d @login.json | jq -r .token)
curl -s -X POST $API/auth/logout -H "Authorization: Bearer $TOKEN"
curl -s $API/me -H "Authorization: Bearer $TOKEN"
```

## The data API

The lists, todos, families, members and (an organiser's) invitations are not endpoints: they are
the generated models, served by django_orm_bridge's `serve_with` on the WebSocket `GET /ws`
(`src/data.rs`). A front holds the bridge's `RemoteStore` on the other end and uses the models as
this service does (`family.lists(&store)`, `Todo::objects(&store).create(..)`); the protocol and
every message are in the bridge's documentation ("The data API").

**The upgrade is the library's contract with the fronts** (the one django_orm_bridge's
`new-layer rust-api` scaffold implements and its generated fronts speak). The token is on the
upgrade request, never in the address:

- `Authorization: Bearer <token>` (a native client: the Flutter app's provider, the tests);
- or, as a browser's `WebSocket` sets no header, in `Sec-WebSocket-Protocol`: the client offers
  the data API's subprotocol (`DATA_SUBPROTOCOL`, `orm-bridge.data.2`) and the token's entry
  (`TOKEN_SUBPROTOCOL_PREFIX`, `orm-bridge.token.`, and the token in base64url); the service
  selects the first and never echoes the second. The token is not a cookie, so another site's
  page has nothing to connect with, and no `Origin` is checked.
- **The header wins**: with an `Authorization` header (any) the subprotocols are not read for a
  token. Nothing in front of the service may add one to a page's upgrade (HTTP Basic on a
  staging server would).

| The upgrade | A native front (the header) | A page (the subprotocol) |
| --- | --- | --- |
| No token, or a token refused | 401 (the body of every route) | accepted, closed at once with 4401 `not signed in` |
| One connection over the user's `DATA_CONNECTIONS_PER_USER` | 429 `too_many_connections` | accepted, closed with 4429 `too many connections` |
| The token could not be checked (the database) | 503 `unavailable` | accepted, closed with 1013 `the session could not be checked` |

A page reads no status of an upgrade that did not open, so its refusals are close codes; such a
connection is closed before anything of it is read (frames of at most 1 KiB, thrown away), at
most 64 at once, and over that a page gets the status. The fronts keep the session on 4429 and
1013. Then the handshake compares the schema hash of the generated crate: a front built from
other models is refused, with both hashes named.

A page that offers the token's entry **without** the data API's subprotocol is answered with no
subprotocol selected, and a browser fails such a connection (1006) before it reads the close
code: its refusal (4401, 4429, 1013) is not readable. That is left as it is: a page that does not
offer `DATA_SUBPROTOCOL` does not speak the data API, and is no front of this service (the
generated fronts always offer both).

**What a caller may do** is `policy::data()` (`src/policy.rs`), the bridge's `Policy`; nothing is
allowed that it does not name:

| Model | Read | Insert | Update | Delete |
| --- | --- | --- | --- | --- |
| `families.Family` | the caller's families | no | no | no |
| `families.Membership` | of the caller's families | no: joining is by invitation | no | no: leaving is `POST /families/{id}/leave` |
| `auth.User` | the caller, the members of their families, who joined by an invitation of a family they organise; id and names only (`last_login` is left out at export) | no | no | no |
| `families.Invitation` | of the families the caller organises (never the token's hash) | no: the endpoints mail, and accept once | no | no |
| `todos.TodoList` | of the caller's families; `open_count` too | into them; `created_by` is the caller | no | yes, with its todos |
| `todos.Todo` | of those lists | into them; `created_by` is the caller; assigned to a member of the list's family, or to nobody | any of them; a NEW assignee is a member of the todo's family, and a todo moves between lists of one family only | yes |
| `accounts.AuthToken`, `accounts.OutgoingEmail` | not served | | | |

A row outside these rules is answered as a missing one (`null`, an empty list, `does_not_exist`,
nothing deleted); a write that would leave them is undone and refused (`todos.Todo: not allowed`).
`created` and `updated` are the database's. A title has no space at its ends (a no-break space
is one), shows something (not only zero-width characters), has no control character and at most
200 characters; `due` is a date Django reads: these are constraints of the database (Django's
`todos/titles.py`), refused without words (`constraint`; a title over 200 characters is refused
by the column, `backend`), so a front asks the title rule first to say why: the generated members
`cleaned_title` and `title_problem` of `Todo` and `TodoList`, written once in Django. In this version a child has the same rights as a parent
for lists and todos.

**A change of a todo** has two rules that are about the change, not about the row: the assignee
a write GIVES is a member of the todo's family (the one it has may stay, and be sent back, also
when that user is no member: such a todo is completed, renamed and unassigned like any other);
and a todo does not move into a list of another family. The update rule is the read rule (asked
of the stored row, so a todo can always be repaired); both are asked inside the write's unit, of
the database as it is then (`policy::Ruled`, the store the data API serves: the two lists and the
membership read locked), not of what the check before the request read: a list moved to another
family or a member who left in between must not take a todo across or leave a stranger on it. When a
membership ends, the database unassigns that member's todos in that family (Django's migration
`todos.0005`), whoever ended it.

**The session of a connection.** The connection's caller (`data::Session`, the bridge's
`remote::Caller`) is asked before every request: the token (as every request: a logout, an
expired token, a changed password, a deactivated user close the connection, after `closing`,
with close code 4401 `session ended`; the next upgrade is the 401) and the caller's families (an
invitation accepted or a family left holds for that very request). That check is one statement,
on the conditions every request is checked on (`auth::valid`), and nothing of it is kept for the
next request; when it cannot be made (the database), that request is answered `unavailable` and
the connection stays. A connection is also closed the moment its token expires (4401). A front
that finds its connection gone reads the close code (`RemoteStore::closed_with`): 4401 is "the
session is over", 1000 `idle` and 1008 are the service's own ends; with no close frame (the
network) it asks `GET /me`: a 401 is "the session is over", anything else "the service was not
reached". A frame the service will not read closes the connection with a code too: 1003 for a
binary frame, 1009 for a message over the limit.

### The limits of the data API

| Limit | Variable | Default | Over it |
| --- | --- | --- | --- |
| Data connections one user has open | `DATA_CONNECTIONS_PER_USER` | 8 | the upgrade is refused: 429 `too_many_connections` (a page: 4429). No older connection is closed for it. A connection the service closes with a code (4401, 1003, 1008, 1009) keeps its place until the peer answers the close, at most 5 s |
| A connection that asks nothing | `DATA_IDLE_TIMEOUT_SECS` | 300 | closed, close code 1000 `idle`. A front opens another at its next call, and nobody sees an error |
| Frames of one connection at once | `DATA_REQUESTS_BURST` | 100 | a request over the rate is answered `rate_limited` with `retry_after_ms`, is not carried out, and the connection stays. A frame over the rate that has no request id to be answered under closes the connection (close code 1008 `over the rate`) |
| ... and how fast that comes back | `DATA_REQUESTS_PER_SECOND` | 50 | the same |
| A connection that never greets | (the bridge's) | 30 s | closed |
| One message | (the bridge's) | 1 MiB | closed, with the reason (close code 1009) |
| A binary frame | (the protocol is text) | none is taken | closed (close code 1003) |
| Requests of one connection in flight | (the bridge's) | 32 | the next waits (nothing is refused) |
| Rows of one answer | (the bridge's) | 1 000 | refused, never cut |
| An answer the client does not take | (the bridge's) | 30 s | closed |
| A token's life | `TOKEN_TTL_DAYS` | 30 | its connections are closed (close code 4401) |

The limits are the bridge's (`Limits`, `Connections`), with these variables. The connection
counter and the rate are per process: several instances of the service each count on their own. The request log keeps a request's path, never its query string. A reverse proxy in
front must pass the WebSocket upgrade of `/ws` on, and must not be set to log the
`Sec-WebSocket-Protocol` header: a browser's token travels in it.

## Configuration

From the environment; **nothing reads a `.env` file** (see [../.env.example](../.env.example)).

| Variable | Default | |
| --- | --- | --- |
| `DATABASE_URL` | `postgres://postgres:postgres@127.0.0.1:5455/family_todo` | the database Django migrated |
| `BIND` | `127.0.0.1:8088` | address and port to listen on |
| `TOKEN_TTL_DAYS` | `30` | 1 to 365 |
| `ALLOWED_ORIGINS` | empty: no CORS | origins separated by commas, for the web app (`front/web`) served from another origin than the API (built with `VITE_API_URL`) |
| `RUST_LOG` | `family_todo_api=info,tower_http=info` | log levels. Whatever it asks, `tungstenite` and `tokio_tungstenite` log at most `debug` (`log_filter`): at `trace` the WebSocket library logs whole frames, the data API's rows and titles. Never give it a level above that in a deployment |
| `TRUSTED_PROXY_HEADER` | empty: the connection's peer | behind a reverse proxy: the header it writes the client address in (such as `X-Real-IP`) |
| `PASSWORD_LOGIN` | `staff` | who `POST /auth/login` lets in: `staff` (only `is_staff` users) or `all` (every active user with a usable password; only with `DEBUG=1`, else the service refuses to start) |
| `DEBUG` | off | `1`: a development service. It changes nothing by itself; `PASSWORD_LOGIN=all` needs it |
| `GOOGLE_*`, `APPLE_*`, `FACEBOOK_*` | empty: not configured | the sign-in providers, below |
| `DATA_CONNECTIONS_PER_USER` | `8` | data connections one user may have open at once ([limits](#the-limits-of-the-data-api)) |
| `DATA_IDLE_TIMEOUT_SECS` | `300` | a data connection that asks nothing for this long is closed |
| `DATA_REQUESTS_BURST` | `100` | frames one data connection may send at once |
| `DATA_REQUESTS_PER_SECOND` | `50` | how fast that allowance comes back |

## Who logs in with a password

Members sign in with a provider; a password is staff's. With `PASSWORD_LOGIN=staff` (the default)
`POST /auth/login` lets in only users with `is_staff`; anybody else, also with the right
password, gets the answer of a wrong password (`401 invalid_credentials`) after the same PBKDF2
work, so the two cannot be told apart. `PASSWORD_LOGIN=all` lets every active user with a usable
password in: it is for the demo's users, the tests and `make run-api`, and the service takes it
only together with `DEBUG=1`; with `all` and no `DEBUG` it does not start and names both
variables. `GET /auth/config` answers `password_login` (true only for `all`): the fronts show a
password form only then.

## Sign-in with Google, Apple and Facebook

`POST /auth/provider` takes what the provider's SDK gave the front, verifies it, finds the user by
**provider and subject id** in allauth's `socialaccount_socialaccount` (Django's table), or
creates the user and that row in one transaction, and answers the service's own token. The
provider's email is contact data only: an identity is **never linked to an existing user by
email**, so an account somebody made at a provider with another person's address is a new user
with no family. A user created this way has an unusable password (Django's `!...`): the password
login refuses them, and stays what it was for the users Django made (staff, the demo's).

| Credential | Checked how (`src/auth/identity.rs`) |
| --- | --- |
| Google, Apple, Facebook Limited Login (iOS): an OIDC ID token | the signature (RS256 only: `none` and HS256 are refused before any key is used) against the provider's published keys (JWKS over HTTPS, cached by `max-age` within 5 minutes to 24 hours, fetched again when a token names an unknown key, at most once a minute); `iss`; `aud` = one of our client ids and no other audience; `exp`, `nbf`, `iat` (60 s of skew); `nonce` = the SHA-256 (hex) of the request's `nonce` |
| Facebook on the web and Android: an access token | Facebook's Graph `debug_token`, asked with the app's own token (id and secret): `is_valid`, `app_id` = ours, `type` = `USER`, not expired, `user_id` |

The front makes the nonce (the provider crate's `new_nonce`), gives the provider its hash and
sends the nonce itself with the token: a token that leaks without its nonce is of no use here.
An ID token must have been issued in the last 10 minutes (`iat`; `MAX_TOKEN_AGE_SECS`, plus the
60 s of skew), whatever its `exp` says, and **signs in once**: an accepted token is remembered
(by its `jti`, else by its hash) until it expires, and a second use is refused, so whoever saw a
request (token and nonce) on its way cannot send it again. The memory is the process's (at most
200 000 tokens; full means 503, never forgetting): enough for one instance, a shared store is
needed for several. Facebook's access tokens are not remembered: its SDK gives the same token
again while it lives. `email_verified` is deliberately not read: the email is contact data and
nothing is ever found, linked or mailed by it; before anything is, store it only when verified.
Each provider's keys have their own lock, held only by those who need a fetch: a slow provider
delays nobody else, a sign-in whose key is cached waits for nothing, and made-up key ids make a
provider's keys be fetched at most once a minute.
Every refusal is the same `401 provider_refused` (the reason is logged, never a token); a provider
whose keys or Graph cannot be asked is `503`, never an acceptance; a provider without
configuration is `422 provider_not_configured` and nothing is fetched for it. Refused sign-ins
are limited per client address and per provider and address, as failed logins are.

The verifier's only network is one trait (`Fetch`), and its clock a parameter: every test runs
offline against RSA keys it generates and a fake Graph (`tests/api/identity.rs`, `idp.rs`). The
variables (all empty by default, so nothing is configured; only the app secret is a secret):

| Variable | |
| --- | --- |
| `GOOGLE_WEB_CLIENT_ID`, `GOOGLE_IOS_CLIENT_ID` | the OAuth client ids whose tokens are accepted (the web one is also what the Android app asks tokens for) |
| `APPLE_SERVICES_ID`, `APPLE_BUNDLE_ID` | the Services ID (web) and the iOS app's bundle id |
| `FACEBOOK_APP_ID`, `FACEBOOK_APP_SECRET` | both or neither |

**The test identity provider.** `cargo build --features test-idp` adds a provider `test` whose
keys are on `http://127.0.0.1` (`TEST_IDP_ISSUER`, `TEST_IDP_JWKS_URL`, `TEST_IDP_CLIENT_ID`): the
fronts' end-to-end runs sign in through it (`front/scripts/with-stack.sh`). Without the feature
the service has no such provider and fetches nothing but HTTPS; never build a deployment with it.

## Invitations

An organiser of a family (a member whose role is `parent`; `src/policy.rs`) invites by email.
The link's token is 32 random bytes: it is in the email only, the database keeps its SHA-256, and
no answer of the API carries either. The invitation and its email are written in one transaction;
the email is a row of the outbox (`accounts.OutgoingEmail`) that Django renders and sends
(`manage.py send_outbox`), so the text is written once, in Django's template. That text is
fixed: it names neither the family nor who invited (nothing a user chose is ever mailed).

`POST /invitations/preview` tells a signed-in person what a link offers, the family's name and
the inviter's name (one line, at most 60 characters, `null` when there is none to show), without
using it; it is limited and refused exactly as an accept is. The fronts show it as a question
and call accept only on a yes: opening a link joins nobody. `POST /families/{id}/leave` lets a
member undo a join by themselves (their todos there become unassigned); the last organiser of a
family is refused with a message, so a family always has somebody who can invite.

`POST /invitations/accept` is single use: one `UPDATE` that matches only an invitation still open
marks it accepted, in the transaction that creates the membership; of two requests with one
token, one wins. An unknown, used, revoked, expired or malformed token gets the same
`422 invitation_refused`. A user who is a member already gets a success (`already_member`) and
the invitation stays open. Accepting or revoking empties the token of a mail not yet sent.
Refused tokens (accepts and previews together) are limited per client address and per user and
address. A family has at most 20 open invitations and 50 new ones a day.

## The login limiter

In memory, three mechanisms (constants in `src/config.rs`; a window is 5 minutes):

| Key | Limit | Then |
| --- | --- | --- |
| client address (IPv6: its /64) | 30 failed logins | 429 with `Retry-After` |
| user name + client address | 10 failed logins; a success clears it | 429 with `Retry-After` |
| user name, from anywhere | over 20 failed logins | every answer for the name, right or wrong, is held back 250 ms per failure over 20, at most 5 s; never refused; a success does not clear it |

Never a hard limit per user name alone: wrong passwords sent from anywhere cannot lock a user out.
An attempt reserves a slot before anything slow happens, so parallel requests cannot pass the
check together. Only failures whose password was really verified count: a request answered 429
or 503, or dropped before its hash started, counts nothing; one dropped while its hash runs counts
as a failure. Requests whose address is unknown share one bucket (30).

**The account-wide slow-down adds latency, it does not cap the rate.** It holds each answer back,
but parallel attempts from many addresses run as fast as the address and pair limits allow. It
does not tell which names exist (an unknown name is slowed the same way). And anyone who knows a
user name can keep that user's logins slow, up to 5 s each, for as long as they keep failing
logins for it (about 40 failures in 5 minutes, from a few addresses); the user still gets in.

Each map keeps at most 50 000 windows, so the limiter cannot be made to eat memory, and it fails
closed. When a map is full, expired windows go first, then the oldest window that is below its
limit and has nothing in flight; a window at its limit (or a name past its slow-down threshold)
is never evicted, nor any window of the attempt being checked, so nobody can flush their own
block by creating new keys. If nothing can go, new keys share one overflow bucket per map (10
failures in the window, then 429; for names, the bucket's delay), and the service logs once per
window that the limiter is saturated. What filling a map costs: a protected window needs verified
failures, each one PBKDF2 run of 1.5 M rounds (about 0.16 s of one CPU) on the service and one
request that waited for a hashing permit; at best 7.5 of them per window (one address, 3 names ×
10), so 375 000 within 5 minutes for the address map, about 60 000 CPU-seconds, while the service
hashes at most about 1 900 logins per CPU in that time (`src/config.rs` has the arithmetic).

What it does not cover:

- several instances of the service each count on their own (a shared store would be needed);
- a large distributed attack (many addresses, many names) is bounded only by the hashing
  capacity: strong passwords and limits in front of the service are what stop it. Keeping the
  hashing busy makes logins slow or 503 for everyone, by design rather than letting it starve
  the rest of the service;
- behind a reverse proxy every client has the proxy's address, so one client can exhaust the
  address bucket for all. Set `TRUSTED_PROXY_HEADER` to the header the proxy writes (the last
  entry of a list is taken) and make sure the proxy overwrites it. Then the service must be
  reachable **only** through that proxy: anyone who reaches it directly can write the header and
  choose their address. A value that is not a bare IP address (`1.2.3.4:5678`, as some proxies
  write) lands in the shared unknown bucket. It is off by default: `X-Forwarded-For` and the like
  are never read unless configured, as any client can send them.

The service stops gracefully on Ctrl-C and on SIGTERM.

## Run and test

From the repository root:

```sh
make up && make migrate      # the throw-away PostgreSQL, migrated by Django
make run-api                 # http://127.0.0.1:8088
make test-api                # cargo test in api/ (needs `make up` and uv)
```

In `api/`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.

The tests (`tests/api/`) run each case on its own database, a copy of a template that Django
migrated once (`family_todo_template_<hash of the migrations>`, kept between runs and replaced
when the migrations change; the copies are dropped; `make clean-test-dbs` drops all of them). Users, families, lists and todos are created by Django itself (`tests/api/fixture.py`
through `manage.py shell`), so the password hashes are real Django hashes, and password changes
and deactivations are made the ways Django makes them (`save()`, and `QuerySet.update()`, which
skips the signals). The suite takes about 6 s warm (the first run migrates the template, some seconds more). The server is the throw-away one on
127.0.0.1:5455, or `TEST_POSTGRES_HOST`, `TEST_POSTGRES_PORT`, `TEST_POSTGRES_USER`,
`TEST_POSTGRES_PASSWORD` (deliberately not `POSTGRES_*`, which a shell may point at a real
database).
