"""The review of the data API, fix round 1: what Django now says itself.

- The title's rule is one rule (`todos/titles.py`): the database's constraints and `clean()` are
  made from it, and the Rust side is generated from it (the `@shared` members of `Titled`,
  compared with Django's by `api/tests/api/schema.rs`).
- A todo is assigned to a member of its family: `clean()` refuses anything else where a person
  makes one (the admin), and the database unassigns when a membership ends, whoever ends it.
- The migrations that bring the rules clean what the first API would have cleaned, and stop with
  the rows they cannot clean.
"""

import re

import pytest
from django.contrib.auth import get_user_model
from django.core.exceptions import ValidationError
from django.core.management import call_command
from django.db import DataError, IntegrityError, connection, transaction
from django.urls import reverse

from families.models import Family, Membership
from todos import titles
from todos.models import Todo, TodoList

NBSP, ZWSP, RLO = " ", "​", "‮"

# (what was typed, the title it becomes, or None when it is refused)
CASES = [
    ("Milk", "Milk"),
    ("  Milk ", "Milk"),
    (f"Milk{NBSP}", "Milk"),  # the review's C16: a no-break space at the end is a space
    (f"{NBSP} Milk　", "Milk"),
    ("\x1fMilk\x1c", "Milk"),  # Python's strip() takes the separators U+001C..U+001F too
    ("Oat milk", "Oat milk"),  # inside, a no-break space stays
    (f"a{ZWSP}{RLO}b", f"a{ZWSP}{RLO}b"),  # zero-width inside a title that shows something
    ("👨‍👩‍👧", "👨‍👩‍👧"),  # a family of emoji is joined by zero-width joiners
    ("", None),
    ("   ", None),
    (NBSP, None),
    (ZWSP, None),  # the review's C17: nothing to see
    (f" {ZWSP}﻿{RLO} ", None),
    ("­", None),
    ("a\x00b", None),
    ("a\nb", None),
    ("a\tb", None),
    ("a\x7fb", None),
    ("a\x85b", None),
    ("x" * 201, None),
    ("é" * 200, "é" * 200),
]


def test_a_space_is_what_pythons_strip_takes():
    """The set named in the rule is `str.isspace`, code point by code point: `clean` (strip) and
    the database's constraint (the set, spelled out) cannot disagree."""
    named = re.compile(f"[{titles.SPACES}]")
    different = [hex(c) for c in range(0x110000) if chr(c).isspace() != bool(named.fullmatch(chr(c)))]
    assert different == []


def test_the_end_of_a_title_is_the_end_of_the_text():
    """`\\Z`, not `$`: `$` also matches before a final newline in Python (the generator refuses it);
    `\\Z` is the end of the text in Python, in the generated Rust and in PostgreSQL."""
    assert "$" not in titles.SPACE_AT_AN_END
    assert titles.SPACE_AT_AN_END.endswith("\\Z")
    for model in (Todo, TodoList):
        named = {c.name: c for c in model._meta.constraints}
        ends = named[f"{model._meta.model_name}_title_has_no_space_at_its_ends"]
        assert ends.condition.children[0] == ("title__regex", titles.SPACE_AT_AN_END)


@pytest.mark.parametrize("model", [Todo, TodoList])
@pytest.mark.parametrize("typed, stored", CASES)
def test_the_rule_is_a_member_of_each_model_with_a_title(model, typed, stored):
    """`cleaned_title` and `title_problem` are the generated members (`@shared`): what a front asks
    of what was typed, as Django does."""
    cleaned = model(title=typed).cleaned_title
    assert (None if model(title=cleaned).title_problem else cleaned) == stored


@pytest.mark.parametrize("typed, stored", CASES)
def test_the_title_rule_is_one_rule_for_clean_and_for_the_database(family, todo_list, typed, stored):
    cleaned = Todo(title=typed).cleaned_title
    assert (None if Todo(title=cleaned).title_problem else cleaned) == stored
    makers = (
        lambda t: Todo.objects.create(list=todo_list, title=t),
        lambda t: TodoList.objects.create(family=family, title=t),
    )
    for make in makers:
        if "\x00" in typed:
            continue  # PostgreSQL takes no NUL in a text at all
        if stored is None:
            # a constraint, or the column's length
            with pytest.raises((IntegrityError, DataError)), transaction.atomic():
                make(cleaned)
        else:
            assert make(cleaned).title == stored
        # what was typed, uncleaned, is stored only when cleaning changes nothing
        if cleaned != typed:
            with pytest.raises(IntegrityError), transaction.atomic():
                make(typed)


def test_clean_trims_a_title_and_says_why_one_is_refused(todo_list):
    todo = Todo(list=todo_list, title=f"  Eggs{NBSP}")
    todo.full_clean()
    assert todo.title == "Eggs"
    for bad, words in [
        (ZWSP, "title: 1 to 200 characters"),
        ("a\nb", "title: control characters"),
        ("x" * 201, "200"),
    ]:
        with pytest.raises(ValidationError) as refused:
            Todo(list=todo_list, title=bad).full_clean()
        assert words in str(refused.value.message_dict["title"])
    with pytest.raises(ValidationError):
        TodoList(family=todo_list.family, title="  ").full_clean()


def test_clean_refuses_a_new_assignee_who_is_no_member_but_not_the_one_already_stored(family, todo_list, other_user):
    stranger = get_user_model().objects.create_user("zed")
    with pytest.raises(ValidationError) as refused:
        Todo(list=todo_list, title="New", assigned_to=stranger).full_clean()
    assert "member" in str(refused.value.message_dict["assigned_to"])
    Todo(list=todo_list, title="New", assigned_to=other_user).full_clean()
    Todo(list=todo_list, title="New").full_clean()
    # made where no rule looked: it can still be renamed and completed, as it is
    stray = Todo.objects.create(list=todo_list, title="Stale", assigned_to=stranger)
    stray.title, stray.done = "Fresh", True
    stray.full_clean()
    # but not given to another stranger, nor moved to a family whose member its assignee is not
    stray.assigned_to = get_user_model().objects.create_user("yan")
    with pytest.raises(ValidationError):
        stray.full_clean()
    todo = Todo.objects.create(list=todo_list, title="Theirs", assigned_to=other_user)
    todo.list = TodoList.objects.create(family=Family.objects.create(name="Joneses"), title="Elsewhere")
    with pytest.raises(ValidationError):
        todo.full_clean()


def test_the_admin_refuses_a_todo_assigned_to_somebody_outside_the_family(client, family, todo_list, user):
    client.force_login(get_user_model().objects.create_superuser("root", password="root-password-1"))
    stranger = get_user_model().objects.create_user("zed")
    url = reverse("admin:todos_todolist_change", args=[todo_list.pk])
    form = {
        "family": family.pk,
        "title": todo_list.title,
        "created_by": user.pk,
        "todos-TOTAL_FORMS": 1,
        "todos-INITIAL_FORMS": 0,
        "todos-MIN_NUM_FORMS": 0,
        "todos-MAX_NUM_FORMS": 1000,
        "todos-0-title": "Planted",
        "todos-0-due": "",
        "todos-0-assigned_to": stranger.pk,
        "todos-0-list": todo_list.pk,
    }
    answer = client.post(url, form)
    assert answer.status_code == 200 and "member of the list" in answer.content.decode()
    assert not Todo.objects.filter(title="Planted").exists()
    form["todos-0-assigned_to"] = user.pk
    assert client.post(url, form).status_code == 302
    assert Todo.objects.get(title="Planted").assigned_to == user


def test_the_database_unassigns_when_a_membership_ends_whoever_ends_it(family, todo, user, other_user):
    """One rule, for Django, the Rust service (`POST /families/{id}/leave`) and a script."""
    theirs = Todo.objects.create(list=todo.list, title="Ben's", assigned_to=other_user)
    before = Todo.objects.get(pk=todo.pk).updated
    with connection.cursor() as cursor:  # no Django code runs: the database does it
        cursor.execute("DELETE FROM families_membership WHERE family_id = %s AND user_id = %s", [family.id, user.id])
    todo.refresh_from_db()
    theirs.refresh_from_db()
    assert todo.assigned_to is None and todo.updated > before
    assert theirs.assigned_to == other_user
    # a membership moved to another family ended in this one
    other = Family.objects.create(name="Joneses")
    Membership.objects.filter(family=family, user=other_user).update(family=other)
    theirs.refresh_from_db()
    assert theirs.assigned_to is None
    # a role that changes ends nothing
    there = TodoList.objects.create(family=other, title="There")
    kept = Todo.objects.create(list=there, title="Kept", assigned_to=other_user)
    Membership.objects.filter(family=other, user=other_user).update(role=Membership.Role.PARENT)
    kept.refresh_from_db()
    assert kept.assigned_to == other_user


# --- the migrations that bring the title rule, on a database that holds what they refuse ---


def _migrate(*args: str) -> None:
    call_command("migrate", *args, "--no-input", verbosity=0)


def _titles(table: str) -> dict[int, str]:
    with connection.cursor() as cursor:
        cursor.execute(f"SELECT id, title FROM {table} ORDER BY id")
        return dict(cursor.fetchall())


def _todo(todo_list: int, title: str, due: str | None = None) -> int:
    with connection.cursor() as cursor:
        cursor.execute(
            "INSERT INTO todos_todo (list_id, title, done, due) VALUES (%s, %s, false, %s::date) RETURNING id",
            [todo_list, title, due],
        )
        return cursor.fetchone()[0]


def _list(family: int, title: str) -> int:
    with connection.cursor() as cursor:
        cursor.execute("INSERT INTO todos_todolist (family_id, title) VALUES (%s, %s) RETURNING id", [family, title])
        return cursor.fetchone()[0]


@pytest.fixture
def before_the_title_rules(transactional_db):
    """A database as the first API left it (todos at 0002), with a family and a list
    `'  Padded list '`; back at the newest migrations afterwards, whatever the test did."""
    _migrate("todos", "0002")
    try:
        with connection.cursor() as cursor:
            cursor.execute("INSERT INTO families_family (name) VALUES ('Old') RETURNING id")
            family = cursor.fetchone()[0]
        yield family, _list(family, "  Padded list ")
    finally:
        with connection.cursor() as cursor:
            cursor.execute("DELETE FROM todos_todo")
            cursor.execute("DELETE FROM todos_todolist")
            cursor.execute("DELETE FROM families_family")
        _migrate()


def test_the_migration_cleans_the_titles_the_first_api_would_have_cleaned(before_the_title_rules):
    """The review's reproduction (Important 2): `'  Padded list '`, `' leading space'`. They are
    trimmed, as the first API trimmed what it was sent, and the constraints then hold."""
    _family, todo_list = before_the_title_rules
    leading = _todo(todo_list, " leading space")
    nbsp = _todo(todo_list, f"Milk{NBSP}")
    fine = _todo(todo_list, "Bread")
    _migrate()
    assert _titles("todos_todolist")[todo_list] == "Padded list"
    assert _titles("todos_todo") == {leading: "leading space", nbsp: "Milk", fine: "Bread"}
    with pytest.raises(IntegrityError), transaction.atomic():
        _todo(todo_list, " again")
    # and back: the rules go, the rows stay as they are
    _migrate("todos", "0002")
    assert _todo(todo_list, " again") > fine


def test_the_migration_stops_with_the_rows_it_cannot_clean_and_changes_nothing(before_the_title_rules):
    """A title that is empty after trimming, one with a control character (the first API refused
    both, and never took anything out of a title) and a date Django cannot read: the migration
    names the table and the ids, says what to do, and leaves the database as it was."""
    family, todo_list = before_the_title_rules
    blank = _todo(todo_list, "   ")
    tab = _todo(todo_list, "tab\there")
    padded = _todo(todo_list, " fine once trimmed ")
    far = _todo(todo_list, "Far", "10000-01-01")
    unseen = _list(family, ZWSP)
    with pytest.raises(Exception) as stopped:
        _migrate()
    message = str(stopped.value)
    assert f"todos_todo: title of id {blank}, {tab}" in message, message
    assert f"todos_todolist: title of id {unseen}" in message, message
    assert f"todos_todo: due of id {far}" in message, message
    assert "UPDATE" in message, "it says what to do"
    todo_titles = re.search(r"todos_todo: title of id ([\d, ]+)", message).group(1)
    assert todo_titles.split(", ") == [str(blank), str(tab)], "a title that only needed trimming is no problem"
    # nothing was changed: not even the titles that could be trimmed
    assert _titles("todos_todo")[padded] == " fine once trimmed "
    assert _titles("todos_todolist")[todo_list] == "  Padded list "
    # the owner repairs the rows named; then it goes through
    with connection.cursor() as cursor:
        cursor.execute("UPDATE todos_todo SET title = 'Blank no more' WHERE id = %s", [blank])
        cursor.execute("UPDATE todos_todo SET title = 'tab here' WHERE id = %s", [tab])
        cursor.execute("UPDATE todos_todo SET due = NULL WHERE id = %s", [far])
        cursor.execute("DELETE FROM todos_todolist WHERE id = %s", [unseen])
    _migrate()
    assert _titles("todos_todo")[padded] == "fine once trimmed"


def test_many_rows_that_cannot_be_cleaned_are_named_up_to_a_number(before_the_title_rules):
    _family, todo_list = before_the_title_rules
    ids = [_todo(todo_list, "  ") for _ in range(30)]
    with pytest.raises(Exception) as stopped:
        _migrate()
    message = str(stopped.value)
    assert str(ids[0]) in message and str(ids[19]) in message and "and 10 more" in message, message
    assert str(ids[20]) not in re.findall(r"\d+", message)
