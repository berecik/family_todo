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

starts the throw-away PostgreSQL (127.0.0.1:5455), lets Django create every table, seeds the demo
data once, starts the Django admin on http://127.0.0.1:8000/admin/ and the API on
http://127.0.0.1:8088, and prints the URLs and the logins; Ctrl-C stops both servers (`make down`
stops the database). The demo data (`seed_demo`, **demo only**: it refuses to run with `DEBUG`
off) is a family (`demo_mom`, `demo_dad`, `demo_kid`) with two lists, a neighbour family
(`demo_neighbour`) to try the refusals across families with, and the admin login `demo_admin`.
Their password is generated and written to `.demo/credentials.json` (git-ignored, yours only).

Then, in another terminal, from the repository root:

```sh
API=http://127.0.0.1:8088
TOKEN=$(jq -n --arg p "$(jq -r .password .demo/credentials.json)" '{username: "demo_mom", password: $p}' |
  curl -s -X POST $API/auth/login -H 'Content-Type: application/json' -d @- | jq -r .token)
curl -s $API/me -H "Authorization: Bearer $TOKEN" | jq
curl -s $API/families/1/lists -H "Authorization: Bearer $TOKEN" | jq
```

The same by hand, one step per terminal where a server runs:

```sh
make up                                  # the throw-away PostgreSQL on 127.0.0.1:5455
make migrate                             # Django creates every table
make seed                                # the demo data; DEMO_PASSWORD=... make seed to choose the password
make run-backend                         # the admin on http://127.0.0.1:8000/admin/ (demo_admin)
make run-api                             # the API on http://127.0.0.1:8088
```

`make demo-check` brings the same stack up on a database of its own (`family_todo_demo_check`,
created again on every run) and on ports 8010 and 8098, and checks the three layers on the same
rows, one line per check: Django's models, members, constraints and admin; the generated Rust
models read through `SeaOrmStore` and `MemoryStore` (every `@shared` and `@expression` member gives
Django's value, no secret in JSON nor `Debug`, the generated tests); every API endpoint, read back
in Django, with the refusals across families, token expiry, logout and a password change in the
Django admin. It exits 1 on any failure.

`make test` runs the Django and the Rust tests (with `make up`). The docker compose project is
named `family_todo`: every checkout of the repository (worktrees too) shares one database
container.

License: MIT.
