from datetime import date

import pytest
from django.contrib.auth import get_user_model
from django.db import IntegrityError, transaction
from django.db.models import Count, Q

from accounts.models import AuthToken
from families.models import Family, Membership
from todos.models import Todo, TodoList


def test_membership_is_unique_per_family_and_user(family, user):
    with pytest.raises(IntegrityError), transaction.atomic():
        Membership.objects.create(family=family, user=user, role=Membership.Role.CHILD)


def test_user_can_be_in_several_families(family, user):
    other = Family.objects.create(name="Joneses")
    Membership.objects.create(family=other, user=user, role=Membership.Role.CHILD)
    assert user.memberships.count() == 2


def test_related_names(family, todo_list, todo, make_token, user):
    token = make_token(user)
    assert family.memberships.count() == 2
    assert list(family.lists.all()) == [todo_list]
    assert list(todo_list.todos.all()) == [todo]
    assert list(user.tokens.all()) == [token]
    assert list(user.assigned_todos.all()) == [todo]


def test_deleting_a_user_cascades_to_memberships_and_tokens(family, user, make_token):
    make_token(user)
    user.delete()
    assert family.memberships.count() == 1
    assert not AuthToken.objects.exists()


def test_deleting_a_user_keeps_lists_and_todos(todo, user):
    user.delete()
    todo.refresh_from_db()
    todo.list.refresh_from_db()
    assert todo.created_by is None
    assert todo.assigned_to is None
    assert todo.list.created_by is None


def test_deleting_a_family_cascades_to_lists_and_todos(family, todo):
    family.delete()
    assert not TodoList.objects.exists()
    assert not Todo.objects.exists()


def test_lists_are_ordered_by_title(family):
    for title in ("Tasks", "Books", "Chores"):
        TodoList.objects.create(family=family, title=title)
    assert [t.title for t in TodoList.objects.all()] == ["Books", "Chores", "Tasks"]


def test_todos_are_ordered_open_first_then_due_with_undated_last(todo_list):
    undated = Todo.objects.create(list=todo_list, title="undated")
    late = Todo.objects.create(list=todo_list, title="late", due=date(2027, 2, 1))
    soon = Todo.objects.create(list=todo_list, title="soon", due=date(2027, 1, 1))
    done = Todo.objects.create(list=todo_list, title="done", done=True, due=date(2026, 1, 1))
    assert list(todo_list.todos.all()) == [soon, late, undated, done]


def test_open_count_matches_a_hand_count(family, todo_list):
    other_list = TodoList.objects.create(family=family, title="Chores")
    for done in (False, False, True):
        Todo.objects.create(list=todo_list, title="x", done=done)
    Todo.objects.create(list=other_list, title="y", done=True)
    assert todo_list.open_count == 2
    assert other_list.open_count == 0
    assert TodoList.objects.create(family=family, title="Empty").open_count == 0
    annotated = TodoList.objects.annotate(n=Count("todos", filter=Q(todos__done=False)))
    assert {t.pk: t.n for t in annotated} == {t.pk: t.open_count for t in TodoList.objects.all()}


def test_label_marks_done_todos(todo_list):
    assert Todo(list=todo_list, title="Milk").label == "Milk"
    assert Todo(list=todo_list, title="Milk", done=True).label == "✓ Milk"


def test_is_assigned(todo, user):
    assert todo.is_assigned
    todo.assigned_to = None
    assert not todo.is_assigned


def test_str():
    assert str(Family(name="Smiths")) == "Smiths"
    assert str(TodoList(title="Groceries")) == "Groceries"
    assert str(Todo(title="Milk")) == "Milk"
    assert str(get_user_model()(username="anna")) == "anna"


def test_membership_str(family, user):
    assert str(Membership.objects.get(user=user)) == "anna in Smiths (parent)"


def test_families_come_by_name_then_key(db):
    # Family.Meta.ordering: the one place the order is said; the Rust API and the fronts follow it
    zoo = Family.objects.create(name="Zoo")
    first = Family.objects.create(name="Demo")
    second = Family.objects.create(name="Demo")
    assert Family._meta.ordering == ["name", "id"]
    assert [f.pk for f in Family.objects.all()] == [first.pk, second.pk, zoo.pk]


def test_an_organiser_is_a_parent(family, user):
    """`Membership.is_organiser`: the rule the Rust policy and the fronts read as a generated member."""
    roles = {m.role: m.is_organiser for m in family.memberships.all()}
    assert roles and all(organiser == (role == Membership.Role.PARENT) for role, organiser in roles.items())
    assert Membership(role=Membership.Role.PARENT).is_organiser
    assert not Membership(role=Membership.Role.CHILD).is_organiser


@pytest.mark.parametrize("title", ["", " ", " Milk", "Milk ", "\tMilk", "Mi\nlk", "Mi\x01lk", "Mi\x7flk", "Mi\x85lk"])
def test_the_database_keeps_a_title_trimmed_not_empty_and_free_of_control_characters(family, todo_list, title):
    """For every writer: the data API's clients write rows directly, so the rule is the database's."""
    with pytest.raises(IntegrityError), transaction.atomic():
        Todo.objects.create(list=todo_list, title=title)
    with pytest.raises(IntegrityError), transaction.atomic():
        TodoList.objects.create(family=family, title=title)


@pytest.mark.parametrize("title", ["M", "Milk", "Oat milk", "Żółć é", "a" * 200])
def test_the_database_takes_an_ordinary_title(family, todo_list, title):
    assert Todo.objects.create(list=todo_list, title=title).title == title
    assert TodoList.objects.create(family=family, title=title).title == title


def test_the_database_keeps_a_due_date_django_reads(todo_list):
    from django.db import connection

    assert Todo.objects.create(list=todo_list, title="Last", due=date(9999, 12, 31)).due.year == 9999
    assert Todo.objects.create(list=todo_list, title="First", due=date(1, 1, 1)).due.year == 1
    todo = Todo.objects.create(list=todo_list, title="Far")
    for unreadable in ("10000-01-01", "0001-01-01 BC"):
        with pytest.raises(IntegrityError), transaction.atomic(), connection.cursor() as cursor:
            cursor.execute("UPDATE todos_todo SET due = %s::date WHERE id = %s", [unreadable, todo.id])


def test_what_was_assigned_to_a_member_who_left_is_nobodys(family, todo, user, other_user):
    """The data API lets a todo be written only while its assignee is a member of its family."""
    other_family = Family.objects.create(name="Joneses")
    Membership.objects.create(family=other_family, user=user, role=Membership.Role.CHILD)
    elsewhere = Todo.objects.create(
        list=TodoList.objects.create(family=other_family, title="Theirs"), title="Stays", assigned_to=user
    )
    bens = Todo.objects.create(list=todo.list, title="Ben's", assigned_to=other_user)
    Membership.objects.filter(family=family, user=user).delete()
    todo.refresh_from_db()
    bens.refresh_from_db()
    elsewhere.refresh_from_db()
    assert todo.assigned_to is None
    assert bens.assigned_to == other_user, "another member's stay"
    assert elsewhere.assigned_to == user, "and theirs in a family they are still in"
