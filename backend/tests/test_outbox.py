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
    assert message.subject == 'Invitation to the family "Smiths" on Family Todo'
    assert f"https://todo.example.org/i/{token}" in message.body  # no doubled slash
    assert "Anna invited you" in message.body and "Smiths" in message.body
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
    OutgoingEmail.objects.filter(pk=row.pk).update(retry_at=timezone.now())  # its wait is over
    call_command("send_outbox", stdout=StringIO())
    row.refresh_from_db()
    assert row.sent_at is not None and row.token == "" and len(mail.outbox) == 1


def fail_once(row):
    """A drain in which the mail service fails, with the row due."""
    OutgoingEmail.objects.filter(pk=row.pk).update(retry_at=None)
    call_command("send_outbox", stdout=StringIO())
    row.refresh_from_db()


def test_a_failed_mail_waits_longer_each_time_and_is_not_tried_before(queued, settings):
    row, token = queued
    settings.MAILERS = {"default": {"BACKEND": "tests.test_outbox.FailingBackend"}}
    waits = []
    for attempt in range(1, outbox.MAX_ATTEMPTS):
        before = timezone.now()
        fail_once(row)
        assert row.attempts == attempt and row.token == token
        waits.append(row.retry_at - before)
        # not due yet: a drain right away does not try it again
        call_command("send_outbox", stdout=StringIO())
        row.refresh_from_db()
        assert row.attempts == attempt
    assert all(later > earlier for earlier, later in zip(waits, waits[1:])), waits
    assert timedelta(seconds=50) < waits[0] < timedelta(seconds=70)
    assert outbox.backoff(1) == timedelta(minutes=1) and outbox.backoff(4) == timedelta(minutes=64)


def test_after_the_last_attempt_the_token_is_forgotten(queued, settings):
    row, _ = queued
    settings.MAILERS = {"default": {"BACKEND": "tests.test_outbox.FailingBackend"}}
    for _ in range(outbox.MAX_ATTEMPTS + 2):
        fail_once(row)
    assert (row.sent_at, row.attempts, row.token) == (None, outbox.MAX_ATTEMPTS, "")
    assert outbox.MAX_ATTEMPTS == 5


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


# --- names are untrusted text (a provider's account may be named anything)


@pytest.mark.parametrize(
    "first_name",
    [
        "Your bank: your account is locked, verify at https://evil.example/login -",
        "Visit evil.example now",
        "write to boss@evil.example",
        "www.evil.example",
        "hxxp://evil[.]example",
        "",
    ],
)
def test_a_name_that_looks_like_a_message_or_an_address_is_not_printed(family, user, first_name):
    user.first_name, user.last_name, user.username = first_name, "", "google_0123456789abcdef"
    user.save()
    invitation, token = Invitation.issue(family=family, email="carla@example.org", role="child", invited_by=user)
    outbox.queue_invitation(invitation, token)
    call_command("send_outbox", stdout=StringIO())
    (message,) = mail.outbox
    text = message.subject + "\n" + message.body
    assert "evil" not in text and "bank" not in text and "google_" not in text
    assert "Someone in this family invited you" in message.body
    assert message.subject == 'Invitation to the family "Smiths" on Family Todo'
    # the only link is ours
    assert re.findall(r"https?://\S+", message.body) == [f"https://todo.example.org/i/{token}"]


def test_a_plain_name_is_printed_cut_to_its_length_without_control_characters(family, user):
    user.first_name, user.last_name = "Anna\x07\x1b  Maria", "S" * 150
    user.save()
    invitation, token = Invitation.issue(family=family, email="carla@example.org", role="child", invited_by=user)
    outbox.queue_invitation(invitation, token)
    call_command("send_outbox", stdout=StringIO())
    (message,) = mail.outbox
    shown = outbox.display_name(user)
    assert shown.startswith("Anna Maria SSS")
    assert len(shown) == outbox.MAX_NAME_CHARS == 60
    assert "\x07" not in message.body and "\x1b" not in message.body
    assert f"{shown} invited you" in message.body
    # the subject names the family only: nothing a stranger chose
    assert message.subject == 'Invitation to the family "Smiths" on Family Todo'


# --- the token does not outlive its use, and rows do not stay for ever


@pytest.mark.parametrize("change", ["revoked", "accepted", "expired"])
def test_clean_up_forgets_the_token_of_a_closed_invitation_also_without_a_mail_service(
    queued, change, other_user, settings
):
    row, token = queued
    now = timezone.now()
    changes = {
        "revoked": {"revoked_at": now},
        "accepted": {"accepted_by": other_user, "accepted_at": now},
        "expired": {"expires": now - timedelta(seconds=1)},
    }[change]
    Invitation.objects.filter(pk=row.invitation_id).update(**changes)
    settings.MAIL_CONFIGURED = False
    from django.core.management.base import CommandError

    with pytest.raises(CommandError):
        call_command("send_outbox", stdout=StringIO())
    row.refresh_from_db()
    assert row.token == "" and row.sent_at is None


def test_old_rows_are_deleted(queued):
    row, _ = queued
    call_command("send_outbox", stdout=StringIO())
    old = timezone.now() - timedelta(days=outbox.KEEP_DAYS, seconds=1)
    recent = timezone.now() - timedelta(days=outbox.KEEP_DAYS - 1)
    OutgoingEmail.objects.filter(pk=row.pk).update(created=recent)
    call_command("send_outbox", stdout=StringIO())
    assert OutgoingEmail.objects.filter(pk=row.pk).exists()
    OutgoingEmail.objects.filter(pk=row.pk).update(created=old)
    out = StringIO()
    call_command("send_outbox", stdout=out)
    assert not OutgoingEmail.objects.exists() and outbox.KEEP_DAYS == 30
    assert Invitation.objects.count() == 1  # the invitation is history, and stays


def test_the_admin_never_shows_a_waiting_token(queued, client, django_user_model):
    row, token = queued
    client.force_login(django_user_model.objects.create_superuser("root", password="root-password-1"))
    from django.urls import reverse

    for name, args in (("change", [row.pk]), ("changelist", [])):
        page = client.get(reverse(f"admin:accounts_outgoingemail_{name}", args=args)).content.decode()
        assert token not in page
