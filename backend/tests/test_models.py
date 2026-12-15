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
