"""What a title (of a list, of a todo) is. THE rule: one place, for every layer.

- `Titled`: the rule as members of a model with a title, `@shared`, so that django_orm_bridge
  generates them into the Rust models (`models_rs/`) the service and the fronts are built on:
  `cleaned_title`, what somebody typed as it is stored (without the spaces at its ends), and
  `title_problem`, why a title cannot be stored, in words to show, or None. A front asks them of
  what is typed before it writes (a row of the model with that title); `clean()` asks them too.
- `constraints(name)`: the same patterns as the database keeps them, for every writer (the fronts
  write rows through the Rust service's data API, which has no handler to check a value in).

Written once: the generator reads the patterns and the constants below and writes them into the
Rust; `api/tests/api/schema.rs` runs the generated members against these on ~50 000 titles.

The rule:

1. A space is what Python's `str.strip()` takes (`str.isspace`): Unicode's White_Space and the
   separators U+001C to U+001F. A no-break space is one. A title has none at either end.
2. A title shows something: at least one character that is neither a space nor invisible
   (zero-width, a direction mark, a soft hyphen). Inside a title that shows something such
   characters stay: a zero-width joiner makes one emoji of several.
3. No control character (U+0000 to U+001F, U+007F to U+009F), wherever it stands.
4. At most `MAX_LENGTH` characters (the columns').

The end of the text is `\\Z`, never `$`: `$` also matches before a final newline in Python (the
generator refuses it); `\\Z` is the end of the text in Python, in Rust and in PostgreSQL.
"""

import re

from django.db import models
from django.db.models import Q
from django_orm_bridge import shared

# Each is the inside of a bracket expression, read alike by Python's `re` and by PostgreSQL.
SPACES = r"\u0009-\u000d\u001c- \u0085   -     　"
INVISIBLE = r"­͏؜᠎​-‏‪-‮⁠-⁤⁦-⁯﻿"
CONTROLS = r"\u0001-\u001f\u007f-\u009f"  # U+0000 is not in it: PostgreSQL stores none at all

SPACE_AT_AN_END = f"^[{SPACES}]|[{SPACES}]\\Z"
SHOWS_SOMETHING = f"[^{SPACES}{INVISIBLE}]"
A_CONTROL = f"[{CONTROLS}]"

MAX_LENGTH = 200


class Titled:
    """The title rule, as members of a model with a `title` (`TodoList`, `Todo`): `@shared`, so
    the generated Rust of each model has the same two members."""

    @property
    @shared
    def cleaned_title(self) -> str:
        """What was typed as the title, as a title is stored: without the spaces at its ends."""
        return self.title.strip()

    @property
    @shared
    def title_problem(self) -> str | None:
        """Why the title cannot be stored as it is, in words to show; None when it can."""
        if re.search(SPACE_AT_AN_END, self.title):
            return "title: no space at its ends"
        if not re.search(SHOWS_SOMETHING, self.title) or len(self.title) > MAX_LENGTH:
            return f"title: 1 to {MAX_LENGTH} characters, not counting spaces at the ends"
        if "\x00" in self.title or re.search(A_CONTROL, self.title):
            return "title: control characters are not allowed"
        return None


def constraints(name: str) -> list[models.CheckConstraint]:
    """The rule on the column `title` of the model `name`. The length is the column's own."""
    return [
        models.CheckConstraint(condition=~Q(title__regex=SPACE_AT_AN_END), name=f"{name}_title_has_no_space_at_its_ends"),
        models.CheckConstraint(condition=Q(title__regex=SHOWS_SOMETHING), name=f"{name}_title_shows_something"),
        models.CheckConstraint(condition=~Q(title__regex=A_CONTROL), name=f"{name}_title_has_no_control_character"),
    ]
