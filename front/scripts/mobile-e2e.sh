#!/usr/bin/env bash
# The Flutter integration test on a device, inside front/scripts/with-stack.sh (which gives
# FRONT_API_URL, DEMO_USER and DEMO_PASSWORD):
#
#   front/scripts/with-stack.sh front/scripts/mobile-e2e.sh <device id> [host]
#
# `host` is the address at which the device reaches this machine: 127.0.0.1 for an iOS
# simulator (the default), 10.0.2.2 for an Android emulator.
set -euo pipefail
unset VIRTUAL_ENV

device="$1"
host="${2:-127.0.0.1}"
port="${FRONT_API_URL##*:}"

cd "$(dirname "$0")/../mobile"
flutter test integration_test -d "$device" \
  --dart-define=API_URL="http://$host:$port" \
  --dart-define=DEMO_USER="$DEMO_USER" \
  --dart-define=DEMO_PASSWORD="$DEMO_PASSWORD"
