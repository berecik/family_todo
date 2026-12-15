"""The outbox: emails the Rust service (or the admin) queued, rendered and sent here.

One place renders (the template `families/invitation_email.txt`, its first line the subject), and
sending is safe to repeat: a row is locked while it is sent, marked sent in the same transaction,
and a crash between the two sends the mail once more rather than never. A token is in a row only
until its mail is sent or given up on; neither a token nor an error's text is ever logged.
"""

from dataclasses import dataclass

from django.conf import settings
from django.core.mail import EmailMessage
from django.db import transaction
from django.template.loader import render_to_string
from django.utils import timezone

from families.models import Invitation

from .models import OutgoingEmail

MAX_ATTEMPTS = 5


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


def _one_line(text: str) -> str:
    return " ".join(text.split())


def render_invitation(invitation: Invitation, token: str) -> EmailMessage:
    inviter = invitation.invited_by
    name = (inviter.get_full_name() or inviter.get_username()) if inviter else "A member"
    text = render_to_string(
        "families/invitation_email.txt",
        {
            "inviter": _one_line(name),
            "family": _one_line(invitation.family.name),
            "link": invitation_link(token),
            "expires": invitation.expires,
        },
    )
    subject, _, body = text.partition("\n")
    return EmailMessage(subject=_one_line(subject), body=body.strip() + "\n", to=[invitation.email])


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
            if row.attempts >= MAX_ATTEMPTS:
                row.token = ""
            row.save(update_fields=["attempts", "last_error", "token"])
            drained.failed += 1
        else:
            row.sent_at, row.token, row.last_error = timezone.now(), "", ""
            row.attempts += 1
            row.save(update_fields=["sent_at", "token", "last_error", "attempts"])
            drained.sent += 1


def drain(limit: int = 100) -> Drained:
    """Sends up to `limit` waiting mails, oldest first, each in a transaction of its own."""
    if not settings.MAIL_CONFIGURED:
        raise NotConfigured("No mail service is configured: set EMAIL_HOST (and its user and password).")
    invitation_link("")  # refuse before touching a row when no address is configured
    drained = Drained()
    waiting = OutgoingEmail.objects.filter(sent_at__isnull=True).exclude(token="")
    for pk in list(waiting.values_list("pk", flat=True)[:limit]):
        with transaction.atomic():
            row = (
                waiting.select_for_update(skip_locked=True, of=("self",))
                .select_related("invitation__family", "invitation__invited_by")
                .filter(pk=pk)
                .first()
            )
            if row is not None:  # else: another worker has it, or it was sent meanwhile
                _send(row, drained)
    return drained
