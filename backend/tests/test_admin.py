import pytest
from django.apps import apps
from django.contrib import admin
from django.contrib.auth import get_user_model
from django.contrib.auth.models import Permission
from django.urls import reverse

from accounts.models import AuthToken

CHANGELIST = "admin:accounts_authtoken_changelist"


@pytest.fixture
def staff_client(client, db):
    client.force_login(get_user_model().objects.create_superuser("root", password="root-password-1"))
    return client


def staff_with(client, *codenames: str):
    staff, _ = get_user_model().objects.get_or_create(username="clerk", is_staff=True)
    staff.user_permissions.set(Permission.objects.filter(codename__in=codenames))
    client.force_login(staff)
    return client


def test_every_registered_model_pages_load(staff_client, family, todo, make_token, user):
    make_token(user)
    registered = [m for m in apps.get_models() if admin.site.is_registered(m)]
    assert {m.__name__ for m in registered} >= {"Family", "TodoList", "AuthToken", "User"}
    for model in registered:
        opts = model._meta
        assert staff_client.get(reverse(f"admin:{opts.app_label}_{opts.model_name}_changelist")).status_code == 200
        obj = model.objects.first()
        if obj is not None:
            url = reverse(f"admin:{opts.app_label}_{opts.model_name}_change", args=[obj.pk])
            assert staff_client.get(url).status_code == 200, model


def test_token_pages_show_validity_but_never_the_hash(staff_client, user, make_token):
    token = make_token(user)
    pages = [
        staff_client.get(reverse("admin:accounts_authtoken_change", args=[token.pk])),
        staff_client.get(reverse(CHANGELIST)),
    ]
    for page in pages:
        text = page.content.decode()
        assert token.token_hash not in text
        assert token.password_fingerprint not in text
        assert "token_hash" not in text


def test_token_cannot_be_edited_or_added(staff_client, user, make_token):
    token = make_token(user)
    assert staff_client.get(reverse("admin:accounts_authtoken_add")).status_code == 403
    response = staff_client.post(
        reverse("admin:accounts_authtoken_change", args=[token.pk]),
        {"token_hash": "f" * 64, "expires": "2030-01-01"},
    )
    assert response.status_code == 403
    assert AuthToken.objects.get(pk=token.pk).token_hash == token.token_hash


def test_revoke_action_deletes_tokens(staff_client, user, other_user, make_token):
    first, second = make_token(user, "a"), make_token(other_user, "b")
    response = staff_client.post(reverse(CHANGELIST), {"action": "revoke", "_selected_action": [first.pk]})
    assert response.status_code == 302
    assert list(AuthToken.objects.all()) == [second]


def test_revoke_action_needs_the_delete_permission(client, user, make_token):
    token = make_token(user)
    data = {"action": "revoke", "_selected_action": [token.pk]}
    staff_with(client, "view_authtoken")
    assert "revoke" not in client.get(reverse(CHANGELIST)).content.decode()
    client.post(reverse(CHANGELIST), data)
    assert AuthToken.objects.filter(pk=token.pk).exists()

    staff_with(client, "view_authtoken", "delete_authtoken")
    assert client.post(reverse(CHANGELIST), data).status_code == 302
    assert not AuthToken.objects.filter(pk=token.pk).exists()
