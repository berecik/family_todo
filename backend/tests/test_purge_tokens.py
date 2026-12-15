from datetime import timedelta
from io import StringIO

from django.core.management import call_command
from django.utils import timezone

from accounts.models import AuthToken


def test_purge_expired_tokens_deletes_only_expired_ones(user, make_token):
    live = make_token(user, "a")
    expired = make_token(user, "b")
    expired.expires = timezone.now() - timedelta(seconds=1)
    expired.save()

    out = StringIO()
    call_command("purge_expired_tokens", stdout=out)

    assert list(AuthToken.objects.values_list("pk", flat=True)) == [live.pk]
    assert "Deleted 1 expired token(s)." in out.getvalue()
