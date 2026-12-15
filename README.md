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
make up                                  # the throw-away PostgreSQL on 127.0.0.1:5455
make migrate                             # Django creates every table
export DEMO_PASSWORD='choose-one-yourself'
make seed                                # demo_mom, demo_dad, demo_kid, with that password
make run-backend                         # the admin on http://127.0.0.1:8000/admin/ (another terminal)
make run-api                             # the API on http://127.0.0.1:8088
```

Then, in another terminal, with `DEMO_PASSWORD` set there too:

```sh
API=http://127.0.0.1:8088
TOKEN=$(jq -n --arg p "$DEMO_PASSWORD" '{username: "demo_mom", password: $p}' |
  curl -s -X POST $API/auth/login -H 'Content-Type: application/json' -d @- | jq -r .token)
curl -s $API/me -H "Authorization: Bearer $TOKEN" | jq
curl -s $API/families/1/lists -H "Authorization: Bearer $TOKEN" | jq
```

`make test` runs the Django and the Rust tests (with `make up`).

License: MIT.
