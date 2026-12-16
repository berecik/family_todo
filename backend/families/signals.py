"""An assignee is a member of the todo's family: when a membership ends, what was assigned to
that person in that family is nobody's.

The Rust service's data API relies on it (its policy lets a todo be written only while its
assignee is a member of its family, `api/src/policy.rs`), and so does `POST /families/{id}/leave`,
which clears the assignments itself, in its own transaction. This signal covers the ways a
membership ends in Django: the admin, `Membership.delete()`, a queryset's `delete()`, and the
cascade from a deleted user or family. A membership removed by raw SQL sends no signal: its todos
then cannot be changed through the data API until they are assigned to nobody.
"""

from django.db.models.signals import post_delete
from django.dispatch import receiver

from .models import Membership


@receiver(post_delete, sender=Membership)
def unassign_the_todos_of_a_member_who_left(sender, instance, **kwargs) -> None:
    from todos.models import Todo

    Todo.objects.filter(list__family_id=instance.family_id, assigned_to_id=instance.user_id).update(
        assigned_to=None
    )
