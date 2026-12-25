#!/usr/bin/env bash
# Checks the live API after a deploy. Run by `make verify-remote`, which
# `make deploy-to-production` runs once the new container is started.
#
# Usage:
#   ./verify_production.sh [public_url]      default: https://dog.ceo
#
# Checks, in order:
#   1. /api/stats answers (retrying while the new container starts).
#   2. The API process started at most MAX_AGE_SECONDS ago, so the new
#      container is the one answering, not the old one.
#   3. The number of images it loaded matches the local manifest.nul, which
#      `make build-runtime-image` refreshes from the image set it builds with.
#   4. Every route answers with the expected status and shape.
#   5. HEAD, OPTIONS and POST behave as nginx and the API should.
#   6. A returned image URL exists on the image server.
#
# Environment:
#   MAX_AGE_SECONDS  how recently the process must have started (default 900).
#                    Set MAX_AGE_SECONDS= to skip, e.g. long after a deploy.
#   MANIFEST         manifest to count images in (default manifest.nul in the
#                    repo root). Skipped if the file does not exist.
#   RETRIES, RETRY_DELAY  how long to wait for the API (default 10 x 3 s).
#
# Exit codes: 0 = all passed, 1 = a check failed.

set -euo pipefail

PUBLIC_URL="${1:-https://dog.ceo}"
API="${PUBLIC_URL}/api"
MAX_AGE_SECONDS="${MAX_AGE_SECONDS-900}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
MANIFEST="${MANIFEST:-${ROOT}/manifest.nul}"
RETRIES="${RETRIES:-10}"
RETRY_DELAY="${RETRY_DELAY:-3}"

for command in curl python3; do
  if ! command -v "${command}" >/dev/null 2>&1; then
    echo "Missing required command: ${command}" >&2
    exit 2
  fi
done

TEMP_DIR="$(mktemp -d)"
trap 'rm -rf "${TEMP_DIR}"' EXIT

FAILED=0
pass() { echo "OK   $*"; }
fail() { echo "FAIL $*"; FAILED=1; }

# 1. Wait for the API.
stats_file="${TEMP_DIR}/stats.json"
if ! curl -fsS -o "${stats_file}" --retry "${RETRIES}" --retry-delay "${RETRY_DELAY}" \
  --retry-all-errors "${API}/stats"; then
  echo "FAIL ${API}/stats did not answer" >&2
  exit 1
fi
pass "${API}/stats answers"

# 2 and 3. The process is new and loaded the expected images.
manifest_images=""
if [[ -f "${MANIFEST}" ]]; then
  manifest_images=$(tr '\0' '\n' < "${MANIFEST}" | grep -c . || true)
fi
if ! python3 - "${stats_file}" "${MAX_AGE_SECONDS}" "${manifest_images}" <<'PY'
import json
import sys
import time

stats_file, max_age, manifest_images = sys.argv[1:4]
message = json.load(open(stats_file, encoding="utf-8"))["message"]
failed = False

started = message["process_started_at_unix"]
age = int(time.time()) - started
if max_age:
    if age <= int(max_age):
        print(f"OK   API process started {age}s ago (version {message['version']})")
    else:
        print(f"FAIL API process started {age}s ago, more than {max_age}s: "
              "the old container may still be answering "
              "(set MAX_AGE_SECONDS= to skip this check)")
        failed = True
else:
    print(f"SKIP process age check (started {age}s ago)")

images = message["data"]["images"]
if manifest_images:
    if images == int(manifest_images):
        print(f"OK   API loaded {images} images, as in the local manifest")
    else:
        print(f"FAIL API loaded {images} images, the local manifest has {manifest_images}")
        failed = True
else:
    print(f"SKIP image count check (no local manifest; API loaded {images})")

sys.exit(1 if failed else 0)
PY
then
  FAILED=1
fi

# 4. Every route: path|status|expected
#    expected is string, array, object, or the exact error message.
ROUTES=$(cat <<'EOF'
/breeds/list/all|200|object
/breeds/list/all/random|200|object
/breeds/list/all/random/3|200|object
/breeds/list|200|array
/breeds/list/random|200|string
/breeds/list/random/3|200|array
/breeds/list/subbreeds?breeds=hound&breeds=beagle|200|object
/breeds/image/random|200|string
/breeds/image/random/3|200|array
/breed/hound/list|200|array
/breed/hound/list/random|200|string
/breed/hound/list/random/2|200|array
/breed/hound/images|200|array
/breed/hound/images/random|200|string
/breed/hound/images/random/3|200|array
/breed/hound/afghan/images|200|array
/breed/hound/afghan/images/random|200|string
/breed/hound/afghan/images/random/3|200|array
/breed/corgi/pembroke/images/random|200|string
/stats|200|object
/breeds/list/subbreeds|400|Query parameter 'breeds' is required and each value must be nonempty
/breed/notabreed/images|404|Breed not found (main breed does not exist)
/breed/hound/notasub/images|404|Breed not found (sub breed does not exist)
/breed/beagle/list/random|404|Breed not found (no sub breeds exist for this main breed)
/nope|404|Not found
EOF
)

while IFS='|' read -r path status expected; do
  [[ -z "${path}" ]] && continue
  body="${TEMP_DIR}/body.json"
  code=$(curl -sS -o "${body}" -w '%{http_code}' "${API}${path}" || echo 000)
  if [[ "${code}" != "${status}" ]]; then
    fail "${path}: HTTP ${code}, expected ${status}"
    continue
  fi
  if result=$(python3 - "${body}" "${expected}" <<'PY'
import json
import sys

body_file, expected = sys.argv[1:3]
try:
    body = json.load(open(body_file, encoding="utf-8"))
except ValueError:
    print("body is not JSON")
    sys.exit(1)
message = body.get("message")
types = {"string": str, "array": list, "object": dict}
if expected in types:
    if body.get("status") != "success" or not isinstance(message, types[expected]):
        print(f"expected a successful {expected}, got {json.dumps(body)[:200]}")
        sys.exit(1)
elif body.get("status") != "error" or message != expected:
    print(f"expected error {expected!r}, got {json.dumps(body)[:200]}")
    sys.exit(1)
PY
  ); then
    pass "${path}: HTTP ${code}, ${expected}"
  else
    fail "${path}: ${result}"
  fi
done <<< "${ROUTES}"

# 5. Methods. nginx answers OPTIONS and POST before the API sees them.
check_method() {
  local method="$1" expected="$2"
  local code
  if [[ "${method}" == "HEAD" ]]; then
    code=$(curl -sS -o /dev/null -I -w '%{http_code}' "${API}/breeds/list" || echo 000)
  else
    code=$(curl -sS -o /dev/null -X "${method}" -w '%{http_code}' "${API}/breeds/list" || echo 000)
  fi
  if [[ "${code}" == "${expected}" ]]; then
    pass "${method} /breeds/list: HTTP ${code}"
  else
    fail "${method} /breeds/list: HTTP ${code}, expected ${expected}"
  fi
}
check_method HEAD 200
check_method OPTIONS 204
check_method POST 405

# 6. A returned image exists.
image_url=$(curl -sS "${API}/breeds/image/random" \
  | python3 -c 'import json, sys; print(json.load(sys.stdin)["message"])' || true)
image_code=$(curl -sS -o /dev/null -I -w '%{http_code}' "${image_url}" 2>/dev/null || echo 000)
if [[ "${image_code}" == "200" ]]; then
  pass "image ${image_url}: HTTP 200"
else
  fail "image ${image_url}: HTTP ${image_code}"
fi

echo
if [[ "${FAILED}" -eq 0 ]]; then
  echo "Production check passed: ${API}"
  exit 0
fi
echo "Production check failed: ${API}"
exit 1
