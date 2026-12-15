from django.contrib import admin
from django.contrib.auth import get_user_model
from django.contrib.auth.admin import UserAdmin

from todos.models import TodoList

from .models import Family, Membership

User = get_user_model()


class MembershipInline(admin.TabularInline):
    """Used on both sides: Django picks the foreign key that points at the parent model."""

    model = Membership
    extra = 0


class FamilyListInline(admin.TabularInline):
    model = TodoList
    extra = 0
    fields = ("title", "created_by")
    show_change_link = True


@admin.register(Family)
class FamilyAdmin(admin.ModelAdmin):
    search_fields = ("name",)
    inlines = [MembershipInline, FamilyListInline]


admin.site.unregister(User)


@admin.register(User)
class FamilyUserAdmin(UserAdmin):
    inlines = [MembershipInline]
