"""An assignee is a member of the todo's family: when a membership ends, what was assigned to
that member in that family is nobody's.

In the database, so that it is ONE rule for every way a membership ends: Django (the admin, a
delete, the cascade of a user or a family), the Rust service (`POST /families/{id}/leave`, which
deletes the row through its own models), a script. A membership moved to another family or user
ended for the old pair; a role that changes ends nothing.
"""

from django.db import migrations

CREATE = """
CREATE FUNCTION todos_unassign_member_who_left() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE' AND NEW.family_id = OLD.family_id AND NEW.user_id = OLD.user_id THEN
        RETURN NEW;
    END IF;
    UPDATE todos_todo SET assigned_to_id = NULL, updated = clock_timestamp()
     WHERE assigned_to_id = OLD.user_id
       AND list_id IN (SELECT id FROM todos_todolist WHERE family_id = OLD.family_id);
    RETURN NULL;
END
$$;
CREATE TRIGGER todos_unassign_member_who_left
    AFTER DELETE OR UPDATE OF family_id, user_id ON families_membership
    FOR EACH ROW EXECUTE FUNCTION todos_unassign_member_who_left();
"""

DROP = """
DROP TRIGGER todos_unassign_member_who_left ON families_membership;
DROP FUNCTION todos_unassign_member_who_left();
"""


class Migration(migrations.Migration):
    dependencies = [
        ("families", "0003_invitations"),
        ("todos", "0004_title_and_due_rules"),
    ]

    operations = [migrations.RunSQL(CREATE, DROP)]
