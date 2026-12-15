from django.conf import settings
from django.db import models
from django_orm_bridge.models import SharedModel


class Family(SharedModel):
    name = models.CharField(max_length=100)

    class Meta:
        verbose_name_plural = "families"
        # The order every layer shows families in: the Rust models carry it as their default.
        ordering = ["name", "id"]

    def __str__(self) -> str:
        return self.name


class Membership(SharedModel):
    class Role(models.TextChoices):
        PARENT = "parent", "Parent"
        CHILD = "child", "Child"

    family = models.ForeignKey(Family, on_delete=models.CASCADE, related_name="memberships")
    user = models.ForeignKey(settings.AUTH_USER_MODEL, on_delete=models.CASCADE, related_name="memberships")
    role = models.CharField(max_length=10, choices=Role)

    class Meta:
        constraints = [
            models.UniqueConstraint(fields=["family", "user"], name="unique_membership"),
        ]

    def __str__(self) -> str:
        return f"{self.user} in {self.family} ({self.role})"
