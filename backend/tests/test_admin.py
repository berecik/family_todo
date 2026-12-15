import pytest
from django.apps import apps
from django.contrib import admin
from django.contrib.auth import get_user_model
from django.urls import reverse

from accounts.models import AuthToken


@pytest.fixture
def staff_client(client, db):
    admin_user = get_user_model().objects.create_superuser("root", password="root-password-1")
    client.force_login(admin_user)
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


def test_token_hash_is_never_shown(staff_client, user, make_token):
    token = make_token(user)
    url = reverse("admin:accounts_authtoken_change", args=[token.pk])
    page = staff_client.get(url).content.decode()
    assert token.token_hash not in page
    assert "token_hash" not in page
    assert token.token_hash not in staff_client.get(reverse("admin:accounts_authtoken_changelist")).content.decode()


def test_revoke_action_deletes_tokens(staff_client, user, other_user, make_token):
    first, second = make_token(user, "a"), make_token(other_user, "b")
    response = staff_client.post(
        reverse("admin:accounts_authtoken_changelist"),
        {"action": "revoke", "_selected_action": [first.pk]},
    )
    assert response.status_code == 302
    assert list(AuthToken.objects.all()) == [second]


def test_tokens_cannot_be_added_or_edited(staff_client, user, make_token):
    token = make_token(user)
    assert staff_client.get(reverse("admin:accounts_authtoken_add")).status_code == 403
    response = staff_client.post(reverse("admin:accounts_authtoken_change", args=[token.pk]), {"expires": "2030-01-01"})
    assert response.status_code == 403
