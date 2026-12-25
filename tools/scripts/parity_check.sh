#!/usr/bin/env bash

set -euo pipefail

export PATH="/Users/elliott/.cargo/bin:/usr/bin:/bin:/usr/sbin:/sbin:${PATH:-}"

LIVE_BASE="https://dog.ceo/api"
LOCAL_BASE="http://127.0.0.1:3000"
START_LOCAL=0

usage() {
  echo "Usage: $0 [--start-local] [--live-base URL] [--local-base URL]"
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --start-local)
      START_LOCAL=1
      shift
      ;;
    --live-base)
      LIVE_BASE="$2"
      shift 2
      ;;
    --local-base)
      LOCAL_BASE="$2"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown argument: $1"
      usage
      exit 2
      ;;
  esac
done

if ! command -v /usr/bin/curl >/dev/null 2>&1; then
  echo "Missing required command: /usr/bin/curl"
  exit 2
fi

if ! command -v /usr/bin/python3 >/dev/null 2>&1; then
  echo "Missing required command: /usr/bin/python3"
  exit 2
fi

SERVER_PID=""
cleanup() {
  if [[ -n "${SERVER_PID}" ]]; then
    kill "${SERVER_PID}" >/dev/null 2>&1 || true
  fi
}
trap cleanup EXIT

if [[ "${START_LOCAL}" -eq 1 ]]; then
  echo "Starting local server with /bin/bash ./run-prod.sh"
  /bin/bash ./run-prod.sh >/tmp/dog-ceo-rust-parity-server.log 2>&1 &
  SERVER_PID=$!

  echo "Waiting for local server at ${LOCAL_BASE}"
  for ((i = 0; i < 60; i++)); do
    if /usr/bin/curl -sS "${LOCAL_BASE}/breeds/list/all" >/dev/null 2>&1; then
      break
    fi
    /bin/sleep 0.5
  done

  if ! /usr/bin/curl -sS "${LOCAL_BASE}/breeds/list/all" >/dev/null 2>&1; then
    echo "Local server did not become ready. See /tmp/dog-ceo-rust-parity-server.log"
    exit 1
  fi
fi

# format: path|mode
# mode controls how the bodies are compared. Every path also has its status
# code and its Content-Type, Cache-Control and X-Content-Type-Options headers
# compared with live, and image routes have one returned image URL fetched
# (HEAD) to check it exists on the image server.
TESTS=$(cat <<'EOF'
/breeds/image/random|shape_string
/breeds/image/random/3|shape_array
/breeds/image/random/1|shape_array
/breeds/image/random/0|shape_array
/breeds/image/random/abc|shape_array
/breeds/image/random/5000|shape_array
/breeds/list/all|shape_object
/breeds/list|shape_array
/breeds/list/random|shape_string
/breeds/list/random/1|shape_array
/breeds/list/random/3|shape_array
/breeds/list/random/0|shape_array
/breeds/list/all/random|shape_object
/breeds/list/all/random/3|shape_object
/breed/hound/images|shape_array
/breed/hound/images/random|shape_string
/breed/hound/images/random/3|shape_array
/breed/hound/list|shape_array
/breed/hound/list/random|shape_string
/breed/hound/list/random/3|shape_array
/breed/hound/afghan/images|shape_array
/breed/hound/afghan/images/random|shape_string
/breed/hound/afghan/images/random/3|shape_array
/breed/HOUND/images|shape_array
/breed/Hound/list|shape_array
/breed/HOUND/afghan/images/random|shape_string
/breed/hound/AFGHAN/images|shape_array
/breed/corgi/pembroke/images/random|pembroke_image
/stats|shape_stats
/nope|error_generic
/breeds/nope|error_generic
/breed/hound|error_not_found
/breed/hound/afghan|error_not_found
/breed/notabreed|error_not_found
/breed/notabreed/images|error_main_missing
/breed/notabreed/images/random|error_main_missing
/breed/notabreed/images/random/3|error_main_missing
/breed/notabreed/list|error_main_missing
/breed/notabreed/list/random|error_main_missing
/breed/notabreed/list/random/3|error_main_missing
/breed/hound1/images|error_main_missing
/breed/hound1/afghan/images|error_main_missing
/breed/hound/notasub|error_not_found
/breed/hound/notasub/images|error_sub_missing
/breed/hound/notasub/images/random|error_sub_missing
/breed/hound/notasub/images/random/3|error_sub_missing
/breed/hound/afghan1/images|error_sub_missing
/breed/notabreed/afghan/images|error_sub_missing
/breed/notabreed/afghan/images/random|error_sub_missing
/breed/beagle/list/random|error_no_sub_breeds
/breed/beagle/list/random/3|error_no_sub_breeds
EOF
)

PASS=0
FAIL=0

while IFS='|' read -r path mode; do
  [[ -z "${path}" ]] && continue

  live_file=$(/usr/bin/mktemp)
  local_file=$(/usr/bin/mktemp)
  live_headers=$(/usr/bin/mktemp)
  local_headers=$(/usr/bin/mktemp)
  image_file=$(/usr/bin/mktemp)

  live_code=$(/usr/bin/curl -sS -D "${live_headers}" -o "${live_file}" -w "%{http_code}" "${LIVE_BASE}${path}")
  local_code=$(/usr/bin/curl -sS -D "${local_headers}" -o "${local_file}" -w "%{http_code}" "${LOCAL_BASE}${path}")

  if /usr/bin/python3 - "${path}" "${mode}" "${live_code}" "${local_code}" "${live_file}" "${local_file}" \
    "${live_headers}" "${local_headers}" "${image_file}" <<'PY'
import json
import sys

(path, mode, live_code, local_code, live_file, local_file,
 live_headers_file, local_headers_file, image_file) = sys.argv[1:10]

with open(live_file, "r", encoding="utf-8") as f:
    live = json.load(f)
with open(local_file, "r", encoding="utf-8") as f:
    local = json.load(f)

def read_headers(name):
    values = {}
    with open(name, "r", encoding="utf-8") as f:
        for line in f.read().splitlines()[1:]:
            if ":" in line:
                key, value = line.split(":", 1)
                values[key.strip().lower()] = value.strip()
    return values

def fail(msg):
    print(f"FAIL {path} :: {msg}")
    sys.exit(1)

def ok(msg):
    print(f"OK   {path} :: {msg}")
    sys.exit(0)

def check_image(message):
    """Saves one image URL for the shell to fetch, if the message has any."""
    url = message[0] if isinstance(message, list) and message else message
    if isinstance(url, str) and url.startswith("https://images.dog.ceo/"):
        with open(image_file, "w", encoding="utf-8") as f:
            f.write(url)

if live_code != local_code:
    fail(f"http code live={live_code} local={local_code}")

# Headers set by the API itself. CORS headers are added by nginx in front of
# the live API, so a local server never sends them and they are not compared.
live_headers = read_headers(live_headers_file)
local_headers = read_headers(local_headers_file)
for header in ("content-type", "cache-control", "x-content-type-options"):
    if live_headers.get(header) != local_headers.get(header):
        fail(f"{header} live={live_headers.get(header)!r} local={local_headers.get(header)!r}")

if mode in ("shape_string", "pembroke_image"):
    if live.get("status") != local.get("status"):
        fail("status field mismatch")
    if not isinstance(local.get("message"), str):
        fail("local message is not string")
    if mode == "pembroke_image" and "/breeds/pembroke/" not in local["message"]:
        fail(f"local message is not a pembroke image: {local['message']}")
    check_image(local["message"])
    ok("string shape matched")

if mode == "shape_array":
    if live.get("status") != local.get("status"):
        fail("status field mismatch")
    if not isinstance(local.get("message"), list):
        fail("local message is not array")
    if not isinstance(live.get("message"), list):
        fail("live message is not array")
    if len(local.get("message")) != len(live.get("message")):
        fail(f"array length mismatch live={len(live.get('message'))} local={len(local.get('message'))}")
    check_image(local["message"])
    ok("array shape and length matched")

if mode == "shape_object":
    if live.get("status") != local.get("status"):
        fail("status field mismatch")
    if not isinstance(local.get("message"), dict):
        fail("local message is not object")
    if not isinstance(live.get("message"), dict):
        fail("live message is not object")
    if len(local.get("message")) != len(live.get("message")):
        fail(f"object entry count mismatch live={len(live.get('message'))} local={len(local.get('message'))}")
    ok("object shape and count matched")

# /stats values (uptime, hit counts) always differ, so only the shape is
# compared: every key live has must be in local too, with the same type, and
# objects must have at least live's keys. Local may have more, so a new stats
# field passes here (and in CI and the pre-deploy checks) before it is deployed;
# a field that disappeared fails.
if mode == "shape_stats":
    def shape(body):
        message = body.get("message")
        if body.get("status") != "success" or not isinstance(message, dict):
            return None
        found = {
            key: sorted(value) if isinstance(value, dict) else type(value).__name__
            for key, value in message.items()
        }
        # Memory is read from /proc, so a local server reports it only on
        # Linux (as in CI and production), not on a Mac.
        if not sys.platform.startswith("linux"):
            found.pop("memory", None)
        return found
    if shape(local) is None:
        fail(f"local is not a successful stats response: {local}")
    local_shape, live_shape = shape(local), shape(live) or {}
    for key, live_value in live_shape.items():
        local_value = local_shape.get(key)
        if isinstance(live_value, list) and isinstance(local_value, list):
            missing = sorted(set(live_value) - set(local_value))
            if missing:
                fail(f"stats {key} lacks {missing} that live has")
        elif local_value != live_value:
            fail(f"stats {key} differs live={live_value!r} local={local_value!r}")
    added = sorted(set(local_shape) - set(live_shape))
    ok("stats shape matched" + (f" (new, not on live yet: {', '.join(added)})" if added else ""))

# Paths with no route, compared exactly on both sides.
if mode == "error_generic":
    expected = {"status": "error", "message": "Not found", "code": 404}
    if local != expected:
        fail(f"local error payload mismatch expected={expected} local={local}")
    if live != expected:
        fail(f"live payload changed from expected={expected} live={live}")
    ok("generic 404 payload matched exactly")

error_map = {
    "error_main_missing": "Breed not found (main breed does not exist)",
    "error_sub_missing": "Breed not found (sub breed does not exist)",
    "error_no_sub_breeds": "Breed not found (no sub breeds exist for this main breed)",
}

# The removed breed info routes (/breed/{breed} and /breed/{breed}/{sub_breed})
# now get the generic 404. Only the local payload is checked exactly; live need
# only answer 404 (checked above), because live keeps the old info messages
# until the removal is deployed, and an exact live check would block that
# deploy. Once it is deployed, these can become error_generic.
if mode == "error_not_found":
    expected = {"status": "error", "message": "Not found", "code": 404}
    if local != expected:
        fail(f"local error payload mismatch expected={expected} local={local}")
    ok("generic 404 payload matched (live status only)")

if mode in error_map:
    expected = {
        "status": "error",
        "message": error_map[mode],
        "code": 404,
    }
    if local != expected:
        fail(f"local error payload mismatch expected={expected} local={local}")
    if live != expected:
        fail(f"live payload changed from expected={expected} live={live}")
    ok("error payload matched exactly")

fail(f"unknown mode {mode}")
PY
  then
    image_url=$(/bin/cat "${image_file}")
    if [[ -n "${image_url}" ]]; then
      image_code=$(/usr/bin/curl -sS -o /dev/null -I -w "%{http_code}" "${image_url}" || true)
      if [[ "${image_code}" == "200" ]]; then
        PASS=$((PASS + 1))
      else
        echo "FAIL ${path} :: image ${image_url} returned HTTP ${image_code}"
        FAIL=$((FAIL + 1))
      fi
    else
      PASS=$((PASS + 1))
    fi
  else
    FAIL=$((FAIL + 1))
  fi

  /bin/rm -f "${live_file}" "${local_file}" "${live_headers}" "${local_headers}" "${image_file}"
done <<< "${TESTS}"

echo
if [[ "${FAIL}" -eq 0 ]]; then
  echo "Parity check passed: ${PASS} passed, ${FAIL} failed"
  exit 0
fi

echo "Parity check failed: ${PASS} passed, ${FAIL} failed"
exit 1
