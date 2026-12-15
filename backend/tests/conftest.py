from datetime import timedelta

import pytest
from django.contrib.auth import get_user_model
from django.utils import timezone

from accounts.models import AuthToken
from families.models import Family, Membership
from todos.models import Todo, TodoList


@pytest.fixture
def user(db):
    return get_user_model().objects.create_user("anna", password="old-password-1")


@pytest.fixture
def other_user(db):
    return get_user_model().objects.create_user("ben", password="old-password-2")


@pytest.fixture
def family(db, user, other_user):
    family = Family.objects.create(name="Smiths")
    Membership.objects.create(family=family, user=user, role=Membership.Role.PARENT)
    Membership.objects.create(family=family, user=other_user, role=Membership.Role.CHILD)
    return family


@pytest.fixture
def todo_list(family, user):
    return TodoList.objects.create(family=family, title="Groceries", created_by=user)


@pytest.fixture
def todo(todo_list, user):
    return Todo.objects.create(list=todo_list, title="Milk", created_by=user, assigned_to=user)


@pytest.fixture
def make_token(db):
    def make(user, suffix="a"):
        return AuthToken.objects.create(
            user=user,
            token_hash=suffix * 64,
            password_fingerprint=AuthToken.fingerprint_of(user),
            expires=timezone.now() + timedelta(days=30),
        )

    return make
