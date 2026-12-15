from django.utils import timezone


def test_password_change_deletes_tokens(user, other_user, make_token):
    make_token(user, "a")
    kept = make_token(other_user, "b")
    user.set_password("new-password-1")
    user.save()
    assert not user.tokens.exists()
    assert list(other_user.tokens.all()) == [kept]


def test_deactivation_deletes_tokens(user, make_token):
    make_token(user)
    user.is_active = False
    user.save()
    assert not user.tokens.exists()


def test_last_login_update_keeps_tokens(user, make_token):
    make_token(user)
    user.last_login = timezone.now()
    user.save(update_fields=["last_login"])
    user.refresh_from_db()
    user.first_name = "Anna"
    user.save()
    assert user.tokens.count() == 1


def test_save_without_password_in_update_fields_keeps_tokens(user, make_token):
    make_token(user)
    stale = type(user).objects.get(pk=user.pk)
    user.set_password("new-password-1")
    user.save()
    make_token(user, "c")
    stale.last_login = timezone.now()
    stale.save(update_fields=["last_login"])
    assert user.tokens.count() == 1
