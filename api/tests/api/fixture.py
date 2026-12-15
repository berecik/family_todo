# Run by the API tests through `manage.py shell -c` on a throw-away test database: Django itself
# creates the users (with real Django password hashes), families, lists and todos, and changes
# passwords the ways a deployment can. The operations come as JSON in FIXTURE_SPEC; the ids and
# values asked for are printed as one line, "FIXTURE:<json>".
import json
import os

from django.contrib.auth import get_user_model
from django.contrib.auth.hashers import PBKDF2PasswordHasher, make_password

from accounts.models import AuthToken
from families.models import Family, Membership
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


for op in json.loads(os.environ["FIXTURE_SPEC"]):
    kind = op["op"]
    if kind == "user":
        u = User(
            username=op["username"],
            first_name=op.get("first_name", ""),
            last_name=op.get("last_name", ""),
            is_active=op.get("active", True),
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
    else:
        raise ValueError(f"unknown fixture operation {kind!r}")

print("FIXTURE:" + json.dumps(out))
