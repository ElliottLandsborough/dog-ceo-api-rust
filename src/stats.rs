//! `GET /stats`: uptime, memory, loaded data and per-endpoint hit counts.
//!
//! Counts live in memory only and start from zero each time the process starts
//! (so after every deploy).
//!
//! The page is public, so nothing a client sends is ever shown on it: requests
//! are counted against fixed labels chosen here (route patterns, status codes,
//! [`NotFoundReason`]s), never against the raw path or query. That also keeps
//! memory fixed however many different URLs are requested.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ahash::AHashMap;
use serde::Serialize;

/// The bucket for requests that matched no route (404 fallback).
pub const UNMATCHED_ROUTE: &str = "(unmatched)";

/// Why a request got a 404, as counted under `not_found` in `/stats`.
///
/// The first five come from the breed routes, which attach the reason to their
/// response (see `BreedNotFound` in main.rs). The rest describe a request that
/// matched no route at all, worked out from the shape of its path by
/// [`classify_unmatched`]. Only these labels are ever shown, never the path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotFoundReason {
    /// The main breed name is not 1 to 64 ASCII letters (e.g. `german-shepherd`).
    MainBreedInvalid,
    /// The main breed name is well formed but no such breed exists. On sub-breed
    /// routes the response body still says "sub breed does not exist", as it
    /// always has; this records the real cause.
    MainBreedUnknown,
    /// The sub-breed name is not 1 to 64 ASCII letters.
    SubBreedInvalid,
    /// The main breed exists but has no such sub-breed.
    SubBreedUnknown,
    /// A random sub-breed was asked for, but the main breed has none.
    NoSubBreeds,
    /// `/`: on dog.ceo that is a request for `/api/` itself.
    RootPath,
    /// The path contains `//`, usually a URL joined together with extra slashes.
    DoubledSlash,
    /// A scanner looking for files a web server might expose (see `PROBE_MARKERS`).
    ScannerProbe,
    /// An image file (`.jpg`, `/img/` and so on) asked for from the API instead
    /// of the image server.
    ImageFile,
    /// A real route with a `/` added at the end.
    TrailingSlash,
    /// A route's fixed words in the wrong case, such as `/Breeds/list`. (Breed
    /// names in any case already work.)
    WrongLetterCase,
    /// `/api/...`: on dog.ceo that is `/api/api/...`, the prefix given twice.
    ApiPrefixRepeated,
    /// `/breed/{breed}` or `/breed/{breed}/{sub_breed}`, the breed info routes
    /// that were removed.
    RemovedBreedInfoRoute,
    /// Any other path under `/breeds/image/`, such as the
    /// `/breeds/image/<two random words>` requests a bot network sends.
    UnknownBreedsImagePath,
    /// Any other path under `/breeds/list/`.
    UnknownBreedsListPath,
    /// Any other path under `/breed/`.
    UnknownBreedPath,
    /// Anything else.
    OtherPath,
}

impl NotFoundReason {
    /// Every reason, in the order its counters are stored.
    pub const ALL: [Self; 17] = [
        Self::MainBreedInvalid,
        Self::MainBreedUnknown,
        Self::SubBreedInvalid,
        Self::SubBreedUnknown,
        Self::NoSubBreeds,
        Self::RootPath,
        Self::DoubledSlash,
        Self::ScannerProbe,
        Self::ImageFile,
        Self::TrailingSlash,
        Self::WrongLetterCase,
        Self::ApiPrefixRepeated,
        Self::RemovedBreedInfoRoute,
        Self::UnknownBreedsImagePath,
        Self::UnknownBreedsListPath,
        Self::UnknownBreedPath,
        Self::OtherPath,
    ];

    /// The name shown in `/stats`.
    pub fn label(self) -> &'static str {
        match self {
            Self::MainBreedInvalid => "main_breed_invalid",
            Self::MainBreedUnknown => "main_breed_unknown",
            Self::SubBreedInvalid => "sub_breed_invalid",
            Self::SubBreedUnknown => "sub_breed_unknown",
            Self::NoSubBreeds => "no_sub_breeds",
            Self::RootPath => "root_path",
            Self::DoubledSlash => "doubled_slash",
            Self::ScannerProbe => "scanner_probe",
            Self::ImageFile => "image_file",
            Self::TrailingSlash => "trailing_slash",
            Self::WrongLetterCase => "wrong_letter_case",
            Self::ApiPrefixRepeated => "api_prefix_repeated",
            Self::RemovedBreedInfoRoute => "removed_breed_info_route",
            Self::UnknownBreedsImagePath => "unknown_breeds_image_path",
            Self::UnknownBreedsListPath => "unknown_breeds_list_path",
            Self::UnknownBreedPath => "unknown_breed_path",
            Self::OtherPath => "other_path",
        }
    }

    /// Where this reason's counter is stored.
    fn index(self) -> usize {
        self as usize
    }
}

/// Parts of a path that only scanners ask for: secrets, admin pages and server
/// software the API does not run. Matched case-insensitively anywhere in the path.
const PROBE_MARKERS: &[&str] = &[
    ".php",
    ".env",
    ".git",
    "wp-",
    "wordpress",
    ".sql",
    ".bak",
    ".asp",
    ".jsp",
    "cgi-bin",
    "phpmyadmin",
    "actuator",
    "xmlrpc",
    "config.json",
    "debug.log",
    ".aws",
    ".ssh",
    ".htaccess",
    "/admin",
];

/// File endings and folders of image requests sent to the API by mistake.
const IMAGE_MARKERS: &[&str] = &[".jpg", ".jpeg", ".png", ".gif", ".webp", "/img/"];

/// The fixed words in the API's routes, for spotting them in the wrong case.
const ROUTE_WORDS: &[&str] = &[
    "breed",
    "breeds",
    "list",
    "all",
    "random",
    "image",
    "images",
    "subbreeds",
    "stats",
];

/// Works out why a path matched no route, from its shape alone.
///
/// The checks run in order and the first that fits wins, so a scanner asking for
/// `/Wp-Admin/` counts as a probe rather than a case mistake. Only the returned
/// label is kept; the path itself is never stored.
pub fn classify_unmatched(path: &str) -> NotFoundReason {
    let lower = path.to_ascii_lowercase();
    // Segments without the leading slash, e.g. ["breed", "hound"].
    let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();

    if path == "/" {
        NotFoundReason::RootPath
    } else if path.contains("//") {
        NotFoundReason::DoubledSlash
    } else if PROBE_MARKERS.iter().any(|marker| lower.contains(marker)) {
        NotFoundReason::ScannerProbe
    } else if IMAGE_MARKERS.iter().any(|marker| lower.contains(marker)) {
        NotFoundReason::ImageFile
    } else if path.len() > 1 && path.ends_with('/') {
        NotFoundReason::TrailingSlash
    } else if segments.iter().any(|segment| {
        // Breed names may be in any case, so only the routes' fixed words count.
        segment.bytes().any(|b| b.is_ascii_uppercase())
            && ROUTE_WORDS.contains(&segment.to_ascii_lowercase().as_str())
    }) {
        NotFoundReason::WrongLetterCase
    } else if lower == "/api" || lower.starts_with("/api/") {
        NotFoundReason::ApiPrefixRepeated
    } else if segments[0] == "breed" && (segments.len() == 2 || segments.len() == 3) {
        NotFoundReason::RemovedBreedInfoRoute
    } else if path.starts_with("/breeds/image/") {
        NotFoundReason::UnknownBreedsImagePath
    } else if path.starts_with("/breeds/list/") {
        NotFoundReason::UnknownBreedsListPath
    } else if path.starts_with("/breed/") {
        NotFoundReason::UnknownBreedPath
    } else {
        NotFoundReason::OtherPath
    }
}

/// Status codes counted one by one. hyper allows 100 to 999, but nothing
/// here sends a code past 599; any that did would count in `hits` only.
const FIRST_STATUS: u16 = 100;
const LAST_STATUS: u16 = 599;
const STATUS_SLOTS: usize = (LAST_STATUS - FIRST_STATUS + 1) as usize;

/// Hits for one route, by exact status code and by why it was a 404.
struct RouteCounter {
    by_status: Box<[AtomicU64]>,
    other_status: AtomicU64,
    /// One counter per [`NotFoundReason`], in [`NotFoundReason::ALL`] order.
    not_found_reasons: [AtomicU64; NotFoundReason::ALL.len()],
}

impl RouteCounter {
    fn new() -> Self {
        Self {
            by_status: (0..STATUS_SLOTS).map(|_| AtomicU64::new(0)).collect(),
            other_status: AtomicU64::new(0),
            not_found_reasons: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }

    fn record(&self, status: u16, not_found: Option<NotFoundReason>) {
        let counter = match status {
            FIRST_STATUS..=LAST_STATUS => &self.by_status[usize::from(status - FIRST_STATUS)],
            _ => &self.other_status,
        };
        counter.fetch_add(1, Ordering::Relaxed);
        if let Some(reason) = not_found {
            self.not_found_reasons[reason.index()].fetch_add(1, Ordering::Relaxed);
        }
    }

    fn snapshot(&self, endpoint: &'static str) -> EndpointHits {
        let statuses: BTreeMap<u16, u64> = self
            .by_status
            .iter()
            .zip(FIRST_STATUS..)
            .map(|(count, code)| (code, count.load(Ordering::Relaxed)))
            .filter(|&(_, count)| count > 0)
            .collect();
        let hits = statuses.values().sum::<u64>() + self.other_status.load(Ordering::Relaxed);
        let not_found_reasons = NotFoundReason::ALL
            .iter()
            .map(|reason| {
                let count = self.not_found_reasons[reason.index()].load(Ordering::Relaxed);
                (reason.label(), count)
            })
            .filter(|&(_, count)| count > 0)
            .collect();
        EndpointHits {
            endpoint,
            hits,
            statuses,
            not_found_reasons,
        }
    }
}

/// Hit counters, one set per route pattern (such as `/breed/{breed}/images`),
/// each split by exact status code.
///
/// Counts are keyed by the route pattern, never the raw URL: the set of
/// patterns is fixed at startup, so made-up URLs cannot grow memory. Every
/// counter is created up front (about 4 KiB per route), so recording a hit
/// takes no lock.
pub struct RequestStats {
    started_at: Instant,
    started_at_unix: u64,
    routes: Vec<(&'static str, RouteCounter)>,
    index: AHashMap<&'static str, usize>,
    unmatched: RouteCounter,
}

impl RequestStats {
    pub fn new(route_paths: impl IntoIterator<Item = &'static str>) -> Self {
        let routes: Vec<(&'static str, RouteCounter)> = route_paths
            .into_iter()
            .map(|path| (path, RouteCounter::new()))
            .collect();
        let index = routes
            .iter()
            .enumerate()
            .map(|(i, (path, _))| (*path, i))
            .collect();
        Self {
            started_at: Instant::now(),
            started_at_unix: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
            routes,
            index,
            unmatched: RouteCounter::new(),
        }
    }

    /// Records one request. `route` is the matched route pattern, or `None`
    /// when no route matched. `not_found` is why it was a 404, when known.
    pub fn record(&self, route: Option<&str>, status: u16, not_found: Option<NotFoundReason>) {
        route
            .and_then(|path| self.index.get(path))
            .map_or(&self.unmatched, |&i| &self.routes[i].1)
            .record(status, not_found);
    }

    pub fn uptime(&self) -> Duration {
        self.started_at.elapsed()
    }

    pub fn started_at_unix(&self) -> u64 {
        self.started_at_unix
    }

    /// Hits for every route, busiest first, with the unmatched bucket last.
    pub fn endpoint_hits(&self) -> Vec<EndpointHits> {
        let mut hits: Vec<EndpointHits> = self
            .routes
            .iter()
            .map(|(path, counter)| counter.snapshot(path))
            .collect();
        hits.sort_by(|a, b| b.hits.cmp(&a.hits).then(a.endpoint.cmp(b.endpoint)));
        hits.push(self.unmatched.snapshot(UNMATCHED_ROUTE));
        hits
    }
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct EndpointHits {
    pub endpoint: &'static str,
    pub hits: u64,
    /// Hits by exact status code; codes with no hits are left out.
    pub statuses: BTreeMap<u16, u64>,
    /// 404s by [`NotFoundReason`] label; left out when there are none.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub not_found_reasons: BTreeMap<&'static str, u64>,
}

/// All 404s, and why they happened, across endpoints.
#[derive(Debug, Serialize, PartialEq, Eq, Default)]
pub struct NotFoundTotals {
    /// Every 404, including any without a known reason.
    pub total: u64,
    /// 404s by [`NotFoundReason`] label; reasons with none are left out.
    pub by_reason: BTreeMap<&'static str, u64>,
}

impl NotFoundTotals {
    /// Adds up the per-endpoint 404 counts and reasons.
    pub fn from_endpoints(endpoints: &[EndpointHits]) -> Self {
        let mut totals = Self::default();
        for endpoint in endpoints {
            totals.total += endpoint.statuses.get(&404).copied().unwrap_or(0);
            for (&label, &count) in &endpoint.not_found_reasons {
                *totals.by_reason.entry(label).or_default() += count;
            }
        }
        totals
    }
}

/// Request totals by status class and by exact code, across endpoints.
#[derive(Debug, Serialize, PartialEq, Eq, Default)]
pub struct StatusCounts {
    #[serde(rename = "2xx")]
    pub status_2xx: u64,
    #[serde(rename = "3xx")]
    pub status_3xx: u64,
    #[serde(rename = "4xx")]
    pub status_4xx: u64,
    #[serde(rename = "5xx")]
    pub status_5xx: u64,
}

impl StatusCounts {
    /// Totals the per-endpoint counts into status classes and exact codes.
    pub fn from_endpoints(endpoints: &[EndpointHits]) -> (Self, BTreeMap<u16, u64>) {
        let mut classes = Self::default();
        let mut codes: BTreeMap<u16, u64> = BTreeMap::new();
        for (&code, &count) in endpoints.iter().flat_map(|e| &e.statuses) {
            *codes.entry(code).or_default() += count;
            match code {
                200..=299 => classes.status_2xx += count,
                300..=399 => classes.status_3xx += count,
                400..=499 => classes.status_4xx += count,
                500..=599 => classes.status_5xx += count,
                _ => {}
            }
        }
        (classes, codes)
    }
}

/// The process's resident memory, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessMemory {
    /// Memory in use now (VmRSS).
    pub resident_bytes: u64,
    /// The most ever in use (VmHWM).
    pub peak_resident_bytes: u64,
}

/// Reads the process's memory use from `/proc/self/status`. Returns `None`
/// where that file does not exist (anywhere but Linux).
pub fn process_memory() -> Option<ProcessMemory> {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| parse_proc_status(&status))
}

/// Reads `VmRSS` and `VmHWM` (given in kB) from the text of `/proc/self/status`.
fn parse_proc_status(status: &str) -> Option<ProcessMemory> {
    let field_bytes = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|rest| {
                rest.trim()
                    .trim_end_matches("kB")
                    .trim()
                    .parse::<u64>()
                    .ok()
            })
            .map(|kb| kb * 1024)
    };
    Some(ProcessMemory {
        resident_bytes: field_bytes("VmRSS:")?,
        peak_resident_bytes: field_bytes("VmHWM:")?,
    })
}

/// A duration rounded to the second, written like `1h2m3s`, `4m0s` or `45s`.
pub fn human_duration(duration: Duration) -> String {
    let total = duration.as_secs_f64().round() as u64;
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    match (hours, minutes) {
        (0, 0) => format!("{seconds}s"),
        (0, _) => format!("{minutes}m{seconds}s"),
        _ => format!("{hours}h{minutes}m{seconds}s"),
    }
}

/// A byte count in binary units, like `512 B`, `1.5 KiB` or `20.3 MiB`.
pub fn human_bytes(bytes: u64) -> String {
    const UNIT: u64 = 1024;
    if bytes < UNIT {
        return format!("{bytes} B");
    }
    let mut divisor = UNIT;
    let mut prefix = 0;
    while bytes / divisor >= UNIT && prefix < 5 {
        divisor *= UNIT;
        prefix += 1;
    }
    format!(
        "{:.1} {}iB",
        bytes as f64 / divisor as f64,
        ['K', 'M', 'G', 'T', 'P', 'E'][prefix]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_hits_by_route_and_exact_status() {
        let stats = RequestStats::new(["/a", "/b/{x}"]);
        stats.record(Some("/b/{x}"), 200, None);
        stats.record(Some("/b/{x}"), 404, None);
        stats.record(Some("/b/{x}"), 404, None);
        stats.record(Some("/a"), 200, None);
        stats.record(None, 404, None);
        stats.record(Some("/not-registered"), 500, None);
        stats.record(Some("/a"), 999, None);
        stats.record(Some("/b/{x}"), 301, None);

        let endpoints = stats.endpoint_hits();
        assert_eq!(
            endpoints,
            vec![
                EndpointHits {
                    endpoint: "/b/{x}",
                    hits: 4,
                    statuses: BTreeMap::from([(200, 1), (301, 1), (404, 2)]),
                    not_found_reasons: BTreeMap::new(),
                },
                EndpointHits {
                    endpoint: "/a",
                    hits: 2,
                    statuses: BTreeMap::from([(200, 1)]),
                    not_found_reasons: BTreeMap::new(),
                },
                EndpointHits {
                    endpoint: UNMATCHED_ROUTE,
                    hits: 2,
                    statuses: BTreeMap::from([(404, 1), (500, 1)]),
                    not_found_reasons: BTreeMap::new(),
                },
            ]
        );
        assert_eq!(
            StatusCounts::from_endpoints(&endpoints),
            (
                StatusCounts {
                    status_2xx: 2,
                    status_3xx: 1,
                    status_4xx: 3,
                    status_5xx: 1
                },
                BTreeMap::from([(200, 2), (301, 1), (404, 3), (500, 1)])
            )
        );
    }

    #[test]
    fn statuses_serialize_as_an_object_keyed_by_code() {
        let mut hits = EndpointHits {
            endpoint: "/a",
            hits: 2,
            statuses: BTreeMap::from([(200, 1), (404, 1)]),
            not_found_reasons: BTreeMap::new(),
        };
        assert_eq!(
            serde_json::to_string(&hits).unwrap(),
            r#"{"endpoint":"/a","hits":2,"statuses":{"200":1,"404":1}}"#,
            "no not_found_reasons key when there are none"
        );
        hits.not_found_reasons.insert("main_breed_unknown", 1);
        assert_eq!(
            serde_json::to_string(&hits).unwrap(),
            r#"{"endpoint":"/a","hits":2,"statuses":{"200":1,"404":1},"not_found_reasons":{"main_breed_unknown":1}}"#
        );
    }

    #[test]
    fn reads_proc_status() {
        let status = "Name:\tdog\nVmHWM:\t   31000 kB\nVmRSS:\t   20480 kB\nThreads:\t5\n";
        assert_eq!(
            parse_proc_status(status),
            Some(ProcessMemory {
                resident_bytes: 20480 * 1024,
                peak_resident_bytes: 31000 * 1024
            })
        );
        assert_eq!(parse_proc_status("Name:\tx\n"), None);
        let _ = process_memory();
    }

    #[test]
    fn formats_for_people() {
        assert_eq!(human_duration(Duration::from_secs(45)), "45s");
        assert_eq!(human_duration(Duration::from_secs(240)), "4m0s");
        assert_eq!(human_duration(Duration::from_secs(3723)), "1h2m3s");
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(20 * 1024 * 1024 + 300 * 1024), "20.3 MiB");
    }

    #[test]
    fn counts_not_found_reasons_per_route_and_in_total() {
        let stats = RequestStats::new(["/breed/{breed}/images"]);
        let route = Some("/breed/{breed}/images");
        stats.record(route, 404, Some(NotFoundReason::MainBreedUnknown));
        stats.record(route, 404, Some(NotFoundReason::MainBreedUnknown));
        stats.record(route, 404, Some(NotFoundReason::MainBreedInvalid));
        stats.record(route, 200, None);
        stats.record(None, 404, Some(NotFoundReason::ScannerProbe));
        // A 404 with no known reason still counts in the total.
        stats.record(None, 404, None);

        let endpoints = stats.endpoint_hits();
        assert_eq!(
            endpoints[0].not_found_reasons,
            BTreeMap::from([("main_breed_invalid", 1), ("main_breed_unknown", 2)])
        );
        assert_eq!(
            endpoints[1].not_found_reasons,
            BTreeMap::from([("scanner_probe", 1)])
        );
        assert_eq!(
            NotFoundTotals::from_endpoints(&endpoints),
            NotFoundTotals {
                total: 5,
                by_reason: BTreeMap::from([
                    ("main_breed_invalid", 1),
                    ("main_breed_unknown", 2),
                    ("scanner_probe", 1),
                ]),
            }
        );
    }

    #[test]
    fn every_reason_has_a_distinct_label_and_slot() {
        let labels: std::collections::BTreeSet<_> =
            NotFoundReason::ALL.iter().map(|r| r.label()).collect();
        assert_eq!(labels.len(), NotFoundReason::ALL.len());
        for (i, reason) in NotFoundReason::ALL.iter().enumerate() {
            assert_eq!(reason.index(), i, "{reason:?} is out of order in ALL");
        }
    }

    #[test]
    fn classifies_unmatched_paths_by_shape() {
        use NotFoundReason::*;
        for (path, expected) in [
            ("/", RootPath),
            (
                "//api//img//deerhound-scottish//n02092002_6780.jpg",
                DoubledSlash,
            ),
            ("/breeds//list", DoubledSlash),
            ("/wp-admin/install.php", ScannerProbe),
            ("/.git/config", ScannerProbe),
            ("/.env.production", ScannerProbe),
            ("/config.json", ScannerProbe),
            ("/actuator/env", ScannerProbe),
            ("/Wp-Admin/", ScannerProbe),
            ("/img/dog.jpg", ImageFile),
            ("/hound-afghan/n02088094_1003.JPG", ImageFile),
            ("/breeds/list/all/", TrailingSlash),
            ("/breed/hound/images/", TrailingSlash),
            ("/Breeds/list", WrongLetterCase),
            ("/BREEDS/IMAGE/RANDOM", WrongLetterCase),
            ("/Stats", WrongLetterCase),
            ("/breed/hound/Images", WrongLetterCase),
            ("/api", ApiPrefixRepeated),
            ("/api/breeds/list/all", ApiPrefixRepeated),
            ("/breed/hound", RemovedBreedInfoRoute),
            ("/breed/hound/afghan", RemovedBreedInfoRoute),
            ("/breed/Hound/AFGHAN", RemovedBreedInfoRoute),
            ("/breeds/image/PierisSoignee", UnknownBreedsImagePath),
            ("/breeds/image/random/3/extra", UnknownBreedsImagePath),
            (
                "/breeds/list/all/breeds/image/random",
                UnknownBreedsListPath,
            ),
            ("/breeds/list/all/single", UnknownBreedsListPath),
            ("/breed/hound/afghan/list/random", UnknownBreedPath),
            ("/json", OtherPath),
            ("/search", OtherPath),
            ("/breeds", OtherPath),
        ] {
            assert_eq!(classify_unmatched(path), expected, "{path}");
        }
    }
}
