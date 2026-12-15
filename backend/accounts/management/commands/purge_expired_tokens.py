from django.core.management.base import BaseCommand
from django.utils import timezone

from accounts.models import AuthToken


class Command(BaseCommand):
    help = (
        "Delete the login tokens that have expired. The Rust service refuses them anyway; this "
        "keeps the table small. Run it from cron or a scheduled job, daily for instance."
    )

    def handle(self, *args, **options) -> None:
        deleted, _ = AuthToken.objects.filter(expires__lte=timezone.now()).delete()
        self.stdout.write(f"Deleted {deleted} expired token(s).")
