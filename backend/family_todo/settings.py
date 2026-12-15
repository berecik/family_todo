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
# marks its hashes itself (ORM_BRIDGE_SECRET_FIELDS). The samples are the generated smoke test's
# values for the columns AuthToken's check constraint wants 64 characters long.
ORM_BRIDGE = {
    "INCLUDE": ["auth.User", "families", "todos", "accounts"],
    "EXCLUDE_FIELDS": ["auth.User.groups", "auth.User.user_permissions"],
    "SAMPLES": {
        "accounts.AuthToken.token_hash": "a" * 64,
        "accounts.AuthToken.password_fingerprint": "b" * 64,
    },
}

# Where `seed_demo` writes the demo password it generates (DEMO ONLY, DEBUG on; git-ignored).
DEMO_CREDENTIALS_FILE = Path(os.environ.get("DEMO_CREDENTIALS_FILE", BASE_DIR.parent / ".demo" / "credentials.json"))

if not DEBUG:
    SECURE_HSTS_SECONDS = 31536000
    SECURE_SSL_REDIRECT = True
    SESSION_COOKIE_SECURE = True
    CSRF_COOKIE_SECURE = True
