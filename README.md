# Family Todo

A family shares todo lists. A small, complete application built on
[django_orm_bridge](https://github.com/berecik/django_orm_bridge), in three layers:

- **`backend/`: Django** manages the users and owns the data: families, lists, todos, tokens,
  migrations, the admin.
- **`api/`: Rust** authenticates (against the password hashes Django stored) and serves the
  todos, using models generated from the Django models: no table is defined twice.
- **`front/`: one Rust provider, two apps.** A React web app (the provider as WebAssembly) and a
  Flutter mobile app (the provider through flutter_rust_bridge) log in and show the lists. Both
  use the same Rust crate on the same generated models: nothing about the data is written twice
  ([The front layer](#the-front-layer)).

The design is in [docs/design.md](docs/design.md). Status: steps 1 to 3 of "Order of
delivery" are done: `backend/` (models, admin, tests; [backend/README.md](backend/README.md)),
`models_rs/` (the Rust models generated from the Django models, with `contract/models.json`, their
description; `make bridge` regenerates both) and `api/` (authentication and the todo API, tests;
[api/README.md](api/README.md)), on django_orm_bridge 0.4 (`SharedModel`, secret fields). The
front layer's foundation is there too (`front/`), reading through the service's first API until
the bridge's remote store (0.5) replaces that one file.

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
curl -s $API/families/1/lists -H "Authorization: Bearer $TOKEN" | jq
```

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
every API endpoint, read back in Django, with the refusals across families, token expiry, logout
and a password change in the Django admin. It exits 1 on any failure.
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
   src/hooks.tsx  the one hook layer             lib/state.dart  the one state layer
        |  wasm-bindgen; TypeScript types          |  flutter_rust_bridge; Dart classes
        |  generated by tsify                      |  generated by its codegen
        +--------------------+   +-----------------+
                             v   v
 front/provider   Rust crate `family_todo_front`: the session (login, resume, logout) and what
                  the app does with the data, written once against the generated models and a
                  Store: my families, a family's lists with open_count, a list's todos in
                  Django's order, add / complete / rename / delete a todo
                             |
                             |  source.rs (temporary): the service's first API over HTTP into a
                             |  MemoryStore; with django_orm_bridge 0.5, its RemoteStore
                             v
 api/             Rust (axum): authentication, the policy, the generated models on SeaOrmStore
                             |
 backend/         Django: the models (the only schema), users, migrations, the admin
```

A value Django computes in a decorated member (`Todo.label`, `Todo.is_assigned`,
`TodoList.open_count`) reaches both screens from the generated member, never from code of the
fronts; error texts come from the provider too. The apps declare no model and make no request:
their types are generated from the Rust types at build time (`front/web/src/wasm/*.d.ts`) or
by `make front-mobile-bindings` (`front/mobile/lib/src/rust/`).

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
make front-provider-targets           # cargo check: host, wasm32, iOS, Android
make front-mobile-bindings            # regenerate the Dart bindings after the provider changed
```

The runs "on a real stack" need only `make up`: `front/scripts/with-stack.sh` creates a database
of its own on the throw-away server, lets Django migrate and seed it with a password made up for
the run, starts the Rust service on it, and drops the database afterwards.

Where the service is: the web app asks `/api` on its own origin, which the dev and preview servers
pass on to `API_TARGET` (default `http://127.0.0.1:8088`); build with `VITE_API_URL=https://...`
for a service elsewhere (and set its `ALLOWED_ORIGINS`). The mobile app takes
`make front-mobile API_URL=https://...` (default: the service of `make run-api` on the machine
the simulator runs on). The web app keeps the session's token in `sessionStorage` (this tab
only), the mobile app in the platform's secure storage.

**One database server for every checkout.** The docker compose project is named `family_todo`:
every checkout of the repository (worktrees too) shares one database container. `make down` stops
it (its data stays), also under the other checkouts; `make destroy-database-of-every-checkout`
removes the container and its data, every database on it, for every checkout. Never run
`docker compose down -v` casually here: it does the same.

License: MIT.
