from datetime import date

from django.conf import settings
from django.core.exceptions import ValidationError
from django.db import models
from django.db.models import Count, Q
from django.db.models.functions import Now
from django_orm_bridge import expression, shared
from django_orm_bridge.models import SharedModel

from . import titles


def clean_title(instance) -> None:
    """`clean()` of a model with a title: trimmed, and refused in words when it cannot be one
    (`titles.py`: the rule the database keeps for every writer)."""
    instance.title = titles.clean(instance.title or "")
    why = titles.problem(instance.title)
    if why:
        raise ValidationError({"title": why})


class TodoList(SharedModel):
    family = models.ForeignKey("families.Family", on_delete=models.CASCADE, related_name="lists")
    title = models.CharField(max_length=200)
    created_by = models.ForeignKey(
        settings.AUTH_USER_MODEL, null=True, blank=True, on_delete=models.SET_NULL, related_name="+"
    )
    created = models.DateTimeField(auto_now_add=True, db_default=Now())

    class Meta:
        ordering = ["title", "id"]
        constraints = titles.constraints("todolist")

    def __str__(self) -> str:
        return self.title

    def clean(self) -> None:
        clean_title(self)

    @expression(Count("todos", filter=Q(todos__done=False)))
    def open_count(self) -> int: ...


class Todo(SharedModel):
    list = models.ForeignKey(TodoList, on_delete=models.CASCADE, related_name="todos")
    title = models.CharField(max_length=200)
    done = models.BooleanField(default=False)
    due = models.DateField(null=True, blank=True)
    assigned_to = models.ForeignKey(
        settings.AUTH_USER_MODEL, null=True, blank=True, on_delete=models.SET_NULL, related_name="assigned_todos"
    )
    created_by = models.ForeignKey(
        settings.AUTH_USER_MODEL, null=True, blank=True, on_delete=models.SET_NULL, related_name="+"
    )
    created = models.DateTimeField(auto_now_add=True, db_default=Now())
    updated = models.DateTimeField(auto_now=True, db_default=Now())

    class Meta:
        # Plain field names only (the bridge carries those). PostgreSQL sorts NULLs last when
        # ascending, so todos without a due date come after the dated ones.
        ordering = ["done", "due", "created", "id"]
        constraints = [
            *titles.constraints("todo"),
            # a date Django reads back (`datetime.date`: years 1 to 9999; PostgreSQL holds more)
            models.CheckConstraint(
                condition=Q(due__isnull=True) | Q(due__range=(date(1, 1, 1), date(9999, 12, 31))),
                name="todo_due_is_a_date_django_reads",
            ),
        ]

    def __str__(self) -> str:
        return self.title

    def clean(self) -> None:
        """A title that can be one, and an assignee who is a member of the list's family.

        The second is about the assignee this todo is being GIVEN: a todo that already has one
        who is no member (made where nothing looked) can still be renamed and completed as it
        is. The Rust service's data API has the same rule for what a front writes
        (`api/src/policy.rs`); when a membership ends the database unassigns (migration
        `todos.0005`), so the rule holds for the rows there are, not only for the writes.
        """
        clean_title(self)
        if self.assigned_to_id is None or self.list_id is None:
            return
        stored = Todo.objects.filter(pk=self.pk).values_list("assigned_to_id", "list__family_id").first()
        family_id = self.list.family_id
        if stored == (self.assigned_to_id, family_id):
            return
        from families.models import Membership

        if not Membership.objects.filter(family_id=family_id, user_id=self.assigned_to_id).exists():
            raise ValidationError({"assigned_to": "Only a member of the list's family can be assigned a todo of it."})

    @property
    @shared
    def label(self) -> str:
        if self.done:
            return f"✓ {self.title}"
        return self.title

    @property
    @shared
    def is_assigned(self) -> bool:
        return self.assigned_to_id is not None
