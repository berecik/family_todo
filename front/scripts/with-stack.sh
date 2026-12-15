#!/usr/bin/env bash
# Runs a command against a real, throw-away Family Todo stack:
#
#   front/scripts/with-stack.sh <command> [args...]
#
# It creates a database of its own on the throw-away PostgreSQL (`make up`; 127.0.0.1:5455, or
# TEST_POSTGRES_HOST / TEST_POSTGRES_PORT / TEST_POSTGRES_USER / TEST_POSTGRES_PASSWORD), lets
# Django migrate and seed it (`seed_demo`, with a password made up for this run), starts the
# Rust service on it, and runs the command with:
#
#   FRONT_API_URL   the service, http://127.0.0.1:<FRONT_API_PORT, default 8188>
#   DEMO_USER       demo_mom
#   DEMO_PASSWORD   the password of this run (never written anywhere)
#   TEST_IDP_URL    the TEST identity provider (front/scripts/test-idp.mjs), on
#                   http://127.0.0.1:<FRONT_IDP_PORT, default 8189>; TEST_IDP_CLIENT_ID its client id
#   STACK_MAIL_DIR  where the invitations' emails are written as files (nothing is sent): Django's
#                   `send_outbox` runs beside the service, with links to
#                   WEB_BASE_URL (http://127.0.0.1:<FRONT_WEB_PORT, default 5188>)
#
# Sign-in with a provider is tested against that test provider only: the service is built here
# as a TEST build (cargo feature `test-idp`) that trusts its key; no real provider is configured
# or called, and no mail leaves the machine.
#
# When the command ends, the processes are stopped (by their pids), the database dropped and the
# mail directory removed. The
# database's name holds this script's pid, so two runs never share one, and nothing but that
# database is ever dropped.
set -euo pipefail

if [ "$#" -eq 0 ]; then
  echo "usage: $0 <command> [args...]" >&2
  exit 2
fi

unset VIRTUAL_ENV
root="$(cd "$(dirname "$0")/../.." && pwd)"

export POSTGRES_HOST="${TEST_POSTGRES_HOST:-127.0.0.1}"
export POSTGRES_PORT="${TEST_POSTGRES_PORT:-5455}"
export POSTGRES_USER="${TEST_POSTGRES_USER:-postgres}"
export POSTGRES_PASSWORD="${TEST_POSTGRES_PASSWORD:-postgres}"
export POSTGRES_DB="family_todo_front_$$"
export DEBUG=1
port="${FRONT_API_PORT:-8188}"

# CREATE / DROP DATABASE through the backend's own driver: no psql needed on the host.
database() {
  (cd "$root/backend" && uv run --quiet python - "$1" <<'PY'
import os, sys
import psycopg
from psycopg import sql

name = os.environ["POSTGRES_DB"]
assert name.startswith("family_todo_front_"), name
with psycopg.connect(
    host=os.environ["POSTGRES_HOST"], port=os.environ["POSTGRES_PORT"], user=os.environ["POSTGRES_USER"],
    password=os.environ["POSTGRES_PASSWORD"], dbname="postgres", autocommit=True,
) as connection:
    if sys.argv[1] == "create":
        connection.execute(sql.SQL("CREATE DATABASE {}").format(sql.Identifier(name)))
    else:
        connection.execute(sql.SQL("DROP DATABASE IF EXISTS {} WITH (FORCE)").format(sql.Identifier(name)))
PY
  )
}

api_pid=""
idp_pid=""
outbox_pid=""
mail_dir=""
cleanup() {
  status=$?
  trap - EXIT INT TERM
  for pid in "$outbox_pid" "$api_pid" "$idp_pid"; do
    if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
      kill "$pid" 2>/dev/null || true
      wait "$pid" 2>/dev/null || true
    fi
  done
  case "$mail_dir" in */family-todo-mail.*) rm -rf "$mail_dir" ;; esac
  database drop || echo "with-stack: could not drop $POSTGRES_DB" >&2
  exit "$status"
}
trap cleanup EXIT INT TERM

echo "with-stack: database $POSTGRES_DB on $POSTGRES_HOST:$POSTGRES_PORT" >&2
database create
DEMO_PASSWORD="$(head -c 18 /dev/urandom | base64 | tr -d '/+=')-Aa1"
export DEMO_PASSWORD
(cd "$root/backend" && uv run --quiet python manage.py migrate --no-input >/dev/null \
  && uv run --quiet python manage.py seed_demo >&2)

# The test identity provider, and the service as a test build that trusts it.
idp_port="${FRONT_IDP_PORT:-8189}"
export TEST_IDP_URL="http://127.0.0.1:$idp_port"
export TEST_IDP_CLIENT_ID="family-todo-tests"
node "$root/front/scripts/test-idp.mjs" "$idp_port" "$TEST_IDP_CLIENT_ID" &
idp_pid=$!
for _ in $(seq 1 50); do
  if ! kill -0 "$idp_pid" 2>/dev/null; then
    echo "with-stack: the test provider stopped at start (is port $idp_port taken? set FRONT_IDP_PORT)" >&2
    exit 1
  fi
  if curl -sf -o /dev/null "$TEST_IDP_URL/jwks"; then break; fi
  sleep 0.1
done

(cd "$root/api" && cargo build --quiet --features test-idp)
DATABASE_URL="postgres://$POSTGRES_USER:$POSTGRES_PASSWORD@$POSTGRES_HOST:$POSTGRES_PORT/$POSTGRES_DB" \
  BIND="127.0.0.1:$port" RUST_LOG="${RUST_LOG:-family_todo_api=warn}" \
  DEBUG=1 PASSWORD_LOGIN=all \
  TEST_IDP_ISSUER="$TEST_IDP_URL" TEST_IDP_JWKS_URL="$TEST_IDP_URL/jwks" \
  "$root/api/target/debug/family-todo-api" >&2 &
api_pid=$!

# The invitations' emails: Django drains the outbox into files (EMAIL_FILE_PATH, DEBUG only).
mail_dir="$(mktemp -d "${TMPDIR:-/tmp}/family-todo-mail.XXXXXX")"
export STACK_MAIL_DIR="$mail_dir"
(cd "$root/backend" && EMAIL_FILE_PATH="$mail_dir" WEB_BASE_URL="http://127.0.0.1:${FRONT_WEB_PORT:-5188}" \
  exec uv run --quiet python manage.py send_outbox --loop 0.5 >/dev/null) &
outbox_pid=$!

export FRONT_API_URL="http://127.0.0.1:$port"
export DEMO_USER=demo_mom
for _ in $(seq 1 100); do
  if ! kill -0 "$api_pid" 2>/dev/null; then
    echo "with-stack: the service stopped at start (is port $port taken? set FRONT_API_PORT)" >&2
    exit 1
  fi
  # 401 without a token: the service is up
  if [ "$(curl -s -o /dev/null -w '%{http_code}' "$FRONT_API_URL/me" || true)" = "401" ]; then
    break
  fi
  sleep 0.2
done
echo "with-stack: the service is on $FRONT_API_URL" >&2

"$@"
