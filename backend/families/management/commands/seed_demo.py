import os

from django.conf import settings
from django.contrib.auth import get_user_model
from django.contrib.auth.password_validation import validate_password
from django.core.exceptions import ValidationError
from django.core.management.base import BaseCommand, CommandError
from django.db import transaction

from families.models import Family, Membership
from todos.models import Todo, TodoList

FAMILY = "Demo family"
MEMBERS = [
    ("demo_mom", Membership.Role.PARENT),
    ("demo_dad", Membership.Role.PARENT),
    ("demo_kid", Membership.Role.CHILD),
]
# list title -> (todo title, username it is assigned to or None)
LISTS = {
    "Groceries": [("Milk", None), ("Bread", None), ("Apples", "demo_dad")],
    "Chores": [("Take out the trash", "demo_kid"), ("Tidy the living room", None)],
}


class Command(BaseCommand):
    help = (
        "Create a demo family (two parents, a child) with a few lists, for development only "
        "(DEBUG on). Needs DEMO_PASSWORD in the environment."
    )

    @transaction.atomic
    def handle(self, *args, **options) -> None:
        if not settings.DEBUG:
            raise CommandError("Demo users have a known password: this runs only with DEBUG on.")
        password = os.environ.get("DEMO_PASSWORD")
        if not password:
            raise CommandError("Set DEMO_PASSWORD in the environment: it becomes the demo users' password.")
        try:
            validate_password(password)
        except ValidationError as error:
            raise CommandError("DEMO_PASSWORD is refused: " + " ".join(error.messages)) from error
        if Family.objects.filter(name=FAMILY).exists():
            raise CommandError(f"'{FAMILY}' exists already; nothing was changed.")

        user_model = get_user_model()
        family = Family.objects.create(name=FAMILY)
        users = {}
        for username, role in MEMBERS:
            user = user_model.objects.filter(username=username).first()
            if user is None:
                user = user_model.objects.create_user(username, password=password)
            users[username] = user
            Membership.objects.create(family=family, user=user, role=role)

        mom = users["demo_mom"]
        for title, todos in LISTS.items():
            todo_list = TodoList.objects.create(family=family, title=title, created_by=mom)
            for todo_title, assignee in todos:
                Todo.objects.create(
                    list=todo_list, title=todo_title, created_by=mom, assigned_to=users.get(assignee)
                )
        self.stdout.write(f"Created '{FAMILY}' with users: {', '.join(users)}.")
