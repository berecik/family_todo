"""Before the constraints of 0004: the titles and dates they would refuse.

The first API trimmed a title it was sent and refused one that was then empty, too long or held
a control character; it never took anything else out of a title. This step does the same to the
rows that reached the tables another way (a fixture, a shell, a script): it trims, and when a row
is then still not what the constraints take, it stops, changes nothing, and names the rows. The
Rust service does not start on a database without these migrations, so a message that names no
row would block a deployment with nothing to act on.

The rule is spelled out here (a copy of `todos/titles.py` as it was when the constraints were
made): a migration does not follow later changes of the code.
"""

import re
from datetime import date

from django.db import migrations

SPACES = r"\u0009-\u000d\u001c-\u0020\u0085\u00a0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000"
INVISIBLE = r"\u00ad\u034f\u061c\u180e\u200b-\u200f\u202a-\u202e\u2060-\u2064\u2066-\u206f\ufeff"
SHOWS_SOMETHING = re.compile(f"[^{SPACES}{INVISIBLE}]")
A_CONTROL = re.compile(r"[\u0001-\u001f\u007f-\u009f]")
MAX_LENGTH = 200
# how many ids of one table and column the message names
NAMED = 20


def storable(title: str) -> bool:
    return bool(SHOWS_SOMETHING.search(title)) and not A_CONTROL.search(title) and len(title) <= MAX_LENGTH


def named(ids: list[int]) -> str:
    more = f" and {len(ids) - NAMED} more" if len(ids) > NAMED else ""
    return ", ".join(str(pk) for pk in ids[:NAMED]) + more


def clean_titles(apps, schema_editor):
    trimmed, problems = [], []
    for name in ("TodoList", "Todo"):
        model = apps.get_model("todos", name)
        refused = []
        for pk, title in model.objects.order_by("pk").values_list("pk", "title"):
            cleaned = title.strip()  # Python's strip: Unicode spaces, a no-break space too
            if not storable(cleaned):
                refused.append(pk)
            elif cleaned != title:
                trimmed.append((model, pk, cleaned))
        if refused:
            problems.append(f"{model._meta.db_table}: title of id {named(refused)}")
    todo = apps.get_model("todos", "Todo")
    unreadable = list(
        todo.objects.exclude(due__isnull=True)
        .exclude(due__range=(date(1, 1, 1), date(9999, 12, 31)))
        .order_by("pk")
        .values_list("pk", flat=True)
    )
    if unreadable:
        problems.append(f"{todo._meta.db_table}: due of id {named(unreadable)}")
    if problems:
        raise RuntimeError(
            "todos.0003_clean_titles stopped, and changed nothing. These rows are not what the next "
            "migration's constraints take, and trimming does not make them so:\n  "
            + "\n  ".join(problems)
            + "\nA title needs something to show after the spaces at its ends are taken off, at most "
            f"{MAX_LENGTH} characters, and no control character (a tab or a line break is one); a due "
            "date needs a year from 1 to 9999. Change or delete these rows, for example "
            "UPDATE todos_todo SET title = 'a new title' WHERE id = ...; "
            "(or SET due = NULL), then run migrate again."
        )
    for model, pk, cleaned in trimmed:
        model.objects.filter(pk=pk).update(title=cleaned)


class Migration(migrations.Migration):
    dependencies = [
        ("todos", "0002_db_defaults_and_plain_ordering"),
    ]

    operations = [
        # backwards there is nothing to undo: a trimmed title stays trimmed
        migrations.RunPython(clean_titles, migrations.RunPython.noop),
    ]
