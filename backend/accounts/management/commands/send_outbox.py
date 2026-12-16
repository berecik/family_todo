import time

from django.core.management.base import BaseCommand, CommandError

from accounts import outbox


class Command(BaseCommand):
    help = (
        "Send the emails waiting in the outbox (the invitations the Rust service queued). Run it "
        "from cron or a scheduled job, or keep it running with --loop SECONDS."
    )

    def add_arguments(self, parser) -> None:
        parser.add_argument("--loop", type=float, metavar="SECONDS", help="keep running, draining every SECONDS")
        parser.add_argument("--limit", type=int, default=100, help="mails per run (default 100)")

    def handle(self, *args, **options) -> None:
        while True:
            try:
                drained = outbox.drain(options["limit"])
            except outbox.NotConfigured as error:
                raise CommandError(str(error)) from error
            if not options["loop"] or drained.sent or drained.failed or drained.dropped:
                self.stdout.write(f"outbox: {drained.sent} sent, {drained.failed} failed, {drained.dropped} dropped")
            if not options["loop"]:
                return
            time.sleep(options["loop"])
