# Family Todo

A family shares todo lists. A small, complete application built on
[django_orm_bridge](https://github.com/berecik/django_orm_bridge), in three layers:

- **`backend/`: Django** manages the users and owns the data: families, lists, todos, tokens,
  migrations, the admin.
- **`api/`: Rust** authenticates (against the password hashes Django stored) and serves the
  todos, using models generated from the Django models: no table is defined twice.
- **`app/`: Flutter** logs in and shows the lists (comes with the bridge's Flutter layer).

The design is in [docs/design.md](docs/design.md). Status: being built; see the table "Order
of delivery" there.

License: MIT.
