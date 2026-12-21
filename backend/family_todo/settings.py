"""Settings for the Family Todo Django layer.

Everything that differs between machines comes from the environment (see ../.env.example);
the defaults are for the throw-away database of ``docker compose up -d db``.
"""

import os
from pathlib import Path

from django.core.exceptions import ImproperlyConfigured

BASE_DIR = Path(__file__).resolve().parent.parent

DEBUG = os.environ.get("DEBUG", "").lower() in {"1", "true", "yes"}

_INSECURE_KEY = "insecure-development-key-do-not-use-in-production"
SECRET_KEY = os.environ.get("SECRET_KEY", _INSECURE_KEY if DEBUG else "")
if not SECRET_KEY:
    raise ImproperlyConfigured("SECRET_KEY is empty: set it to a real secret value (or turn DEBUG on).")
if SECRET_KEY == _INSECURE_KEY and not DEBUG:
    raise ImproperlyConfigured("SECRET_KEY is the insecure development key: set a real secret value.")

ALLOWED_HOSTS = [h for h in os.environ.get("ALLOWED_HOSTS", "").split(",") if h]

INSTALLED_APPS = [
    "django.contrib.admin",
    "django.contrib.auth",
    "django.contrib.contenttypes",
    "django.contrib.sessions",
    "django.contrib.messages",
    "django.contrib.staticfiles",
    "django_orm_bridge",
    # Sign-in with Google, Apple and Facebook: the identities (provider + uid per user) live in
    # allauth's tables. Its pages are not mounted: the fronts sign in through the Rust service,
    # which verifies the provider's token and reads and writes `socialaccount_socialaccount`.
    "allauth",
    "allauth.account",
    "allauth.socialaccount",
    "allauth.socialaccount.providers.google",
    "allauth.socialaccount.providers.apple",
    "allauth.socialaccount.providers.facebook",
    "families",
    "todos",
    "accounts",
]

MIDDLEWARE = [
    "django.middleware.security.SecurityMiddleware",
    "django.contrib.sessions.middleware.SessionMiddleware",
    "django.middleware.common.CommonMiddleware",
    "django.middleware.csrf.CsrfViewMiddleware",
    "django.contrib.auth.middleware.AuthenticationMiddleware",
    "django.contrib.messages.middleware.MessageMiddleware",
    "allauth.account.middleware.AccountMiddleware",
    "django.middleware.clickjacking.XFrameOptionsMiddleware",
]

ROOT_URLCONF = "family_todo.urls"

TEMPLATES = [
    {
        "BACKEND": "django.template.backends.django.DjangoTemplates",
        "DIRS": [],
        "APP_DIRS": True,
        "OPTIONS": {
            "context_processors": [
                "django.template.context_processors.request",
                "django.contrib.auth.context_processors.auth",
                "django.contrib.messages.context_processors.messages",
            ],
        },
    },
]

WSGI_APPLICATION = "family_todo.wsgi.application"

POSTGRES_PASSWORD = os.environ.get("POSTGRES_PASSWORD", "postgres" if DEBUG else "")
if not POSTGRES_PASSWORD:
    raise ImproperlyConfigured("Set POSTGRES_PASSWORD when DEBUG is off.")

DATABASES = {
    "default": {
        "ENGINE": "django.db.backends.postgresql",
        "NAME": os.environ.get("POSTGRES_DB", "family_todo"),
        "USER": os.environ.get("POSTGRES_USER", "postgres"),
        "PASSWORD": POSTGRES_PASSWORD,
        "HOST": os.environ.get("POSTGRES_HOST", "127.0.0.1"),
        "PORT": os.environ.get("POSTGRES_PORT", "5455"),
    }
}

# Django's default hashers are kept on purpose: PBKDF2-SHA256 comes first, and the Rust layer
# verifies exactly that format ("pbkdf2_sha256$<iterations>$<salt>$<hash>"). Do not reorder.
# PASSWORD_HASHERS is deliberately not set here.

AUTH_PASSWORD_VALIDATORS = [
    {"NAME": "django.contrib.auth.password_validation.UserAttributeSimilarityValidator"},
    {"NAME": "django.contrib.auth.password_validation.MinimumLengthValidator"},
    {"NAME": "django.contrib.auth.password_validation.CommonPasswordValidator"},
    {"NAME": "django.contrib.auth.password_validation.NumericPasswordValidator"},
]

LANGUAGE_CODE = "en-us"
TIME_ZONE = "UTC"
USE_I18N = True
USE_TZ = True

STATIC_URL = "static/"
STATIC_ROOT = BASE_DIR / "staticfiles"

DEFAULT_AUTO_FIELD = "django.db.models.BigAutoField"

# The models django_orm_bridge exports to the Rust crate (models_rs/, `make bridge`): this app's
# own, and auth.User without its groups and permissions (so no Group, Permission, ContentType).
# The admin's log and the sessions stay out. auth.User.password is secret by default; AuthToken
# marks its hashes itself (ORM_BRIDGE_SECRET_FIELDS). allauth's apps are named in EXCLUDE so that
# they stay out whatever INCLUDE becomes: they hold the providers' tokens and app secrets. The samples are the generated smoke test's
# values for the columns AuthToken's check constraint wants 64 characters long.
ORM_BRIDGE = {
    "INCLUDE": ["auth.User", "families", "todos", "accounts"],
    "EXCLUDE": ["account", "socialaccount"],
    # `last_login` too (a plain field, nullable): the Rust service never reads it, so no struct has
    # it and no row of the data API carries it. Django keeps writing it. (A policy's `hidden` is
    # for a field the service needs and some callers must not see.)
    "EXCLUDE_FIELDS": ["auth.User.groups", "auth.User.user_permissions", "auth.User.last_login"],
    # What the data API shows of a user to the members of their families is the id and the names:
    # everything else of auth.User stays in the service, as its password does.
    "SECRET_FIELDS": [
        "auth.User.email",
        "auth.User.is_staff",
        "auth.User.is_superuser",
        "auth.User.is_active",
        "auth.User.date_joined",
    ],
    "SAMPLES": {
        "accounts.AuthToken.token_hash": "a" * 64,
        "accounts.AuthToken.password_fingerprint": "b" * 64,
        "families.Invitation.token_hash": "c" * 64,
    },
    # What a generated front gets (django_orm_bridge 0.6): a view of each of these models, with
    # their `@shared` members computed from the row (the title rule, `todos/titles.py`; `label`,
    # `is_assigned`, `is_pending`), and of the `@expression` members `open_count` (a request each
    # time lists are listed: the policy names it). It changes neither models_rs/ nor its schema hash.
    "FRONT": {
        "auth.User": {},
        "families.Family": {},
        "families.Membership": {},
        "families.Invitation": {},
        "todos.TodoList": {"expressions": ["open_count"]},
        "todos.Todo": {},
    },
}

# Email (the invitations, `manage.py send_outbox`), Django's MAILERS.
#
# Under DEBUG: the mail is printed to the console and nothing leaves the machine (or, with
# EMAIL_FILE_PATH, written as files there: the tests of the fronts read them); with EMAIL_HOST,
# SMTP, to try a real service.
#
# With DEBUG off: always SMTP, configured from the environment only (../.env.example), never a
# development backend. When EMAIL_HOST or the sender (DEFAULT_FROM_EMAIL) is not set, mail is
# not configured: `send_outbox` then refuses to run, naming what is missing, and leaves every
# row of the outbox for a later run.
_EMAIL_HOST = os.environ.get("EMAIL_HOST", "")
_SENDER = os.environ.get("DEFAULT_FROM_EMAIL", "")
_SMTP = {
    "BACKEND": "django.core.mail.backends.smtp.EmailBackend",
    "OPTIONS": {
        "host": _EMAIL_HOST,
        "port": int(os.environ.get("EMAIL_PORT") or 587),
        "username": os.environ.get("EMAIL_HOST_USER", ""),
        "password": os.environ.get("EMAIL_HOST_PASSWORD", ""),
        "use_tls": os.environ.get("EMAIL_USE_TLS", "1").lower() in {"1", "true", "yes"},
        "timeout": 20,
    },
}
if DEBUG and os.environ.get("EMAIL_FILE_PATH"):
    _MAILER = {
        "BACKEND": "django.core.mail.backends.filebased.EmailBackend",
        "OPTIONS": {"file_path": os.environ["EMAIL_FILE_PATH"]},
    }
elif DEBUG and not _EMAIL_HOST:
    _MAILER = {"BACKEND": "django.core.mail.backends.console.EmailBackend"}
else:
    _MAILER = _SMTP
MAILERS = {"default": _MAILER}
# What a deployment still has to set before mail can be sent (nothing under DEBUG).
MAIL_MISSING = (
    [] if DEBUG else [name for name, value in (("EMAIL_HOST", _EMAIL_HOST), ("DEFAULT_FROM_EMAIL", _SENDER)) if not value]
)
MAIL_CONFIGURED = not MAIL_MISSING
DEFAULT_FROM_EMAIL = _SENDER or "Family Todo <family-todo@localhost>"
# The web app's public address: invitation links are <WEB_BASE_URL>/i/<token>. Under DEBUG the
# dev server of `make front-web`; elsewhere it must be set, or no invitation is mailed.
WEB_BASE_URL = os.environ.get("WEB_BASE_URL") or ("http://127.0.0.1:5173" if DEBUG else "")

# Where `seed_demo` writes the demo password it generates (DEMO ONLY, DEBUG on; git-ignored).
DEMO_CREDENTIALS_FILE = Path(os.environ.get("DEMO_CREDENTIALS_FILE", BASE_DIR.parent / ".demo" / "credentials.json"))

if not DEBUG:
    SECURE_HSTS_SECONDS = 31536000
    SECURE_SSL_REDIRECT = True
    SESSION_COOKIE_SECURE = True
    CSRF_COOKIE_SECURE = True
