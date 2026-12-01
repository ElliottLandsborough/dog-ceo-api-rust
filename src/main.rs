mod breed_folder;

use ahash::AHashMap;
use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, Request, State},
    http::{
        StatusCode,
        header::{CACHE_CONTROL, CONTENT_TYPE},
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use rand::RngExt;
use rand::rngs::SmallRng;
use rand::seq::{IndexedRandom, SliceRandom};
use serde::Serialize;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use breed_folder::{MAX_BREED_SEGMENT_LEN, parse_breed_folder};

type FastMap<K, V> = AHashMap<K, V>;
type UrlId = usize;

// Embedded at compile time. File is no longer needed at runtime.
const MANIFEST_BYTES: &[u8] = include_bytes!("../manifest.nul");
const MAX_COUNT_INPUT_LEN: usize = 32;
const DEFAULT_PORT: u16 = 3000;

thread_local! {
    static FAST_RNG: RefCell<SmallRng> = RefCell::new(rand::make_rng());
}

/// Runs a random operation with this thread's reusable RNG.
///
/// Keeping the generator thread-local avoids sharing it across request workers.
fn with_fast_rng<T>(f: impl FnOnce(&mut SmallRng) -> T) -> T {
    FAST_RNG.with(|rng| {
        let mut rng = rng.borrow_mut();
        f(&mut rng)
    })
}

/// Returns a reference to a uniformly selected item, or `None` for an empty slice.
fn pick_random_ref<T>(items: &[T]) -> Option<&T> {
    if items.is_empty() {
        None
    } else {
        Some(&items[fastrand::usize(..items.len())])
    }
}

/// Parses the NUL-delimited manifest, keeping only JPG files inside nonempty breed folders.
fn parse_manifest(bytes: &[u8]) -> Vec<PathBuf> {
    bytes
        .split(|b| *b == 0)
        .filter(|entry| is_breed_image_path(entry))
        .map(bytes_to_path)
        .collect()
}

/// Checks that a manifest entry has a nonempty first folder and a JPG filename.
fn is_breed_image_path(entry: &[u8]) -> bool {
    let relative_path = entry.strip_prefix(b"dog-api-images/").unwrap_or(entry);
    let Some(folder_end) = relative_path.iter().position(|byte| *byte == b'/') else {
        return false;
    };

    let folder = &relative_path[..folder_end];
    let image_path = &relative_path[folder_end + 1..];
    let file_name = image_path
        .rsplit(|byte| *byte == b'/')
        .next()
        .unwrap_or_default();

    !folder.is_empty() && file_name.len() > b".jpg".len() && file_name.ends_with(b".jpg")
}

struct AppState {
    urls: Vec<String>,
    breeds_lookup: FastMap<String, Vec<String>>,
    main_breeds: Vec<String>,
    breed_images: FastMap<String, usize>,
    main_breed_images: Vec<Vec<UrlId>>,
    sub_breed_images: FastMap<String, FastMap<String, Vec<UrlId>>>,
    list_all_breeds_json: Bytes,
    list_main_breeds_json: Bytes,
}

/// Resolves a breed name to its image IDs in the shared breed-image storage.
fn get_breed_images<'a>(state: &'a AppState, breed: &str) -> Option<&'a [UrlId]> {
    state
        .breed_images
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
    rng: &mut SmallRng,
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
        let open_index = rng.random_range(..open.len());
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
            selected.extend(
                images
                    .sample(rng, take_from_breed)
                    .map(|&image_id| urls[image_id].as_str()),
            );
        }
    }
    selected.shuffle(rng);
    selected
}

/// Returns a capped number of distinct random image URLs across breeds.
async fn random_images(Path(count): Path<String>, State(state): State<Arc<AppState>>) -> Response {
    let count = parse_count_or_default_one(&count);
    let capped = count.min(1_000).min(state.urls.len());
    let urls = with_fast_rng(|rng| {
        sample_breed_images(rng, &state.main_breed_images, &state.urls, capped)
    });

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
    let selected = if capped == 1 {
        pick_random_ref(&state.main_breeds)
            .map(|s| vec![s.as_str()])
            .unwrap_or_default()
    } else {
        with_fast_rng(|rng| {
            state
                .main_breeds
                .sample(rng, capped)
                .map(String::as_str)
                .collect::<Vec<&str>>()
        })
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

    if let Some(breed) = selected {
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

/// Returns up to the requested number of distinct main breeds and their sub-breeds.
async fn random_all_breeds_count(
    Path(count): Path<String>,
    State(state): State<Arc<AppState>>,
) -> Response {
    let count = parse_count_or_default_one(&count);
    let capped = count.min(state.main_breeds.len());

    let selected = with_fast_rng(|rng| {
        state
            .main_breeds
            .sample(rng, capped)
            .map(String::as_str)
            .collect::<Vec<&str>>()
    });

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

    response.headers_mut().insert(
        CACHE_CONTROL,
        cache_value.parse().expect("valid cache-control header"),
    );

    response
}

/// Lists image URLs for a validated main breed, returning 404 when it is unknown.
async fn breed_images_endpoint(
    Path(breed): Path<String>,
    State(state): State<Arc<AppState>>,
) -> Result<Response, (StatusCode, Json<NotFoundWithCodeResponse>)> {
    let Some(breed) = normalize_breed_segment(&breed) else {
        return Err(main_breed_not_found());
    };

    match get_breed_images(&state, breed.as_ref()) {
        Some(images) if !images.is_empty() => Ok(Json(RandomImageRefsResponse {
            message: images.iter().map(|&i| state.urls[i].as_str()).collect(),
            status: "success",
        })
        .into_response()),
        _ => Err((
            StatusCode::NOT_FOUND,
            Json(NotFoundWithCodeResponse {
                status: "error",
                message: "Breed not found (main breed does not exist)",
                code: 404,
            }),
        )),
    }
}

/// Returns one random image URL for a validated main breed.
async fn random_breed_image_endpoint(
    Path(breed): Path<String>,
    State(state): State<Arc<AppState>>,
) -> Result<Response, (StatusCode, Json<NotFoundWithCodeResponse>)> {
    let Some(breed) = normalize_breed_segment(&breed) else {
        return Err(main_breed_not_found());
    };

    match get_breed_images(&state, breed.as_ref()) {
        Some(images) if !images.is_empty() => {
            let selected = pick_random_ref(images).map(|&i| state.urls[i].as_str());
            let image = selected.unwrap_or_default();

            Ok(Json(RandomImageRefResponse {
                message: image,
                status: "success",
            })
            .into_response())
        }
        _ => Err((
            StatusCode::NOT_FOUND,
            Json(NotFoundWithCodeResponse {
                status: "error",
                message: "Breed not found (main breed does not exist)",
                code: 404,
            }),
        )),
    }
}

/// Returns up to the requested number of distinct image URLs for one main breed.
async fn random_breed_images_endpoint(
    Path((breed, count)): Path<(String, String)>,
    State(state): State<Arc<AppState>>,
) -> Result<Response, (StatusCode, Json<NotFoundWithCodeResponse>)> {
    let Some(breed) = normalize_breed_segment(&breed) else {
        return Err(main_breed_not_found());
    };
    let count = parse_count_or_default_one(&count);

    match get_breed_images(&state, breed.as_ref()) {
        Some(images) if !images.is_empty() => {
            let capped = count.min(1_000).min(images.len());
            let selected = if capped == 1 {
                pick_random_ref(images)
                    .map(|&i| vec![state.urls[i].as_str()])
                    .unwrap_or_default()
            } else {
                with_fast_rng(|rng| {
                    images
                        .sample(rng, capped)
                        .map(|&i| state.urls[i].as_str())
                        .collect::<Vec<&str>>()
                })
            };

            Ok(Json(RandomImagesPickedRefResponse {
                message: selected,
                status: "success",
            })
            .into_response())
        }
        _ => Err((
            StatusCode::NOT_FOUND,
            Json(NotFoundWithCodeResponse {
                status: "error",
                message: "Breed not found (main breed does not exist)",
                code: 404,
            }),
        )),
    }
}

/// Lists the sub-breeds for a validated main breed.
async fn list_sub_breeds_endpoint(
    Path(breed): Path<String>,
    State(state): State<Arc<AppState>>,
) -> Result<Response, (StatusCode, Json<NotFoundWithCodeResponse>)> {
    let Some(breed) = normalize_breed_segment(&breed) else {
        return Err(main_breed_not_found());
    };

    match state.breeds_lookup.get(breed.as_ref()) {
        Some(sub_breeds) => Ok(Json(RandomImagesRefResponse {
            message: sub_breeds.as_slice(),
            status: "success",
        })
        .into_response()),
        None => Err((
            StatusCode::NOT_FOUND,
            Json(NotFoundWithCodeResponse {
                status: "error",
                message: "Breed not found (main breed does not exist)",
                code: 404,
            }),
        )),
    }
}

/// Returns one random sub-breed, distinguishing unknown breeds from breeds without sub-breeds.
async fn random_sub_breed_endpoint(
    Path(breed): Path<String>,
    State(state): State<Arc<AppState>>,
) -> Result<Response, (StatusCode, Json<NotFoundWithCodeResponse>)> {
    let Some(breed) = normalize_breed_segment(&breed) else {
        return Err(main_breed_not_found());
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
        Some(_) => Err((
            StatusCode::NOT_FOUND,
            Json(NotFoundWithCodeResponse {
                status: "error",
                message: "Breed not found (no sub breeds exist for this main breed)",
                code: 404,
            }),
        )),
        None => Err((
            StatusCode::NOT_FOUND,
            Json(NotFoundWithCodeResponse {
                status: "error",
                message: "Breed not found (main breed does not exist)",
                code: 404,
            }),
        )),
    }
}

/// Returns up to the requested number of distinct sub-breeds for one main breed.
async fn random_sub_breeds_endpoint(
    Path((breed, count)): Path<(String, String)>,
    State(state): State<Arc<AppState>>,
) -> Result<Response, (StatusCode, Json<NotFoundWithCodeResponse>)> {
    let Some(breed) = normalize_breed_segment(&breed) else {
        return Err(main_breed_not_found());
    };
    let count = parse_sub_breed_random_count(&count);

    match state.breeds_lookup.get(breed.as_ref()) {
        Some(sub_breeds) if !sub_breeds.is_empty() => {
            let capped = count.min(sub_breeds.len());
            let selected = if capped == 1 {
                pick_random_ref(sub_breeds)
                    .map(|s| vec![s.as_str()])
                    .unwrap_or_default()
            } else {
                with_fast_rng(|rng| {
                    sub_breeds
                        .sample(rng, capped)
                        .map(String::as_str)
                        .collect::<Vec<&str>>()
                })
            };

            Ok(Json(RandomImagesPickedRefResponse {
                message: selected,
                status: "success",
            })
            .into_response())
        }
        Some(_) => Err((
            StatusCode::NOT_FOUND,
            Json(NotFoundWithCodeResponse {
                status: "error",
                message: "Breed not found (no sub breeds exist for this main breed)",
                code: 404,
            }),
        )),
        None => Err((
            StatusCode::NOT_FOUND,
            Json(NotFoundWithCodeResponse {
                status: "error",
                message: "Breed not found (main breed does not exist)",
                code: 404,
            }),
        )),
    }
}

/// Lists image URLs for a validated main-breed and sub-breed pair.
async fn sub_breed_images_endpoint(
    Path((breed, sub_breed)): Path<(String, String)>,
    State(state): State<Arc<AppState>>,
) -> Result<Response, (StatusCode, Json<NotFoundWithCodeResponse>)> {
    let Some(breed) = normalize_breed_segment(&breed) else {
        return Err(main_breed_not_found());
    };
    let Some(sub_breed) = normalize_breed_segment(&sub_breed) else {
        return Err(sub_breed_not_found());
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
        _ => Err(sub_breed_not_found()),
    }
}

/// Returns one random image URL for a validated main-breed and sub-breed pair.
async fn random_sub_breed_image_endpoint(
    Path((breed, sub_breed)): Path<(String, String)>,
    State(state): State<Arc<AppState>>,
) -> Result<Response, (StatusCode, Json<NotFoundWithCodeResponse>)> {
    let Some(breed) = normalize_breed_segment(&breed) else {
        return Err(main_breed_not_found());
    };
    let Some(sub_breed) = normalize_breed_segment(&sub_breed) else {
        return Err(sub_breed_not_found());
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
        _ => Err((
            StatusCode::NOT_FOUND,
            Json(NotFoundWithCodeResponse {
                status: "error",
                message: "Breed not found (sub breed does not exist)",
                code: 404,
            }),
        )),
    }
}

/// Workaround for a typo in a deployed client URL: serve a Pembroke image for this
/// exact path to prevent repeated 404s. Remove it only after that client is corrected.
async fn random_corgi_pembroke_image_endpoint(
    State(state): State<Arc<AppState>>,
) -> Result<Response, (StatusCode, Json<NotFoundWithCodeResponse>)> {
    random_breed_image_endpoint(Path(String::from("pembroke")), State(state)).await
}

/// Returns up to the requested number of distinct image URLs for a sub-breed.
async fn random_sub_breed_images_endpoint(
    Path((breed, sub_breed, count)): Path<(String, String, String)>,
    State(state): State<Arc<AppState>>,
) -> Result<Response, (StatusCode, Json<NotFoundWithCodeResponse>)> {
    let Some(breed) = normalize_breed_segment(&breed) else {
        return Err(main_breed_not_found());
    };
    let Some(sub_breed) = normalize_breed_segment(&sub_breed) else {
        return Err(sub_breed_not_found());
    };
    let count = parse_count_or_default_one(&count);
    let maybe_images = state
        .sub_breed_images
        .get(breed.as_ref())
        .and_then(|subs| subs.get(sub_breed.as_ref()));

    match maybe_images {
        Some(images) if !images.is_empty() => {
            let capped = count.min(1_000).min(images.len());
            let selected = if capped == 1 {
                pick_random_ref(images)
                    .map(|&i| vec![state.urls[i].as_str()])
                    .unwrap_or_default()
            } else {
                with_fast_rng(|rng| {
                    images
                        .sample(rng, capped)
                        .map(|&i| state.urls[i].as_str())
                        .collect::<Vec<&str>>()
                })
            };

            Ok(Json(RandomImagesPickedRefResponse {
                message: selected,
                status: "success",
            })
            .into_response())
        }
        _ => Err((
            StatusCode::NOT_FOUND,
            Json(NotFoundWithCodeResponse {
                status: "error",
                message: "Breed not found (sub breed does not exist)",
                code: 404,
            }),
        )),
    }
}

/// Reports that breed metadata is unavailable after validating the requested breed.
async fn breed_info_endpoint(
    Path(breed): Path<String>,
    State(state): State<Arc<AppState>>,
) -> Result<Json<RandomImageResponse>, (StatusCode, Json<NotFoundWithCodeResponse>)> {
    let Some(breed) = normalize_breed_segment(&breed) else {
        return Err(main_breed_not_found());
    };

    if state.breeds_lookup.contains_key(breed.as_ref()) {
        return Err((
            StatusCode::NOT_FOUND,
            Json(NotFoundWithCodeResponse {
                status: "error",
                message: "Breed not found (No info file for this breed exists)",
                code: 404,
            }),
        ));
    }

    Err(main_breed_not_found())
}

/// Validates a main-breed/sub-breed pair and reports that metadata is unavailable.
async fn sub_breed_info_endpoint(
    Path((breed, sub_breed)): Path<(String, String)>,
    State(state): State<Arc<AppState>>,
) -> Result<Json<RandomImageResponse>, (StatusCode, Json<NotFoundWithCodeResponse>)> {
    let Some(breed) = normalize_breed_segment(&breed) else {
        return Err(main_breed_not_found());
    };
    let Some(sub_breed) = normalize_breed_segment(&sub_breed) else {
        return Err(sub_breed_not_found());
    };

    let Some(sub_breeds) = state.breeds_lookup.get(breed.as_ref()) else {
        return Err(main_breed_not_found());
    };

    if !sub_breeds.iter().any(|s| s == sub_breed.as_ref()) {
        return Err(sub_breed_not_found());
    }

    Err((
        StatusCode::NOT_FOUND,
        Json(NotFoundWithCodeResponse {
            status: "error",
            message: "Breed not found (No info file for this breed exists)",
            code: 404,
        }),
    ))
}

/// Converts a manifest path into its public Dog CEO image URL.
fn to_public_url(path: &PathBuf) -> String {
    let path_str = path.to_string_lossy();
    let trimmed = path_str
        .strip_prefix("dog-api-images/")
        .unwrap_or(&path_str);
    format!("https://images.dog.ceo/breeds/{trimmed}")
}

/// Parses a positive decimal count; malformed, zero, negative, or oversized input becomes one.
fn parse_count_or_default_one(value: &str) -> usize {
    if value.len() > MAX_COUNT_INPUT_LEN {
        return 1;
    }

    let b = value.as_bytes();
    let (mut i, neg) = match b.first().copied() {
        Some(b'+') => (1, false),
        Some(b'-') => (1, true),
        Some(_) => (0, false),
        None => return 1,
    };
    if i == b.len() {
        return 1;
    }
    let mut n = 0usize;
    while i < b.len() {
        let d = b[i].wrapping_sub(b'0');
        if d > 9 {
            return 1;
        }
        n = match n.checked_mul(10).and_then(|v| v.checked_add(d as usize)) {
            Some(v) if v <= isize::MAX as usize || neg && v == isize::MAX as usize + 1 => v,
            _ => return 1,
        };
        i += 1;
    }
    if neg || n == 0 { 1 } else { n }
}

/// Parses a sub-breed count, treating negative values as the API's default of ten.
fn parse_sub_breed_random_count(value: &str) -> usize {
    if value.len() > MAX_COUNT_INPUT_LEN {
        return 1;
    }

    let b = value.as_bytes();
    let (mut i, neg) = match b.first().copied() {
        Some(b'+') => (1, false),
        Some(b'-') => (1, true),
        Some(_) => (0, false),
        None => return 1,
    };
    if i == b.len() {
        return 1;
    }
    let mut n = 0usize;
    while i < b.len() {
        let d = b[i].wrapping_sub(b'0');
        if d > 9 {
            return 1;
        }
        n = match n.checked_mul(10).and_then(|v| v.checked_add(d as usize)) {
            Some(v) if v <= isize::MAX as usize || neg && v == isize::MAX as usize + 1 => v,
            _ => return 1,
        };
        i += 1;
    }
    if neg {
        if n == 0 { 1 } else { 10 }
    } else if n == 0 {
        1
    } else {
        n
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

/// Creates the standard 404 response for a missing or invalid main breed.
fn main_breed_not_found() -> (StatusCode, Json<NotFoundWithCodeResponse>) {
    (
        StatusCode::NOT_FOUND,
        Json(NotFoundWithCodeResponse {
            status: "error",
            message: "Breed not found (main breed does not exist)",
            code: 404,
        }),
    )
}

/// Creates the standard 404 response for a missing or invalid sub-breed.
fn sub_breed_not_found() -> (StatusCode, Json<NotFoundWithCodeResponse>) {
    (
        StatusCode::NOT_FOUND,
        Json(NotFoundWithCodeResponse {
            status: "error",
            message: "Breed not found (sub breed does not exist)",
            code: 404,
        }),
    )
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

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;

    /// Covers valid counts and inputs that must fall back to one.
    #[test]
    fn parse_count_or_default_one_behaves_as_expected() {
        assert_eq!(parse_count_or_default_one("1"), 1);
        assert_eq!(parse_count_or_default_one("7"), 7);
        assert_eq!(parse_count_or_default_one("0"), 1);
        assert_eq!(parse_count_or_default_one("-5"), 1);
        assert_eq!(parse_count_or_default_one("abc"), 1);
        assert_eq!(parse_count_or_default_one("1e10"), 1);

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
        let mut rng = SmallRng::seed_from_u64(42);

        let selected = sample_breed_images(&mut rng, &breeds, &urls, 10);

        assert_eq!(selected.len(), urls.len());
        assert_eq!(
            selected.iter().collect::<BTreeSet<_>>().len(),
            selected.len()
        );
    }

    /// Checks that a breed with one image is as likely as a breed with many images.
    #[test]
    fn single_pick_is_uniform_over_breeds_not_images() {
        let urls: Vec<String> = (0..101).map(|i| i.to_string()).collect();
        let breeds = vec![(0..100).collect(), vec![100]];
        let mut rng = SmallRng::seed_from_u64(42);

        let hits = (0..10_000)
            .filter(|_| sample_breed_images(&mut rng, &breeds, &urls, 1)[0] == "100")
            .count();

        assert!((4_500..5_500).contains(&hits));
    }

    /// Covers the special negative-count behavior used for random sub-breeds.
    #[test]
    fn parse_sub_breed_random_count_behaves_as_expected() {
        assert_eq!(parse_sub_breed_random_count("1"), 1);
        assert_eq!(parse_sub_breed_random_count("12"), 12);
        assert_eq!(parse_sub_breed_random_count("0"), 1);
        assert_eq!(parse_sub_breed_random_count("-1"), 10);
        assert_eq!(parse_sub_breed_random_count("-999"), 10);
        assert_eq!(parse_sub_breed_random_count("abc"), 1);

        let huge = "9".repeat(500);
        assert_eq!(parse_sub_breed_random_count(&huge), 1);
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

    /// Filters directory entries and non-JPG files before building breed maps.
    #[test]
    fn parse_manifest_keeps_only_jpg_files_in_breed_folders() {
        let manifest = b"dog-api-images/\0\
            dog-api-images//bad.jpg\0\
            dog-api-images/beagle/notes.txt\0\
            dog-api-images/beagle/\0\
            dog-api-images/beagle.jpg\0\
            dog-api-images/beagle/solo.jpg\0\
            dog-api-images/beagle-english/sub.jpg\0";

        let paths = parse_manifest(manifest);

        assert_eq!(
            paths,
            vec![
                PathBuf::from("dog-api-images/beagle/solo.jpg"),
                PathBuf::from("dog-api-images/beagle-english/sub.jpg"),
            ]
        );
        assert_eq!(
            build_breed_map(&paths),
            BTreeMap::from([("beagle".to_string(), vec!["english".to_string()])])
        );
        assert_eq!(
            build_breed_image_map(&paths)
                .get("beagle")
                .map(Vec::as_slice),
            Some(&[0, 1][..])
        );
        assert_eq!(
            build_sub_breed_image_map(&paths)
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
    }

    /// Accepts valid breed folders and rejects names incompatible with route segments.
    #[test]
    fn parse_breed_folder_enforces_route_segment_rules() {
        assert_eq!(
            parse_breed_folder("danishswedish-farmdog"),
            Ok(("danishswedish", Some("farmdog")))
        );
        assert_eq!(parse_breed_folder("beagle"), Ok(("beagle", None)));
        assert!(parse_breed_folder("breed-sub-breed").is_err());
        assert!(parse_breed_folder("German-shepherd").is_err());
        assert!(parse_breed_folder("breed-list").is_err());
        assert!(parse_breed_folder("images").is_err());
        assert!(parse_breed_folder(&"a".repeat(MAX_BREED_SEGMENT_LEN + 1)).is_err());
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

    /// Checks the status and response bodies returned by the not-found handlers.
    #[tokio::test]
    async fn not_found_helpers_return_expected_payloads() {
        let (main_status, Json(main_body)) = main_breed_not_found();
        assert_eq!(main_status, StatusCode::NOT_FOUND);
        assert_eq!(main_body.status, "error");
        assert_eq!(
            main_body.message,
            "Breed not found (main breed does not exist)"
        );
        assert_eq!(main_body.code, 404);

        let (sub_status, Json(sub_body)) = sub_breed_not_found();
        assert_eq!(sub_status, StatusCode::NOT_FOUND);
        assert_eq!(sub_body.status, "error");
        assert_eq!(
            sub_body.message,
            "Breed not found (sub breed does not exist)"
        );
        assert_eq!(sub_body.code, 404);

        let (fallback_status, Json(fallback_body)) = not_found_fallback().await;
        assert_eq!(fallback_status, StatusCode::NOT_FOUND);
        assert_eq!(fallback_body.status, "error");
        assert_eq!(fallback_body.message, "Not found");
        assert_eq!(fallback_body.code, 404);
    }
}

/// Builds an ordered mapping from each main breed to its distinct sorted sub-breeds.
fn build_breed_map(paths: &[PathBuf]) -> BTreeMap<String, Vec<String>> {
    let mut temp: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for path in paths {
        let path_str = path.to_string_lossy();
        let trimmed = path_str
            .strip_prefix("dog-api-images/")
            .unwrap_or(&path_str);
        let Some(folder) = trimmed.split('/').next() else {
            continue;
        };

        let (breed, sub_breed) = parse_breed_folder(folder).unwrap_or_else(|error| {
            panic!("invalid breed folder '{folder}' in manifest path '{path_str}': {error}")
        });

        if let Some(sub_breed) = sub_breed {
            temp.entry(breed.to_string())
                .or_default()
                .insert(sub_breed.to_string());
        } else {
            temp.entry(breed.to_string()).or_default();
        }
    }

    temp.into_iter()
        .map(|(breed, subbreeds)| (breed, subbreeds.into_iter().collect()))
        .collect()
}

/// Groups manifest image indexes by their main breed, derived from each folder name.
fn build_breed_image_map(paths: &[PathBuf]) -> FastMap<String, Vec<UrlId>> {
    let mut out: FastMap<String, Vec<UrlId>> = FastMap::new();

    for (i, path) in paths.iter().enumerate() {
        let path_str = path.to_string_lossy();
        let trimmed = path_str
            .strip_prefix("dog-api-images/")
            .unwrap_or(&path_str);
        let Some(folder) = trimmed.split('/').next() else {
            continue;
        };

        let (breed, _) = parse_breed_folder(folder).unwrap_or_else(|error| {
            panic!("invalid breed folder '{folder}' in manifest path '{path_str}': {error}")
        });

        out.entry(breed.to_string()).or_default().push(i);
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

/// Groups manifest image indexes by the validated lowercase main-breed and sub-breed names.
fn build_sub_breed_image_map(paths: &[PathBuf]) -> FastMap<String, FastMap<String, Vec<UrlId>>> {
    let mut out: FastMap<String, FastMap<String, Vec<UrlId>>> = FastMap::new();

    for (i, path) in paths.iter().enumerate() {
        let path_str = path.to_string_lossy();
        let trimmed = path_str
            .strip_prefix("dog-api-images/")
            .unwrap_or(&path_str);
        let Some(folder) = trimmed.split('/').next() else {
            continue;
        };

        let (breed, sub_breed) = parse_breed_folder(folder).unwrap_or_else(|error| {
            panic!("invalid breed folder '{folder}' in manifest path '{path_str}': {error}")
        });

        if let Some(sub_breed) = sub_breed {
            out.entry(breed.to_string())
                .or_default()
                .entry(sub_breed.to_string())
                .or_default()
                .push(i);
        }
    }

    out
}

/// Preserves the original Unix path bytes when constructing a path from the manifest.
#[cfg(unix)]
fn bytes_to_path(bytes: &[u8]) -> PathBuf {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(OsStr::from_bytes(bytes))
}

/// Converts a manifest path to a platform path, replacing invalid UTF-8 lossily.
#[cfg(not(unix))]
fn bytes_to_path(bytes: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}

/// Loads image and breed data, builds the router, and serves requests on the configured port.
async fn run_server() {
    let manifest_paths = parse_manifest(MANIFEST_BYTES);
    let urls: Vec<String> = manifest_paths.iter().map(to_public_url).collect();
    let breeds = build_breed_map(&manifest_paths);
    let breeds_lookup: FastMap<String, Vec<String>> =
        breeds.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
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
    let (breed_images, main_breed_images) =
        index_breed_images(&main_breeds, build_breed_image_map(&manifest_paths));
    let sub_breed_images = build_sub_breed_image_map(&manifest_paths);
    println!("Loaded {} manifest entries", urls.len());
    println!("Loaded {} breeds", breeds.len());

    let state = AppState {
        urls,
        breeds_lookup,
        main_breeds,
        breed_images,
        main_breed_images,
        sub_breed_images,
        list_all_breeds_json,
        list_main_breeds_json,
    };

    let app = Router::new()
        .route("/breeds/list", get(list_main_breeds))
        .route("/breeds/list/random", get(random_main_breed))
        .route("/breeds/list/random/{count}", get(random_main_breeds))
        .route("/breeds/list/all/random", get(random_all_breeds))
        .route(
            "/breeds/list/all/random/{count}",
            get(random_all_breeds_count),
        )
        .route("/breeds/image/random/{count}", get(random_images))
        .route("/breeds/image/random", get(random_image))
        .route("/breeds/list/all", get(list_all_breeds))
        .route("/breed/{breed}/list", get(list_sub_breeds_endpoint))
        .route("/breed/{breed}/list/random", get(random_sub_breed_endpoint))
        .route(
            "/breed/{breed}/list/random/{count}",
            get(random_sub_breeds_endpoint),
        )
        .route(
            "/breed/{breed}/{sub_breed}/images",
            get(sub_breed_images_endpoint),
        )
        .route(
            "/breed/{breed}/{sub_breed}/images/random",
            get(random_sub_breed_image_endpoint),
        )
        .route(
            "/breed/corgi/pembroke/images/random",
            get(random_corgi_pembroke_image_endpoint),
        )
        .route(
            "/breed/{breed}/{sub_breed}/images/random/{count}",
            get(random_sub_breed_images_endpoint),
        )
        .route("/breed/{breed}/images", get(breed_images_endpoint))
        .route(
            "/breed/{breed}/images/random",
            get(random_breed_image_endpoint),
        )
        .route(
            "/breed/{breed}/images/random/{count}",
            get(random_breed_images_endpoint),
        )
        .route("/breed/{breed}/{sub_breed}", get(sub_breed_info_endpoint))
        .route("/breed/{breed}", get(breed_info_endpoint))
        .fallback(not_found_fallback)
        .layer(middleware::from_fn(cache_control_middleware))
        .with_state(Arc::new(state));

    let port = match std::env::var("PORT") {
        Ok(value) => parse_port(&value).unwrap_or_else(|error| panic!("{error}")),
        Err(std::env::VarError::NotPresent) => DEFAULT_PORT,
        Err(std::env::VarError::NotUnicode(_)) => panic!("PORT must be valid UTF-8"),
    };
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port))
        .await
        .expect("failed to bind server");

    println!("Listening on http://0.0.0.0:{port}");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .expect("server encountered an error");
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
