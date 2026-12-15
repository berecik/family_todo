"""Settings for the tests: the development defaults, whatever the environment says."""

import os

os.environ.setdefault("DEBUG", "1")

from .settings import *  # noqa: E402,F403
