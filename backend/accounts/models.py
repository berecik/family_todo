from django.conf import settings
from django.db import models


class AuthToken(models.Model):
    """A login token. Only the SHA-256 of the token is stored; the Rust service writes the rows."""

    user = models.ForeignKey(settings.AUTH_USER_MODEL, on_delete=models.CASCADE, related_name="tokens")
    token_hash = models.CharField(max_length=64, unique=True)
    created = models.DateTimeField(auto_now_add=True)
    expires = models.DateTimeField()
    last_used = models.DateTimeField(null=True, blank=True)

    def __str__(self) -> str:
        return f"token of {self.user} (expires {self.expires:%Y-%m-%d})"
