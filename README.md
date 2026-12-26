# dog-ceo-api-rust

[![CI](https://github.com/ElliottLandsborough/dog-ceo-api-rust/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/ElliottLandsborough/dog-ceo-api-rust/actions/workflows/ci.yml)
[![codecov](https://codecov.io/gh/ElliottLandsborough/dog-ceo-api-rust/branch/main/graph/badge.svg)](https://codecov.io/gh/ElliottLandsborough/dog-ceo-api-rust)
[![Codacy Badge](https://app.codacy.com/project/badge/Grade/ecdc0aa30d844e0b9c68a62cb93d9d8e)](https://app.codacy.com/gh/ElliottLandsborough/dog-ceo-api-rust/dashboard?utm_source=gh&utm_medium=referral&utm_content=&utm_campaign=Badge_grade)

## Support

[Buy me a dog treat](https://paypal.me/elliottlan)

Run all commands from:
`/Users/elliott/projects/dog-ceo-api-rust`

## Multi-Breed Sub-Breed Endpoint

`GET /breeds/list/subbreeds` returns the sub-breed list for each requested main
breed. Pass breeds as repeated query parameters:

```bash
curl --get \
  --data-urlencode 'breeds=bulldog' \
  --data-urlencode 'breeds=retriever' \
  'https://dog.ceo/api/breeds/list/subbreeds'
```

The JSON response maps each breed name to its sub-breed array. Breeds without
sub-breeds have an empty array. Missing or empty breed values return `400`;
invalid or unknown breed names return `404`. Requests are limited to 256 breed
values and a 32 KiB query string.
Invalid or unknown breed errors use a fixed message and include an
`invalid_breed` field with the rejected value as sent, percent-encoded:
letters, digits and `-` `.` `_` `~` stay as they are, and every other byte
becomes `%XX` (so `pug dog` is `pug%20dog`). Letter case is kept, and
surrounding whitespace is trimmed first. The field is at most 50 characters and
is only cut between whole characters, never mid-escape. Other errors omit this
field.

Example response:

```json
{
  "message": {
    "bulldog": ["boston", "english", "french"],
    "beagle": []
  },
  "status": "success"
}
```

## Stats Endpoint

`GET /stats` (`https://dog.ceo/api/stats`) reports the version, uptime,
resident memory (Linux only), how many images and breeds are loaded, and hit
counts since the process started. `endpoints` lists every route pattern (such
as `/breed/{breed}/images`) with its hit count, busiest first, and `statuses`
splits each count by exact status code. `requests.by_code` totals those codes
across endpoints. Requests that match no route are counted under
`(unmatched)`. Counts are held in memory and
reset on every restart or deploy.

The page is public, so it never shows anything a client sent: no paths, query
strings, breed names as typed, user agents or IP addresses. Everything is
counted against fixed labels defined in the code, which also keeps its memory
use fixed.

### Build

`build.git_commit` is the commit the running binary was built from, and
`build.built_at_unix` when it was built. The Docker image has no `.git`
folder, so `make build-runtime-image` passes the commit in as the `GIT_COMMIT`
build argument; other builds read it from git (the commit `HEAD` points at,
without uncommitted changes). `make verify-remote` checks that production runs
the local `HEAD` after a deploy.

### Why requests got a 404

`not_found.total` counts every 404 and `not_found.by_reason` splits them by
reason. Each endpoint also has `not_found_reasons`, left out when it has no
404s. The reasons are:

| Reason | Meaning |
| --- | --- |
| `main_breed_invalid` | The breed name is not 1 to 64 letters, such as `german-shepherd` |
| `main_breed_unknown` | A well-formed breed name that does not exist. On sub-breed routes the body still says "sub breed does not exist"; this records the real cause |
| `sub_breed_invalid` | The sub-breed name is not 1 to 64 letters |
| `sub_breed_unknown` | The breed exists but has no such sub-breed |
| `no_sub_breeds` | A random sub-breed was asked for, but the breed has none |

Requests that match no route are classified from the shape of the path, under
`(unmatched)`:

| Reason | Meaning |
| --- | --- |
| `root_path` | `/api/` itself |
| `doubled_slash` | The path contains `//` |
| `scanner_probe` | Looking for files such as `.env`, `.git`, `wp-admin` or `.php` |
| `image_file` | An image (`.jpg`, `/img/`…) asked for from the API instead of images.dog.ceo |
| `trailing_slash` | A route with `/` added at the end |
| `wrong_letter_case` | A route's fixed words in the wrong case, such as `/Breeds/list` (breed names in any case work) |
| `api_prefix_repeated` | `/api/api/…` |
| `removed_breed_info_route` | `/breed/{breed}` or `/breed/{breed}/{sub_breed}`, which were removed |
| `unknown_breeds_image_path` | Another path under `/breeds/image/`, such as `/breeds/image/<random words>` |
| `unknown_breeds_list_path` | Another path under `/breeds/list/` |
| `unknown_breed_path` | Another path under `/breed/` |
| `other_path` | Anything else |

### Breeds that missing names looked like

`not_found.breed_near_misses` lists the real breeds that missing breed names
most likely meant, most requested first, such as
`{"looked_like": "german/shepherd", "requests": 5448}` for requests to
`/breed/germanshepherd/...`. Only breed paths from the manifest appear, never a
name as it was sent. Names that look like no breed are counted in
`not_found.unrecognised_breed_names`.

A name is matched in this order (see [src/near_miss.rs](src/near_miss.rs)),
ignoring letter case and the separators `-`, `_` and space:

1. Another way of writing a breed: its name, its sub-breed alone (`basset`), or
   the two run together either way round (`germanshepherd`, `bloodhound`).
   Sub-breeds that belong to more than one breed (`english`) are not guessed.
2. The single closest of those within one typo (names up to 5 letters) or two
   (`leonberger` → `leonberg`).
3. The longest breed name of 4 or more letters inside it (`siberianhusky` →
   `husky`).

On sub-breed routes the pair is also tried swapped (`bichon/frise` →
`frise/bichon`), run together (`terrier/bull` → `bullterrier`), and with a
typo in one half (`hound/afgan`). If none of that works, the sub-breed's name
alone, then the breed's, are tried as exact names only (`spaniel/springer` →
`springer`). These rules are a best guess for spotting common mistakes, not a
promise of what the client meant.

### Recent traffic

`recent` shows requests per minute over the last hour, across all routes, so a
spike or a burst of errors shows up without waiting for the nginx logs:

| Field | Meaning |
| --- | --- |
| `per_minute` | Each complete minute of the last 60, oldest first, as `minute_start_unix` (Unix seconds), `requests`, `client_errors` (4xx) and `server_errors` (5xx). Minutes before the process started are left out, so the list is shorter just after a deploy. |
| `current_minute` | The same counts for the minute in progress, so far. |
| `last_5_minutes`, `last_60_minutes` | Totals over the last 5 and 60 complete minutes, with how many `minutes` were counted and the average `requests_per_second`. |

The counters use a fixed 61-slot ring per count (see
[src/stats.rs](src/stats.rs)), so memory does not grow with traffic, and like
everything else here they start from zero when the process restarts.

### Speed per route

Each entry in `endpoints` that has hits also has `latency`: how long that route
took to answer, from the request reaching the router to the response being
ready (server work only, not the network). Times are counted in eight wide
buckets, fastest first: `under_100us`, `100us_to_250us`, `250us_to_1ms`,
`1_to_5ms`, `5_to_25ms`, `25_to_100ms`, `100_to_500ms` and `500ms_and_over`
(`us` is microseconds). Nearly every response takes well under a
millisecond, so that range is split in three to tell routes apart.

```json
"latency": {
  "median": "under_100us",
  "p95": "100us_to_250us",
  "buckets": {"under_100us": 8840, "100us_to_250us": 512, "250us_to_1ms": 61, "1_to_5ms": 3,
              "5_to_25ms": 0, "25_to_100ms": 0, "100_to_500ms": 0, "500ms_and_over": 0}
}
```

`median` and `p95` name the bucket that the middle response and the 95th
percentile response fell in (nearest rank). Exact timings are never shown, so
the page cannot be used to tell what the server did with a particular request.

## Health Report

[HEALTH.md](HEALTH.md) records how the API was used and where its errors came
from over nine days of nginx logs (16 to 25 December 2026): requests per day,
status codes, hits and 404s per endpoint, the clients and bots behind the
biggest error counts, missing breed names, server errors and security probes.
It is a snapshot to compare later reports against. The scripts that produced
it are in [tools/log-analysis/](tools/log-analysis/).

## Dev Flow

This is the local development loop for code and quick checks.

1. Check and test Rust code.
```bash
make check
make test
```

The public API and image headers can be checked independently with:
```bash
make headers
```

The API and image server send `X-Content-Type-Options: nosniff` on their
responses, including errors.

The checks are grouped into two targets, which CI runs on every push and
`make deploy-to-production` runs again before deploying:
```bash
make checks-code   # cargo check and cargo test
make checks-live   # make headers, make parity-start, make compare-subbreed-outputs
```
Add a new check to one of these (or to the scripts they run) and it runs in
both places.

2. Run the app locally (non-containerized).
```bash
make run
```

3. Optional parity checks.
```bash
make parity
make parity-start
```
These compare every route with the live API: status codes, response shapes,
exact error messages, and the `Content-Type`, `Cache-Control` and
`X-Content-Type-Options` headers. For image routes they also fetch one returned
image URL to check it exists on the image server.

4. Build runtime container locally for inspection/testing.
```bash
make build-runtime-image
```
This also refreshes `manifest.nul` from the prepared image set used to build
the runtime container, keeping local tests aligned with the deployment image
set. If that changes the file, commit and push it so CI tests it;
`make deploy-to-production` stops if the refreshed manifest differs from the
committed one.

5. Optional local static image build and local logs.
```bash
make build-static-image
make remote-logs-static
```

## Prod Flow

This is the production deployment path currently used by `deploy-to-production`.

1. Ensure image data repo is present (first time or refresh).
```bash
make fetch-images
# or
make refresh-images
```

2. Log into the registry (example).
```bash
docker login https://lhr.vultrcr.com/dogceo -u <username> -p <token>
```

3. Build and push prepared images artifact (multi-arch under `:latest`).
```bash
make push-prepared-images
```

4. Deploy runtime app to remote host, once CI has passed on the commit.
```bash
make deploy-to-production
```

Production deployment first runs `make pre-deploy`:

1. `require-clean-and-pushed`: stops if there are uncommitted or untracked
   files, or if `HEAD` is not exactly the commit on its upstream branch, so the
   deployed code is the code CI ran on.
2. `checks-code` and `checks-live`: the same checks CI runs.

Then it builds the `linux/amd64` image for x86-64-v3 and saves it to a tar file.
If building refreshed `manifest.nul` to something other than the committed
version, it stops there (see step 4 of the dev flow). Otherwise it runs
[scripts/deploy.sh](scripts/deploy.sh), which:

1. Copies the image to `~/dog-ceo-api-rust` on the server.
2. Loads it into Podman and writes `~/.config/containers/systemd/dog-ceo-api-rust.container`.
   This is a [Quadlet](https://docs.podman.io/en/latest/markdown/podman-systemd.unit.5.html)
   file: Podman turns it into a systemd service, `dog-ceo-api-rust.service`, which
   starts at boot and restarts the container if it stops. The server needs
   lingering enabled for the deploy user (`loginctl enable-linger deploy`) so its
   services run without a login.
3. Restarts the service with the new image.
4. Removes the previous image, which loading the new one leaves without a name.

Finally it runs `make verify-remote`, which checks the live API with
[tools/scripts/verify_production.sh](tools/scripts/verify_production.sh) and
`make headers`, retrying for about 30 seconds while the container starts:

- `/api/stats` shows a process started in the last 15 minutes, so the new
  container is the one answering.
- The API loaded as many images as the local `manifest.nul` lists.
- `/api/stats` shows `build.git_commit` equal to the local `HEAD`, the commit
  that was deployed.
- Every route answers with the expected status and shape, including the main
  error messages.
- `HEAD` answers 200, `OPTIONS` 204 and `POST` 405.
- A returned image URL exists, and the public JSON and image headers are right.

`make verify-remote` can be run on its own after a deploy; long after one, use
`MAX_AGE_SECONDS= make verify-remote` to skip the process age check, and
`EXPECTED_COMMIT=` to skip the commit check (for example after committing
something new that is not deployed yet).

The container runs read-only as a non-root user, with a 64 MB `/tmp`. On the
server, `systemctl --user status dog-ceo-api-rust` shows the service.

5. Check remote logs.
```bash
make remote-logs
```

## Breed Classifier

`make breed-check` runs three image models over `tempimages/` and builds a report
of images that may be in the wrong breed folder or may not show a dog. See
[CLASSIFY.md](CLASSIFY.md) for setup, review and applying the fixes.

## R2 Sync (Separate From Deploy)

R2 upload is a separate command flow.

```bash
AWS_ACCESS_KEY_ID=... AWS_SECRET_ACCESS_KEY=... make deploy-to-r2 \
  R2_ENDPOINT_URL=https://ACCOUNT_ID.r2.cloudflarestorage.com \
  R2_BUCKET=BUCKET_NAME
```

The default `R2_PREFIX` is `breeds`. A non-empty prefix is required because sync uses `--delete`.

## Key Variables

1. `PREPARED_IMAGES_IMAGE`
Default: `lhr.vultrcr.com/dogceo/dog-ceo-images-prep:latest`

2. `PREPARED_IMAGE_PLATFORMS`
Default: `linux/amd64,linux/arm64`

3. `DEPLOY_HOST`
Default: `tango-delta-001-deploy`. An SSH alias from `~/.ssh/config`, which
supplies the address, user and key of the server `deploy-to-production` uses.

4. `DEPLOY_PORT`
Default: `10081`. The port on the server the API listens on. Any free port works,
as long as the load balancer's nginx config for dog.ceo forwards to it. Inside
the container the API always listens on 3000.

5. `REMOTE_PLATFORM`
Default: `linux/amd64`

6. `LOCAL_PLATFORM`
Default: `linux/arm64`

[![dog.ceo](https://badge.uptimerobot.com/psp/b32358a0a8b111f3e775ba869029db53.svg?style=logo&theme=dark)](https://stats.uptimerobot.com/70H4CPut5F?utm_source=status_badge&utm_medium=referral)
