from django.contrib import admin, messages
from django.contrib.auth import get_user_model
from django.contrib.auth.admin import UserAdmin
from django.db.models import QuerySet
from django.http import HttpRequest
from django.utils import timezone

from accounts import outbox
from todos.models import TodoList

from .models import Family, Invitation, Membership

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


@admin.register(Invitation)
class InvitationAdmin(admin.ModelAdmin):
    """Create (the link is shown once, and its mail queued) and revoke; nothing is edited, and the
    token's hash is on no page. The product path is the Rust API; this is the staff's."""

    add_fields = ("family", "email", "role")
    shown = ("family", "email", "role", "invited_by", "created", "expires", "accepted_by", "accepted_at", "revoked_at")
    list_display = ("email", "family", "role", "created", "expires", "accepted_by", "revoked_at", "open_now")
    list_filter = ("family",)
    list_select_related = ("family", "accepted_by")
    search_fields = ("email", "family__name")
    actions = ["revoke"]

    def get_fields(self, request: HttpRequest, obj: Invitation | None = None):
        return self.add_fields if obj is None else self.shown

    def get_readonly_fields(self, request: HttpRequest, obj: Invitation | None = None):
        return () if obj is None else self.shown

    def has_change_permission(self, request: HttpRequest, obj: Invitation | None = None) -> bool:
        return False

    @admin.display(boolean=True, description="Open")
    def open_now(self, obj: Invitation) -> bool:
        return obj.is_open(timezone.now())

    def save_model(self, request: HttpRequest, obj: Invitation, form, change: bool) -> None:
        """Only adding gets here. The admin's view is one transaction: the invitation and its
        mail are queued together or not at all."""
        invitation, token = Invitation.issue(
            family=obj.family, email=obj.email, role=obj.role, invited_by=request.user
        )
        obj.pk, obj._state.adding = invitation.pk, False
        outbox.queue_invitation(invitation, token)
        try:
            link = outbox.invitation_link(token)
        except outbox.NotConfigured as error:
            self.message_user(request, f"The mail waits in the outbox: {error}", messages.WARNING)
            return
        self.message_user(
            request,
            f"The link, shown only now: {link} . Its mail to {invitation.email} is in the outbox "
            "(manage.py send_outbox sends it).",
            messages.WARNING,
        )

    @admin.action(description="Revoke selected invitations", permissions=["delete"])
    def revoke(self, request: HttpRequest, queryset: QuerySet[Invitation]) -> None:
        count = queryset.filter(accepted_at__isnull=True, revoked_at__isnull=True).update(revoked_at=timezone.now())
        self.message_user(request, f"Revoked {count} invitation(s).")
