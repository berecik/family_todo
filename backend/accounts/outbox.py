"""The outbox: emails the Rust service (or the admin) queued, rendered and sent here.

One place renders (the template `families/invitation_email.txt`, its first line the subject), and
sending is safe to repeat: a row is locked while it is sent, marked sent in the same transaction,
and a crash between the two sends the mail once more rather than never. A mail that fails is
tried again after 1, 4, 16 and 64 minutes, five times in all. A token is in a row only until its
mail is sent or given up on, or its invitation is closed; rows go after 30 days; neither a token
nor an error's text is ever logged.
"""

from dataclasses import dataclass
from datetime import timedelta

from django.conf import settings
from django.core.mail import EmailMessage
from django.db import models, transaction
from django.template.loader import render_to_string
from django.utils import timezone

from families.models import Invitation

from .models import OutgoingEmail

MAX_ATTEMPTS = 5
KEEP_DAYS = 30


class NotConfigured(Exception):
    pass


@dataclass
class Drained:
    sent: int = 0
    failed: int = 0
    dropped: int = 0


def invitation_link(token: str) -> str:
    base = settings.WEB_BASE_URL.rstrip("/")
    if not base:
        raise NotConfigured("WEB_BASE_URL is empty: set the web app's public address, the links need it.")
    return f"{base}/i/{token}"


def queue_invitation(invitation: Invitation, token: str) -> OutgoingEmail:
    """Queues the mail of `invitation`; call it in the transaction that created the invitation."""
    return OutgoingEmail.objects.create(
        kind=OutgoingEmail.Kind.INVITATION, to=invitation.email, invitation=invitation, token=token
    )


def render_invitation(invitation: Invitation, token: str) -> EmailMessage:
    """The mail of an invitation: FIXED WORDING. Nothing in it is text a user chose: not the
    inviter's name and not the family's name (both are whatever somebody typed, at a provider or
    here, and no filter makes free text safe to send from the service's own address to any
    address an organiser names). The only things that vary are our own link and its expiry.
    Who invited, and into which family, the person sees in the app after signing in, where they
    are asked before they join (the preview)."""
    text = render_to_string(
        "families/invitation_email.txt",
        {"link": invitation_link(token), "expires": invitation.expires},
    )
    subject, _, body = text.partition("\n")
    return EmailMessage(subject=subject.strip(), body=body.strip() + "\n", to=[invitation.email])


def backoff(attempts: int) -> timedelta:
    """How long a mail waits after its `attempts`-th failure: 1, 4, 16, 64 minutes."""
    return timedelta(minutes=4 ** (attempts - 1))


def clean_up() -> None:
    """What needs no mail service: the token of a mail whose invitation is no longer open is
    forgotten (accepted, revoked, expired), and rows older than KEEP_DAYS are deleted."""
    now = timezone.now()
    closed = (
        models.Q(invitation__isnull=True)
        | models.Q(invitation__accepted_at__isnull=False)
        | models.Q(invitation__revoked_at__isnull=False)
        | models.Q(invitation__expires__lte=now)
    )
    OutgoingEmail.objects.exclude(token="").filter(closed).update(token="", last_error="not open")
    OutgoingEmail.objects.filter(created__lt=now - timedelta(days=KEEP_DAYS)).delete()


def _forget(row: OutgoingEmail, reason: str) -> None:
    row.token, row.last_error = "", reason
    row.save(update_fields=["token", "last_error"])


def _send(row: OutgoingEmail, drained: Drained) -> None:
    invitation = row.invitation
    if row.kind != OutgoingEmail.Kind.INVITATION or invitation is None or not row.token:
        _forget(row, "nothing to send")
        drained.dropped += 1
    elif not invitation.is_open(timezone.now()):
        _forget(row, "not open")
        drained.dropped += 1
    else:
        message = render_invitation(invitation, row.token)
        try:
            message.send()
        except Exception as error:  # noqa: BLE001 - any failure of the mail service is retried
            row.attempts += 1
            row.last_error = type(error).__name__[:100]
            row.retry_at = timezone.now() + backoff(row.attempts)
            if row.attempts >= MAX_ATTEMPTS:
                row.token = ""  # given up: the invitation stays, its organiser can invite again
            row.save(update_fields=["attempts", "last_error", "token", "retry_at"])
            drained.failed += 1
        else:
            row.sent_at, row.token, row.last_error = timezone.now(), "", ""
            row.attempts += 1
            row.save(update_fields=["sent_at", "token", "last_error", "attempts"])
            drained.sent += 1


def drain(limit: int = 100) -> Drained:
    """Sends up to `limit` waiting mails that are due, oldest first, each in a transaction of its
    own. A mail that failed waits `backoff` before it is tried again, MAX_ATTEMPTS times in all."""
    clean_up()
    if not settings.MAIL_CONFIGURED:
        missing = ", ".join(getattr(settings, "MAIL_MISSING", None) or ["EMAIL_HOST"])
        raise NotConfigured(
            f"Mail is not configured: set {missing} (and the SMTP user and password). "
            "Nothing was sent; the outbox is as it was and is sent by the next run."
        )
    invitation_link("")  # refuse before touching a row when no address is configured
    drained = Drained()
    due = models.Q(retry_at__isnull=True) | models.Q(retry_at__lte=timezone.now())
    waiting = OutgoingEmail.objects.filter(due, sent_at__isnull=True).exclude(token="")
    for pk in list(waiting.values_list("pk", flat=True)[:limit]):
        with transaction.atomic():
            row = (
                waiting.select_for_update(skip_locked=True, of=("self",))
                .select_related("invitation")
                .filter(pk=pk)
                .first()
            )
            if row is not None:  # else: another worker has it, or it was sent meanwhile
                _send(row, drained)
    return drained
