import pytest
from django.contrib.auth import get_user_model
from django.core.management import call_command
from django.core.management.base import CommandError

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
def demo(settings, monkeypatch):
    settings.DEBUG = True
    monkeypatch.setenv("DEMO_PASSWORD", "demo-secret-pw-1")


def test_seed_demo_refuses_without_password(db, demo, monkeypatch):
    monkeypatch.delenv("DEMO_PASSWORD")
    with pytest.raises(CommandError, match="DEMO_PASSWORD"):
        call_command("seed_demo")
    assert not Family.objects.exists()


def test_seed_demo_refuses_a_weak_password(db, demo, monkeypatch):
    monkeypatch.setenv("DEMO_PASSWORD", "123")
    with pytest.raises(CommandError, match="refused"):
        call_command("seed_demo")
    assert not get_user_model().objects.exists()


def test_seed_demo_refuses_when_debug_is_off(db, demo, settings):
    settings.DEBUG = False
    with pytest.raises(CommandError, match="DEBUG"):
        call_command("seed_demo")
    assert not Family.objects.exists()


def test_seed_demo(db, demo, capsys):
    call_command("seed_demo")
    family = Family.objects.get()
    assert family.memberships.filter(role="parent").count() == 2
    assert family.memberships.filter(role="child").count() == 1
    assert TodoList.objects.filter(family=family).count() == 2
    assert Todo.objects.filter(assigned_to__username="demo_kid").exists()
    assert get_user_model().objects.get(username="demo_mom").check_password("demo-secret-pw-1")
    assert "demo-secret-pw-1" not in capsys.readouterr().out


def test_seed_demo_reuses_existing_users_and_keeps_their_password(db, demo):
    get_user_model().objects.create_user("demo_mom", password="mom-own-password-1")
    call_command("seed_demo")
    assert get_user_model().objects.filter(username="demo_mom").count() == 1
    assert get_user_model().objects.get(username="demo_mom").check_password("mom-own-password-1")
    assert Family.objects.get().memberships.count() == 3


def test_seed_demo_twice_is_refused(db, demo):
    call_command("seed_demo")
    with pytest.raises(CommandError, match="exists already"):
        call_command("seed_demo")
