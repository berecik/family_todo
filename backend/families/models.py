import hashlib
import secrets
from datetime import datetime, timedelta

from django.conf import settings
from django.db import models
from django.db.models.functions import Length, Now
from django.db.models.lookups import Exact
from django.utils import timezone
from django_orm_bridge import shared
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

    @property
    @shared
    def is_organiser(self) -> bool:
        """An organiser of the family: may invite, and sees its invitations. Said once, here:
        the Rust service's policy and both fronts read the generated member."""
        return self.role == "parent"


class Invitation(SharedModel):
    """An organiser's invitation of one person into a family, by a link sent to `email`.

    The link is the authorisation (docs/product-design.md, call 2): whoever opens it first and
    signs in becomes a member; `email` is where it was sent, not who may use it. The link's token
    is 32 random bytes, given out once; only its SHA-256 is stored. The Rust service writes the
    rows (create, accept, revoke); the lifetime is the database default below, so it is said once.
    """

    LIFETIME = timedelta(days=7)

    family = models.ForeignKey(Family, on_delete=models.CASCADE, related_name="invitations")
    email = models.EmailField()
    role = models.CharField(max_length=10, choices=Membership.Role, default=Membership.Role.CHILD)
    invited_by = models.ForeignKey(
        settings.AUTH_USER_MODEL, null=True, blank=True, on_delete=models.SET_NULL, related_name="+"
    )
    token_hash = models.CharField(max_length=64, unique=True)
    created = models.DateTimeField(auto_now_add=True, db_default=Now())
    expires = models.DateTimeField(db_default=Now() + LIFETIME)
    accepted_by = models.ForeignKey(
        settings.AUTH_USER_MODEL, null=True, blank=True, on_delete=models.SET_NULL, related_name="+"
    )
    accepted_at = models.DateTimeField(null=True, blank=True)
    revoked_at = models.DateTimeField(null=True, blank=True)

    # Never in the JSON form nor in Debug output of the Rust models (django_orm_bridge).
    ORM_BRIDGE_SECRET_FIELDS = ["token_hash"]

    class Meta:
        ordering = ["-created", "-id"]
        constraints = [
            models.CheckConstraint(
                condition=models.Q(Exact(Length("token_hash"), 64)), name="invitation_token_hash_is_64_characters"
            ),
        ]

    def __str__(self) -> str:
        return f"invitation of {self.email} to {self.family}"

    @staticmethod
    def hash_token(token: str) -> str:
        """What `token_hash` holds: the hex SHA-256 of the link's token."""
        return hashlib.sha256(token.encode()).hexdigest()

    @classmethod
    def issue(cls, *, family, email: str, role: str, invited_by) -> tuple["Invitation", str]:
        """A new invitation and its token. The token exists only in the return value: put it in
        the link (`accounts.outbox.queue_invitation`), show it once, never store or log it."""
        token = secrets.token_urlsafe(32)
        invitation = cls.objects.create(
            family=family,
            email=email,
            role=role,
            invited_by=invited_by,
            token_hash=cls.hash_token(token),
            expires=timezone.now() + cls.LIFETIME,
        )
        return invitation, token

    @property
    @shared
    def is_pending(self) -> bool:
        """Neither accepted nor revoked. Generated for Rust; the clock is not in it."""
        return self.accepted_at is None and self.revoked_at is None

    def is_open(self, now: datetime) -> bool:
        """May still be accepted at `now`: pending and not expired (the end is exclusive).

        Not `@shared`: a member with a parameter is not translated (bridge 0.5.1: "unsupported
        construct: arguments"), so the Rust side writes this one line by hand
        (`models_rs/src/custom/families/invitation.rs`), on the generated `is_pending`;
        `make demo-check` compares the two on the same rows.
        """
        return self.is_pending and now < self.expires
