import hashlib

from django.conf import settings
from django.contrib.auth.models import AbstractBaseUser
from django.db import models
from django.db.models.functions import Length, Now
from django.db.models.lookups import Exact
from django_orm_bridge.models import SharedModel


class AuthToken(SharedModel):
    """A login token, bound to the password it was issued under.

    Only the SHA-256 of the token is stored. The Rust service writes the rows and refuses a
    token whose ``password_fingerprint`` differs from ``fingerprint_of(user)``.
    """

    user = models.ForeignKey(settings.AUTH_USER_MODEL, on_delete=models.CASCADE, related_name="tokens")
    token_hash = models.CharField(max_length=64, unique=True)
    password_fingerprint = models.CharField(max_length=64)
    created = models.DateTimeField(auto_now_add=True, db_default=Now())
    expires = models.DateTimeField(db_index=True)
    last_used = models.DateTimeField(null=True, blank=True)

    # Never in the JSON form nor in Debug output of the Rust models (django_orm_bridge).
    ORM_BRIDGE_SECRET_FIELDS = ["token_hash", "password_fingerprint"]

    class Meta:
        constraints = [
            models.CheckConstraint(
                condition=models.Q(Exact(Length("token_hash"), 64)) & models.Q(Exact(Length("password_fingerprint"), 64)),
                name="token_hashes_are_64_characters",
            ),
        ]

    def __str__(self) -> str:
        return f"token of {self.user} (expires {self.expires:%Y-%m-%d})"

    @staticmethod
    def fingerprint_of(user: AbstractBaseUser) -> str:
        """Hex SHA-256 of the user's whole encoded password hash."""
        return hashlib.sha256(user.password.encode()).hexdigest()

    @property
    def is_valid_for_password(self) -> bool:
        return self.password_fingerprint == self.fingerprint_of(self.user)


class OutgoingEmail(SharedModel):
    """An email waiting to be sent: the outbox.

    The Rust service writes a row in the same transaction as what the mail is about (an
    invitation); `manage.py send_outbox` renders it from Django's template and sends it. So the
    text is written once, in Django, and a mail is queued exactly when its invitation exists.

    `token` is the link's token in clear, which the mail needs: it is here only until the mail
    is sent or given up on, or its invitation is accepted, revoked or expired, then emptied
    (`accounts.outbox`). It is a secret field: never in JSON nor Debug, on no admin page. Rows
    are deleted after `outbox.KEEP_DAYS` days.
    """

    class Kind(models.TextChoices):
        INVITATION = "invitation", "Invitation"

    kind = models.CharField(max_length=20, choices=Kind)
    to = models.EmailField()
    invitation = models.ForeignKey(
        "families.Invitation", null=True, blank=True, on_delete=models.CASCADE, related_name="emails"
    )
    token = models.CharField(max_length=43, blank=True, db_default="")
    created = models.DateTimeField(auto_now_add=True, db_default=Now())
    sent_at = models.DateTimeField(null=True, blank=True)
    attempts = models.PositiveSmallIntegerField(default=0, db_default=0)
    # After a failed send: not tried again before this (the wait grows with every failure).
    retry_at = models.DateTimeField(null=True, blank=True)
    last_error = models.CharField(max_length=100, blank=True, db_default="")

    ORM_BRIDGE_SECRET_FIELDS = ["token"]

    class Meta:
        ordering = ["created", "id"]

    def __str__(self) -> str:
        state = "sent" if self.sent_at else "waiting"
        return f"{self.kind} to {self.to} ({state})"
