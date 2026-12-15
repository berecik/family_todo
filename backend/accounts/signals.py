"""Clean up a user's tokens when their password changes or they are deactivated.

This is housekeeping, not the security boundary: a token is bound to the password it was issued
under (``AuthToken.password_fingerprint``), so it stops working on its own, even when the
password is changed by ``QuerySet.update()``, which sends no signal.
"""

from django.contrib.auth import get_user_model
from django.db import transaction
from django.db.models.signals import post_save, pre_save
from django.dispatch import receiver

from .models import AuthToken

User = get_user_model()


def _saves(update_fields: frozenset[str] | None, field: str) -> bool:
    return update_fields is None or field in update_fields


@receiver(pre_save, sender=User)
def mark_credential_change(sender, instance, update_fields=None, **kwargs) -> None:
    instance._revoke_tokens = False
    if instance.pk is None:
        return
    revoke = _saves(update_fields, "is_active") and not instance.is_active
    if not revoke and _saves(update_fields, "password"):
        stored = User.objects.filter(pk=instance.pk).values_list("password", flat=True).first()
        revoke = stored is not None and stored != instance.password
    instance._revoke_tokens = revoke


@receiver(post_save, sender=User)
def revoke_tokens(sender, instance, created, **kwargs) -> None:
    if not created and instance._revoke_tokens:
        transaction.on_commit(lambda: AuthToken.objects.filter(user_id=instance.pk).delete())
