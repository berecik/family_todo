import json

import pytest
from django.core.management import call_command
from django.db import IntegrityError, connection, transaction


def test_migrations_are_complete(db):
    call_command("makemigrations", "--check", "--dry-run")


def test_orm_bridge_export_lists_the_members(db, tmp_path):
    output = tmp_path / "models.json"
    call_command("orm_bridge", "export", "--output", str(output))
    models = {(m["app"], m["name"]): m for m in json.loads(output.read_text())["models"]}

    def members(app: str, name: str) -> dict[str, tuple[str, str]]:
        return {m["name"]: (m["kind"], m["returns"]) for m in models[(app, name)]["members"]}

    # the title rule (`todos/titles.py`, `Titled`): members of both models with a title, generated
    # into the Rust the service and the fronts run
    title_rule = {"cleaned_title": ("shared", "str"), "title_problem": ("shared", "str | None")}
    assert members("todos", "Todo") == {**title_rule, "label": ("shared", "str"), "is_assigned": ("shared", "bool")}
    assert members("todos", "TodoList") == {**title_rule, "open_count": ("expression", "int")}


@pytest.fixture
def description(db, tmp_path):
    output = tmp_path / "models.json"
    call_command("orm_bridge", "export", "--output", str(output))
    return {f"{m['app']}.{m['name']}": m for m in json.loads(output.read_text())["models"]}


def test_the_apps_models_are_shared_models(description):
    from django.apps import apps
    from django_orm_bridge.models import SharedModel

    own = [m for m in apps.get_models() if m._meta.app_label in {"families", "todos", "accounts"}]
    assert own and all(issubclass(m, SharedModel) for m in own)
    assert sorted(label for label, m in description.items() if m.get("shared")) == sorted(
        m._meta.label for m in own
    )


def test_secret_fields_are_marked(description):
    secret = sorted(
        f"{label}.{f['name']}" for label, m in description.items() for f in m["fields"] if f.get("secret")
    )
    assert secret == [
        "accounts.AuthToken.password_fingerprint",
        "accounts.AuthToken.token_hash",
        "accounts.OutgoingEmail.token",
        # of a user, the data API shows the id and the names (and `last_login`, which is nullable
        # and so cannot be secret): everything else stays in the service
        "auth.User.date_joined",
        "auth.User.email",
        "auth.User.is_active",
        "auth.User.is_staff",
        "auth.User.is_superuser",
        "auth.User.password",
        "families.Invitation.token_hash",
    ]


def test_only_the_users_of_auth_are_exported(description):
    """auth.User without its groups and permissions: Group, Permission, ContentType stay out,
    and so do allauth's tables (identities, the providers' tokens and app secrets)."""
    assert sorted(description) == [
        "accounts.AuthToken",
        "accounts.OutgoingEmail",
        "auth.User",
        "families.Family",
        "families.Invitation",
        "families.Membership",
        "todos.Todo",
        "todos.TodoList",
    ]
    assert sorted(r["name"] for r in description["auth.User"]["left_out"]) == ["groups", "user_permissions"]
    # `last_login`: the service never reads it, so no struct has it and no row carries it
    assert [f["name"] for f in description["auth.User"]["excluded"]] == ["last_login"]
    assert "last_login" not in {f["name"] for f in description["auth.User"]["fields"]}


def test_the_smoke_test_has_samples_for_the_token_hashes(description):
    """AuthToken's check constraint wants 64 characters; the generated smoke test inserts these."""
    fields = {f["name"]: f for f in description["accounts.AuthToken"]["fields"]}
    for name in ("token_hash", "password_fingerprint"):
        assert len(fields[name]["sample"]["value"]) == 64


def test_timestamps_have_database_defaults(family, user):
    """A writer that omits the timestamp columns (the Rust service, raw SQL) still gets them."""
    with connection.cursor() as cursor:
        cursor.execute("INSERT INTO todos_todolist (family_id, title) VALUES (%s, 'raw') RETURNING id, created", [family.pk])
        list_id, list_created = cursor.fetchone()
        cursor.execute("INSERT INTO todos_todo (list_id, title, done) VALUES (%s, 'raw', false) RETURNING created, updated", [list_id])
        todo_created, todo_updated = cursor.fetchone()
        cursor.execute(
            "INSERT INTO accounts_authtoken (user_id, token_hash, password_fingerprint, expires)"
            " VALUES (%s, %s, %s, now()) RETURNING created",
            [user.pk, "a" * 64, "b" * 64],
        )
        (token_created,) = cursor.fetchone()
    assert None not in (list_created, todo_created, todo_updated, token_created)


def test_token_hashes_must_be_64_characters(user):
    with pytest.raises(IntegrityError), transaction.atomic(), connection.cursor() as cursor:
        cursor.execute(
            "INSERT INTO accounts_authtoken (user_id, token_hash, password_fingerprint, expires)"
            " VALUES (%s, 'short', %s, now())",
            [user.pk, "b" * 64],
        )


def test_the_fronts_models_are_named(db, tmp_path):
    """`ORM_BRIDGE["FRONT"]`: the models a generated front gets a view of, and `open_count`, the
    one `@expression` member a view of a list holds."""
    output = tmp_path / "models.json"
    call_command("orm_bridge", "export", "--output", str(output))
    assert json.loads(output.read_text())["front"] == {
        "auth.User": {"expressions": []},
        "families.Family": {"expressions": []},
        "families.Invitation": {"expressions": []},
        "families.Membership": {"expressions": []},
        "todos.Todo": {"expressions": []},
        "todos.TodoList": {"expressions": ["open_count"]},
    }
