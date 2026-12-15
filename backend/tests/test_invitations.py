import hashlib
import json
import re
from datetime import timedelta

import pytest
from django.core.management import call_command
from django.db import IntegrityError, connection, transaction
from django.urls import reverse
from django.utils import timezone

from accounts.models import OutgoingEmail
from families.models import Invitation, Membership


@pytest.fixture
def issued(family, user):
    return Invitation.issue(family=family, email="carla@example.org", role=Membership.Role.CHILD, invited_by=user)


def test_the_token_is_random_urlsafe_and_stored_only_as_its_sha256(issued, family, user):
    invitation, token = issued
    other, other_token = Invitation.issue(family=family, email="dan@example.org", role="child", invited_by=user)
    assert token != other_token
    assert re.fullmatch(r"[A-Za-z0-9_-]{43}", token)  # 32 random bytes, base64url without padding
    assert invitation.token_hash == hashlib.sha256(token.encode()).hexdigest()
    assert invitation.token_hash == Invitation.hash_token(token)
    with connection.cursor() as cursor:
        cursor.execute("SELECT row_to_json(i)::text FROM families_invitation i WHERE id = %s", [invitation.pk])
        assert token not in cursor.fetchone()[0]
    assert token not in repr(invitation) + str(invitation)


def test_an_invitation_lasts_seven_days_by_the_databases_default(family, user):
    """A writer that leaves `expires` and `created` out (the Rust service) gets Django's values."""
    with connection.cursor() as cursor:
        cursor.execute(
            "INSERT INTO families_invitation (family_id, email, role, invited_by_id, token_hash)"
            " VALUES (%s, 'x@example.org', 'child', %s, %s) RETURNING expires - created, created",
            [family.pk, user.pk, "c" * 64],
        )
        lifetime, created = cursor.fetchone()
    assert lifetime == timedelta(days=7) == Invitation.LIFETIME
    assert created is not None


def test_issue_gives_the_same_lifetime(issued):
    invitation, _ = issued
    invitation.refresh_from_db()
    assert abs(invitation.expires - invitation.created - Invitation.LIFETIME) < timedelta(seconds=1)


def test_is_open_until_accepted_revoked_or_expired(issued, other_user):
    invitation, _ = issued
    invitation.refresh_from_db()
    now = timezone.now()
    assert invitation.is_pending and invitation.is_open(now)
    assert invitation.is_open(invitation.expires - timedelta(microseconds=1))
    assert not invitation.is_open(invitation.expires)  # the end is exclusive
    assert not invitation.is_open(now + timedelta(days=8))

    invitation.revoked_at = now
    assert not invitation.is_pending and not invitation.is_open(now)
    invitation.revoked_at = None
    invitation.accepted_by, invitation.accepted_at = other_user, now
    assert not invitation.is_pending and not invitation.is_open(now)


def test_token_hash_is_unique_and_64_characters(issued, family):
    invitation, _ = issued
    with pytest.raises(IntegrityError), transaction.atomic():
        Invitation.objects.create(family=family, email="e@example.org", role="child", token_hash=invitation.token_hash)
    with pytest.raises(IntegrityError), transaction.atomic():
        Invitation.objects.create(family=family, email="e@example.org", role="child", token_hash="short")


def test_the_export_has_the_invitation_without_the_identity_tables(db, tmp_path):
    output = tmp_path / "models.json"
    call_command("orm_bridge", "export", "--output", str(output))
    models = {f"{m['app']}.{m['name']}": m for m in json.loads(output.read_text())["models"]}
    assert not [label for label in models if label.split(".")[0] in {"socialaccount", "account", "sites"}]
    invitation = models["families.Invitation"]
    assert {m["name"]: (m["kind"], m["returns"]) for m in invitation["members"]} == {"is_pending": ("shared", "bool")}
    assert [f["name"] for f in invitation["fields"] if f.get("secret")] == ["token_hash"]
    assert [f["name"] for f in models["accounts.OutgoingEmail"]["fields"] if f.get("secret")] == ["token"]


def test_allauth_keeps_identities_by_provider_and_uid(user):
    """The tables the Rust service writes a first sign-in into: one row per provider and uid."""
    from allauth.socialaccount.models import SocialAccount

    SocialAccount.objects.create(user=user, provider="google", uid="1234")
    with pytest.raises(IntegrityError), transaction.atomic():
        SocialAccount.objects.create(user=user, provider="google", uid="1234")
    from django.apps import apps

    for provider in ("google", "apple", "facebook"):
        assert apps.is_installed(f"allauth.socialaccount.providers.{provider}")


# --- the admin: create (the link is shown once), revoke, never the hash


@pytest.fixture
def staff_client(client, db, django_user_model):
    client.force_login(django_user_model.objects.create_superuser("root", password="root-password-1"))
    return client


def test_admin_creates_an_invitation_shows_the_link_once_and_queues_the_email(staff_client, family, settings):
    settings.WEB_BASE_URL = "https://todo.example.org"
    response = staff_client.post(
        reverse("admin:families_invitation_add"),
        {"family": family.pk, "email": "carla@example.org", "role": "child"},
    )
    # the link is on the page that answers the form, once: not in a redirect, not in a message
    # (Django keeps messages in a cookie), and the page is not to be stored
    assert response.status_code == 200 and "no-store" in response["Cache-Control"]
    assert not list(response.wsgi_request._messages)
    assert "messages" not in response.cookies and "messages" not in staff_client.cookies
    invitation = Invitation.objects.get()
    assert invitation.invited_by.username == "root"
    text = response.content.decode()
    (token,) = set(re.findall(r"https://todo\.example\.org/i/([A-Za-z0-9_-]{43})", text))
    assert Invitation.hash_token(token) == invitation.token_hash
    queued = OutgoingEmail.objects.get()
    assert (queued.to, queued.invitation, queued.token) == ("carla@example.org", invitation, token)
    # never again: not on the change page, not on the list
    for name, args in (("change", [invitation.pk]), ("changelist", [])):
        page = staff_client.get(reverse(f"admin:families_invitation_{name}", args=args)).content.decode()
        assert token not in page and invitation.token_hash not in page and "token_hash" not in page


def test_admin_cannot_edit_an_invitation(staff_client, issued):
    invitation, _ = issued
    response = staff_client.post(
        reverse("admin:families_invitation_change", args=[invitation.pk]), {"email": "evil@example.org"}
    )
    assert response.status_code == 403
    invitation.refresh_from_db()
    assert invitation.email == "carla@example.org"


def test_admin_revokes(staff_client, issued, family, user, other_user):
    invitation, _ = issued
    accepted, _ = Invitation.issue(family=family, email="d@example.org", role="child", invited_by=user)
    Invitation.objects.filter(pk=accepted.pk).update(accepted_by=other_user, accepted_at=timezone.now())
    response = staff_client.post(
        reverse("admin:families_invitation_changelist"),
        {"action": "revoke", "_selected_action": [invitation.pk, accepted.pk]},
    )
    assert response.status_code == 302
    invitation.refresh_from_db()
    accepted.refresh_from_db()
    assert invitation.revoked_at is not None and not invitation.is_open(timezone.now())
    assert accepted.revoked_at is None  # what was used is history, not revoked


def test_admin_revoke_forgets_the_token_of_the_unsent_mail(staff_client, issued):
    from accounts import outbox

    invitation, token = issued
    row = outbox.queue_invitation(invitation, token)
    staff_client.post(
        reverse("admin:families_invitation_changelist"), {"action": "revoke", "_selected_action": [invitation.pk]}
    )
    row.refresh_from_db()
    assert row.token == ""
