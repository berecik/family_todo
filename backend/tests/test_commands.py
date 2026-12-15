import json
import os

import pytest
from django.contrib.auth import get_user_model
from django.core.management import call_command
from django.core.management.base import CommandError
from django.db.models import Count

from families.models import Family, Membership
from todos.models import Todo, TodoList


def test_create_family(user, other_user):
    call_command("create_family", "Smiths", "--parent", "anna", "--child", "ben")
    family = Family.objects.get(name="Smiths")
    roles = {m.user.username: m.role for m in family.memberships.select_related("user")}
    assert roles == {"anna": Membership.Role.PARENT, "ben": Membership.Role.CHILD}


def test_create_family_with_unknown_user_creates_nothing(user):
    with pytest.raises(CommandError, match="Unknown user.*ghost"):
        call_command("create_family", "Smiths", "--parent", "anna", "--child", "ghost")
    assert not Family.objects.exists()


@pytest.mark.parametrize("args", [["--child", "anna"], ["--parent", "anna"]])
def test_create_family_rejects_a_user_given_twice(user, args):
    with pytest.raises(CommandError, match="more than once: anna"):
        call_command("create_family", "Smiths", "--parent", "anna", *args)
    assert not Family.objects.exists()


def test_create_family_needs_a_parent(user):
    with pytest.raises(CommandError):
        call_command("create_family", "Smiths", "--child", "anna")


@pytest.fixture
def demo(settings, monkeypatch, tmp_path):
    settings.DEBUG = True
    settings.DEMO_CREDENTIALS_FILE = tmp_path / ".demo" / "credentials.json"
    monkeypatch.setenv("DEMO_PASSWORD", "demo-secret-pw-1")


DEMO_USERS = ["demo_mom", "demo_dad", "demo_kid", "demo_neighbour", "demo_admin"]


def test_seed_demo_generates_a_password_without_demo_password(db, demo, monkeypatch, settings, capsys):
    monkeypatch.delenv("DEMO_PASSWORD")
    call_command("seed_demo")
    path = settings.DEMO_CREDENTIALS_FILE
    assert path.stat().st_mode & 0o777 == 0o600
    written = json.loads(path.read_text())
    assert written["demo_only"] is True
    assert written["logins"] == DEMO_USERS
    assert written["database"] == settings.DATABASES["default"]["NAME"]
    password = written["password"]
    assert len(password) >= 16
    for username in DEMO_USERS:
        assert get_user_model().objects.get(username=username).check_password(password)
    out = capsys.readouterr().out
    assert password not in out
    assert str(path) in out


def test_seed_demo_makes_an_existing_credentials_file_private_before_writing(db, demo, monkeypatch, settings):
    monkeypatch.delenv("DEMO_PASSWORD")
    path = settings.DEMO_CREDENTIALS_FILE
    path.parent.mkdir()
    path.write_text("old")
    path.chmod(0o644)
    modes = []
    real_write = os.write

    def watching_write(fd, data):
        modes.append(os.fstat(fd).st_mode & 0o777)
        return real_write(fd, data)

    monkeypatch.setattr(os, "write", watching_write)
    call_command("seed_demo")
    assert modes and set(modes) == {0o600}
    assert path.stat().st_mode & 0o777 == 0o600


def test_seed_demo_refuses_a_symlink_as_credentials_file(db, demo, monkeypatch, settings, tmp_path):
    monkeypatch.delenv("DEMO_PASSWORD")
    target = tmp_path / "elsewhere.txt"
    target.write_text("untouched")
    path = settings.DEMO_CREDENTIALS_FILE
    path.parent.mkdir()
    path.symlink_to(target)
    with pytest.raises(CommandError, match="symbolic link"):
        call_command("seed_demo")
    assert target.read_text() == "untouched"


def test_seed_demo_with_demo_password_writes_no_file(db, demo, settings):
    call_command("seed_demo")
    assert not settings.DEMO_CREDENTIALS_FILE.exists()


def test_seed_demo_refuses_a_weak_password(db, demo, monkeypatch):
    monkeypatch.setenv("DEMO_PASSWORD", "123")
    with pytest.raises(CommandError, match="refused"):
        call_command("seed_demo")
    assert not get_user_model().objects.exists()


def test_seed_demo_refuses_when_debug_is_off(db, demo, settings, monkeypatch):
    settings.DEBUG = False
    monkeypatch.delenv("DEMO_PASSWORD")
    with pytest.raises(CommandError, match="DEBUG"):
        call_command("seed_demo")
    assert not Family.objects.exists()
    assert not settings.DEMO_CREDENTIALS_FILE.exists()


def test_seed_demo(db, demo, capsys):
    call_command("seed_demo")
    family = Family.objects.get(name="Demo family")
    assert family.memberships.filter(role="parent").count() == 2
    assert family.memberships.filter(role="child").count() == 1
    assert TodoList.objects.filter(family=family).count() == 2
    assert Todo.objects.filter(assigned_to__username="demo_kid").exists()
    assert get_user_model().objects.get(username="demo_mom").check_password("demo-secret-pw-1")
    assert "demo-secret-pw-1" not in capsys.readouterr().out


def test_seed_demo_exercises_every_branch_of_the_members(db, demo):
    """A done todo (label with its mark), a due date, and a list whose open count is not its size."""
    call_command("seed_demo")
    done = Todo.objects.filter(done=True)
    assert done.exists()
    assert all(todo.label.startswith("✓ ") for todo in done)
    assert Todo.objects.filter(due__isnull=False).exists()
    assert {todo.is_assigned for todo in Todo.objects.all()} == {True, False}
    counts = TodoList.objects.annotate(open_count=TodoList.open_count.expr, size=Count("todos"))
    assert any(row.open_count < row.size for row in counts)


def test_seed_demo_makes_a_second_family_for_the_refusals(db, demo):
    call_command("seed_demo")
    neighbours = Family.objects.exclude(name="Demo family").get()
    members = set(neighbours.memberships.values_list("user__username", flat=True))
    assert members == {"demo_neighbour"}
    assert not Membership.objects.filter(family__name="Demo family", user__username="demo_neighbour").exists()
    assert TodoList.objects.filter(family=neighbours).exists()


def test_seed_demo_makes_an_admin_outside_the_families(db, demo):
    call_command("seed_demo")
    admin = get_user_model().objects.get(username="demo_admin")
    assert admin.is_staff and admin.is_superuser
    assert not admin.memberships.exists()
    assert not get_user_model().objects.filter(username__in=DEMO_USERS[:4], is_staff=True).exists()


def test_seed_demo_reuses_existing_users_and_keeps_their_password(db, demo, monkeypatch, settings):
    monkeypatch.delenv("DEMO_PASSWORD")
    get_user_model().objects.create_user("demo_mom", password="mom-own-password-1")
    call_command("seed_demo")
    assert get_user_model().objects.filter(username="demo_mom").count() == 1
    assert get_user_model().objects.get(username="demo_mom").check_password("mom-own-password-1")
    assert Family.objects.get(name="Demo family").memberships.count() == 3
    # the file names only the logins that got the generated password
    assert "demo_mom" not in json.loads(settings.DEMO_CREDENTIALS_FILE.read_text())["logins"]


def test_seed_demo_twice_is_refused(db, demo):
    call_command("seed_demo")
    with pytest.raises(CommandError, match="exists already"):
        call_command("seed_demo")
