from django.contrib import admin
from django.db.models import QuerySet
from django.http import HttpRequest

from .models import Todo, TodoList


class TodoInline(admin.TabularInline):
    model = Todo
    extra = 0
    fields = ("title", "done", "due", "assigned_to")


@admin.register(TodoList)
class TodoListAdmin(admin.ModelAdmin):
    list_display = ("title", "family", "open_count")
    list_filter = ("family",)
    search_fields = ("title",)
    inlines = [TodoInline]

    def get_queryset(self, request: HttpRequest) -> QuerySet[TodoList]:
        # Annotating under the member's name fills it in one query for every row of the page.
        return super().get_queryset(request).annotate(open_count=TodoList.open_count.expr)
