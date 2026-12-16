"""What a title (of a list, of a todo) is. THE rule: one place, for every layer.

- `clean(typed)`: what somebody typed, as it is stored: without the spaces at its ends.
- `problem(title)`: why a title cannot be stored, in words to show, or None.
- `constraints(name)`: the same rule as the database keeps it, for every writer (the fronts write
  rows through the Rust service's data API, which has no handler to check a value in).

The Rust side cannot import this file, and the bridge translates no pattern, so the rule is
written once more there, by hand: `models_rs/src/custom/todos/todo.rs` (`clean_title`), which the
fronts' provider uses to give a refusal its words. `api/tests/api/schema.rs` runs both on the
same titles and fails when they differ: change the two together.

The rule:

1. A space is what Python's `str.strip()` takes (`str.isspace`): Unicode's White_Space and the
   separators U+001C to U+001F. A no-break space is one. A title has none at either end.
2. A title shows something: at least one character that is neither a space nor invisible
   (zero-width, a direction mark, a soft hyphen). Inside a title that shows something such
   characters stay: a zero-width joiner makes one emoji of several.
3. No control character (U+0000 to U+001F, U+007F to U+009F), wherever it stands.
4. At most `max_length` characters (the column's).
"""

import re

from django.db import models
from django.db.models import Q

# Each is the inside of a bracket expression, read alike by Python's `re` and by PostgreSQL.
SPACES = r"\u0009-\u000d\u001c- \u0085   -     　"
INVISIBLE = r"­͏؜᠎​-‏‪-‮⁠-⁤⁦-⁯﻿"
CONTROLS = r"\u0001-\u001f\u007f-\u009f"  # U+0000 is not in it: PostgreSQL stores none at all

SPACE_AT_AN_END = f"^[{SPACES}]|[{SPACES}]$"
SHOWS_SOMETHING = f"[^{SPACES}{INVISIBLE}]"
A_CONTROL = f"[{CONTROLS}]"

MAX_LENGTH = 200


def clean(typed: str) -> str:
    """What was typed, as a title is stored: without the spaces at its ends."""
    return typed.strip()


def problem(title: str, max_length: int = MAX_LENGTH) -> str | None:
    """Why `title` cannot be stored as it is, in words to show; None when it can."""
    if re.search(SPACE_AT_AN_END, title):
        return "title: no space at its ends"
    if not re.search(SHOWS_SOMETHING, title) or len(title) > max_length:
        return f"title: 1 to {max_length} characters, not counting spaces at the ends"
    if "\x00" in title or re.search(A_CONTROL, title):
        return "title: control characters are not allowed"
    return None


def constraints(name: str) -> list[models.CheckConstraint]:
    """The rule on the column `title` of the model `name`. The length is the column's own."""
    return [
        models.CheckConstraint(condition=~Q(title__regex=SPACE_AT_AN_END), name=f"{name}_title_has_no_space_at_its_ends"),
        models.CheckConstraint(condition=Q(title__regex=SHOWS_SOMETHING), name=f"{name}_title_shows_something"),
        models.CheckConstraint(condition=~Q(title__regex=A_CONTROL), name=f"{name}_title_has_no_control_character"),
    ]
