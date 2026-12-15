#!/bin/bash
# Kills `demo.py check` and `demo.py run` while they start their servers (as soon as Django
# listens) with SIGINT, SIGTERM and SIGHUP, and checks that nothing is left listening on their
# ports and no server process of theirs is left. Run from the repository root:
#     scripts/test-demo-signals.sh        (needs `make up`; about a minute)
# Processes are found by their parent's pid and stopped by pid; never by name.
set -u
cd "$(dirname "$0")/../backend" || exit 1
unset VIRTUAL_ENV
failed=0

listening() { lsof -nP -iTCP:"$1" -sTCP:LISTEN -t 2>/dev/null; }

one() {
    local action=$1 sig=$2 admin_port=$3 api_port=$4
    uv run python ../scripts/demo.py "$action" > "/tmp/demo-signals-$$.log" 2>&1 &
    local uv_pid=$! python_pid="" i
    for i in $(seq 1 600); do
        [ -z "$python_pid" ] && python_pid=$(pgrep -P "$uv_pid" | head -1)
        if [ -n "$python_pid" ] && [ -n "$(listening "$admin_port")" ]; then break; fi
        if ! kill -0 "$uv_pid" 2>/dev/null; then break; fi
        sleep 0.1
    done
    if [ -z "$python_pid" ] || [ -z "$(listening "$admin_port")" ]; then
        echo "FAIL  $action $sig: Django never listened on :$admin_port"; failed=1
        kill -TERM "$python_pid" 2>/dev/null
        wait "$uv_pid"
        return
    fi
    local servers
    servers=$(pgrep -P "$python_pid" | tr '\n' ' ')
    kill -"$sig" "$python_pid"
    wait "$uv_pid"
    local status=$? left=""
    for pid in $servers; do kill -0 "$pid" 2>/dev/null && left="$left $pid"; done
    if [ -n "$(listening "$admin_port")$(listening "$api_port")" ] || [ -n "$left" ]; then
        echo "FAIL  $action $sig: left behind: listening $(listening "$admin_port") $(listening "$api_port"), processes$left"
        failed=1
        for pid in $left; do kill -TERM "$pid"; done
    else
        echo "ok    $action $sig during start: exit $status, servers ($servers) stopped, :$admin_port and :$api_port free"
    fi
    rm -f "/tmp/demo-signals-$$.log"
}

for sig in INT TERM HUP; do one check "$sig" 8010 8098; done
for sig in INT TERM HUP; do one run "$sig" 8000 8088; done
exit $failed
