"""Log a user out of every device when their password changes or they are deactivated."""

from django.contrib.auth import get_user_model
from django.db.models.signals import pre_save
from django.dispatch import receiver

from .models import AuthToken

User = get_user_model()


def _saves(update_fields: frozenset[str] | None, field: str) -> bool:
    return update_fields is None or field in update_fields


@receiver(pre_save, sender=User)
def revoke_tokens_on_credential_change(sender, instance, update_fields=None, **kwargs) -> None:
    if instance.pk is None:
        return
    revoke = _saves(update_fields, "is_active") and not instance.is_active
    if not revoke and _saves(update_fields, "password"):
        stored = User.objects.filter(pk=instance.pk).values_list("password", flat=True).first()
        revoke = stored is not None and stored != instance.password
    if revoke:
        AuthToken.objects.filter(user_id=instance.pk).delete()
