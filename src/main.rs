mod manifest;
mod near_miss;
mod stats;

use ahash::AHashMap;
use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{MatchedPath, Path, Request, State},
    http::{
        HeaderValue, StatusCode,
        header::{CACHE_CONTROL, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS},
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{MethodRouter, get},
};
use hyper::server::conn::http1;
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    server::graceful::GracefulShutdown,
    service::TowerToHyperService,
};
use serde::Serialize;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

use manifest::{MAX_BREED_SEGMENT_LEN, parse_manifest_entry};
use near_miss::NearMisses;
use stats::{NotFoundReason, RequestStats, human_bytes, human_duration};

// musl's built-in allocator is slow under multi-threaded load, and every request allocates.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

type FastMap<K, V> = AHashMap<K, V>;
type UrlId = usize;

// Embedded at compile time. File is no longer needed at runtime.
const MANIFEST_BYTES: &[u8] = include_bytes!("../manifest.nul");
const DEFAULT_PORT: u16 = 3000;
const MAX_RANDOM_IMAGES_PER_REQUEST: usize = 1_000;
const MAX_MULTI_BREED_QUERY_BYTES: usize = 32 * 1024;
const MAX_MULTI_BREED_VALUES: usize = 256;
const MAX_INVALID_BREED_DISPLAY_LEN: usize = 50;
/// How long a client has to send a request's headers. The same timer runs while an
/// idle keep-alive connection waits for its next request, so it also closes those.
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(60);
/// How long shutdown waits for in-flight requests before exiting anyway.
const SHUTDOWN_GRACE_PERIOD: Duration = Duration::from_secs(10);
const INVALID_MULTI_BREED_MESSAGE: &str =
    "Breed not found (main breed does not exist or is invalid)";

#[derive(Debug, PartialEq, Eq)]
struct ManifestImage {
    url: String,
    breed: &'static str,
    sub_breed: Option<&'static str>,
}

/// Returns a reference to a uniformly selected item, or `None` for an empty slice.
fn pick_random_ref<T>(items: &[T]) -> Option<&T> {
    if items.is_empty() {
        None
    } else {
        Some(&items[fastrand::usize(..items.len())])
    }
}

/// Chooses a unique subset and randomizes its order.
fn choose_multiple_shuffled<I: IntoIterator>(source: I, amount: usize) -> Vec<I::Item> {
    let mut selected = fastrand::choose_multiple(source, amount);
    fastrand::shuffle(&mut selected);
    selected
}

/// Parses the NUL-delimited manifest embedded in the binary.
///
/// build.rs checks every entry of this same file with `parse_manifest_entry` and fails
/// the build on any error, so a panic here means the binary skipped that check.
fn parse_manifest(bytes: &'static [u8]) -> Vec<ManifestImage> {
    bytes
        .split(|b| *b == 0)
        .filter(|entry| !entry.is_empty())
        .map(|entry| {
            let entry = parse_manifest_entry(entry).unwrap_or_else(|error| {
                panic!(
                    "invalid manifest entry '{}': {error}",
                    String::from_utf8_lossy(entry)
                )
            });
            ManifestImage {
                url: to_public_url(entry.path),
                breed: entry.breed,
                sub_breed: entry.sub_breed,
            }
        })
        .collect()
}

struct AppState {
    urls: Vec<String>,
    breeds_lookup: FastMap<String, Vec<String>>,
    main_breeds: Vec<String>,
    breed_index: FastMap<String, usize>,
    main_breed_images: Vec<Vec<UrlId>>,
    sub_breed_images: FastMap<String, FastMap<String, Vec<UrlId>>>,
    list_all_breeds_json: Bytes,
    list_main_breeds_json: Bytes,
    /// Per-endpoint hit counts for `/stats`, kept in memory only.
    requests: RequestStats,
    /// Which real breeds missing breed names looked like, for `/stats`.
    near_misses: NearMisses,
}

/// Resolves a breed name to its nonempty image-ID list in shared storage.
fn get_breed_images<'a>(state: &'a AppState, breed: &str) -> Option<&'a [UrlId]> {
    state
        .breed_index
        .get(breed)
        .and_then(|&index| state.main_breed_images.get(index))
        .map(Vec::as_slice)
}

#[derive(Serialize)]
struct RandomImageResponse {
    message: String,
    status: &'static str,
}

#[derive(Serialize)]
struct RandomImageRefResponse<'a> {
    message: &'a str,
    status: &'static str,
}

#[derive(Serialize)]
struct RandomImagesPickedRefResponse<'a> {
    message: Vec<&'a str>,
    status: &'static str,
}

#[derive(Serialize)]
struct RandomImagesRefResponse<'a> {
    message: &'a [String],
    status: &'static str,
}

#[derive(Serialize)]
struct RandomImageRefsResponse<'a> {
    message: Vec<&'a str>,
    status: &'static str,
}

#[derive(Serialize)]
struct BreedMapRefResponse<'a> {
    message: BTreeMap<&'a str, &'a [String]>,
    status: &'static str,
}

#[derive(Serialize)]
struct SubBreedsByBreedResponse<'a> {
    message: BTreeMap<String, &'a [String]>,
    status: &'static str,
}

#[derive(Serialize)]
struct MultiBreedErrorResponse {
    status: &'static str,
    message: String,
    code: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    invalid_breed: Option<String>,
}

#[derive(Serialize)]
struct BreedListRefResponse<'a> {
    message: &'a BTreeMap<String, Vec<String>>,
    status: &'static str,
}

#[derive(Serialize)]
struct NotFoundWithCodeResponse {
    status: &'static str,
    message: &'static str,
    code: u16,
}

/// Returns one random image, choosing a breed uniformly before choosing its image.
///
/// Returns an internal-server-error response if the application has no breed images.
async fn random_image(
    State(state): State<Arc<AppState>>,
) -> Result<Response, (StatusCode, Json<RandomImageResponse>)> {
    let selected = pick_random_ref(&state.main_breed_images)
        .and_then(|images| pick_random_ref(images))
        .and_then(|&image_id| state.urls.get(image_id))
        .map(String::as_str);

    let Some(url) = selected else {
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(RandomImageResponse {
                message: "No images available".to_string(),
                status: "error",
            }),
        ));
    };

    Ok(Json(RandomImageRefResponse {
        message: url,
        status: "success",
    })
    .into_response())
}

/// Samples up to `count` unique image URLs with uniform choices among breeds that
/// still have unselected images, then shuffles the results to avoid breed grouping.
fn sample_breed_images<'a>(
    rng: &mut fastrand::Rng,
    breeds: &[Vec<UrlId>],
    urls: &'a [String],
    count: usize,
) -> Vec<&'a str> {
    let mut take = vec![0usize; breeds.len()];
    let mut open: Vec<usize> = (0..breeds.len())
        .filter(|&breed| !breeds[breed].is_empty())
        .collect();
    let mut picked = 0;

    while picked < count && !open.is_empty() {
        let open_index = rng.usize(..open.len());
        let breed = open[open_index];
        take[breed] += 1;
        picked += 1;
        if take[breed] == breeds[breed].len() {
            open.swap_remove(open_index);
        }
    }

    let mut selected = Vec::with_capacity(picked);
    for (images, &take_from_breed) in breeds.iter().zip(&take) {
        if take_from_breed > 0 {
            if take_from_breed == images.len() {
                selected.extend(images.iter().map(|&image_id| urls[image_id].as_str()));
            } else if take_from_breed == 1 {
                let index = rng.usize(..images.len());
                selected.push(urls[images[index]].as_str());
            } else {
                selected.extend(
                    rng.choose_multiple(images.iter().copied(), take_from_breed)
                        .into_iter()
                        .map(|image_id| urls[image_id].as_str()),
                );
            }
        }
    }
    rng.shuffle(&mut selected);
    selected
}

/// Returns a capped number of distinct random image URLs across breeds.
async fn random_images(Path(count): Path<String>, State(state): State<Arc<AppState>>) -> Response {
    let count = parse_count_or_default_one(&count);
    let capped = count
        .min(MAX_RANDOM_IMAGES_PER_REQUEST)
        .min(state.urls.len());
    let mut rng = fastrand::Rng::new();
    let urls = sample_breed_images(&mut rng, &state.main_breed_images, &state.urls, capped);

    Json(RandomImagesPickedRefResponse {
        message: urls,
        status: "success",
    })
    .into_response()
}

/// Returns the cached JSON list of every main breed and its sub-breeds.
async fn list_all_breeds(State(state): State<Arc<AppState>>) -> Response {
    cached_json_response(&state.list_all_breeds_json)
}

/// Returns the cached JSON list of main breeds.
async fn list_main_breeds(State(state): State<Arc<AppState>>) -> Response {
    cached_json_response(&state.list_main_breeds_json)
}

/// Lists sub-breeds for multiple main breeds.
///
/// Pass the array as repeated query parameters, e.g. `?breeds=bulldog&breeds=retriever`.
///
/// The route follows the `/breeds/list/...` collection endpoint namespace.
/// Requests are limited to 256 breed values and 32 KiB of total query data.
async fn list_multiple_sub_breeds(
    State(state): State<Arc<AppState>>,
    request: Request,
) -> Response {
    let breeds = match parse_multiple_breeds_query(request.uri().query()) {
        Ok(breeds) => breeds,
        Err(message) => {
            return multi_breed_error(StatusCode::BAD_REQUEST, message.to_string(), None)
                .into_response();
        }
    };
    if breeds.is_empty() || breeds.iter().any(Vec::is_empty) {
        return multi_breed_error(
            StatusCode::BAD_REQUEST,
            "Query parameter 'breeds' is required and each value must be nonempty".to_string(),
            None,
        )
        .into_response();
    }

    match collect_sub_breeds(&state.breeds_lookup, &state.near_misses, &breeds) {
        Ok(message) => Json(SubBreedsByBreedResponse {
            message,
            status: "success",
        })
        .into_response(),
        Err(error) => error,
    }
}

/// Reads repeated `breeds` values from a URL-encoded query string.
///
/// Values are returned as raw decoded bytes rather than `String`s, so a value that
/// is not valid UTF-8 can still be reported exactly as sent instead of as U+FFFD.
fn parse_multiple_breeds_query(query: Option<&str>) -> Result<Vec<Vec<u8>>, &'static str> {
    let Some(query) = query else {
        return Ok(Vec::new());
    };
    if query.len() > MAX_MULTI_BREED_QUERY_BYTES {
        return Err("The query string exceeds the 32768-byte limit");
    }

    let mut breeds = Vec::new();
    for pair in query.as_bytes().split(|&b| b == b'&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = match pair.iter().position(|&b| b == b'=') {
            Some(eq) => (&pair[..eq], &pair[eq + 1..]),
            None => (pair, &[][..]),
        };
        if percent_decode_form(key) != b"breeds" {
            continue;
        }
        if breeds.len() == MAX_MULTI_BREED_VALUES {
            return Err("A maximum of 256 breed values may be requested");
        }
        // Surrounding whitespace is ignored, like letter case. A whitespace-only
        // value becomes empty and is rejected as a 400 by the caller.
        breeds.push(trim_breed_value(percent_decode_form(value)));
    }

    Ok(breeds)
}

/// Decodes `application/x-www-form-urlencoded` bytes: `+` becomes a space and `%XX`
/// becomes the byte it names. A `%` not followed by two hex digits is kept literally,
/// matching `form_urlencoded`. Unlike `form_urlencoded`, invalid UTF-8 is preserved.
fn percent_decode_form(input: &[u8]) -> Vec<u8> {
    fn hex(b: u8) -> Option<u8> {
        (b as char).to_digit(16).map(|d| d as u8)
    }

    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        match input[i] {
            b'+' => out.push(b' '),
            b'%' => {
                if let (Some(hi), Some(lo)) = (
                    input.get(i + 1).copied().and_then(hex),
                    input.get(i + 2).copied().and_then(hex),
                ) {
                    out.push(hi << 4 | lo);
                    i += 3;
                    continue;
                }
                out.push(b'%');
            }
            b => out.push(b),
        }
        i += 1;
    }
    out
}

/// Trims surrounding whitespace: Unicode whitespace when the value is valid UTF-8,
/// ASCII whitespace otherwise.
fn trim_breed_value(value: Vec<u8>) -> Vec<u8> {
    match std::str::from_utf8(&value) {
        Ok(text) => text.trim().as_bytes().to_vec(),
        Err(_) => value.trim_ascii().to_vec(),
    }
}

/// Resolves each requested breed to its sub-breeds, failing the entire request on invalid input.
///
/// A breed that is invalid or does not exist is noted in `near_misses`.
fn collect_sub_breeds<'a>(
    breeds_lookup: &'a FastMap<String, Vec<String>>,
    near_misses: &NearMisses,
    breeds: &[Vec<u8>],
) -> Result<BTreeMap<String, &'a [String]>, Response> {
    let mut message = BTreeMap::new();

    for breed in breeds {
        let Some(normalized) = std::str::from_utf8(breed)
            .ok()
            .and_then(normalize_breed_segment)
        else {
            // Bytes that are not UTF-8 become U+FFFD, which counts as unrecognised.
            near_misses.record_name(&String::from_utf8_lossy(breed));
            return Err(invalid_breed_in_list(
                breed,
                NotFoundReason::MainBreedInvalid,
            ));
        };
        let Some(sub_breeds) = breeds_lookup.get(normalized.as_ref()) else {
            near_misses.record_name(&normalized);
            return Err(invalid_breed_in_list(
                breed,
                NotFoundReason::MainBreedUnknown,
            ));
        };

        message.insert(normalized.into_owned(), sub_breeds.as_slice());
    }

    Ok(message)
}

/// A multi-breed query error: its HTTP status and JSON body.
type MultiBreedError = (StatusCode, Json<MultiBreedErrorResponse>);

/// The 404 for a breed in `?breeds=` that is invalid or does not exist, with
/// the reason attached for `/stats` (as [`BreedNotFound`] does).
fn invalid_breed_in_list(breed: &[u8], reason: NotFoundReason) -> Response {
    let error = multi_breed_error(
        StatusCode::NOT_FOUND,
        INVALID_MULTI_BREED_MESSAGE.to_string(),
        Some(sanitize_invalid_breed(breed)),
    );
    (Extension(reason), error).into_response()
}

/// Creates the JSON error response for a multi-breed query.
fn multi_breed_error(
    status: StatusCode,
    message: String,
    invalid_breed: Option<String>,
) -> MultiBreedError {
    (
        status,
        Json(MultiBreedErrorResponse {
            status: "error",
            message,
            code: status.as_u16(),
            invalid_breed,
        }),
    )
}

/// Percent-encodes a rejected breed value for display in an error response.
///
/// The output only contains `A-Z a-z 0-9 - . _ ~ %`, so it is safe to echo back,
/// but unlike stripping characters it stays faithful to what the client sent.
/// It is capped at `MAX_INVALID_BREED_DISPLAY_LEN` bytes and is only cut between
/// whole characters, so it never ends in a partial escape or a partial UTF-8 sequence.
/// Bytes that are not valid UTF-8 are encoded one at a time, exactly as received.
fn sanitize_invalid_breed(breed: &[u8]) -> String {
    let mut out = String::with_capacity(MAX_INVALID_BREED_DISPLAY_LEN);
    let mut utf8 = [0u8; 4];

    for chunk in breed.utf8_chunks() {
        for ch in chunk.valid().chars() {
            if !push_encoded(&mut out, ch.encode_utf8(&mut utf8).as_bytes()) {
                return out;
            }
        }
        for &byte in chunk.invalid() {
            if !push_encoded(&mut out, &[byte]) {
                return out;
            }
        }
    }

    out
}

/// Appends one character's bytes, percent-encoded, if the whole character fits within
/// the display limit. Returns `false` (appending nothing) when it does not fit.
fn push_encoded(out: &mut String, bytes: &[u8]) -> bool {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let is_unreserved = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~');

    let needed: usize = bytes
        .iter()
        .map(|&b| if is_unreserved(b) { 1 } else { 3 })
        .sum();
    if out.len() + needed > MAX_INVALID_BREED_DISPLAY_LEN {
        return false;
    }

    for &byte in bytes {
        if is_unreserved(byte) {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[usize::from(byte >> 4)] as char);
            out.push(HEX[usize::from(byte & 0x0F)] as char);
        }
    }
    true
}

/// Returns one uniformly selected main breed, or an error if none are loaded.
async fn random_main_breed(
    State(state): State<Arc<AppState>>,
) -> Result<Response, (StatusCode, Json<RandomImageResponse>)> {
    let selected = pick_random_ref(&state.main_breeds).map(String::as_str);

    let Some(breed) = selected else {
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(RandomImageResponse {
                message: "No breeds available".to_string(),
                status: "error",
            }),
        ));
    };

    Ok(Json(RandomImageRefResponse {
        message: breed,
        status: "success",
    })
    .into_response())
}

/// Returns up to the requested number of distinct randomly selected main breeds.
async fn random_main_breeds(
    Path(count): Path<String>,
    State(state): State<Arc<AppState>>,
) -> Response {
    let count = parse_count_or_default_one(&count);
    let capped = count.min(state.main_breeds.len());
    let selected = if capped == 0 {
        Vec::new()
    } else if capped == 1 {
        pick_random_ref(&state.main_breeds)
            .map(|s| vec![s.as_str()])
            .unwrap_or_default()
    } else {
        choose_multiple_shuffled(state.main_breeds.iter().map(String::as_str), capped)
    };

    Json(RandomImagesPickedRefResponse {
        message: selected,
        status: "success",
    })
    .into_response()
}

/// Returns one random main breed together with its sub-breed list.
async fn random_all_breeds(State(state): State<Arc<AppState>>) -> Response {
    let selected = pick_random_ref(&state.main_breeds).map(String::as_str);

    let mut message: BTreeMap<&str, &[String]> = BTreeMap::new();

    if let Some(breed) = selected
        && let Some(sub_breeds) = state.breeds_lookup.get(breed)
    {
        message.insert(breed, sub_breeds.as_slice());
    }

    Json(BreedMapRefResponse {
        message,
        status: "success",
    })
    .into_response()
}

/// Returns up to the requested number of distinct main breeds and their sub-breeds.
async fn random_all_breeds_count(
    Path(count): Path<String>,
    State(state): State<Arc<AppState>>,
) -> Response {
    let count = parse_count_or_default_one(&count);
    let capped = count.min(state.main_breeds.len());

    let selected = if capped == 0 {
        Vec::new()
    } else {
        fastrand::choose_multiple(state.main_breeds.iter().map(String::as_str), capped)
    };

    let mut message: BTreeMap<&str, &[String]> = BTreeMap::new();

    for breed in selected {
        if let Some(sub_breeds) = state.breeds_lookup.get(breed) {
            message.insert(breed, sub_breeds.as_slice());
        }
    }

    Json(BreedMapRefResponse {
        message,
        status: "success",
    })
    .into_response()
}

/// Builds a JSON response around an already-serialized payload.
fn cached_json_response(payload: &Bytes) -> Response {
    ([(CONTENT_TYPE, "application/json")], payload.clone()).into_response()
}

/// Counts each request against its matched route pattern, for `/stats`.
///
/// A 404 is also counted by why it happened: breed routes attach a
/// [`NotFoundReason`] to their response (see [`BreedNotFound`]), and a request
/// that matched no route is classified from the shape of its path. Only the
/// reason is kept, never the path.
async fn request_stats_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    let route = req.extensions().get::<MatchedPath>().cloned();
    // Classified now, while the path is still at hand; `req` moves below.
    let unmatched_reason = route
        .is_none()
        .then(|| stats::classify_unmatched(req.uri().path()));
    // Times the routing and handler work, up to the response being ready;
    // shown per route, in coarse buckets, under `latency` in /stats.
    let started = std::time::Instant::now();
    let response = next.run(req).await;
    let elapsed = started.elapsed();
    let status = response.status();
    let not_found = (status == StatusCode::NOT_FOUND)
        .then(|| {
            response
                .extensions()
                .get::<NotFoundReason>()
                .copied()
                .or(unmatched_reason)
        })
        .flatten();
    state.requests.record(
        route.as_ref().map(MatchedPath::as_str),
        status.as_u16(),
        not_found,
        elapsed,
    );
    response
}

#[derive(Serialize)]
struct StatsResponse {
    message: StatsMessage,
    status: &'static str,
}

#[derive(Serialize)]
struct StatsMessage {
    version: &'static str,
    build: BuildInfo,
    process_started_at_unix: u64,
    uptime_seconds: u64,
    uptime_human: String,
    /// Left out where the OS does not report it (anywhere but Linux).
    #[serde(skip_serializing_if = "Option::is_none")]
    memory: Option<MemoryStats>,
    data: DataStats,
    requests: RequestTotals,
    /// Requests per minute over the last hour.
    recent: stats::RecentTraffic,
    not_found: NotFoundStats,
    endpoints: Vec<stats::EndpointHits>,
}

#[derive(Serialize)]
struct NotFoundStats {
    /// `total` and `by_reason`.
    #[serde(flatten)]
    totals: stats::NotFoundTotals,
    /// The real breeds that missing breed names looked like, most requested
    /// first. Only breed paths from the manifest appear here, never a name as sent.
    breed_near_misses: Vec<near_miss::NearMiss>,
    /// Missing breed names that looked like no breed.
    unrecognised_breed_names: u64,
}

/// Which commit the running binary was built from, and when. Set by build.rs.
/// `make verify-remote` checks `git_commit` after a deploy.
#[derive(Serialize)]
struct BuildInfo {
    /// The full commit hash, or `unknown` if it could not be found at build time.
    git_commit: &'static str,
    /// When the binary was built, in Unix seconds.
    built_at_unix: u64,
}

impl BuildInfo {
    fn current() -> Self {
        Self {
            git_commit: env!("DOG_CEO_GIT_COMMIT"),
            // build.rs always writes digits; 0 would mean it did not.
            built_at_unix: env!("DOG_CEO_BUILT_AT_UNIX").parse().unwrap_or(0),
        }
    }
}

#[derive(Serialize)]
struct MemoryStats {
    rss_bytes: u64,
    rss_human: String,
    peak_rss_bytes: u64,
    peak_rss_human: String,
}

#[derive(Serialize)]
struct DataStats {
    images: usize,
    main_breeds: usize,
    sub_breeds: usize,
}

#[derive(Serialize)]
struct RequestTotals {
    total: u64,
    per_second_avg: f64,
    by_status: stats::StatusCounts,
    by_code: BTreeMap<u16, u64>,
}

/// Reports uptime, memory, loaded data and per-endpoint hit counts since startup.
async fn stats_endpoint(State(state): State<Arc<AppState>>) -> Response {
    let requests = &state.requests;
    let uptime = requests.uptime();
    let endpoints = requests.endpoint_hits();
    let total: u64 = endpoints.iter().map(|e| e.hits).sum();
    let (by_status, by_code) = stats::StatusCounts::from_endpoints(&endpoints);
    let (breed_near_misses, unrecognised_breed_names) = state.near_misses.snapshot();
    let not_found = NotFoundStats {
        totals: stats::NotFoundTotals::from_endpoints(&endpoints),
        breed_near_misses,
        unrecognised_breed_names,
    };
    let memory = stats::process_memory().map(|m| MemoryStats {
        rss_bytes: m.resident_bytes,
        rss_human: human_bytes(m.resident_bytes),
        peak_rss_bytes: m.peak_resident_bytes,
        peak_rss_human: human_bytes(m.peak_resident_bytes),
    });
    let per_second_avg = if uptime.as_secs_f64() > 0.0 {
        (total as f64 / uptime.as_secs_f64() * 100.0).round() / 100.0
    } else {
        0.0
    };

    Json(StatsResponse {
        message: StatsMessage {
            version: env!("CARGO_PKG_VERSION"),
            build: BuildInfo::current(),
            process_started_at_unix: requests.started_at_unix(),
            uptime_seconds: uptime.as_secs(),
            uptime_human: human_duration(uptime),
            memory,
            data: DataStats {
                images: state.urls.len(),
                main_breeds: state.main_breeds.len(),
                sub_breeds: state.breeds_lookup.values().map(Vec::len).sum(),
            },
            requests: RequestTotals {
                total,
                per_second_avg,
                by_status,
                by_code,
            },
            recent: requests.recent_traffic(),
            not_found,
            endpoints,
        },
        status: "success",
    })
    .into_response()
}

/// Applies no-store caching to random routes and short public caching to breed data.
async fn cache_control_middleware(req: Request, next: Next) -> Response {
    let is_random = req.uri().path().contains("/random");
    let is_breed_or_breeds = {
        let path = req.uri().path();
        path.starts_with("/breed/") || path.starts_with("/breeds/")
    };
    let mut response = next.run(req).await;

    let cache_value = if is_random {
        "no-store"
    } else if is_breed_or_breeds {
        "public, max-age=300, s-maxage=600, stale-while-revalidate=30"
    } else {
        "no-store"
    };

    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static(cache_value));
    response
        .headers_mut()
        .insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));

    response
}

/// Lists image URLs for a validated main breed, returning 404 when it is unknown.
async fn breed_images_endpoint(
    Path(breed): Path<String>,
    State(state): State<Arc<AppState>>,
) -> Result<Response, BreedNotFound> {
    let Some(breed) = normalize_breed_segment(&breed) else {
        return Err(missing_main_breed(
            &state,
            &breed,
            NotFoundReason::MainBreedInvalid,
        ));
    };

    match get_breed_images(&state, breed.as_ref()) {
        Some(images) => Ok(Json(RandomImageRefsResponse {
            message: images.iter().map(|&i| state.urls[i].as_str()).collect(),
            status: "success",
        })
        .into_response()),
        _ => Err(missing_main_breed(
            &state,
            &breed,
            NotFoundReason::MainBreedUnknown,
        )),
    }
}

/// Returns one random image URL for a validated main breed.
async fn random_breed_image_endpoint(
    Path(breed): Path<String>,
    State(state): State<Arc<AppState>>,
) -> Result<Response, BreedNotFound> {
    let Some(breed) = normalize_breed_segment(&breed) else {
        return Err(missing_main_breed(
            &state,
            &breed,
            NotFoundReason::MainBreedInvalid,
        ));
    };

    match get_breed_images(&state, breed.as_ref()) {
        Some(images) => {
            let image_id = images[fastrand::usize(..images.len())];
            let image = state.urls[image_id].as_str();

            Ok(Json(RandomImageRefResponse {
                message: image,
                status: "success",
            })
            .into_response())
        }
        _ => Err(missing_main_breed(
            &state,
            &breed,
            NotFoundReason::MainBreedUnknown,
        )),
    }
}

/// Returns up to the requested number of distinct image URLs for one main breed.
async fn random_breed_images_endpoint(
    Path((breed, count)): Path<(String, String)>,
    State(state): State<Arc<AppState>>,
) -> Result<Response, BreedNotFound> {
    let Some(breed) = normalize_breed_segment(&breed) else {
        return Err(missing_main_breed(
            &state,
            &breed,
            NotFoundReason::MainBreedInvalid,
        ));
    };
    let count = parse_count_or_default_one(&count);

    match get_breed_images(&state, breed.as_ref()) {
        Some(images) => {
            let capped = count.min(MAX_RANDOM_IMAGES_PER_REQUEST).min(images.len());
            let selected = if capped == 1 {
                let image_id = images[fastrand::usize(..images.len())];
                vec![state.urls[image_id].as_str()]
            } else {
                choose_multiple_shuffled(images.iter().copied(), capped)
                    .into_iter()
                    .map(|i| state.urls[i].as_str())
                    .collect()
            };

            Ok(Json(RandomImagesPickedRefResponse {
                message: selected,
                status: "success",
            })
            .into_response())
        }
        _ => Err(missing_main_breed(
            &state,
            &breed,
            NotFoundReason::MainBreedUnknown,
        )),
    }
}

/// Lists the sub-breeds for a validated main breed.
async fn list_sub_breeds_endpoint(
    Path(breed): Path<String>,
    State(state): State<Arc<AppState>>,
) -> Result<Response, BreedNotFound> {
    let Some(breed) = normalize_breed_segment(&breed) else {
        return Err(missing_main_breed(
            &state,
            &breed,
            NotFoundReason::MainBreedInvalid,
        ));
    };

    match state.breeds_lookup.get(breed.as_ref()) {
        Some(sub_breeds) => Ok(Json(RandomImagesRefResponse {
            message: sub_breeds.as_slice(),
            status: "success",
        })
        .into_response()),
        None => Err(missing_main_breed(
            &state,
            &breed,
            NotFoundReason::MainBreedUnknown,
        )),
    }
}

/// Returns one random sub-breed, distinguishing unknown breeds from breeds without sub-breeds.
async fn random_sub_breed_endpoint(
    Path(breed): Path<String>,
    State(state): State<Arc<AppState>>,
) -> Result<Response, BreedNotFound> {
    let Some(breed) = normalize_breed_segment(&breed) else {
        return Err(missing_main_breed(
            &state,
            &breed,
            NotFoundReason::MainBreedInvalid,
        ));
    };

    match state.breeds_lookup.get(breed.as_ref()) {
        Some(sub_breeds) if !sub_breeds.is_empty() => {
            let selected = pick_random_ref(sub_breeds).map(String::as_str);
            let sub_breed = selected.unwrap_or_default();

            Ok(Json(RandomImageRefResponse {
                message: sub_breed,
                status: "success",
            })
            .into_response())
        }
        Some(_) => Err(no_sub_breeds()),
        None => Err(missing_main_breed(
            &state,
            &breed,
            NotFoundReason::MainBreedUnknown,
        )),
    }
}

/// Returns up to the requested number of distinct sub-breeds for one main breed.
async fn random_sub_breeds_endpoint(
    Path((breed, count)): Path<(String, String)>,
    State(state): State<Arc<AppState>>,
) -> Result<Response, BreedNotFound> {
    let Some(breed) = normalize_breed_segment(&breed) else {
        return Err(missing_main_breed(
            &state,
            &breed,
            NotFoundReason::MainBreedInvalid,
        ));
    };
    let count = parse_count_or_default_one(&count);

    match state.breeds_lookup.get(breed.as_ref()) {
        Some(sub_breeds) if !sub_breeds.is_empty() => {
            let capped = count.min(sub_breeds.len());
            let selected = if capped == 1 {
                pick_random_ref(sub_breeds)
                    .map(|s| vec![s.as_str()])
                    .unwrap_or_default()
            } else {
                choose_multiple_shuffled(sub_breeds.iter().map(String::as_str), capped)
            };

            Ok(Json(RandomImagesPickedRefResponse {
                message: selected,
                status: "success",
            })
            .into_response())
        }
        Some(_) => Err(no_sub_breeds()),
        None => Err(missing_main_breed(
            &state,
            &breed,
            NotFoundReason::MainBreedUnknown,
        )),
    }
}

/// Lists image URLs for a validated main-breed and sub-breed pair.
async fn sub_breed_images_endpoint(
    Path((breed, sub_breed)): Path<(String, String)>,
    State(state): State<Arc<AppState>>,
) -> Result<Response, BreedNotFound> {
    let Some(breed) = normalize_breed_segment(&breed) else {
        return Err(missing_breed_pair(
            &state,
            &breed,
            &sub_breed,
            main_breed_not_found(NotFoundReason::MainBreedInvalid),
        ));
    };
    let Some(sub_breed) = normalize_breed_segment(&sub_breed) else {
        return Err(missing_breed_pair(
            &state,
            &breed,
            &sub_breed,
            sub_breed_not_found(NotFoundReason::SubBreedInvalid),
        ));
    };
    let maybe_images = state
        .sub_breed_images
        .get(breed.as_ref())
        .and_then(|subs| subs.get(sub_breed.as_ref()));

    match maybe_images {
        Some(images) if !images.is_empty() => Ok(Json(RandomImageRefsResponse {
            message: images.iter().map(|&i| state.urls[i].as_str()).collect(),
            status: "success",
        })
        .into_response()),
        _ => Err(unknown_sub_breed(&state, &breed, &sub_breed)),
    }
}

/// Returns one random image URL for a validated main-breed and sub-breed pair.
async fn random_sub_breed_image_endpoint(
    Path((breed, sub_breed)): Path<(String, String)>,
    State(state): State<Arc<AppState>>,
) -> Result<Response, BreedNotFound> {
    let Some(breed) = normalize_breed_segment(&breed) else {
        return Err(missing_breed_pair(
            &state,
            &breed,
            &sub_breed,
            main_breed_not_found(NotFoundReason::MainBreedInvalid),
        ));
    };
    let Some(sub_breed) = normalize_breed_segment(&sub_breed) else {
        return Err(missing_breed_pair(
            &state,
            &breed,
            &sub_breed,
            sub_breed_not_found(NotFoundReason::SubBreedInvalid),
        ));
    };
    let maybe_images = state
        .sub_breed_images
        .get(breed.as_ref())
        .and_then(|subs| subs.get(sub_breed.as_ref()));

    match maybe_images {
        Some(images) if !images.is_empty() => {
            let selected = pick_random_ref(images).map(|&i| state.urls[i].as_str());
            let image = selected.unwrap_or_default();

            Ok(Json(RandomImageRefResponse {
                message: image,
                status: "success",
            })
            .into_response())
        }
        _ => Err(unknown_sub_breed(&state, &breed, &sub_breed)),
    }
}

/// Workaround for a typo in a deployed client URL: serve a Pembroke image for this
/// exact path to prevent repeated 404s. Remove it only after that client is corrected.
async fn random_corgi_pembroke_image_endpoint(
    State(state): State<Arc<AppState>>,
) -> Result<Response, BreedNotFound> {
    random_breed_image_endpoint(Path(String::from("pembroke")), State(state)).await
}

/// Returns up to the requested number of distinct image URLs for a sub-breed.
async fn random_sub_breed_images_endpoint(
    Path((breed, sub_breed, count)): Path<(String, String, String)>,
    State(state): State<Arc<AppState>>,
) -> Result<Response, BreedNotFound> {
    let Some(breed) = normalize_breed_segment(&breed) else {
        return Err(missing_breed_pair(
            &state,
            &breed,
            &sub_breed,
            main_breed_not_found(NotFoundReason::MainBreedInvalid),
        ));
    };
    let Some(sub_breed) = normalize_breed_segment(&sub_breed) else {
        return Err(missing_breed_pair(
            &state,
            &breed,
            &sub_breed,
            sub_breed_not_found(NotFoundReason::SubBreedInvalid),
        ));
    };
    let count = parse_count_or_default_one(&count);
    let maybe_images = state
        .sub_breed_images
        .get(breed.as_ref())
        .and_then(|subs| subs.get(sub_breed.as_ref()));

    match maybe_images {
        Some(images) if !images.is_empty() => {
            let capped = count.min(MAX_RANDOM_IMAGES_PER_REQUEST).min(images.len());
            let selected = if capped == 1 {
                pick_random_ref(images)
                    .map(|&i| vec![state.urls[i].as_str()])
                    .unwrap_or_default()
            } else {
                choose_multiple_shuffled(images.iter().copied(), capped)
                    .into_iter()
                    .map(|i| state.urls[i].as_str())
                    .collect()
            };

            Ok(Json(RandomImagesPickedRefResponse {
                message: selected,
                status: "success",
            })
            .into_response())
        }
        _ => Err(unknown_sub_breed(&state, &breed, &sub_breed)),
    }
}

/// Converts a manifest path below `dog-api-images/` into its public Dog CEO image URL.
fn to_public_url(path: &str) -> String {
    format!("https://images.dog.ceo/breeds/{path}")
}

/// Parses an unsigned decimal count; malformed, zero, or out-of-range input becomes one.
fn parse_count_or_default_one(value: &str) -> usize {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return 1;
    }

    match value.parse::<usize>() {
        Ok(count) if count > 0 => count,
        _ => 1,
    }
}

/// Parses a configured TCP port, rejecting zero and values outside the valid port range.
fn parse_port(value: &str) -> Result<u16, &'static str> {
    let port = value
        .parse::<u16>()
        .map_err(|_| "PORT must be an integer between 1 and 65535")?;

    if port == 0 {
        return Err("PORT must be an integer between 1 and 65535");
    }

    Ok(port)
}

/// Accepts ASCII letters only and returns a lowercase value, borrowing when already lowercase.
fn normalize_breed_segment(input: &str) -> Option<Cow<'_, str>> {
    if input.is_empty() || input.len() > MAX_BREED_SEGMENT_LEN {
        return None;
    }

    let mut lower = true;
    for b in input.bytes() {
        if !b.is_ascii_alphabetic() {
            return None;
        }
        lower &= b.is_ascii_lowercase();
    }
    Some(if lower {
        Cow::Borrowed(input)
    } else {
        Cow::Owned(input.to_ascii_lowercase())
    })
}

/// A breed route's 404.
///
/// `message` is the public error body, unchanged from before reasons existed.
/// `reason` says more precisely what was wrong: it travels with the response
/// as an extension (which is never sent to the client) so that
/// `request_stats_middleware` can count it under `not_found` in `/stats`.
#[derive(Debug)]
struct BreedNotFound {
    message: &'static str,
    reason: NotFoundReason,
}

impl IntoResponse for BreedNotFound {
    fn into_response(self) -> Response {
        (
            StatusCode::NOT_FOUND,
            Extension(self.reason),
            Json(NotFoundWithCodeResponse {
                status: "error",
                message: self.message,
                code: 404,
            }),
        )
            .into_response()
    }
}

/// The standard 404 for a main breed that is invalid or does not exist.
fn main_breed_not_found(reason: NotFoundReason) -> BreedNotFound {
    BreedNotFound {
        message: "Breed not found (main breed does not exist)",
        reason,
    }
}

/// The standard 404 for a sub-breed that is invalid or does not exist. On
/// sub-breed routes this is also the answer when the main breed is well formed
/// but unknown, as it always has been; `reason` records which it was.
fn sub_breed_not_found(reason: NotFoundReason) -> BreedNotFound {
    BreedNotFound {
        message: "Breed not found (sub breed does not exist)",
        reason,
    }
}

/// The sub-breed 404 for a well-formed main and sub-breed pair with no images,
/// counted as an unknown main breed when that is the real cause, and noted in
/// `near_misses`.
fn unknown_sub_breed(state: &AppState, breed: &str, sub_breed: &str) -> BreedNotFound {
    let reason = if state.breeds_lookup.contains_key(breed) {
        NotFoundReason::SubBreedUnknown
    } else {
        NotFoundReason::MainBreedUnknown
    };
    missing_breed_pair(state, breed, sub_breed, sub_breed_not_found(reason))
}

/// The main-breed 404 for a breed that is invalid or does not exist. `name` is
/// noted in `near_misses`, which counts the real breed it looked like (only
/// that breed's name is ever shown in `/stats`).
fn missing_main_breed(state: &AppState, name: &str, reason: NotFoundReason) -> BreedNotFound {
    state.near_misses.record_name(name);
    main_breed_not_found(reason)
}

/// Notes the breed pair a sub-breed route asked for in `near_misses`, then
/// returns `error` unchanged.
fn missing_breed_pair(
    state: &AppState,
    breed: &str,
    sub_breed: &str,
    error: BreedNotFound,
) -> BreedNotFound {
    state.near_misses.record_pair(breed, sub_breed);
    error
}

/// The standard 404 when a random sub-breed is asked for but the main breed has none.
fn no_sub_breeds() -> BreedNotFound {
    BreedNotFound {
        message: "Breed not found (no sub breeds exist for this main breed)",
        reason: NotFoundReason::NoSubBreeds,
    }
}

/// Returns the generic JSON 404 response for requests that match no registered route.
async fn not_found_fallback() -> (StatusCode, Json<NotFoundWithCodeResponse>) {
    (
        StatusCode::NOT_FOUND,
        Json(NotFoundWithCodeResponse {
            status: "error",
            message: "Not found",
            code: 404,
        }),
    )
}

/// Builds an ordered mapping from each main breed to its distinct sorted sub-breeds.
fn build_breed_map(images: &[ManifestImage]) -> BTreeMap<String, Vec<String>> {
    let mut temp: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for image in images {
        if let Some(sub_breed) = image.sub_breed {
            temp.entry(image.breed.to_owned())
                .or_default()
                .insert(sub_breed.to_owned());
        } else {
            temp.entry(image.breed.to_owned()).or_default();
        }
    }

    temp.into_iter()
        .map(|(breed, subbreeds)| (breed, subbreeds.into_iter().collect()))
        .collect()
}

/// Groups manifest image indexes by their already parsed main breed.
fn build_breed_image_map(images: &[ManifestImage]) -> FastMap<String, Vec<UrlId>> {
    let mut out: FastMap<String, Vec<UrlId>> = FastMap::new();

    for (i, image) in images.iter().enumerate() {
        out.entry(image.breed.to_owned()).or_default().push(i);
    }

    out
}

/// Moves nonempty image lists into indexed storage and maps breed names to those indexes.
fn index_breed_images(
    main_breeds: &[String],
    mut breed_images: FastMap<String, Vec<UrlId>>,
) -> (FastMap<String, usize>, Vec<Vec<UrlId>>) {
    let mut breed_indices = FastMap::with_capacity(main_breeds.len());
    let mut images_by_breed = Vec::with_capacity(main_breeds.len());

    for breed in main_breeds {
        if let Some(images) = breed_images
            .remove(breed)
            .filter(|images| !images.is_empty())
        {
            breed_indices.insert(breed.clone(), images_by_breed.len());
            images_by_breed.push(images);
        }
    }

    (breed_indices, images_by_breed)
}

/// Groups manifest image indexes by their already parsed breed and sub-breed names.
fn build_sub_breed_image_map(
    images: &[ManifestImage],
) -> FastMap<String, FastMap<String, Vec<UrlId>>> {
    let mut out: FastMap<String, FastMap<String, Vec<UrlId>>> = FastMap::new();

    for (i, image) in images.iter().enumerate() {
        if let Some(sub_breed) = image.sub_breed {
            out.entry(image.breed.to_owned())
                .or_default()
                .entry(sub_breed.to_owned())
                .or_default()
                .push(i);
        }
    }

    out
}

type AppRoute = (&'static str, MethodRouter<Arc<AppState>>);

/// Every API route. `/stats` counts hits against these same paths, so a route
/// added here is counted without further changes.
fn api_routes() -> Vec<AppRoute> {
    vec![
        ("/breeds/list", get(list_main_breeds)),
        ("/breeds/list/random", get(random_main_breed)),
        ("/breeds/list/random/{count}", get(random_main_breeds)),
        ("/breeds/list/all/random", get(random_all_breeds)),
        (
            "/breeds/list/all/random/{count}",
            get(random_all_breeds_count),
        ),
        ("/breeds/list/subbreeds", get(list_multiple_sub_breeds)),
        ("/breeds/image/random/{count}", get(random_images)),
        ("/breeds/image/random", get(random_image)),
        ("/breeds/list/all", get(list_all_breeds)),
        ("/breed/{breed}/list", get(list_sub_breeds_endpoint)),
        ("/breed/{breed}/list/random", get(random_sub_breed_endpoint)),
        (
            "/breed/{breed}/list/random/{count}",
            get(random_sub_breeds_endpoint),
        ),
        (
            "/breed/{breed}/{sub_breed}/images",
            get(sub_breed_images_endpoint),
        ),
        (
            "/breed/{breed}/{sub_breed}/images/random",
            get(random_sub_breed_image_endpoint),
        ),
        (
            "/breed/corgi/pembroke/images/random",
            get(random_corgi_pembroke_image_endpoint),
        ),
        (
            "/breed/{breed}/{sub_breed}/images/random/{count}",
            get(random_sub_breed_images_endpoint),
        ),
        ("/breed/{breed}/images", get(breed_images_endpoint)),
        (
            "/breed/{breed}/images/random",
            get(random_breed_image_endpoint),
        ),
        (
            "/breed/{breed}/images/random/{count}",
            get(random_breed_images_endpoint),
        ),
        ("/stats", get(stats_endpoint)),
    ]
}

/// Builds the router from `api_routes`, with the 404 fallback and middleware.
fn build_router(state: AppState) -> Router {
    let state = Arc::new(state);
    api_routes()
        .into_iter()
        .fold(Router::new(), |router, (path, handler)| {
            router.route(path, handler)
        })
        .fallback(not_found_fallback)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            request_stats_middleware,
        ))
        .layer(middleware::from_fn(cache_control_middleware))
        .with_state(state)
}

/// Builds the app state (image URLs, breed lookups and cached responses) from a manifest.
fn build_state(manifest: &'static [u8]) -> AppState {
    let manifest_images = parse_manifest(manifest);
    let breeds = build_breed_map(&manifest_images);
    let breed_count = breeds.len();
    let main_breeds: Vec<String> = breeds.keys().cloned().collect();
    let list_all_breeds_json = Bytes::from(
        serde_json::to_vec(&BreedListRefResponse {
            message: &breeds,
            status: "success",
        })
        .expect("serialize cached /breeds/list/all response"),
    );
    let list_main_breeds_json = Bytes::from(
        serde_json::to_vec(&RandomImagesRefResponse {
            message: main_breeds.as_slice(),
            status: "success",
        })
        .expect("serialize cached /breeds/list response"),
    );
    let near_misses = NearMisses::new(&breeds);
    let breeds_lookup: FastMap<String, Vec<String>> = breeds.into_iter().collect();
    let (breed_index, main_breed_images) =
        index_breed_images(&main_breeds, build_breed_image_map(&manifest_images));
    let sub_breed_images = build_sub_breed_image_map(&manifest_images);
    let urls: Vec<String> = manifest_images.into_iter().map(|image| image.url).collect();
    println!("Loaded {} manifest entries", urls.len());
    println!("Loaded {breed_count} breeds");

    AppState {
        requests: RequestStats::new(api_routes().into_iter().map(|(path, _)| path)),
        near_misses,
        urls,
        breeds_lookup,
        main_breeds,
        breed_index,
        main_breed_images,
        sub_breed_images,
        list_all_breeds_json,
        list_main_breeds_json,
    }
}

/// Loads image and breed data, builds the router, and serves requests on the configured port.
async fn run_server() {
    let app = build_router(build_state(MANIFEST_BYTES));

    let port = match std::env::var("PORT") {
        Ok(value) => parse_port(&value).unwrap_or_else(|error| panic!("{error}")),
        Err(std::env::VarError::NotPresent) => DEFAULT_PORT,
        Err(std::env::VarError::NotUnicode(_)) => panic!("PORT must be valid UTF-8"),
    };
    // Listen on [::], which takes IPv6 and IPv4 connections. Podman forwards the
    // host port over both, and an IPv4-only listener resets the IPv6 ones. Falls
    // back to IPv4 only where the machine has no IPv6.
    let listener = match TcpListener::bind(("::", port)).await {
        Ok(listener) => listener,
        Err(_) => TcpListener::bind(("0.0.0.0", port))
            .await
            .expect("failed to bind server"),
    };

    println!("Listening on http://{}", listener.local_addr().unwrap());
    serve(listener, app, HEADER_READ_TIMEOUT, shutdown_signal()).await;
}

/// Serves HTTP/1 connections until `shutdown` completes, then drains them.
///
/// Used instead of `axum::serve`, which sets no timer, so hyper's header-read timeout
/// never runs: a client could hold a connection open forever by sending headers slowly,
/// or by sending nothing. Here each connection is closed once it has spent
/// `header_timeout` waiting for a request's headers, whether mid-request or idle.
async fn serve(
    listener: TcpListener,
    app: Router,
    header_timeout: Duration,
    shutdown: impl Future<Output = ()>,
) {
    let mut http = http1::Builder::new();
    http.timer(TokioTimer::new())
        .header_read_timeout(header_timeout);
    let graceful = GracefulShutdown::new();
    let mut shutdown = pin!(shutdown);

    loop {
        let stream = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => stream,
                Err(error) => {
                    handle_accept_error(error).await;
                    continue;
                }
            },
            () = &mut shutdown => break,
        };
        let service = TowerToHyperService::new(app.clone());
        let connection = graceful.watch(http.serve_connection(TokioIo::new(stream), service));
        tokio::spawn(async move {
            // A client that disconnects or times out is not a server error.
            let _ = connection.await;
        });
    }

    // Stop accepting, close idle connections, and let in-flight requests finish.
    drop(listener);
    if tokio::time::timeout(SHUTDOWN_GRACE_PERIOD, graceful.shutdown())
        .await
        .is_err()
    {
        println!("Shutdown grace period elapsed; closing remaining connections");
    }
}

/// Matches `axum::serve`: errors from a single failed connection are skipped, and other
/// errors (such as running out of file descriptors) pause accepting for a second.
async fn handle_accept_error(error: std::io::Error) {
    use std::io::ErrorKind;

    if matches!(
        error.kind(),
        ErrorKind::ConnectionRefused | ErrorKind::ConnectionAborted | ErrorKind::ConnectionReset
    ) {
        return;
    }
    eprintln!("accept error: {error}");
    tokio::time::sleep(Duration::from_secs(1)).await;
}

/// Waits for Ctrl+C or SIGTERM so the HTTP server can drain active connections.
async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    {
        let terminate = async {
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("failed to install SIGTERM handler")
                .recv()
                .await;
        };

        tokio::select! {
            _ = ctrl_c => {}
            _ = terminate => {}
        }
    }

    #[cfg(not(unix))]
    ctrl_c.await;

    println!("Shutdown signal received; draining connections");
}

/// Starts the multi-thread Tokio runtime and runs the HTTP server until shutdown.
fn main() {
    println!("Starting runtime in multi-thread mode");

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to build tokio runtime");

    runtime.block_on(run_server());
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower::ServiceExt;

    fn multi_breed_test_state() -> Arc<AppState> {
        let mut breeds_lookup = FastMap::default();
        breeds_lookup.insert(
            "bulldog".to_string(),
            vec!["boston".to_string(), "english".to_string()],
        );
        breeds_lookup.insert(
            "retriever".to_string(),
            vec!["golden".to_string(), "curly".to_string()],
        );
        breeds_lookup.insert("beagle".to_string(), Vec::new());

        Arc::new(AppState {
            urls: Vec::new(),
            breeds_lookup,
            main_breeds: Vec::new(),
            breed_index: FastMap::default(),
            main_breed_images: Vec::new(),
            sub_breed_images: FastMap::default(),
            list_all_breeds_json: Bytes::new(),
            list_main_breeds_json: Bytes::new(),
            requests: RequestStats::new(api_routes().into_iter().map(|(path, _)| path)),
            near_misses: NearMisses::new(&BTreeMap::new()),
        })
    }

    fn multi_breed_request(uri: &str) -> Request {
        Request::builder()
            .uri(uri)
            .body(axum::body::Body::empty())
            .unwrap()
    }

    #[tokio::test]
    async fn all_router_responses_include_nosniff_header() {
        let app = Router::new()
            .route("/", get(|| async { "ok" }))
            .route("/bad-request", get(|| async { StatusCode::BAD_REQUEST }))
            .route(
                "/server-error",
                get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
            )
            .fallback(not_found_fallback)
            .layer(middleware::from_fn(cache_control_middleware));

        for (uri, expected_status) in [
            ("/", StatusCode::OK),
            ("/bad-request", StatusCode::BAD_REQUEST),
            ("/server-error", StatusCode::INTERNAL_SERVER_ERROR),
            ("/missing", StatusCode::NOT_FOUND),
        ] {
            let response = app.clone().oneshot(multi_breed_request(uri)).await.unwrap();

            assert_eq!(response.status(), expected_status, "{uri}");
            assert_eq!(
                response.headers().get(X_CONTENT_TYPE_OPTIONS),
                Some(&HeaderValue::from_static("nosniff")),
                "{uri}"
            );
        }
    }

    /// Starts `serve` on a random local port with a short header timeout. Sending on
    /// the returned channel triggers shutdown; the handle finishes once serving stops.
    async fn start_test_server(
        header_timeout: Duration,
    ) -> (
        std::net::SocketAddr,
        tokio::sync::oneshot::Sender<()>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route("/", get(|| async { "ok" }));
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(serve(listener, app, header_timeout, async {
            let _ = stop_rx.await;
        }));
        (addr, stop_tx, server)
    }

    /// Reads until the server closes the connection, failing if that takes over `limit`.
    async fn read_until_closed(stream: &mut tokio::net::TcpStream, limit: Duration) -> Vec<u8> {
        use tokio::io::AsyncReadExt;

        let mut received = Vec::new();
        tokio::time::timeout(limit, stream.read_to_end(&mut received))
            .await
            .expect("server did not close the connection in time")
            .ok();
        received
    }

    #[tokio::test]
    async fn slow_request_headers_are_cut_off() {
        use tokio::io::AsyncWriteExt;

        let (addr, _stop, _server) = start_test_server(Duration::from_millis(200)).await;
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        // Start a request but never finish its headers.
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: x\r\n")
            .await
            .unwrap();

        let started = std::time::Instant::now();
        read_until_closed(&mut stream, Duration::from_secs(5)).await;
        assert!(started.elapsed() >= Duration::from_millis(150));
    }

    #[tokio::test]
    async fn keep_alive_requests_work_and_idle_connections_close() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let (addr, stop, server) = start_test_server(Duration::from_millis(300)).await;
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();

        for _ in 0..2 {
            stream
                .write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n")
                .await
                .unwrap();
            let mut buf = [0u8; 1024];
            let n = stream.read(&mut buf).await.unwrap();
            let response = String::from_utf8_lossy(&buf[..n]);
            assert!(response.starts_with("HTTP/1.1 200"), "{response}");
            assert!(response.ends_with("ok"), "{response}");
        }

        // Left idle, the keep-alive connection is closed after the header timeout.
        assert!(
            read_until_closed(&mut stream, Duration::from_secs(5))
                .await
                .is_empty()
        );

        stop.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .expect("server did not shut down")
            .unwrap();
    }

    async fn response_json(response: Response) -> serde_json::Value {
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    #[test]
    fn multi_breeds_query_accepts_repeated_breed_parameters() {
        assert_eq!(
            parse_multiple_breeds_query(Some("breeds=bulldog&ignored=value&breeds=retriever"))
                .unwrap(),
            vec![b"bulldog".to_vec(), b"retriever".to_vec()]
        );
        assert_eq!(
            parse_multiple_breeds_query(Some("breeds=%62ulldog")).unwrap(),
            vec![b"bulldog".to_vec()]
        );
        assert_eq!(
            parse_multiple_breeds_query(Some("breeds=%ZZ")).unwrap(),
            vec![b"%ZZ".to_vec()]
        );
    }

    #[test]
    fn multi_breeds_query_limits_value_count_and_total_length() {
        let at_value_limit = format!(
            "{}breeds=beagle",
            "breeds=beagle&".repeat(MAX_MULTI_BREED_VALUES - 1)
        );
        assert_eq!(
            parse_multiple_breeds_query(Some(&at_value_limit))
                .unwrap()
                .len(),
            MAX_MULTI_BREED_VALUES
        );

        let too_many = format!(
            "{}breeds=beagle",
            "breeds=beagle&".repeat(MAX_MULTI_BREED_VALUES)
        );
        assert_eq!(
            parse_multiple_breeds_query(Some(&too_many)),
            Err("A maximum of 256 breed values may be requested")
        );

        let at_length_limit = format!("x={}", "x".repeat(MAX_MULTI_BREED_QUERY_BYTES - 2));
        assert_eq!(at_length_limit.len(), MAX_MULTI_BREED_QUERY_BYTES);
        assert!(parse_multiple_breeds_query(Some(&at_length_limit)).is_ok());

        let too_long = format!("x={}", "x".repeat(MAX_MULTI_BREED_QUERY_BYTES - 1));
        assert_eq!(
            parse_multiple_breeds_query(Some(&too_long)),
            Err("The query string exceeds the 32768-byte limit")
        );
    }

    /// Every breed route lowercases the breed and sub-breed, so any letter case
    /// finds the same breed. Runs through the router against the real manifest.
    #[tokio::test]
    async fn breed_routes_ignore_letter_case() {
        let app = build_router(build_state(MANIFEST_BYTES));
        let get = |uri: &str| {
            let app = app.clone();
            let uri = uri.to_string();
            async move {
                let response = app.oneshot(multi_breed_request(&uri)).await.unwrap();
                (response.status(), response_json(response).await)
            }
        };
        let is_hound_image =
            |url: &serde_json::Value| url.as_str().unwrap().contains("/breeds/hound-");
        let is_afghan_image =
            |url: &serde_json::Value| url.as_str().unwrap().contains("/breeds/hound-afghan/");

        for case in ["hound", "HOUND", "HoUnD"] {
            let (status, body) = get(&format!("/breed/{case}/images")).await;
            assert_eq!(status, StatusCode::OK, "{case}");
            assert!(
                body["message"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(is_hound_image)
            );

            let (status, body) = get(&format!("/breed/{case}/images/random")).await;
            assert_eq!(status, StatusCode::OK, "{case}");
            assert!(is_hound_image(&body["message"]), "{case}");

            let (status, body) = get(&format!("/breed/{case}/images/random/2")).await;
            assert_eq!(status, StatusCode::OK, "{case}");
            assert!(
                body["message"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(is_hound_image)
            );

            let (status, body) = get(&format!("/breed/{case}/list")).await;
            assert_eq!(status, StatusCode::OK, "{case}");
            assert!(
                body["message"]
                    .as_array()
                    .unwrap()
                    .contains(&"afghan".into())
            );

            let (status, _) = get(&format!("/breed/{case}/list/random")).await;
            assert_eq!(status, StatusCode::OK, "{case}");
            let (status, _) = get(&format!("/breed/{case}/list/random/2")).await;
            assert_eq!(status, StatusCode::OK, "{case}");

            let (status, body) = get(&format!("/breeds/list/subbreeds?breeds={case}")).await;
            assert_eq!(status, StatusCode::OK, "{case}");
            assert!(
                body["message"]["hound"]
                    .as_array()
                    .unwrap()
                    .contains(&"afghan".into())
            );
        }

        for (breed, sub_breed) in [
            ("hound", "AFGHAN"),
            ("HOUND", "afghan"),
            ("HoUnD", "AfGhAn"),
        ] {
            let base = format!("/breed/{breed}/{sub_breed}");
            let (status, body) = get(&format!("{base}/images")).await;
            assert_eq!(status, StatusCode::OK, "{base}");
            assert!(
                body["message"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(is_afghan_image)
            );

            let (status, body) = get(&format!("{base}/images/random")).await;
            assert_eq!(status, StatusCode::OK, "{base}");
            assert!(is_afghan_image(&body["message"]), "{base}");

            let (status, body) = get(&format!("{base}/images/random/2")).await;
            assert_eq!(status, StatusCode::OK, "{base}");
            assert!(
                body["message"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(is_afghan_image)
            );
        }
    }

    /// `/breed/{breed}` and `/breed/{breed}/{sub_breed}` (breed info) were removed:
    /// no breed ever had info. Those paths, and other two-segment typos, now get
    /// the generic 404 and count as unmatched in `/stats`.
    #[tokio::test]
    async fn removed_breed_info_paths_get_the_generic_not_found() {
        let app = build_router(build_state(MANIFEST_BYTES));
        for uri in [
            "/breed/hound",
            "/breed/HOUND",
            "/breed/hound/afghan",
            "/breed/hound/notasub",
            "/breed/hound/random",
            "/breed/notabreed",
        ] {
            let response = app.clone().oneshot(multi_breed_request(uri)).await.unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
            assert_eq!(
                response_json(response).await,
                serde_json::json!({"status": "error", "message": "Not found", "code": 404}),
                "{uri}"
            );
        }

        let response = app.oneshot(multi_breed_request("/stats")).await.unwrap();
        let body = response_json(response).await;
        let endpoints = body["message"]["endpoints"].as_array().unwrap();
        assert!(
            endpoints.iter().all(|e| e["endpoint"] != "/breed/{breed}"
                && e["endpoint"] != "/breed/{breed}/{sub_breed}")
        );
        assert_eq!(endpoints.last().unwrap()["hits"], 6);
    }

    #[tokio::test]
    async fn stats_counts_hits_by_route_pattern() {
        let state = Arc::into_inner(multi_breed_test_state()).unwrap();
        let app = build_router(state);
        for uri in [
            "/breed/bulldog/list",
            "/breed/retriever/list",
            "/breed/nope/list",
            "/no/such/route",
            "/stats",
        ] {
            app.clone().oneshot(multi_breed_request(uri)).await.unwrap();
        }

        let response = app.oneshot(multi_breed_request("/stats")).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
        let body = response_json(response).await;
        let message = &body["message"];
        let hits = |endpoint: &str| {
            message["endpoints"]
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["endpoint"] == endpoint)
                .unwrap()["hits"]
                .as_u64()
                .unwrap()
        };

        assert_eq!(body["status"], "success");
        assert_eq!(hits("/breed/{breed}/list"), 3);
        assert_eq!(hits(stats::UNMATCHED_ROUTE), 1);
        // The request being answered is counted once it finishes.
        assert_eq!(hits("/stats"), 1);
        assert_eq!(hits("/breeds/image/random"), 0);
        assert_eq!(message["requests"]["total"], 5);
        assert_eq!(message["requests"]["by_status"]["2xx"], 3);
        assert_eq!(message["requests"]["by_status"]["4xx"], 2);
        assert_eq!(message["requests"]["by_code"]["404"], 2);
        let list = &message["endpoints"][0];
        assert_eq!(list["statuses"]["200"], 2);
        assert_eq!(list["statuses"]["404"], 1);
        assert_eq!(message["data"]["sub_breeds"], 4);
        // The endpoint list is busiest first, with the unmatched bucket last.
        assert_eq!(message["endpoints"][0]["endpoint"], "/breed/{breed}/list");
        assert_eq!(
            message["endpoints"].as_array().unwrap().last().unwrap()["endpoint"],
            stats::UNMATCHED_ROUTE
        );
    }

    #[tokio::test]
    async fn list_multiple_sub_breeds_returns_each_requested_breed() {
        let response = list_multiple_sub_breeds(
            State(multi_breed_test_state()),
            multi_breed_request("/breeds/list/subbreeds?breeds=BULLDOG&breeds=beagle"),
        )
        .await;

        assert_eq!(response.status(), StatusCode::OK);
        let body = response_json(response).await;
        assert_eq!(body["status"], "success");
        assert_eq!(
            body["message"]["bulldog"],
            serde_json::json!(["boston", "english"])
        );
        assert_eq!(body["message"]["beagle"], serde_json::json!([]));
    }

    #[tokio::test]
    async fn list_multiple_sub_breeds_rejects_an_invalid_breed() {
        let response = list_multiple_sub_breeds(
            State(multi_breed_test_state()),
            multi_breed_request("/breeds/list/subbreeds?breeds=bulldog&breeds=NOTABREED"),
        )
        .await;

        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let body = response_json(response).await;
        assert_eq!(body["status"], "error");
        assert_eq!(body["code"], 404);
        assert_eq!(body["message"], INVALID_MULTI_BREED_MESSAGE);
        assert_eq!(body["invalid_breed"], "NOTABREED");
    }

    #[tokio::test]
    async fn list_multiple_sub_breeds_trims_surrounding_whitespace() {
        let response = list_multiple_sub_breeds(
            State(multi_breed_test_state()),
            multi_breed_request(
                "/breeds/list/subbreeds?breeds=%20%20bulldog%20%20&breeds=%09beagle%0A&breeds=+retriever",
            ),
        )
        .await;

        assert_eq!(response.status(), StatusCode::OK);
        let body = response_json(response).await;
        assert_eq!(
            body["message"]["bulldog"],
            serde_json::json!(["boston", "english"])
        );
        assert_eq!(body["message"]["beagle"], serde_json::json!([]));
        assert!(body["message"]["retriever"].is_array());
    }

    #[tokio::test]
    async fn list_multiple_sub_breeds_rejects_whitespace_only_values_as_bad_request() {
        for uri in [
            "/breeds/list/subbreeds?breeds=%20",
            "/breeds/list/subbreeds?breeds=+",
            "/breeds/list/subbreeds?breeds=%09%0A&breeds=bulldog",
        ] {
            let response =
                list_multiple_sub_breeds(State(multi_breed_test_state()), multi_breed_request(uri))
                    .await;

            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
            let body = response_json(response).await;
            assert!(body.get("invalid_breed").is_none(), "{uri}");
        }
    }

    #[test]
    fn sanitize_invalid_breed_percent_encodes_without_losing_information() {
        assert_eq!(sanitize_invalid_breed("notadog".as_bytes()), "notadog");
        assert_eq!(sanitize_invalid_breed("bull dog".as_bytes()), "bull%20dog");
        assert_eq!(sanitize_invalid_breed("bull&dog".as_bytes()), "bull%26dog");
        assert_eq!(
            sanitize_invalid_breed("bulldog,retriever".as_bytes()),
            "bulldog%2Cretriever"
        );
        assert_eq!(
            sanitize_invalid_breed("<script>".as_bytes()),
            "%3Cscript%3E"
        );
        assert_eq!(sanitize_invalid_breed("a\r\nb".as_bytes()), "a%0D%0Ab");
        assert_eq!(sanitize_invalid_breed("\0".as_bytes()), "%00");
        assert_eq!(sanitize_invalid_breed("🐶".as_bytes()), "%F0%9F%90%B6");
        assert_eq!(
            sanitize_invalid_breed("bulld\u{43e}g".as_bytes()),
            "bulld%D0%BEg"
        );
    }

    #[test]
    fn sanitize_invalid_breed_truncates_without_splitting_an_escape() {
        // 48 plain bytes leave room for 2 more, which is not enough for "%20".
        let value = format!("{} x", "a".repeat(MAX_INVALID_BREED_DISPLAY_LEN - 2));
        let shown = sanitize_invalid_breed(value.as_bytes());
        assert_eq!(shown, "a".repeat(MAX_INVALID_BREED_DISPLAY_LEN - 2));

        let shown = sanitize_invalid_breed("💥".repeat(100).as_bytes());
        assert!(shown.len() <= MAX_INVALID_BREED_DISPLAY_LEN);
        assert_eq!(shown.len() % 3, 0);
        assert!(shown.starts_with("%F0%9F%92%A5"));
    }

    #[test]
    fn sanitize_invalid_breed_truncates_only_between_whole_characters() {
        // Full-width letters are 3 bytes each (9 encoded chars), so 5 fit in 50
        // and the 6th must be dropped whole, not cut after its first byte.
        let shown = sanitize_invalid_breed("ｂｕｌｌｄｏｇ".as_bytes());
        assert_eq!(shown, "%EF%BD%82%EF%BD%95%EF%BD%8C%EF%BD%8C%EF%BD%84");

        let decoded = percent_decode_form(shown.as_bytes());
        assert!(std::str::from_utf8(&decoded).is_ok());
    }

    #[test]
    fn sanitize_invalid_breed_preserves_invalid_utf8_bytes() {
        assert_eq!(sanitize_invalid_breed(&[0xFF, 0xFE, 0xFD]), "%FF%FE%FD");
        assert_eq!(sanitize_invalid_breed(&[0xC0, 0xAF]), "%C0%AF");
        assert_eq!(sanitize_invalid_breed(b"ab\xFFcd"), "ab%FFcd");
    }

    #[test]
    fn percent_decode_form_matches_form_urlencoded_for_valid_input() {
        for input in [
            "bulldog",
            "bull+dog",
            "bull%20dog",
            "%62ulldog",
            "%ZZ",
            "bulldog%",
            "bull%2",
            "%F0%9F%90%B6",
            "a%2Bb",
        ] {
            let ours = percent_decode_form(input.as_bytes());
            let theirs: String = form_urlencoded::parse(format!("k={input}").as_bytes())
                .next()
                .unwrap()
                .1
                .into_owned();
            assert_eq!(ours, theirs.as_bytes(), "{input}");
        }
        assert_eq!(percent_decode_form(b"%ff%FE"), vec![0xFF, 0xFE]);
    }

    #[tokio::test]
    async fn list_multiple_sub_breeds_reports_invalid_utf8_exactly() {
        for (query, expected) in [
            ("breeds=%ff%fe%fd", "%FF%FE%FD"),
            ("breeds=%c0%af", "%C0%AF"),
            ("breeds=bulldog&breeds=%20bull%ffdog%20", "bull%FFdog"),
        ] {
            let uri = format!("/breeds/list/subbreeds?{query}");
            let response = list_multiple_sub_breeds(
                State(multi_breed_test_state()),
                multi_breed_request(&uri),
            )
            .await;

            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{query}");
            let body = response_json(response).await;
            assert_eq!(body["invalid_breed"], expected, "{query}");
        }
    }

    #[tokio::test]
    async fn list_multiple_sub_breeds_rejects_malformed_breed_names() {
        let invalid_values = [
            ("bad-name".to_string(), "bad-name".to_string()),
            ("hound123".to_string(), "hound123".to_string()),
            ("%00".to_string(), "%00".to_string()),
            ("%F0%9F%92%A5".to_string(), "%F0%9F%92%A5".to_string()),
            ("bull%26dog".to_string(), "bull%26dog".to_string()),
            ("bull+dog".to_string(), "bull%20dog".to_string()),
            (
                "a".repeat(MAX_BREED_SEGMENT_LEN + 1),
                "a".repeat(MAX_INVALID_BREED_DISPLAY_LEN),
            ),
        ];

        for (value, expected_invalid_breed) in invalid_values {
            let uri = format!("/breeds/list/subbreeds?breeds={value}");
            let response = list_multiple_sub_breeds(
                State(multi_breed_test_state()),
                multi_breed_request(&uri),
            )
            .await;

            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{value}");
            let body = response_json(response).await;
            assert_eq!(body["status"], "error");
            assert_eq!(body["message"], INVALID_MULTI_BREED_MESSAGE);
            assert_eq!(body["invalid_breed"], expected_invalid_breed);
            let invalid_breed = body["invalid_breed"].as_str().unwrap();
            assert!(invalid_breed.len() <= MAX_INVALID_BREED_DISPLAY_LEN);
            assert!(invalid_breed.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'%')
            }));
        }
    }

    #[tokio::test]
    async fn list_multiple_sub_breeds_requires_at_least_one_breed() {
        let response = list_multiple_sub_breeds(
            State(multi_breed_test_state()),
            multi_breed_request("/breeds/list/subbreeds"),
        )
        .await;

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = response_json(response).await;
        assert_eq!(body["status"], "error");
        assert_eq!(body["code"], 400);
        assert!(body["message"].as_str().unwrap().contains("breeds"));
    }

    #[tokio::test]
    async fn list_multiple_sub_breeds_rejects_empty_or_wrong_case_parameters() {
        for uri in [
            "/breeds/list/subbreeds?breeds=",
            "/breeds/list/subbreeds?breeds=&breeds=bulldog",
            "/breeds/list/subbreeds?BREEDS=bulldog",
        ] {
            let response =
                list_multiple_sub_breeds(State(multi_breed_test_state()), multi_breed_request(uri))
                    .await;

            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
            let body = response_json(response).await;
            assert_eq!(body["status"], "error");
            assert_eq!(body["code"], 400);
            assert!(body.get("invalid_breed").is_none());
        }
    }

    #[tokio::test]
    async fn list_multiple_sub_breeds_rejects_too_many_values() {
        let query = format!(
            "{}breeds=beagle",
            "breeds=beagle&".repeat(MAX_MULTI_BREED_VALUES)
        );
        let uri = format!("/breeds/list/subbreeds?{query}");
        let response =
            list_multiple_sub_breeds(State(multi_breed_test_state()), multi_breed_request(&uri))
                .await;

        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = response_json(response).await;
        assert_eq!(body["code"], 400);
        assert!(body["message"].as_str().unwrap().contains("256"));
    }

    /// Covers valid counts and inputs that must fall back to one.
    #[test]
    fn parse_count_or_default_one_behaves_as_expected() {
        assert_eq!(parse_count_or_default_one("1"), 1);
        assert_eq!(parse_count_or_default_one("7"), 7);
        assert_eq!(parse_count_or_default_one("0"), 1);
        assert_eq!(parse_count_or_default_one("-5"), 1);
        assert_eq!(parse_count_or_default_one("+5"), 1);
        assert_eq!(parse_count_or_default_one("abc"), 1);
        assert_eq!(parse_count_or_default_one("1e10"), 1);

        let long_with_leading_zeroes = format!("{}7", "0".repeat(40));
        assert_eq!(parse_count_or_default_one(&long_with_leading_zeroes), 7);

        let huge = "9".repeat(500);
        assert_eq!(parse_count_or_default_one(&huge), 1);
    }

    /// Ensures sampling returns no duplicate URLs and never exceeds available images.
    #[test]
    fn sample_breed_images_returns_unique_urls_up_to_available_count() {
        let breeds = vec![vec![0, 1, 2], vec![3]];
        let urls = vec![
            "a-1".to_string(),
            "a-2".to_string(),
            "a-3".to_string(),
            "b-1".to_string(),
        ];
        let mut rng = fastrand::Rng::with_seed(42);

        let selected = sample_breed_images(&mut rng, &breeds, &urls, 10);

        assert_eq!(selected.len(), urls.len());
        assert_eq!(
            selected.iter().collect::<BTreeSet<_>>().len(),
            selected.len()
        );
    }

    /// Full-list samples keep every item but do not preserve the source order.
    #[test]
    fn choose_multiple_shuffled_randomizes_full_list() {
        let input: Vec<_> = (0..8).collect();
        fastrand::seed(42);

        let selected = choose_multiple_shuffled(input.iter().copied(), input.len());

        assert_ne!(selected, input);
        assert_eq!(
            selected.iter().collect::<BTreeSet<_>>(),
            input.iter().collect::<BTreeSet<_>>()
        );
    }

    /// Checks that a breed with one image is as likely as a breed with many images.
    #[test]
    fn single_pick_is_uniform_over_breeds_not_images() {
        let urls: Vec<String> = (0..101).map(|i| i.to_string()).collect();
        let breeds = vec![(0..100).collect(), vec![100]];
        let mut rng = fastrand::Rng::with_seed(42);

        let hits = (0..10_000)
            .filter(|_| sample_breed_images(&mut rng, &breeds, &urls, 1)[0] == "100")
            .count();

        assert!((4_500..5_500).contains(&hits));
    }

    /// Accepts valid TCP ports and rejects empty, zero, malformed, or out-of-range values.
    #[test]
    fn parse_port_behaves_as_expected() {
        assert_eq!(parse_port("1"), Ok(1));
        assert_eq!(parse_port("3000"), Ok(3000));
        assert_eq!(parse_port("65535"), Ok(65535));
        assert!(parse_port("").is_err());
        assert!(parse_port("0").is_err());
        assert!(parse_port("65536").is_err());
        assert!(parse_port("abc").is_err());
    }

    /// The one set of rules build.rs applies to every manifest entry.
    #[test]
    fn parse_manifest_entry_accepts_only_jpgs_in_breed_folders() {
        assert_eq!(
            parse_manifest_entry(b"dog-api-images/hound-afghan/n02088094_1003.jpg"),
            Ok(manifest::ManifestEntry {
                path: "hound-afghan/n02088094_1003.jpg",
                breed: "hound",
                sub_breed: Some("afghan"),
            })
        );

        for invalid in [
            &b"dog-api-images/"[..],
            b"dog-api-images/beagle/",
            b"dog-api-images//bad.jpg",
            b"dog-api-images/beagle.jpg",
            b"dog-api-images/beagle/notes.txt",
            b"dog-api-images/beagle/.jpg",
            b"dog-api-images/Beagle/solo.jpg",
            b"dog-api-images/beagle/\xff.jpg",
            b"beagle/solo.jpg",
        ] {
            assert!(
                parse_manifest_entry(invalid).is_err(),
                "{}",
                String::from_utf8_lossy(invalid)
            );
        }
    }

    /// Builds image URLs and breed maps from a manifest of valid entries.
    #[test]
    fn parse_manifest_builds_urls_and_breed_maps() {
        let manifest = b"dog-api-images/beagle/solo.jpg\0\
            dog-api-images/beagle-english/sub.jpg\0";

        let images = parse_manifest(manifest);

        assert_eq!(
            images,
            vec![
                ManifestImage {
                    url: "https://images.dog.ceo/breeds/beagle/solo.jpg".to_string(),
                    breed: "beagle",
                    sub_breed: None,
                },
                ManifestImage {
                    url: "https://images.dog.ceo/breeds/beagle-english/sub.jpg".to_string(),
                    breed: "beagle",
                    sub_breed: Some("english"),
                },
            ]
        );
        assert_eq!(
            build_breed_map(&images),
            BTreeMap::from([("beagle".to_string(), vec!["english".to_string()])])
        );
        assert_eq!(
            build_breed_image_map(&images)
                .get("beagle")
                .map(Vec::as_slice),
            Some(&[0, 1][..])
        );
        assert_eq!(
            build_sub_breed_image_map(&images)
                .get("beagle")
                .and_then(|sub_breeds| sub_breeds.get("english"))
                .map(Vec::as_slice),
            Some(&[1][..])
        );
    }

    /// Verifies that alphabetic breed segments are accepted and lowercased.
    #[test]
    fn normalize_breed_segment_accepts_and_normalizes_ascii_letters() {
        assert_eq!(normalize_breed_segment("hound").as_deref(), Some("hound"));
        assert_eq!(normalize_breed_segment("HOUND").as_deref(), Some("hound"));
        assert_eq!(normalize_breed_segment("German").as_deref(), Some("german"));

        let maximum_length = "a".repeat(MAX_BREED_SEGMENT_LEN);
        assert_eq!(
            normalize_breed_segment(&maximum_length).as_deref(),
            Some(maximum_length.as_str())
        );
    }

    /// Accepts valid breed folders and rejects names incompatible with route segments.
    #[test]
    fn parse_breed_folder_enforces_route_segment_rules() {
        assert_eq!(
            manifest::parse_breed_folder("danishswedish-farmdog"),
            Ok(("danishswedish", Some("farmdog")))
        );
        assert_eq!(manifest::parse_breed_folder("beagle"), Ok(("beagle", None)));
        assert!(manifest::parse_breed_folder("breed-sub-breed").is_err());
        assert!(manifest::parse_breed_folder("German-shepherd").is_err());
        assert!(manifest::parse_breed_folder("breed-list").is_err());
        assert!(manifest::parse_breed_folder("images").is_err());
        assert!(manifest::parse_breed_folder(&"a".repeat(MAX_BREED_SEGMENT_LEN + 1)).is_err());
    }

    /// Rejects empty, nonalphabetic, non-ASCII, and overlong breed segments.
    #[test]
    fn normalize_breed_segment_rejects_invalid_inputs() {
        assert_eq!(normalize_breed_segment(""), None);
        assert_eq!(normalize_breed_segment("hound123"), None);
        assert_eq!(normalize_breed_segment("hound-afghan"), None);
        assert_eq!(normalize_breed_segment("hound/afghan"), None);
        assert_eq!(normalize_breed_segment("💥"), None);

        let too_long = "a".repeat(MAX_BREED_SEGMENT_LEN + 1);
        assert_eq!(normalize_breed_segment(&too_long), None);
    }

    /// A small manifest with known contents, so route tests can check exact
    /// results: beagle has three images and no sub-breeds, hound has two
    /// sub-breeds, and pembroke has a single image.
    const TEST_MANIFEST: &[u8] = b"dog-api-images/beagle/b1.jpg\0\
        dog-api-images/beagle/b2.jpg\0\
        dog-api-images/beagle/b3.jpg\0\
        dog-api-images/hound-afghan/a1.jpg\0\
        dog-api-images/hound-afghan/a2.jpg\0\
        dog-api-images/hound-basset/s1.jpg\0\
        dog-api-images/pembroke/p1.jpg\0";

    const PUBLIC_CACHE: &str = "public, max-age=300, s-maxage=600, stale-while-revalidate=30";

    fn image(path: &str) -> String {
        format!("https://images.dog.ceo/breeds/{path}")
    }

    /// Sends a GET through the full router and returns the status, the
    /// Cache-Control header and the JSON body.
    async fn call(app: &Router, uri: &str) -> (StatusCode, String, serde_json::Value) {
        let response = app.clone().oneshot(multi_breed_request(uri)).await.unwrap();
        let status = response.status();
        let cache = response.headers()[CACHE_CONTROL]
            .to_str()
            .unwrap()
            .to_string();
        (status, cache, response_json(response).await)
    }

    fn strings(value: &serde_json::Value) -> Vec<String> {
        value
            .as_array()
            .unwrap_or_else(|| panic!("expected an array, got {value}"))
            .iter()
            .map(|item| item.as_str().unwrap().to_string())
            .collect()
    }

    fn assert_distinct(items: &[String], uri: &str) {
        assert_eq!(
            items.iter().collect::<BTreeSet<_>>().len(),
            items.len(),
            "{uri} repeated an item: {items:?}"
        );
    }

    /// The full-list routes return every breed, served from the JSON cached at startup.
    #[tokio::test]
    async fn list_routes_return_every_breed() {
        let app = build_router(build_state(TEST_MANIFEST));

        let (status, cache, body) = call(&app, "/breeds/list/all").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cache, PUBLIC_CACHE);
        assert_eq!(
            body,
            serde_json::json!({
                "message": {"beagle": [], "hound": ["afghan", "basset"], "pembroke": []},
                "status": "success"
            })
        );

        let (status, cache, body) = call(&app, "/breeds/list").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cache, PUBLIC_CACHE);
        assert_eq!(
            body,
            serde_json::json!({"message": ["beagle", "hound", "pembroke"], "status": "success"})
        );
    }

    /// Single random picks are strings; `{count}` routes return lists of distinct
    /// items, capped at what exists, with a malformed or zero count meaning one.
    #[tokio::test]
    async fn random_routes_return_strings_or_distinct_lists() {
        let app = build_router(build_state(TEST_MANIFEST));
        let all_images: Vec<String> = [
            "beagle/b1.jpg",
            "beagle/b2.jpg",
            "beagle/b3.jpg",
            "hound-afghan/a1.jpg",
            "hound-afghan/a2.jpg",
            "hound-basset/s1.jpg",
            "pembroke/p1.jpg",
        ]
        .map(image)
        .to_vec();
        let main_breeds = ["beagle", "hound", "pembroke"].map(String::from).to_vec();

        let (status, cache, body) = call(&app, "/breeds/image/random").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cache, "no-store");
        assert!(all_images.contains(&body["message"].as_str().unwrap().to_string()));

        let (_, _, body) = call(&app, "/breeds/list/random").await;
        assert!(main_breeds.contains(&body["message"].as_str().unwrap().to_string()));

        let (_, _, body) = call(&app, "/breeds/list/all/random").await;
        let picked = body["message"].as_object().unwrap();
        assert_eq!(picked.len(), 1, "{body}");
        let (breed, subs) = picked.iter().next().unwrap();
        let expected_subs = if breed == "hound" {
            serde_json::json!(["afghan", "basset"])
        } else {
            serde_json::json!([])
        };
        assert_eq!(subs, &expected_subs);

        for (uri, expected_len, allowed) in [
            ("/breeds/image/random/3", 3, &all_images),
            ("/breeds/image/random/99", 7, &all_images),
            ("/breeds/image/random/0", 1, &all_images),
            ("/breeds/image/random/abc", 1, &all_images),
            ("/breeds/list/random/2", 2, &main_breeds),
            ("/breeds/list/random/99", 3, &main_breeds),
            ("/breeds/list/random/1", 1, &main_breeds),
            ("/breeds/list/random/0", 1, &main_breeds),
        ] {
            let (status, cache, body) = call(&app, uri).await;
            assert_eq!(status, StatusCode::OK, "{uri}");
            assert_eq!(cache, "no-store", "{uri}");
            let items = strings(&body["message"]);
            assert_eq!(items.len(), expected_len, "{uri}");
            assert!(items.iter().all(|item| allowed.contains(item)), "{uri}");
            assert_distinct(&items, uri);
        }

        for (uri, expected_len) in [
            ("/breeds/list/all/random/2", 2),
            ("/breeds/list/all/random/99", 3),
            ("/breeds/list/all/random/abc", 1),
        ] {
            let (status, _, body) = call(&app, uri).await;
            assert_eq!(status, StatusCode::OK, "{uri}");
            let picked = body["message"].as_object().unwrap();
            assert_eq!(picked.len(), expected_len, "{uri}");
            if let Some(subs) = picked.get("hound") {
                assert_eq!(subs, &serde_json::json!(["afghan", "basset"]), "{uri}");
            }
        }
    }

    /// Each breed-level `{count}` route has its own branch for a count of one,
    /// and caps larger counts at the images or sub-breeds available.
    #[tokio::test]
    async fn breed_count_routes_handle_one_and_cap_at_what_exists() {
        let app = build_router(build_state(TEST_MANIFEST));

        for (uri, expected_len, prefix) in [
            ("/breed/beagle/images/random/1", 1, "beagle/"),
            ("/breed/beagle/images/random/2", 2, "beagle/"),
            ("/breed/beagle/images/random/50", 3, "beagle/"),
            ("/breed/hound/afghan/images/random/1", 1, "hound-afghan/"),
            ("/breed/hound/afghan/images/random/50", 2, "hound-afghan/"),
        ] {
            let (status, _, body) = call(&app, uri).await;
            assert_eq!(status, StatusCode::OK, "{uri}");
            let items = strings(&body["message"]);
            assert_eq!(items.len(), expected_len, "{uri}");
            assert!(
                items.iter().all(|url| url.starts_with(&image(prefix))),
                "{uri}"
            );
            assert_distinct(&items, uri);
        }

        for (uri, expected_len) in [
            ("/breed/hound/list/random/1", 1),
            ("/breed/hound/list/random/50", 2),
        ] {
            let (status, _, body) = call(&app, uri).await;
            assert_eq!(status, StatusCode::OK, "{uri}");
            let items = strings(&body["message"]);
            assert_eq!(items.len(), expected_len, "{uri}");
            assert!(
                items.iter().all(|sub| sub == "afghan" || sub == "basset"),
                "{uri}"
            );
            assert_distinct(&items, uri);
        }
    }

    /// An invalid main breed name is the main-breed 404 everywhere. On sub-breed
    /// routes a well-formed but unknown main breed is the sub-breed 404, as on
    /// dog.ceo. A breed without sub-breeds has its own 404 on the random sub-breed
    /// routes. Breed errors are cached like breed data; other 404s are not.
    #[tokio::test]
    async fn breed_routes_return_the_right_not_found() {
        let app = build_router(build_state(TEST_MANIFEST));
        let main = serde_json::json!({
            "status": "error",
            "message": "Breed not found (main breed does not exist)",
            "code": 404
        });
        let sub = serde_json::json!({
            "status": "error",
            "message": "Breed not found (sub breed does not exist)",
            "code": 404
        });
        let no_subs = serde_json::json!({
            "status": "error",
            "message": "Breed not found (no sub breeds exist for this main breed)",
            "code": 404
        });
        let too_long = "a".repeat(MAX_BREED_SEGMENT_LEN + 1);

        let mut cases = Vec::new();
        for breed in ["hound1", "hound-x", "h%20ound", too_long.as_str()] {
            for route in [
                "images",
                "images/random",
                "images/random/2",
                "list",
                "list/random",
                "list/random/2",
                "afghan/images",
                "afghan/images/random",
                "afghan/images/random/2",
            ] {
                cases.push((format!("/breed/{breed}/{route}"), &main));
            }
        }
        for route in ["images", "images/random", "images/random/2", "list"] {
            cases.push((format!("/breed/nope/{route}"), &main));
        }
        for route in ["list/random", "list/random/2"] {
            cases.push((format!("/breed/nope/{route}"), &main));
            cases.push((format!("/breed/beagle/{route}"), &no_subs));
            cases.push((format!("/breed/pembroke/{route}"), &no_subs));
        }
        for path in [
            "nope/afghan",
            "hound/nope",
            "hound/afghan1",
            "hound/a-b",
            "beagle/afghan",
        ] {
            for route in ["images", "images/random", "images/random/2"] {
                cases.push((format!("/breed/{path}/{route}"), &sub));
            }
        }

        for (uri, expected) in cases {
            let (status, cache, body) = call(&app, &uri).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
            assert_eq!(&body, expected, "{uri}");
            let expected_cache = if uri.contains("/random") {
                "no-store"
            } else {
                PUBLIC_CACHE
            };
            assert_eq!(cache, expected_cache, "{uri}");
        }

        let (status, cache, _) = call(&app, "/no/such/route").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(cache, "no-store");
    }

    /// The misspelt corgi path a deployed client uses must keep returning a
    /// Pembroke image; see `random_corgi_pembroke_image_endpoint`.
    #[tokio::test]
    async fn corgi_pembroke_typo_returns_a_pembroke_image() {
        let app = build_router(build_state(TEST_MANIFEST));
        let (status, cache, body) = call(&app, "/breed/corgi/pembroke/images/random").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cache, "no-store");
        assert_eq!(
            body,
            serde_json::json!({"message": image("pembroke/p1.jpg"), "status": "success"})
        );
    }

    /// With no images loaded the single-pick routes return 500 with a message and
    /// no code, and the list routes return empty results.
    #[tokio::test]
    async fn empty_manifest_gives_no_data_errors_and_empty_lists() {
        let app = build_router(build_state(b""));

        for (uri, message) in [
            ("/breeds/image/random", "No images available"),
            ("/breeds/list/random", "No breeds available"),
        ] {
            let (status, _, body) = call(&app, uri).await;
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{uri}");
            assert_eq!(
                body,
                serde_json::json!({"message": message, "status": "error"}),
                "{uri}"
            );
        }

        for (uri, message) in [
            ("/breeds/list/all", serde_json::json!({})),
            ("/breeds/list/all/random", serde_json::json!({})),
            ("/breeds/list/all/random/3", serde_json::json!({})),
            ("/breeds/list", serde_json::json!([])),
            ("/breeds/list/random/3", serde_json::json!([])),
            ("/breeds/image/random/3", serde_json::json!([])),
        ] {
            let (status, _, body) = call(&app, uri).await;
            assert_eq!(status, StatusCode::OK, "{uri}");
            assert_eq!(
                body,
                serde_json::json!({"message": message, "status": "success"}),
                "{uri}"
            );
        }
        assert_eq!(
            call(&app, "/breed/corgi/pembroke/images/random").await.0,
            StatusCode::NOT_FOUND
        );
    }

    /// Image counts stop at MAX_RANDOM_IMAGES_PER_REQUEST however many are asked for.
    #[tokio::test]
    async fn random_image_counts_are_capped_at_the_maximum() {
        let app = build_router(build_state(MANIFEST_BYTES));
        for uri in [
            "/breeds/image/random/5000",
            "/breeds/image/random/99999999999999999999999",
            "/breed/hound/images/random/5000",
        ] {
            let (status, _, body) = call(&app, uri).await;
            assert_eq!(status, StatusCode::OK, "{uri}");
            let items = strings(&body["message"]);
            if uri.starts_with("/breeds/image/random/9") {
                // Too large for usize, so it counts as malformed: one image.
                assert_eq!(items.len(), 1, "{uri}");
            } else if uri.starts_with("/breed/hound") {
                let hound_images = call(&app, "/breed/hound/images").await.2["message"]
                    .as_array()
                    .unwrap()
                    .len();
                assert_eq!(
                    items.len(),
                    hound_images.min(MAX_RANDOM_IMAGES_PER_REQUEST),
                    "{uri}"
                );
            } else {
                assert_eq!(items.len(), MAX_RANDOM_IMAGES_PER_REQUEST, "{uri}");
            }
            assert_distinct(&items, uri);
        }
    }

    /// Taking some but not all of one breed's images picks distinct ones.
    #[test]
    fn sample_breed_images_takes_part_of_a_breed_without_repeats() {
        let urls: Vec<String> = (0..6).map(|i| i.to_string()).collect();
        let breeds = vec![vec![0, 1, 2, 3, 4, 5]];
        let mut rng = fastrand::Rng::with_seed(7);

        for count in 2..6 {
            let selected = sample_breed_images(&mut rng, &breeds, &urls, count);
            assert_eq!(selected.len(), count);
            assert_eq!(
                selected.iter().collect::<BTreeSet<_>>().len(),
                count,
                "{selected:?}"
            );
        }
    }

    /// Every kind of breed 404 is counted under its reason, per route and in
    /// total, and unmatched paths are counted by shape, without the path itself
    /// ever appearing in `/stats`.
    #[tokio::test]
    async fn stats_count_404s_by_reason() {
        let app = build_router(build_state(TEST_MANIFEST));
        for uri in [
            "/breed/hound1/images",
            "/breed/nope/images",
            "/breed/nope/images/random",
            "/breed/hound/afghan1/images",
            "/breed/hound/nope/images",
            "/breed/nope/afghan/images",
            "/breed/beagle/list/random",
            "/breeds/list/subbreeds?breeds=nope",
            "/breeds/list/subbreeds?breeds=no%20pe",
            "/breeds/image/PierisSoignee",
            "/wp-admin/install.php",
            "/breed/hound",
        ] {
            call(&app, uri).await;
        }

        let (_, _, body) = call(&app, "/stats").await;
        let message = &body["message"];
        assert_eq!(message["not_found"]["total"], 12);
        assert_eq!(
            message["not_found"]["by_reason"],
            serde_json::json!({
                "main_breed_invalid": 2,
                "main_breed_unknown": 4,
                "no_sub_breeds": 1,
                "removed_breed_info_route": 1,
                "scanner_probe": 1,
                "sub_breed_invalid": 1,
                "sub_breed_unknown": 1,
                "unknown_breeds_image_path": 1
            })
        );
        let reasons = |endpoint: &str| {
            message["endpoints"]
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["endpoint"] == endpoint)
                .unwrap()["not_found_reasons"]
                .clone()
        };
        assert_eq!(
            reasons("/breed/{breed}/{sub_breed}/images"),
            serde_json::json!({"main_breed_unknown": 1, "sub_breed_invalid": 1, "sub_breed_unknown": 1})
        );
        assert_eq!(
            reasons(stats::UNMATCHED_ROUTE),
            serde_json::json!({
                "removed_breed_info_route": 1,
                "scanner_probe": 1,
                "unknown_breeds_image_path": 1
            })
        );
        // Successful routes have no not_found_reasons key at all.
        assert!(
            message["endpoints"]
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["endpoint"] == "/stats")
                .unwrap()
                .get("not_found_reasons")
                .is_none()
        );
        let text = body.to_string();
        for leaked in ["PierisSoignee", "wp-admin", "hound1", "nope"] {
            assert!(!text.contains(leaked), "/stats shows {leaked}");
        }
    }

    /// Missing breed names count towards the real breed they looked like, in
    /// every kind of breed route, and `/stats` shows only real breed paths.
    #[tokio::test]
    async fn stats_show_which_breed_missing_names_looked_like() {
        let app = build_router(build_state(TEST_MANIFEST));
        for uri in [
            "/breed/houndafghan/images",
            "/breed/afghanhound/images/random",
            "/breed/beagel/list",
            "/breed/Beagle-X/images/random/2",
            "/breed/afghan/hound/images",
            "/breed/hound/afgan/images/random",
            "/breed/houndd/basset/images",
            "/breeds/list/subbreeds?breeds=pembrok",
            "/breeds/list/subbreeds?breeds=%3Cscript%3E",
            "/breed/catdog/images",
        ] {
            assert_eq!(call(&app, uri).await.0, StatusCode::NOT_FOUND, "{uri}");
        }

        let (_, _, body) = call(&app, "/stats").await;
        let not_found = &body["message"]["not_found"];
        assert_eq!(
            not_found["breed_near_misses"],
            serde_json::json!([
                {"looked_like": "hound/afghan", "requests": 4},
                {"looked_like": "beagle", "requests": 2},
                {"looked_like": "hound/basset", "requests": 1},
                {"looked_like": "pembroke", "requests": 1},
            ])
        );
        assert_eq!(not_found["unrecognised_breed_names"], 2);
        let text = body.to_string();
        for leaked in [
            "houndafghan",
            "beagel",
            "afgan",
            "script",
            "catdog",
            "pembrok\"",
        ] {
            assert!(!text.contains(leaked), "/stats shows {leaked}");
        }
    }

    /// `/stats` shows the commit and build time build.rs recorded.
    #[tokio::test]
    async fn stats_show_build_commit_and_time() {
        let app = build_router(build_state(TEST_MANIFEST));
        let (_, _, body) = call(&app, "/stats").await;
        let build = &body["message"]["build"];
        assert_eq!(build["git_commit"], env!("DOG_CEO_GIT_COMMIT"));
        assert!(!build["git_commit"].as_str().unwrap().is_empty());
        let built_at = build["built_at_unix"].as_u64().unwrap();
        let started_at = body["message"]["process_started_at_unix"].as_u64().unwrap();
        assert!(built_at > 1_700_000_000, "{built_at}");
        assert!(built_at <= started_at, "built after the process started");
    }

    /// `/stats` shows recent traffic, counting requests in the current minute.
    #[tokio::test]
    async fn stats_show_recent_traffic() {
        let app = build_router(build_state(TEST_MANIFEST));
        call(&app, "/breeds/list").await;
        call(&app, "/nope").await;
        let (_, _, body) = call(&app, "/stats").await;
        let recent = &body["message"]["recent"];
        // The two requests above, in this minute or (across a minute
        // boundary) the last complete one. /stats itself is counted after it
        // answers.
        let current = recent["current_minute"]["requests"].as_u64().unwrap();
        let previous = recent["per_minute"]
            .as_array()
            .unwrap()
            .last()
            .map_or(0, |m| m["requests"].as_u64().unwrap());
        assert_eq!(current + previous, 2);
        for window in ["last_5_minutes", "last_60_minutes"] {
            for key in [
                "minutes",
                "requests",
                "client_errors",
                "server_errors",
                "requests_per_second",
            ] {
                assert!(recent[window].get(key).is_some(), "{window}.{key}");
            }
        }
    }

    /// `/stats` shows coarse latency for routes with hits, and none for the rest.
    #[tokio::test]
    async fn stats_show_latency_per_route() {
        let app = build_router(build_state(TEST_MANIFEST));
        call(&app, "/breeds/list").await;
        call(&app, "/breeds/list").await;
        let (_, _, body) = call(&app, "/stats").await;
        let endpoints = body["message"]["endpoints"].as_array().unwrap();
        let find = |path: &str| {
            endpoints
                .iter()
                .find(|e| e["endpoint"] == path)
                .unwrap_or_else(|| panic!("{path} missing"))
        };

        let latency = &find("/breeds/list")["latency"];
        let buckets = latency["buckets"].as_object().unwrap();
        // serde_json::Value sorts keys, so only the set of labels can be checked
        // here; the order is checked in stats.rs on the raw JSON.
        let mut labels: Vec<&str> = buckets.keys().map(String::as_str).collect();
        labels.sort_unstable();
        assert_eq!(
            labels,
            [
                "100_to_500ms",
                "100us_to_250us",
                "1_to_5ms",
                "250us_to_1ms",
                "25_to_100ms",
                "500ms_and_over",
                "5_to_25ms",
                "under_100us"
            ]
        );
        assert_eq!(
            buckets.values().map(|v| v.as_u64().unwrap()).sum::<u64>(),
            2
        );
        for key in ["median", "p95"] {
            assert!(labels.contains(&latency[key].as_str().unwrap()), "{key}");
        }
        assert!(find("/breeds/list/random").get("latency").is_none());
    }

    /// Checks the status, body and attached reason of the breed 404 helpers.
    #[tokio::test]
    async fn not_found_helpers_return_expected_payloads() {
        for (error, message, reason) in [
            (
                main_breed_not_found(NotFoundReason::MainBreedUnknown),
                "Breed not found (main breed does not exist)",
                NotFoundReason::MainBreedUnknown,
            ),
            (
                sub_breed_not_found(NotFoundReason::SubBreedInvalid),
                "Breed not found (sub breed does not exist)",
                NotFoundReason::SubBreedInvalid,
            ),
            (
                no_sub_breeds(),
                "Breed not found (no sub breeds exist for this main breed)",
                NotFoundReason::NoSubBreeds,
            ),
        ] {
            let response = error.into_response();
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
            assert_eq!(response.extensions().get::<NotFoundReason>(), Some(&reason));
            assert_eq!(
                response_json(response).await,
                serde_json::json!({"status": "error", "message": message, "code": 404})
            );
        }

        let (fallback_status, Json(fallback_body)) = not_found_fallback().await;
        assert_eq!(fallback_status, StatusCode::NOT_FOUND);
        assert_eq!(fallback_body.status, "error");
        assert_eq!(fallback_body.message, "Not found");
        assert_eq!(fallback_body.code, 404);
    }
}
