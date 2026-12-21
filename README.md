# Family Todo

A family shares todo lists. A small, complete application built on
[django_orm_bridge](https://github.com/berecik/django_orm_bridge), in three layers:

- **`backend/`: Django** manages the users and owns the data: families, lists, todos, tokens,
  migrations, the admin.
- **`api/`: Rust** authenticates (against the password hashes Django stored) and serves the
  models generated from the Django models through the bridge's data API (`serve` under a
  `Policy`, over a WebSocket): no table is defined twice, and no endpoint is written per model.
- **`front/`: one Rust provider, two apps.** A React web app (the provider as WebAssembly) and a
  Flutter mobile app (the provider through flutter_rust_bridge) log in and show the lists. Both
  use the same Rust crate, which holds the bridge's `RemoteStore` on the same generated models:
  nothing about the data is written twice
  ([The front layer](#the-front-layer)).

Since phase A of [docs/product-design.md](docs/product-design.md): an organiser **invites by
email** (a single-use link), and people **sign in with Google, Apple or Facebook** once the owner
has configured them ([Sign-in providers](#sign-in-providers-what-to-create-and-which-variables-to-set));
until then the demo users log in with a password, as before. A link asks before anybody joins
("Join the family ...?"), and a member can leave a family again.

The design is in [docs/design.md](docs/design.md). Status: steps 1 to 3 of "Order of
delivery" are done: `backend/` (models, admin, tests; [backend/README.md](backend/README.md)),
`models_rs/` (the Rust models generated from the Django models, with `contract/models.json`, their
description; `make bridge` regenerates both) and `api/` (authentication, the data API and its
policy, tests; [api/README.md](api/README.md)), on django_orm_bridge 0.6 (`SharedModel`, secret
fields, the data API with its policy, limits and upgrade contract, rules written once with
`@shared` patterns). Step 4 is done too: the service serves the models through the bridge's
`serve_with`, and the fronts (`front/`, step 5) read and write them through its `RemoteStore`.
(The fronts still speak the upgrade of 0.5 until they move onto 0.6's generated provider.)

## Try it

You need Docker, [uv](https://docs.astral.sh/uv/), Rust 1.94 or newer, and `jq` for the curl
examples.

```sh
make demo
```

starts the throw-away PostgreSQL (127.0.0.1:5455), creates the demo database `family_todo_demo`
when it is missing, lets Django create every table, seeds the demo data once, starts the Django
admin on http://127.0.0.1:8000/admin/ and the API on http://127.0.0.1:8088, and prints the URLs,
the logins and where the password is; Ctrl-C (or SIGTERM, SIGHUP) stops both servers. The demo
data (`seed_demo`, **demo only**: it refuses to run with `DEBUG` off) is a family (`demo_mom`,
`demo_dad`, `demo_kid`) with two lists, a neighbour family (`demo_neighbour`) to try the refusals
across families with, and the admin login `demo_admin`. Their password is generated and written to
`.demo/credentials.json` (git-ignored, mode 0600); `make demo` never prints it, and checks that it
logs in before saying where it is. When it does not (the file is stale), `make demo-reset` drops
the demo database, creates, migrates and seeds it again with a new file.

Then, in another terminal, from the repository root:

```sh
API=http://127.0.0.1:8088
TOKEN=$(jq -n --arg p "$(jq -r .password .demo/credentials.json)" '{username: "demo_mom", password: $p}' |
  curl -s -X POST $API/auth/login -H 'Content-Type: application/json' -d @- | jq -r .token)
curl -s $API/me -H "Authorization: Bearer $TOKEN" | jq
# invite somebody: the email with its link is printed in the terminal of `make demo` (DEMO ONLY:
# Django's console mail; nothing is sent). With `make front-web` running, the link opens the app.
curl -s -X POST $API/families/1/invitations -H "Authorization: Bearer $TOKEN" \
  -H 'Content-Type: application/json' -d '{"email": "guest@example.org"}' | jq
curl -s $API/auth/config | jq            # no sign-in provider is configured in the demo
```

The lists and todos are not endpoints: they are the models themselves, served on a WebSocket
(`GET /ws`, [api/README.md](api/README.md#the-data-api)). `make front-web` shows them; so does
`make demo-check`, line by line.

The same by hand, one step per terminal where a server runs (on the database `family_todo`, not
the demo's):

```sh
make up                                  # the throw-away PostgreSQL on 127.0.0.1:5455
make migrate                             # Django creates every table
make seed                                # the demo data; DEMO_PASSWORD=... make seed to choose the password
make run-backend                         # the admin on http://127.0.0.1:8000/admin/ (demo_admin)
make run-api                             # the API on http://127.0.0.1:8088
```

`make demo-check` brings the same stack up on a database of its own per run
(`family_todo_demo_check_<run id>`, dropped after a run that passed, kept after a failed one until
the next run) and on ports 8010 and 8098, and checks the three layers on the same rows, one line
per check: Django's models, members, constraints and admin; the generated Rust models through
`SeaOrmStore` (read from the database: rows, `@shared` members computed in Rust, `@expression`
members computed in SQL) and `MemoryStore` (filled from Django's export, so its rows line is a
round trip; it computes no `@expression` member, so it is given `SeaOrmStore`'s values and its
filter and ordering on them are compared); no secret in JSON nor `Debug`; the generated tests;
the API, read back in Django: its endpoints, and the lists and todos through the data API (asked
as a front's store asks them, by a WebSocket client of the check's own), with the refusals across
families, and what token expiry, logout and a password change in the Django admin do to a request
and to an open data connection; the invitations (an organiser invites, Django renders
the mail into a file, the link is accepted once, a used, a revoked, an expired and an unknown link
get one answer, a link is previewed before it is accepted, a member leaves and the last organiser
cannot, `is_open` is the same in Rust and Django) and that no sign-in provider is configured or
accepted. It exits 1 on any failure.
`scripts/test-demo-signals.sh` kills `make demo` and `make demo-check` while they start, with each
of SIGINT, SIGTERM and SIGHUP, and checks that no server is left.

The demo scripts touch only databases they made: each carries a marker (`COMMENT ON DATABASE`),
and nothing without it is dropped. Docker is called on this repository's compose file and project
whatever `DOCKER_HOST`, `DOCKER_CONTEXT`, `COMPOSE_PROJECT_NAME` or `COMPOSE_FILE` say.

`make test` runs the Django and the Rust tests (with `make up`).

## The front layer

One data scheme in Django, one data API in Rust, one data provider for the fronts:

```
 front/web      React + TypeScript            front/mobile    Flutter
   src/generated/ the hooks (useQuery, ...)     lib/generated/  the notifiers (QueryListing, ...)
   src/account.tsx who is signed in              lib/account.dart who is signed in
        |  wasm-bindgen; TypeScript types          |  flutter_rust_bridge; Dart classes
        |  generated by tsify                      |  generated by its codegen
        +--------------------+   +-----------------+
                             v   v
 front/provider   Rust crate `family_todo_front`, django_orm_bridge's generated provider:
                  `Data` (per front model: list, get, count, insert, update, delete, with the
                  members' values) generated from the models; Family Todo's own functions
                  in src/custom/: `Data::connect`, the sign-in, the invitations, leaving, the
                  title rule, each sent with the token of the session it was called on
                             |
                             |  django_orm_bridge's SessionStore: one WebSocket per session to
                             |  GET /ws, the library's contract (its data subprotocol, the token
                             |  in Authorization: Bearer, or in a browser its token entry)
                             v
 api/             Rust (axum): authentication; serve(...) of the generated models on SeaOrmStore,
                  under the Policy (who may read and write what)
                             |
 backend/         Django: the models (the only schema), users, migrations, the admin
```

A value Django computes in a decorated member (`Todo.label`, `Todo.is_assigned`,
`TodoList.open_count`) reaches both screens from the generated member, never from code of the
fronts; error texts come from the provider too. The provider keeps no rows: every read is the
service's answer, and what the user may see is the service's policy. The service and the provider
are built from the same generated crate (`models_rs/`): the data API's handshake compares its
schema hash, and a front built from other models is refused. The apps declare no model and make no request:
their types and their per-model code are generated: the provider's `src/generated/`, the
TypeScript query builders and hooks (`front/web/src/generated/`) and the Dart query builders and
notifiers (`front/mobile/lib/generated/`) by `make front-provider` (checked by
`make bridge-check`), the bindings by flutter_rust_bridge's codegen (`front/mobile/lib/src/rust/`)
and wasm-pack (`front/web/src/wasm/`). `make front-bindings` runs all of it in that order.
Screens read and write through the generated hooks and notifiers only (`useQuery`, `useCall`,
`useWrite`; `QueryListing`, `Call`, `DataState.writes`); what each app writes itself is who is
signed in (`front/web/src/account.tsx`, `front/mobile/lib/account.dart`: the kept token, the
sign-in, the invitation link's question), which django_orm_bridge 0.7 moves into the library.
The web app's unit tests run the provider itself (wasm-pack's nodejs build) on rows in memory
(`Data.inMemory` of `front/fixture.json`), behind a stand-in of what rows in memory cannot give
(`front/web/src/testing/standIn.tsx`: the account side, the service's `open_count`, a new
todo's defaults, the faults of a network); the Flutter widget tests run on a stand-in of the
generated `Data` (`front/mobile/test/stand_in.dart`), since the provider answers outside a
widget test's clock.

You need, besides the tools above: Node 22 or newer, [wasm-pack](https://rustwasm.github.io/wasm-pack/)
with the Rust target `wasm32-unknown-unknown`, and for the mobile app Flutter 3.50,
`flutter_rust_bridge_codegen` 2.11.1 (`cargo install flutter_rust_bridge_codegen --version 2.11.1`)
and the Rust targets of your devices (`aarch64-apple-ios`, `aarch64-apple-ios-sim`,
`aarch64-linux-android`, ...).

```sh
make front-web                        # the web app on http://127.0.0.1:5173 (with `make run-api`)
make front-mobile DEVICE=<id>         # the Flutter app on a simulator or device (`flutter devices`)
make front-test                       # every test that needs no service: provider, web, mobile
make front-test-stack                 # the provider and the web app (headless Chromium) on a real
                                      #   stack of their own; once before: (cd front/web && npm run e2e:install)
make front-mobile-e2e DEVICE=<id>     # the Flutter app with the real provider on a simulator,
                                      #   on a real stack (an Android emulator: add HOST=10.0.2.2)
                                      #   (both with a TEST identity provider and mail as files)
make front-provider-targets           # cargo check: host, wasm32, iOS, Android
make front-bindings                   # after `make bridge`: the generated provider, Dart and
                                      #   TypeScript, then the Dart bindings and the WebAssembly
make front-mobile-bindings            # the Dart bindings alone, after an own function changed
```

The runs "on a real stack" need only `make up`: `front/scripts/with-stack.sh` creates a database
of its own on the throw-away server, lets Django migrate and seed it with a password made up for
the run, starts the Rust service on it, and drops the database afterwards. Since phase A it also
starts a test identity provider (`front/scripts/test-idp.mjs`, a key made at start, on 127.0.0.1)
that the service trusts only as a test build (cargo feature `test-idp`), and lets Django write the
invitations' emails as files: the runs go through invite, mail, link, sign-in and membership
without a real provider or a mail leaving the machine. The browser runs a test build of the web
app (`front/web/dist-test`, never deployed).

Where the service is: the web app asks `/api` on its own origin (requests, and the data API's
WebSocket `/api/ws`), which the dev and preview servers pass on to `API_TARGET` (default
`http://127.0.0.1:8088`); a web server in front of a deployment must pass the WebSocket upgrade
on as well; build with `VITE_API_URL=https://...`
for a service elsewhere (and set its `ALLOWED_ORIGINS`). The mobile app takes
`make front-mobile API_URL=https://...` (default: the service of `make run-api` on the machine
the simulator runs on). The web app keeps the session's token in `sessionStorage` (this tab
only), the mobile app in the platform's secure storage.

## Sign-in providers: what to create and which variables to set

The code is built and tested against a test provider and fake mail; nothing below exists in the
repository, and nothing in the tests or the demo calls a provider or sends a mail. Each line is an
account or a value only the owner can make. A provider whose variables are empty is "not
configured": `GET /auth/config` says so, both apps say so on the sign-in screen, and its tokens
are refused. Configure any subset. The variables are in [.env.example](.env.example), with empty
values; **only `FACEBOOK_APP_SECRET`, the mail password and Django's `SECRET_KEY` are secrets**
(keep them in the server's environment, never in the repository), the ids are public.

**The host (do this first).**

- [ ] A public host name with HTTPS for the web app and the API (the web app asks the API at
      `/api` on its own origin; or build it with `VITE_API_URL` and set the API's `ALLOWED_ORIGINS`).
- [ ] `WEB_BASE_URL=https://<host>` for Django: the invitation links are `<WEB_BASE_URL>/i/<token>`.
      The web server must answer `/i/...` with the app's `index.html` (as any path of a
      single-page app).
- [ ] For the links to open the mobile app: `front/scripts/link-files.py` writes the two files the
      host must serve under `/.well-known/` ([front/mobile/README.md](front/mobile/README.md)).

**Mail** (the invitations).

- [ ] An SMTP account: `EMAIL_HOST`, `EMAIL_PORT`, `EMAIL_HOST_USER`, `EMAIL_HOST_PASSWORD`,
      `EMAIL_USE_TLS`, and `DEFAULT_FROM_EMAIL` (a sender the mail service lets you use). With
      `DEBUG` off the mailer is SMTP from these variables and nothing else; while `EMAIL_HOST`
      or `DEFAULT_FROM_EMAIL` is missing, `send_outbox` fails with a message naming it and the
      invitations' mails wait in the outbox.
- [ ] Run `manage.py send_outbox --loop 5` beside the API (or `send_outbox` from cron).

**Google** ([Google Cloud console](https://console.cloud.google.com/), APIs & Services, Credentials).

- [ ] The OAuth consent screen.
- [ ] An OAuth client of type "Web application", with `https://<host>` as an authorised JavaScript
      origin → `GOOGLE_WEB_CLIENT_ID`.
- [ ] For iOS: a client of type "iOS" (the bundle id) → `GOOGLE_IOS_CLIENT_ID`, and its id in the
      iOS project. For Android: a client of type "Android" (package and signing certificate); the
      app asks tokens for the web client.

**Apple** ([Apple Developer](https://developer.apple.com/account/), Certificates, Identifiers & Profiles).

- [ ] The app id with the capability "Sign in with Apple" → its bundle id is `APPLE_BUNDLE_ID`.
- [ ] For the web: a Services ID with "Sign in with Apple", the domain `<host>` and the return URL
      `https://<host>` → `APPLE_SERVICES_ID`.
- [ ] No key and no client secret are needed: the API only verifies Apple's ID tokens.

**Facebook** ([Meta for Developers](https://developers.facebook.com/)).

- [ ] An app with the product "Facebook Login"; `https://<host>` among its valid origins →
      `FACEBOOK_APP_ID` and `FACEBOOK_APP_SECRET` (both or neither).
- [ ] For the mobile app, the plugin and its native set-up: [front/mobile/README.md](front/mobile/README.md), "Facebook Login".
- [ ] Check the Graph API version the web SDK is started with (`VITE_FACEBOOK_SDK_VERSION`,
      default `v21.0`) and Limited Login's issuer and key address in `api/src/auth/identity.rs`
      against Facebook's current documentation: they are written from it and were never run
      against Facebook.

**Passwords.**

- [ ] Leave `PASSWORD_LOGIN` and `DEBUG` unset for the API: only staff then log in with a
      password (`POST /auth/login`), members sign in with a provider, and the apps show no
      password form. `PASSWORD_LOGIN=all` (with `DEBUG=1`) is what the demo, the tests and
      `make run-api` use for the demo's users; the API refuses to start with `all` and no `DEBUG`.

**The builds.**

- [ ] The web app: `VITE_SIGN_IN_PROVIDERS=google,apple,facebook npm run build` (the providers you
      configured): the app's Content-Security-Policy lets a provider's SDK load only when the
      build names it.
- [ ] The API: a normal build (`cargo build --release`). Never with `--features test-idp`, which is
      the tests' provider.
- [ ] The first person of a family still needs a family: create it in the Django admin and add
      them as a parent (creating a family from the app is not in phase A). Everybody else comes
      in by invitation.

What was verified without the accounts: the API's verification of each kind of token against keys
made in the tests (every refusal an attacker would try for), the whole flow through a test
provider in a real browser, and the mobile app's handling up to the plugins. What was not, and
cannot be until the accounts exist: the three real SDKs in the web app and the two plugins in the
mobile app against the real providers, a real mail service, and links opening the mobile app.

## Running it: what the data API lets one user take

The lists and todos travel on a WebSocket per session (`GET /ws`). What one signed-in user, and
one connection, may take of the service; each line with its variable is set in the service's
environment ([api/README.md](api/README.md#configuration)):

| Limit | Variable | Default | Over it |
| --- | --- | --- | --- |
| Data connections one user has open | `DATA_CONNECTIONS_PER_USER` | 8 | the upgrade is refused: 429 `too_many_connections` (a page's: accepted and closed with 4429). No older connection is closed for it. A connection the service closes with a code (4401, 1003, 1008, 1009) keeps its place until the peer answers the close, at most 5 s |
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

The counters are per process (one instance of the service; several each count on their own). In
front of the service: pass the WebSocket upgrade of `/api/ws` on, and do not log the
`Sec-WebSocket-Protocol` header (a browser's token is in it).

**Upgrading a database of the first version.** The migrations `todos.0003` to `0005` bring the
rules of a title and a due date into the database. `0003` first trims the titles the first API
would have trimmed. If a row is then still not allowed (a title with nothing to show, with a tab
or a line break, longer than 200 characters; a due date outside the years 1 to 9999), `migrate`
stops, changes nothing, and names the table and the ids: change or delete those rows and run it
again. The Rust service does not start on a database without these migrations.

**One database server for every checkout.** The docker compose project is named `family_todo`:
every checkout of the repository (worktrees too) shares one database container. `make down` stops
it (its data stays), also under the other checkouts; `make destroy-database-of-every-checkout`
removes the container and its data, every database on it, for every checkout. Never run
`docker compose down -v` casually here: it does the same.

License: MIT.
