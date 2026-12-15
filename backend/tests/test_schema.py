import json

from django.core.management import call_command


def test_migrations_are_complete(db):
    call_command("makemigrations", "--check", "--dry-run")


def test_orm_bridge_export_lists_the_members(db, tmp_path):
    output = tmp_path / "models.json"
    call_command("orm_bridge", "export", "--output", str(output))
    models = {(m["app"], m["name"]): m for m in json.loads(output.read_text())["models"]}

    def members(app: str, name: str) -> dict[str, tuple[str, str]]:
        return {m["name"]: (m["kind"], m["returns"]) for m in models[(app, name)]["members"]}

    assert members("todos", "Todo") == {"label": ("shared", "str"), "is_assigned": ("shared", "bool")}
    assert members("todos", "TodoList") == {"open_count": ("expression", "int")}
