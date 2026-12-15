# Family Todo

A family shares todo lists. A small, complete application built on
[django_orm_bridge](https://github.com/berecik/django_orm_bridge), in three layers:

- **`backend/`: Django** manages the users and owns the data: families, lists, todos, tokens,
  migrations, the admin.
- **`api/`: Rust** authenticates (against the password hashes Django stored) and serves the
  todos, using models generated from the Django models: no table is defined twice.
- **`app/`: Flutter** logs in and shows the lists (comes with the bridge's Flutter layer).

The design is in [docs/design.md](docs/design.md). Status: step 1 of "Order of delivery" is
done (`backend/`: models, admin, tests; see [backend/README.md](backend/README.md)); `api/`
and `app/` are next.

License: MIT.
