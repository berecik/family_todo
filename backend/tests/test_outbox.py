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
    assert message.subject == "You are invited to join a family on Family Todo"
    assert f"https://todo.example.org/i/{token}" in message.body  # no doubled slash
    # no name of anybody's choosing: neither the inviter's nor the family's
    assert "Anna" not in message.body and "Smiths" not in message.body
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


# --- the mail carries no text a user chose

SUBJECT = "You are invited to join a family on Family Todo"
HOSTILE = [
    "Your bank: your account is locked, verify at https://evil.example/login",
    "paypal . com",
    "www.evil.example \x1b[31m\x07 hxxp://evil[.]example",
    "write to boss@evil.example\r\nBcc: victim@evil.example",
    "раура1.com",  # look-alike letters
]


@pytest.mark.parametrize("text", HOSTILE)
def test_no_name_a_user_chose_is_anywhere_in_the_mail(family, user, text):
    """The family's name and the inviter's names, full of addresses and control characters:
    none of it is in the subject, the body or any header."""
    family.name = text[:100]
    family.save()
    user.first_name, user.last_name, user.username = text[:150], text[:150], "evil.example"
    user.save()
    invitation, token = Invitation.issue(family=family, email="carla@example.org", role="child", invited_by=user)
    outbox.queue_invitation(invitation, token)
    call_command("send_outbox", stdout=StringIO())
    (message,) = mail.outbox
    whole = message.message().as_string()
    for part in (message.subject, message.body, whole):
        lowered = part.lower()
        for word in ("evil", "bank", "paypal", "boss", "victim", "раура", "\x1b", "\x07", "hxxp"):
            assert word not in lowered, word
    assert message.subject == SUBJECT
    # the only link is ours, and the only recipient the invited address
    assert re.findall(r"https?://\S+", message.body) == [f"https://todo.example.org/i/{token}"]
    assert (message.to, message.cc, message.bcc) == (["carla@example.org"], [], [])
    headers = dict(message.message().items())
    assert set(headers) <= {"Content-Type", "MIME-Version", "Content-Transfer-Encoding", "Subject", "From", "To", "Date", "Message-ID"}


def test_the_mail_is_the_same_text_whoever_invites_into_whatever_family(family, user, other_user):
    bodies = []
    for inviter, name in ((user, "Smiths"), (other_user, "Completely Different")):
        family.name = name
        family.save()
        invitation, token = Invitation.issue(family=family, email="x@example.org", role="child", invited_by=inviter)
        outbox.queue_invitation(invitation, token)
        call_command("send_outbox", stdout=StringIO())
        message = mail.outbox[-1]
        expires = f"{invitation.expires:%-d %B %Y, %H:%M}"
        assert expires in message.body
        bodies.append(message.body.replace(token, "<token>").replace(expires, "<expires>"))
    assert bodies[0] == bodies[1]
    assert "who invited you and which" in bodies[0] and "asks whether you want to join" in bodies[0]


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


# --- the mailer of a deployment (DEBUG off): SMTP from the environment, never a development backend


def deployed_settings(**env):
    """The settings module as a deployment loads it (DEBUG off), with these mail variables."""
    import json
    import os
    import subprocess
    import sys

    clean = {k: v for k, v in os.environ.items() if not k.startswith(("EMAIL_", "DEFAULT_FROM")) and k != "DEBUG"}
    clean.update(SECRET_KEY="a-test-key-that-is-not-the-insecure-one", POSTGRES_PASSWORD="x", **env)
    code = (
        "import json; from family_todo import settings as s; "
        "print(json.dumps([s.MAILERS['default'], s.MAIL_CONFIGURED, s.MAIL_MISSING, s.DEFAULT_FROM_EMAIL]))"
    )
    out = subprocess.run([sys.executable, "-c", code], env=clean, capture_output=True, text=True, check=True)
    return json.loads(out.stdout)


def test_a_deployment_never_has_a_development_mailer():
    mailer, configured, missing, _ = deployed_settings()
    assert mailer["BACKEND"] == "django.core.mail.backends.smtp.EmailBackend"
    # nothing was set: not configured, and it says what is missing
    assert not configured and missing == ["EMAIL_HOST", "DEFAULT_FROM_EMAIL"]
    # a file path or a console is a development thing: ignored with DEBUG off
    mailer, _, _, _ = deployed_settings(EMAIL_FILE_PATH="/tmp/mails")
    assert mailer["BACKEND"] == "django.core.mail.backends.smtp.EmailBackend"


def test_a_deployments_mailer_is_the_environments():
    mailer, configured, missing, sender = deployed_settings(
        EMAIL_HOST="smtp.example.org",
        EMAIL_PORT="2525",
        EMAIL_HOST_USER="mailer",
        EMAIL_HOST_PASSWORD="not-a-real-password",
        EMAIL_USE_TLS="1",
        DEFAULT_FROM_EMAIL="Family Todo <todo@example.org>",
    )
    assert mailer == {
        "BACKEND": "django.core.mail.backends.smtp.EmailBackend",
        "OPTIONS": {
            "host": "smtp.example.org",
            "port": 2525,
            "username": "mailer",
            "password": "not-a-real-password",
            "use_tls": True,
            "timeout": 20,
        },
    }
    assert configured and missing == [] and sender == "Family Todo <todo@example.org>"
    # a host without a sender is half a configuration
    _, configured, missing, _ = deployed_settings(EMAIL_HOST="smtp.example.org")
    assert not configured and missing == ["DEFAULT_FROM_EMAIL"]


def test_send_outbox_fails_loudly_and_keeps_the_rows_when_mail_is_not_configured(queued, settings):
    row, token = queued
    settings.MAIL_CONFIGURED, settings.MAIL_MISSING = False, ["EMAIL_HOST", "DEFAULT_FROM_EMAIL"]
    from django.core.management.base import CommandError

    with pytest.raises(CommandError, match="EMAIL_HOST, DEFAULT_FROM_EMAIL"):
        call_command("send_outbox", stdout=StringIO())
    row.refresh_from_db()
    # nothing sent, nothing dropped, nothing counted as an attempt: it waits for a retry
    assert (row.token, row.sent_at, row.attempts, row.retry_at) == (token, None, 0, None)
    assert OutgoingEmail.objects.count() == 1 and not mail.outbox
