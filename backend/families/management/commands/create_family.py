from django.contrib.auth import get_user_model
from django.core.management.base import BaseCommand, CommandError, CommandParser
from django.db import transaction

from families.models import Family, Membership


class Command(BaseCommand):
    help = "Create a family with parents and children, all of them existing users."

    def add_arguments(self, parser: CommandParser) -> None:
        parser.add_argument("name", help="The family's name.")
        parser.add_argument("--parent", action="append", required=True, metavar="USERNAME")
        parser.add_argument("--child", action="append", default=[], metavar="USERNAME")

    def handle(self, *args, name: str, parent: list[str], child: list[str], **options) -> None:
        usernames = parent + child
        if duplicates := sorted({u for u in usernames if usernames.count(u) > 1}):
            raise CommandError(f"User(s) given more than once: {', '.join(duplicates)}.")
        roles = {u: Membership.Role.PARENT for u in parent} | {u: Membership.Role.CHILD for u in child}

        users = {u.get_username(): u for u in get_user_model().objects.filter(username__in=roles)}
        if unknown := sorted(set(roles) - set(users)):
            raise CommandError(f"Unknown user(s): {', '.join(unknown)}. Create them in the admin first.")

        with transaction.atomic():
            family = Family.objects.create(name=name)
            Membership.objects.bulk_create(
                Membership(family=family, user=users[username], role=role) for username, role in roles.items()
            )
        self.stdout.write(f"Created family '{family}' (id {family.pk}) with {len(roles)} member(s).")
