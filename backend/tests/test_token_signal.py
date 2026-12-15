import pytest
from django.contrib.auth import get_user_model
from django.urls import reverse
from django.utils import timezone

from accounts.models import AuthToken


@pytest.fixture
def commit(django_capture_on_commit_callbacks):
    """Save inside this context, then run the on-commit callbacks, as a real commit would."""
    return lambda: django_capture_on_commit_callbacks(execute=True)


def test_password_change_deletes_tokens_after_commit(user, other_user, make_token, commit):
    make_token(user, "a")
    kept = make_token(other_user, "b")
    with commit() as callbacks:
        user.set_password("new-password-1")
        user.save()
        assert user.tokens.exists()
    assert len(callbacks) == 1
    assert not user.tokens.exists()
    assert list(other_user.tokens.all()) == [kept]


def test_saving_only_the_password_field_deletes_tokens(user, make_token, commit):
    make_token(user)
    user.set_password("new-password-1")
    with commit():
        user.save(update_fields=["password"])
    assert not user.tokens.exists()


def test_set_unusable_password_deletes_tokens(user, make_token, commit):
    make_token(user)
    user.set_unusable_password()
    with commit():
        user.save()
    assert not user.tokens.exists()


def test_deactivation_deletes_tokens(user, make_token, commit):
    make_token(user)
    user.is_active = False
    with commit():
        user.save(update_fields=["is_active"])
    assert not user.tokens.exists()


def test_admin_password_form_deletes_tokens(client, user, make_token, django_capture_on_commit_callbacks):
    client.force_login(get_user_model().objects.create_superuser("root", password="root-password-1"))
    make_token(user)
    url = reverse("admin:auth_user_password_change", args=[user.pk])
    with django_capture_on_commit_callbacks(execute=True):
        response = client.post(url, {"password1": "brand-new-pw-93", "password2": "brand-new-pw-93"})
    assert response.status_code == 302
    assert not user.tokens.exists()


def test_last_login_and_other_saves_keep_tokens(user, make_token, commit):
    make_token(user)
    user.last_login = timezone.now()
    with commit():
        user.save(update_fields=["last_login"])
        user.refresh_from_db()
        user.first_name = "Anna"
        user.save()
    assert user.tokens.count() == 1


def test_first_save_has_nothing_to_revoke(db, commit):
    with commit() as callbacks:
        get_user_model().objects.create_user("new", password="pw-123456")
    assert not callbacks


def test_save_without_password_in_update_fields_keeps_tokens(user, make_token, commit):
    make_token(user)
    stale = type(user).objects.get(pk=user.pk)
    user.set_password("new-password-1")
    with commit():
        user.save()
    make_token(user, "c")
    stale.last_login = timezone.now()
    with commit():
        stale.save(update_fields=["last_login"])
    assert user.tokens.count() == 1


def test_queryset_update_keeps_the_row_but_the_fingerprint_no_longer_matches(user, make_token):
    token = make_token(user)
    assert token.is_valid_for_password
    type(user).objects.filter(pk=user.pk).update(password="pbkdf2_sha256$1$salt$hash")
    token = AuthToken.objects.get(pk=token.pk)
    assert token.password_fingerprint != AuthToken.fingerprint_of(token.user)
    assert not token.is_valid_for_password
