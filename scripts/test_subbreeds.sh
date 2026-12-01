#!/usr/bin/env bash
# Bad-input tests for the multi-breed sub-breeds endpoint.
#
# Usage:
#   ./test_subbreeds.sh [base_url]
#       Print the results (default base_url: https://dog.ceo).
#
#   SNAPSHOT=tests/snapshots/subbreeds.txt ./test_subbreeds.sh [base_url]
#       Compare the results with a saved snapshot. Exits 1 and prints a diff
#       if anything changed, or 2 if the server could not be reached.
#
#   UPDATE=1 SNAPSHOT=tests/snapshots/subbreeds.txt ./test_subbreeds.sh [base_url]
#       Save the current results as the new snapshot.
#
#   API_PREFIX    Path prefix before /breeds/... (default "/api", as on dog.ceo).
#                 Use API_PREFIX= when testing the Rust server directly.
#
# Output is kept deterministic so snapshots only change when behaviour does:
# no colours, volatile headers (date, cf-ray, ...) are dropped, HTML error pages
# are reduced to their <title>, and the "every breed" test prints a summary.

BASE="${1:-https://dog.ceo}"
API="$BASE${API_PREFIX-/api}"
URL="$API/breeds/list/subbreeds"

# With PROGRESS=1, each test name is also printed to stderr as it starts, so you
# can watch progress even when stdout is redirected to a file.
hr() {
  printf '\n=== %s ===\n' "$1"
  if [ "${PROGRESS:-0}" = "1" ]; then printf '%s\n' "$1" >&2; fi
}

# Prints a response body in a stable form.
print_body() {
  local body="$1"
  if [ -z "$body" ]; then
    echo "(empty body)"
  elif printf '%s' "$body" | jq . >/dev/null 2>&1; then
    printf '%s' "$body" | jq .
  elif title=$(printf '%s' "$body" | tr -d '\r\n' | grep -o '<title>[^<]*</title>' | head -n 1) && [ -n "$title" ]; then
    echo "(HTML) $title"
  else
    echo "(not JSON)"
    printf '%s' "$body" | head -c 300
    echo
  fi
}

# show <label> <curl args...>  -> runs curl, prints status + body
show() {
  local label="$1"; shift
  hr "$label"
  local out code body
  out=$(curl -s -m 15 -w '\n%{http_code}' "$@")
  code="${out##*$'\n'}"
  body="${out%$'\n'*}"
  echo "HTTP $code"
  print_body "$body"
}

# head_check <label> <url> -> HEAD request, prints status + stable headers only
head_check() {
  hr "$1"
  local headers
  headers=$(curl -s -m 15 -I "$2" | tr -d '\r')
  echo "HTTP $(printf '%s\n' "$headers" | head -n 1 | awk '{print $2}')"
  printf '%s\n' "$headers" \
    | grep -iE '^(content-type|cache-control|x-content-type-options|access-control-allow-origin|access-control-allow-methods):' \
    | awk -F': ' '{print tolower($1) ": " $2}' \
    | sort
}

# every_breed -> requests every breed at once and checks the result matches
# /breeds/list/all, printing a summary so new breeds don't change the snapshot.
every_breed() {
  hr "Every breed at once"
  local all query out code body same
  all=$(curl -s -m 15 "$API/breeds/list/all" | jq -S .message 2>/dev/null)
  query=$(printf '%s' "$all" | jq -r 'keys[] | "breeds=\(.)"' 2>/dev/null | paste -sd '&' -)
  out=$(curl -s -m 15 -w '\n%{http_code}' --globoff "$URL?$query")
  code="${out##*$'\n'}"
  body="${out%$'\n'*}"
  echo "HTTP $code"
  same=$(jq -n --argjson a "${all:-null}" --argjson b "$(printf '%s' "$body" | jq -S .message 2>/dev/null || echo null)" '$a == $b and $a != null' 2>/dev/null)
  if [ "$same" = "true" ]; then
    echo "matches /breeds/list/all"
  else
    echo "DIFFERS from /breeds/list/all"
  fi
}

# enc <value...> -> GET with each value url-encoded as breeds=<value>
enc() {
  local label="$1"; shift
  local args=()
  for v in "$@"; do args+=(--data-urlencode "breeds=$v"); done
  show "$label" --get "${args[@]}" "$URL"
}

# raw <label> <query string> -> sent exactly as written (no encoding by curl)
raw() { show "$1" --globoff "$URL?$2"; }

run_tests() {
######## Baseline ########
enc "Baseline: three valid breeds"      bulldog retriever terrier
enc "Single valid breed"                bulldog
enc "Breed with no sub-breeds"          pug
enc "Sub-breed name used as breed"      boston

######## Missing / empty ########
show "No query string at all"           "$URL"
raw  "Param with empty value"           "breeds="
raw  "Param with no equals sign"        "breeds"
raw  "Just a question mark"             ""
raw  "Empty mixed with valid"           "breeds=&breeds=bulldog&breeds="
raw  "Only ampersands"                  "&&&"

######## Unknown / casing / whitespace ########
enc "Unknown breed"                     notadog
enc "Valid + unknown mixed"             bulldog notadog
enc "Uppercase"                         BULLDOG
enc "Mixed case"                        BuLlDoG
enc "Single space"                      " "
enc "Leading/trailing spaces"           "  bulldog  "
enc "Tab and newline"                   $'\tbulldog\n'
enc "Duplicate breed"                   bulldog bulldog bulldog

######## Alternate param shapes ########
raw  "Comma-separated in one value"     "breeds=bulldog,retriever"
raw  "PHP-style array"                  "breeds[]=bulldog&breeds[]=retriever"
raw  "Indexed array"                    "breeds[0]=bulldog&breeds[1]=retriever"
raw  "Keyed array"                      "breeds[foo]=bulldog"
raw  "Singular param name"              "breed=bulldog"
raw  "Wrong case param name"            "Breeds=bulldog"
raw  "Plus as space"                    "breeds=bull+dog"
raw  "JSON array as value"              'breeds=["bulldog","terrier"]'
raw  "Extra unrelated params"           "breeds=bulldog&foo=bar&__proto__=x"

######## Special / non-alphanumeric chars ########
enc "Punctuation soup"                  '!@#$%^&*()_+-={}|:"<>?~`'
enc "Single quote (SQL-ish)"            "bulldog' OR '1'='1"
enc "SQL injection"                     "bulldog'; DROP TABLE breeds;--"
enc "HTML/XSS"                          '<script>alert(1)</script>'
enc "Template / log4shell style"        '${jndi:ldap://x}{{7*7}}'
enc "Path traversal"                    '../../../../etc/passwd'
enc "Windows path traversal"            '..\..\..\windows\win.ini'
enc "Backslashes"                       '\\\\'
enc "Semicolon / pipe / backtick"       'bulldog;ls|id`whoami`'
enc "Ampersand inside value"            'bull&dog'
enc "Equals inside value"               'bull=dog'
enc "Hash inside value"                 'bull#dog'
enc "Slash inside value"                'bulldog/english'
enc "Numbers"                           12345
enc "Negative / float"                  -1 3.14
enc "Literal null/undefined/true"       null undefined true NaN

######## Unicode weirdness ########
enc "Emoji"                             '🐶🐕'
enc "Accented"                          'bulldög'
enc "Cyrillic homoglyph (o is U+043E)"  'bulldоg'
enc "Zero-width space inside"           $'bull​dog'
enc "Right-to-left override"            $'‮bulldog'
enc "Combining characters (zalgo)"      $'b́̂̃ulldog'
enc "Full-width letters"                'ｂｕｌｌｄｏｇ'
enc "CJK"                               '犬'
enc "BOM prefix"                        $'﻿bulldog'

######## Encoding abuse (sent raw) ########
raw  "Null byte"                        "breeds=bull%00dog"
raw  "CRLF injection"                   "breeds=bulldog%0d%0aX-Injected:%20yes"
raw  "Double-encoded"                   "breeds=bull%2564og"
raw  "Malformed percent (%zz)"          "breeds=bull%zzdog"
raw  "Trailing lone percent"            "breeds=bulldog%"
raw  "Invalid UTF-8 bytes"              "breeds=%ff%fe%fd"
raw  "Overlong UTF-8 slash"             "breeds=%c0%af"
raw  "Encoded param name"               "%62reeds=bulldog"

######## Size / volume ########
enc "Very long value (10k chars)"       "$(printf 'a%.0s' {1..10000})"
LONGQ=$(for i in $(seq 1 500); do printf 'breeds=bulldog&'; done)
raw  "500 repeated params"              "${LONGQ%&}"
every_breed

######## HTTP-level ########
show "POST instead of GET"              -X POST --data-urlencode "breeds=bulldog" "$URL"
head_check "HEAD request"               "$URL?breeds=bulldog"
show "OPTIONS request"                  -X OPTIONS "$URL?breeds=bulldog"
show "Trailing slash on path"           "$URL/?breeds=bulldog"
show "Uppercase path"                   "$BASE/api/BREEDS/LIST/SUBBREEDS?breeds=bulldog"
show "Accept: text/xml"                 -H "Accept: text/xml" "$URL?breeds=bulldog"
show "Fragment in URL"                  "$URL?breeds=bulldog#terrier"
}

######## Main ########
if [ -z "${SNAPSHOT:-}" ]; then
  run_tests
  exit 0
fi

actual=$(mktemp)
trap 'rm -f "$actual"' EXIT
run_tests > "$actual"

if grep -q '^HTTP 000$' "$actual"; then
  echo "Could not reach $BASE (some requests got no response). Is the server running?" >&2
  exit 2
fi

if [ "${UPDATE:-0}" = "1" ]; then
  mkdir -p "$(dirname "$SNAPSHOT")"
  cp "$actual" "$SNAPSHOT"
  echo "Snapshot updated: $SNAPSHOT"
  exit 0
fi

if [ ! -f "$SNAPSHOT" ]; then
  echo "Snapshot $SNAPSHOT does not exist. Create it with UPDATE=1." >&2
  exit 1
fi

if diff -u --label "expected ($SNAPSHOT)" --label "actual" "$SNAPSHOT" "$actual"; then
  echo "No changes: output matches $SNAPSHOT"
else
  echo >&2
  echo "Output differs from $SNAPSHOT (diff above)." >&2
  echo "If the change is intended, run with UPDATE=1 and commit the new snapshot." >&2
  exit 1
fi
