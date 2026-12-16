from django.apps import AppConfig


class FamiliesConfig(AppConfig):
    name = 'families'

    def ready(self) -> None:
        from . import signals  # noqa: F401
