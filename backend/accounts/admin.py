from django.contrib import admin
from django.db.models import QuerySet
from django.http import HttpRequest

from .models import AuthToken, OutgoingEmail


@admin.register(AuthToken)
class AuthTokenAdmin(admin.ModelAdmin):
    """Tokens are written by the Rust service; here they can only be inspected and revoked."""

    fields = ("user", "created", "expires", "last_used", "valid_for_current_password")
    readonly_fields = fields
    list_display = ("user", "created", "expires", "last_used", "valid_for_current_password")
    list_filter = ("expires",)
    list_select_related = ("user",)
    search_fields = ("user__username",)
    actions = ["revoke"]

    def has_add_permission(self, request: HttpRequest) -> bool:
        return False

    def has_change_permission(self, request: HttpRequest, obj: AuthToken | None = None) -> bool:
        return False

    @admin.display(boolean=True, description="Valid for current password")
    def valid_for_current_password(self, obj: AuthToken) -> bool:
        return obj.is_valid_for_password

    @admin.action(description="Revoke selected tokens", permissions=["delete"])
    def revoke(self, request: HttpRequest, queryset: QuerySet[AuthToken]) -> None:
        count, _ = queryset.delete()
        self.message_user(request, f"Revoked {count} token(s).")


@admin.register(OutgoingEmail)
class OutgoingEmailAdmin(admin.ModelAdmin):
    """The outbox, to look at: what waits, what was sent, what failed. Never the token."""

    fields = ("kind", "to", "invitation", "created", "sent_at", "attempts", "retry_at", "last_error")
    readonly_fields = fields
    list_display = ("to", "kind", "created", "sent_at", "attempts", "retry_at", "last_error")
    list_filter = ("kind", "sent_at")

    def has_add_permission(self, request: HttpRequest) -> bool:
        return False

    def has_change_permission(self, request: HttpRequest, obj: OutgoingEmail | None = None) -> bool:
        return False
