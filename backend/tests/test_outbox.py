import re
from datetime import timedelta
from io import StringIO

import pytest
from django.core import mail
from django.core.management import call_command
from django.utils import timezone

from accounts import outbox
from accounts.models import OutgoingEmail
from families.models import Invitation, Membership


@pytest.fixture(autouse=True)
def web(settings):
    settings.WEB_BASE_URL = "https://todo.example.org/"
    settings.DEFAULT_FROM_EMAIL = "Family Todo <todo@example.org>"


@pytest.fixture
def queued(family, user):
    user.first_name = "Anna"
    user.save()
    invitation, token = Invitation.issue(
        family=family, email="carla@example.org", role=Membership.Role.CHILD, invited_by=user
    )
    return outbox.queue_invitation(invitation, token), token


def test_send_outbox_sends_the_invitation_with_its_link_and_forgets_the_token(queued):
    row, token = queued
    out = StringIO()
    call_command("send_outbox", stdout=out)
    (message,) = mail.outbox
    assert message.to == ["carla@example.org"]
    assert message.from_email == "Family Todo <todo@example.org>"
    assert "Smiths" in message.subject
    assert f"https://todo.example.org/i/{token}" in message.body  # no doubled slash
    assert "Anna" in message.body and "Smiths" in message.body
    assert message.content_subtype == "plain" and not message.attachments  # plain text: nothing to escape, nothing to inject
    row.refresh_from_db()
    assert row.sent_at is not None and row.token == ""
    assert token not in out.getvalue()
    assert "1 sent" in out.getvalue()


def test_a_second_run_sends_nothing(queued):
    call_command("send_outbox", stdout=StringIO())
    call_command("send_outbox", stdout=StringIO())
    assert len(mail.outbox) == 1


def test_a_failed_send_is_kept_and_retried(queued, settings):
    row, token = queued
    settings.MAILERS = {"default": {"BACKEND": "tests.test_outbox.FailingBackend"}}
    call_command("send_outbox", stdout=StringIO())
    row.refresh_from_db()
    assert (row.sent_at, row.attempts, row.token) == (None, 1, token)
    assert row.last_error == "ConnectionRefusedError"  # the kind only: an error's text may quote the mail

    settings.MAILERS = {"default": {"BACKEND": "django.core.mail.backends.locmem.EmailBackend"}}
    call_command("send_outbox", stdout=StringIO())
    row.refresh_from_db()
    assert row.sent_at is not None and row.token == "" and len(mail.outbox) == 1


def test_after_the_last_attempt_the_token_is_forgotten(queued, settings):
    row, _ = queued
    settings.MAILERS = {"default": {"BACKEND": "tests.test_outbox.FailingBackend"}}
    for _ in range(outbox.MAX_ATTEMPTS + 2):
        call_command("send_outbox", stdout=StringIO())
    row.refresh_from_db()
    assert (row.sent_at, row.attempts, row.token) == (None, outbox.MAX_ATTEMPTS, "")


@pytest.mark.parametrize("change", ["revoked", "expired", "accepted"])
def test_an_invitation_that_is_no_longer_open_is_not_mailed(queued, change, other_user):
    row, _ = queued
    now = timezone.now()
    changes = {
        "revoked": {"revoked_at": now},
        "expired": {"expires": now - timedelta(seconds=1)},
        "accepted": {"accepted_by": other_user, "accepted_at": now},
    }[change]
    Invitation.objects.filter(pk=row.invitation_id).update(**changes)
    call_command("send_outbox", stdout=StringIO())
    assert not mail.outbox
    row.refresh_from_db()
    assert row.token == "" and row.sent_at is None and row.last_error == "not open"


def test_names_cannot_break_the_subject_or_add_headers(family, user):
    family.name = "Smiths\nBcc: evil@example.org"
    family.save()
    invitation, token = Invitation.issue(family=family, email="carla@example.org", role="child", invited_by=user)
    outbox.queue_invitation(invitation, token)
    call_command("send_outbox", stdout=StringIO())
    (message,) = mail.outbox
    assert "\n" not in message.subject and message.bcc == []
    assert re.search(r"/i/[A-Za-z0-9_-]{43}\b", message.body)


def test_the_console_backend_is_the_default_under_debug():
    from family_todo import settings as real

    assert real.DEBUG and real.MAILERS == {"default": {"BACKEND": "django.core.mail.backends.console.EmailBackend"}}


def test_without_a_mail_service_nothing_is_sent_or_forgotten(queued, settings):
    row, token = queued
    settings.MAIL_CONFIGURED = False
    from django.core.management.base import CommandError

    with pytest.raises(CommandError, match="EMAIL_HOST"):
        call_command("send_outbox", stdout=StringIO())
    row.refresh_from_db()
    assert row.token == token and row.attempts == 0 and not mail.outbox


def test_without_a_web_address_nothing_is_sent(queued, settings):
    row, token = queued
    settings.WEB_BASE_URL = ""
    from django.core.management.base import CommandError

    with pytest.raises(CommandError, match="WEB_BASE_URL"):
        call_command("send_outbox", stdout=StringIO())
    row.refresh_from_db()
    assert row.token == token and not mail.outbox


from django.core.mail.backends.base import BaseEmailBackend  # noqa: E402


class FailingBackend(BaseEmailBackend):
    def send_messages(self, email_messages):
        raise ConnectionRefusedError("smtp.example.org refused carla@example.org")
