from django.conf import settings
from django.db import models
from django.db.models import Count, Q
from django.db.models.functions import Now
from django_orm_bridge import expression, shared
from django_orm_bridge.models import SharedModel


class TodoList(SharedModel):
    family = models.ForeignKey("families.Family", on_delete=models.CASCADE, related_name="lists")
    title = models.CharField(max_length=200)
    created_by = models.ForeignKey(
        settings.AUTH_USER_MODEL, null=True, blank=True, on_delete=models.SET_NULL, related_name="+"
    )
    created = models.DateTimeField(auto_now_add=True, db_default=Now())

    class Meta:
        ordering = ["title", "id"]

    def __str__(self) -> str:
        return self.title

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

    def __str__(self) -> str:
        return self.title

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
