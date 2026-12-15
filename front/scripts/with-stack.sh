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
#
# When the command ends, the service is stopped (by its pid) and the database dropped. The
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
cleanup() {
  status=$?
  trap - EXIT INT TERM
  if [ -n "$api_pid" ] && kill -0 "$api_pid" 2>/dev/null; then
    kill "$api_pid" 2>/dev/null || true
    wait "$api_pid" 2>/dev/null || true
  fi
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

(cd "$root/api" && cargo build --quiet)
DATABASE_URL="postgres://$POSTGRES_USER:$POSTGRES_PASSWORD@$POSTGRES_HOST:$POSTGRES_PORT/$POSTGRES_DB" \
  BIND="127.0.0.1:$port" RUST_LOG="${RUST_LOG:-family_todo_api=warn}" \
  "$root/api/target/debug/family-todo-api" >&2 &
api_pid=$!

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
