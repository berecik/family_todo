# Run by the API tests through `manage.py shell -c` on a throw-away test database: Django itself
# creates the users (with real Django password hashes), families, lists and todos, and changes
# passwords the ways a deployment can. The operations come as JSON in FIXTURE_SPEC; the ids and
# values asked for are printed as one line, "FIXTURE:<json>".
import json
import os

from django.contrib.auth import get_user_model
from django.contrib.auth.hashers import PBKDF2PasswordHasher, make_password

from datetime import timedelta

from allauth.socialaccount.models import SocialAccount
from django.core import mail
from django.test import override_settings
from django.utils import timezone

from accounts import outbox
from accounts.models import AuthToken, OutgoingEmail
from families.models import Family, Invitation, Membership
from todos.models import Todo, TodoList

User = get_user_model()
out = {"users": {}, "families": {}, "lists": {}, "todos": {}, "values": []}


def encoded(password, iterations=None, salt=None):
    """Django's own encoding: make_password at Django's default count, or the PBKDF2 hasher's
    encode() at a smaller count (the tests log in many times)."""
    if iterations is None and salt is None:
        return make_password(password)
    hasher = PBKDF2PasswordHasher()
    return hasher.encode(password, salt or hasher.salt(), iterations or hasher.iterations)


def user(name):
    return User.objects.get(username=name)


def title_probes(op):
    """The titles of the "titles" operation, as `api/tests/api/schema.rs` makes them: each code
    point of the ranges alone, at an end and inside a word, then the titles given."""
    for first, last in op["ranges"]:
        for code in range(first, last + 1):
            c = chr(code)
            yield from (c, c + "a", "a" + c, "a" + c + "b")
    yield from op["titles"]


for op in json.loads(os.environ["FIXTURE_SPEC"]):
    kind = op["op"]
    if kind == "user":
        u = User(
            username=op["username"],
            first_name=op.get("first_name", ""),
            last_name=op.get("last_name", ""),
            is_active=op.get("active", True),
            is_staff=op.get("staff", False),
            email=op.get("email", ""),
        )
        if op.get("password") is None:
            u.set_unusable_password()
        else:
            u.password = encoded(op["password"], op.get("iterations"))
        u.save()
        out["users"][u.username] = u.pk
    elif kind == "family":
        family = Family.objects.create(name=op["name"])
        for username, role in op["members"]:
            Membership.objects.create(family=family, user=user(username), role=role)
        out["families"][family.name] = family.pk
    elif kind == "list":
        todo_list = TodoList.objects.create(
            family_id=out["families"][op["family"]], title=op["title"], created_by=user(op["by"])
        )
        out["lists"][todo_list.title] = todo_list.pk
    elif kind == "todo":
        assignee = op.get("assigned_to")
        todo = Todo.objects.create(
            list_id=out["lists"][op["list"]],
            title=op["title"],
            done=op.get("done", False),
            assigned_to=user(assignee) if assignee else None,
        )
        out["todos"][todo.title] = todo.pk
    elif kind == "set_password":  # the normal way: signals run, tokens are deleted on commit
        u = user(op["username"])
        u.set_password(op["password"])
        u.save()
    elif kind == "bulk_set_password":  # QuerySet.update(): no signal, tokens stay in the table
        User.objects.filter(username=op["username"]).update(password=make_password(op["password"]))
    elif kind == "store_password":  # any stored value, as it is
        User.objects.filter(username=op["username"]).update(password=op["value"])
    elif kind == "deactivate":  # save(): the signal deletes the tokens
        u = user(op["username"])
        u.is_active = False
        u.save()
    elif kind == "bulk_deactivate":  # QuerySet.update(): no signal
        User.objects.filter(username=op["username"]).update(is_active=False)
    elif kind == "tokens":
        u = user(op["username"])
        out["values"].append(
            {
                "fingerprint": AuthToken.fingerprint_of(u),
                "tokens": [
                    {"fingerprint": t.password_fingerprint, "valid": t.is_valid_for_password, "hash": t.token_hash}
                    for t in AuthToken.objects.filter(user=u).order_by("id")
                ],
            }
        )
    elif kind == "encode":
        out["values"].append(encoded(op["password"], op.get("iterations"), op.get("salt")))
    elif kind == "default_iterations":
        out["values"].append(PBKDF2PasswordHasher.iterations)
    elif kind == "identities":  # allauth's rows, read through allauth's own model
        out["values"].append(
            [
                {
                    "provider": a.provider,
                    "uid": a.uid,
                    "user": a.user.pk,
                    "username": a.user.username,
                    "email": a.user.email,
                    "first_name": a.user.first_name,
                    "usable_password": a.user.has_usable_password(),
                    "staff": a.user.is_staff or a.user.is_superuser,
                    "extra_data": a.extra_data,
                }
                for a in SocialAccount.objects.select_related("user").order_by("id")
            ]
        )
    elif kind == "user_count":
        out["values"].append(User.objects.count())
    elif kind == "invitation":  # made by Django; its token is a value
        invitation, token = Invitation.issue(
            family=Family.objects.get(name=op["family"]),
            email=op.get("email", "guest@example.org"),
            role=op.get("role", "child"),
            invited_by=user(op["by"]),
        )
        changes = {}
        if "expires_in" in op:
            changes["expires"] = timezone.now() + timedelta(seconds=op["expires_in"])
        if op.get("revoked"):
            changes["revoked_at"] = timezone.now()
        if op.get("accepted_by"):
            changes.update(accepted_by=user(op["accepted_by"]), accepted_at=timezone.now())
        Invitation.objects.filter(pk=invitation.pk).update(**changes)
        out["values"].append({"id": invitation.pk, "token": token})
    elif kind == "invitations":  # every invitation as Django sees it, with Django's is_open
        now = timezone.now()
        out["values"].append(
            [
                {
                    "id": i.pk,
                    "family": i.family.name,
                    "email": i.email,
                    "role": i.role,
                    "invited_by": i.invited_by and i.invited_by.username,
                    "token_hash": i.token_hash,
                    "lifetime": (i.expires - i.created).total_seconds(),
                    "accepted_by": i.accepted_by and i.accepted_by.username,
                    "revoked": i.revoked_at is not None,
                    "is_pending": i.is_pending,
                    "is_open": i.is_open(now),
                }
                for i in Invitation.objects.order_by("id")
            ]
        )
    elif kind == "outbox":
        out["values"].append(
            [
                {"to": e.to, "kind": e.kind, "invitation": e.invitation_id, "token": e.token, "sent": e.sent_at is not None}
                for e in OutgoingEmail.objects.order_by("id")
            ]
        )
    elif kind == "send_outbox":  # Django renders and "sends" into memory: nothing leaves the process
        with override_settings(
            MAILERS={"default": {"BACKEND": "django.core.mail.backends.locmem.EmailBackend"}},
            WEB_BASE_URL="https://todo.example.org",
        ):
            mail.outbox = []
            drained = outbox.drain()
            out["values"].append(
                {"sent": drained.sent, "mails": [{"to": m.to, "subject": m.subject, "body": m.body} for m in mail.outbox]}
            )
    elif kind == "memberships":
        out["values"].append(
            sorted([m.family.name, m.user.username, m.role] for m in Membership.objects.select_related("family", "user"))
        )
    elif kind == "family_id":
        out["values"].append(Family.objects.get(name=op["name"]).pk)
    elif kind == "is_open_at":  # Invitation.is_open at the instants given, per invitation
        from datetime import datetime

        out["values"].append(
            [
                {str(i.pk): i.is_open(datetime.fromisoformat(at)) for i in Invitation.objects.all()}
                for at in op["instants"]
            ]
        )
    elif kind == "contract":  # what the Rust side repeats by hand, to compare
        out["values"].append(
            {
                "invitation_lifetime_days": Invitation.LIFETIME.total_seconds() / 86400,
                "roles": sorted(Membership.Role.values),
                "organiser_role": Membership.Role.PARENT.value,
                "email_kind": OutgoingEmail.Kind.INVITATION.value,
                "token_chars": len(Invitation.issue(family=Family.objects.create(name="probe"), email="p@example.org", role="child", invited_by=None)[1]),
            }
        )
    elif kind == "titles":  # Django's title rule on what was typed: the title stored, or why not
        from django.db import transaction

        todo_list = TodoList.objects.create(family=Family.objects.create(name="titles"), title="Titles")
        answers = []
        for typed in title_probes(op):  # the members (`todos/titles.py`, `Titled`), as clean() asks them
            cleaned = Todo(title=typed).cleaned_title
            answers.append([cleaned, Todo(title=cleaned).title_problem])
        stored = []
        for typed in op["stored"]:  # and whether the database takes it as it is
            try:
                with transaction.atomic():
                    Todo.objects.create(list=todo_list, title=typed)
                stored.append(True)
            except Exception:
                stored.append(False)
        out["values"].append({"answers": answers, "stored": stored})
    else:
        raise ValueError(f"unknown fixture operation {kind!r}")

print("FIXTURE:" + json.dumps(out))
