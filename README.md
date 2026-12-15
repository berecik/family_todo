# Family Todo

A family shares todo lists. A small, complete application built on
[django_orm_bridge](https://github.com/berecik/django_orm_bridge), in three layers:

- **`backend/`: Django** manages the users and owns the data: families, lists, todos, tokens,
  migrations, the admin.
- **`api/`: Rust** authenticates (against the password hashes Django stored) and serves the
  todos, using models generated from the Django models: no table is defined twice.
- **`app/`: Flutter** logs in and shows the lists (comes with the bridge's Flutter layer).

The design is in [docs/design.md](docs/design.md). Status: steps 1 to 3 of "Order of
delivery" are done: `backend/` (models, admin, tests; [backend/README.md](backend/README.md)),
`models_rs/` (the Rust models generated from the Django models, with `contract/models.json`, their
description; `make bridge` regenerates both) and `api/` (authentication and the todo API, tests;
[api/README.md](api/README.md)), on django_orm_bridge 0.4 (`SharedModel`, secret fields). `app/` comes with the bridge's Flutter layer.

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

**One database server for every checkout.** The docker compose project is named `family_todo`:
every checkout of the repository (worktrees too) shares one database container. `make down` stops
it (its data stays), also under the other checkouts; `make destroy-database-of-every-checkout`
removes the container and its data, every database on it, for every checkout. Never run
`docker compose down -v` casually here: it does the same.

License: MIT.
