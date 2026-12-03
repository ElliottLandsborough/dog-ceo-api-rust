#!/usr/bin/env bash
# Runs test_subbreeds.sh against a local and a remote server and diffs the results.
#
# Usage:
#   ./compare_local_remote.sh [local_url] [remote_url]
#       defaults: http://localhost:3000 and https://dog.ceo
#
# Environment:
#   LOCAL_PREFIX   path prefix on the local server  (default "", the Rust server serves /breeds/...)
#   REMOTE_PREFIX  path prefix on the remote server (default "/api", as on dog.ceo)
#   START_SERVER   1 (default) starts ./run-prod.sh from the repo root, waits for it,
#                  and stops it afterwards. 0 uses a server that is already running.
#   STARTUP_TIMEOUT  seconds to wait for the local server (default 60)
#   IGNORE         test labels to leave out of the comparison, one per line.
#                  Defaults to the tests answered by nginx/Cloudflare on the remote
#                  (which a local server can never match). Set IGNORE= to compare everything.
#
# Exit codes: 0 = same, 1 = differences found (diff printed), 2 = a server was unreachable.

LOCAL="${1:-http://localhost:3000}"
REMOTE="${2:-https://dog.ceo}"
LOCAL_PREFIX="${LOCAL_PREFIX-}"
REMOTE_PREFIX="${REMOTE_PREFIX-/api}"

DEFAULT_IGNORE="Template / log4shell style
Very long value (10k chars)
JSON array as value
POST instead of GET
OPTIONS request
HEAD request"
IGNORE="${IGNORE-$DEFAULT_IGNORE}"

DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(cd "$DIR/../.." && pwd)"
TEST="$DIR/test_subbreeds.sh"
LOCAL_BASE="$LOCAL$LOCAL_PREFIX"

START_SERVER="${START_SERVER:-1}"          # set START_SERVER=0 to use a server you started yourself
SERVER_LOG=/tmp/dog-ceo-rust-parity-server.log
STARTUP_TIMEOUT="${STARTUP_TIMEOUT:-60}"   # seconds
SERVER_PID=

tmp=$(mktemp -d)

cleanup() {
  if [ -n "$SERVER_PID" ]; then
    echo "Stopping local server"
    # The server runs in its own process group, so this also stops anything
    # run-prod.sh started (e.g. cargo run and the server binary it launches).
    kill -TERM -- "-$SERVER_PID" 2>/dev/null || kill -TERM "$SERVER_PID" 2>/dev/null
    wait "$SERVER_PID" 2>/dev/null
  fi
  rm -rf "$tmp"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

server_ready() {
  curl -sS -m 2 "$LOCAL_BASE/breeds/list/all" >/dev/null 2>&1
}

if [ "$START_SERVER" = "1" ]; then
  if server_ready; then
    echo "Something is already running at $LOCAL_BASE." >&2
    echo "Stop it first, or use START_SERVER=0 to test against it." >&2
    exit 1
  fi

  echo "Starting local server with /bin/bash ./run-prod.sh"
  set -m   # give the server its own process group so cleanup can stop all of it
  (cd "$ROOT" && exec /bin/bash ./run-prod.sh) >"$SERVER_LOG" 2>&1 &
  SERVER_PID=$!
  set +m

  echo "Waiting for local server at $LOCAL_BASE"
  for ((i = 0; i < STARTUP_TIMEOUT * 2; i++)); do
    server_ready && break
    if ! kill -0 "$SERVER_PID" 2>/dev/null; then
      SERVER_PID=
      echo "Local server exited during startup. Last lines of $SERVER_LOG:" >&2
      tail -n 20 "$SERVER_LOG" >&2
      exit 1
    fi
    sleep 0.5
  done

  if ! server_ready; then
    echo "Local server did not become ready within ${STARTUP_TIMEOUT}s. See $SERVER_LOG" >&2
    exit 1
  fi
  echo "Local server is ready"
fi

printf '%s\n' "$IGNORE" > "$tmp/ignore"

# Removes every "=== <label> ===" section whose label is in the ignore list.
drop_ignored() {
  awk 'NR == FNR { if ($0 != "") skip["=== " $0 " ==="] = 1; next }
       /^=== .* ===$/ { dropping = ($0 in skip) }
       !dropping' "$tmp/ignore" "$1"
}

echo "Local:  $LOCAL$LOCAL_PREFIX"
echo "Remote: $REMOTE$REMOTE_PREFIX"
echo "Running tests against both (each test is listed as it starts)..."

# Run both at the same time to save time. Progress lines go to stderr,
# prefixed with which side they come from.
start=$SECONDS
PROGRESS=1 API_PREFIX="$LOCAL_PREFIX" bash "$TEST" "$LOCAL" > "$tmp/local.raw" \
  2> >(while IFS= read -r line; do printf '  [local]  %s\n' "$line"; done >&2) &
local_pid=$!
PROGRESS=1 API_PREFIX="$REMOTE_PREFIX" bash "$TEST" "$REMOTE" > "$tmp/remote.raw" \
  2> >(while IFS= read -r line; do printf '  [remote] %s\n' "$line"; done >&2) &
remote_pid=$!
# Wait only for the two test runs. A bare `wait` would also wait for the local
# server, which keeps running until cleanup, so it would hang forever.
wait "$local_pid" "$remote_pid"
echo "Finished in $((SECONDS - start))s"

if [ "${VERBOSE:-0}" = "1" ]; then
  for side in local remote; do
    echo
    echo "################ Full $side output ################"
    cat "$tmp/$side.raw"
  done
  echo
fi

for side in local remote; do
  if grep -q '^HTTP 000$' "$tmp/$side.raw"; then
    echo "The $side server did not respond to some requests. Is it running?" >&2
    exit 2
  fi
  drop_ignored "$tmp/$side.raw" > "$tmp/$side.txt"
done

ignored=$(grep -c . "$tmp/ignore")
echo "Ignoring $ignored edge-only test(s)."
echo

if diff -u --label "remote ($REMOTE)" --label "local ($LOCAL)" "$tmp/remote.txt" "$tmp/local.txt"; then
  echo "No differences: local matches remote."
else
  echo >&2
  echo "Local and remote differ (diff above: '-' is remote, '+' is local)." >&2
  exit 1
fi
