import json
import os
import secrets
from datetime import timedelta
from pathlib import Path

from django.conf import settings
from django.contrib.auth import get_user_model
from django.contrib.auth.password_validation import validate_password
from django.core.exceptions import ValidationError
from django.core.management.base import BaseCommand, CommandError
from django.db import transaction
from django.utils import timezone

from families.models import Family, Membership
from todos.models import Todo, TodoList

# DEMO ONLY: these users get a password that is written to a file or chosen in a shell; the
# command refuses to run with DEBUG off. Never seed them into a database that is not throw-away.
FAMILY = "Demo family"
MEMBERS = [
    ("demo_mom", Membership.Role.PARENT),
    ("demo_dad", Membership.Role.PARENT),
    ("demo_kid", Membership.Role.CHILD),
]
# A second family, so that refusals across families can be tried on the demo data.
NEIGHBOURS = "Demo neighbours"
NEIGHBOUR = "demo_neighbour"
# Staff and superuser, in no family: the login of the Django admin.
ADMIN = "demo_admin"

# list title -> (todo title, username it is assigned to or None, done, due in days or None).
# Between them the todos take every branch of the bridge members: `label` with and without its
# mark, `is_assigned` true and false, and a list whose `open_count` is not its number of todos.
LISTS = {
    "Groceries": [
        ("Milk", None, True, None),
        ("Bread", None, False, 1),
        ("Apples", "demo_dad", False, None),
    ],
    "Chores": [
        ("Take out the trash", "demo_kid", False, 2),
        ("Tidy the living room", None, False, None),
    ],
}
NEIGHBOUR_LISTS = {"Garden": [("Rake the leaves", NEIGHBOUR, False, None)]}


class Command(BaseCommand):
    help = (
        "Create the demo data, for development only (DEBUG on): a family of two parents and a "
        "child with two lists, a neighbour family, and the admin login demo_admin. The users it "
        "creates get DEMO_PASSWORD, or else a generated password written to "
        "DEMO_CREDENTIALS_FILE (.demo/credentials.json)."
    )

    def handle(self, *args, **options) -> None:
        if not settings.DEBUG:
            raise CommandError("Demo users have a known password: this runs only with DEBUG on.")
        password = os.environ.get("DEMO_PASSWORD")
        generated = not password
        if generated:
            password = secrets.token_urlsafe(18)
        try:
            validate_password(password)
        except ValidationError as error:
            raise CommandError("DEMO_PASSWORD is refused: " + " ".join(error.messages)) from error
        path = Path(settings.DEMO_CREDENTIALS_FILE)
        if generated and path.is_symlink():
            raise CommandError(f"{path} is a symbolic link: refused, the password is not written through one.")

        # The rows first, committed; the file after the commit, so it never names users that a
        # rolled back transaction did not create.
        with transaction.atomic():
            if Family.objects.filter(name=FAMILY).exists():
                raise CommandError(f"'{FAMILY}' exists already; nothing was changed.")
            created: list[str] = []
            users = {}
            for username in [name for name, _ in MEMBERS] + [NEIGHBOUR, ADMIN]:
                users[username] = self.user(username, password, created)

            family = Family.objects.create(name=FAMILY)
            for username, role in MEMBERS:
                Membership.objects.create(family=family, user=users[username], role=role)
            neighbours = Family.objects.create(name=NEIGHBOURS)
            Membership.objects.create(family=neighbours, user=users[NEIGHBOUR], role=Membership.Role.PARENT)

            self.lists(family, LISTS, users, users["demo_mom"])
            self.lists(neighbours, NEIGHBOUR_LISTS, users, users[NEIGHBOUR])

        self.stdout.write(f"Created '{FAMILY}' and '{NEIGHBOURS}' with users: {', '.join(users)}.")
        if generated and created:
            write_credentials(path, password, created, settings.DATABASES["default"]["NAME"])
            self.stdout.write(f"DEMO ONLY: the password of {', '.join(created)} is in {path}.")
        elif generated:
            self.stdout.write("Every demo user existed already and keeps their password.")

    def user(self, username: str, password: str, created: list[str]):
        user_model = get_user_model()
        user = user_model.objects.filter(username=username).first()
        if user is not None:
            return user
        created.append(username)
        if username == ADMIN:
            return user_model.objects.create_superuser(username, password=password)
        return user_model.objects.create_user(username, password=password)

    def lists(self, family, lists, users, author) -> None:
        today = timezone.localdate()
        for title, todos in lists.items():
            todo_list = TodoList.objects.create(family=family, title=title, created_by=author)
            for todo_title, assignee, done, due_in in todos:
                Todo.objects.create(
                    list=todo_list,
                    title=todo_title,
                    done=done,
                    due=None if due_in is None else today + timedelta(days=due_in),
                    created_by=author,
                    assigned_to=users.get(assignee),
                )


def write_credentials(path: Path, password: str, logins: list[str], database: str) -> None:
    """The generated demo password, readable by the owner only: the mode is set before the first
    byte is written, also on a file that existed, and a symbolic link is refused."""
    path.parent.mkdir(parents=True, exist_ok=True)
    content = {
        "demo_only": True,
        "warning": "Demo credentials of a throw-away database (seed_demo, DEBUG on). Never use them elsewhere.",
        "database": database,
        "logins": logins,
        "password": password,
    }
    try:
        fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW, 0o600)
    except OSError as error:
        raise CommandError(f"{path} is a symbolic link or cannot be written: {error.strerror}") from error
    try:
        os.fchmod(fd, 0o600)
        data = (json.dumps(content, indent=2) + "\n").encode()
        while data:
            data = data[os.write(fd, data) :]
    finally:
        os.close(fd)
