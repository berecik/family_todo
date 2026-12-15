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
