//! `GET /stats`: uptime, memory, loaded data and per-endpoint hit counts.
//!
//! Counts live in memory only and start from zero each time the process starts
//! (so after every deploy).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ahash::AHashMap;
use serde::Serialize;

/// The bucket for requests that matched no route (404 fallback).
pub const UNMATCHED_ROUTE: &str = "(unmatched)";

/// Status codes counted one by one. hyper allows 100 to 999, but nothing
/// here sends a code past 599; any that did would count in `hits` only.
const FIRST_STATUS: u16 = 100;
const LAST_STATUS: u16 = 599;
const STATUS_SLOTS: usize = (LAST_STATUS - FIRST_STATUS + 1) as usize;

/// Hits for one route, by exact status code.
struct RouteCounter {
    by_status: Box<[AtomicU64]>,
    other_status: AtomicU64,
}

impl RouteCounter {
    fn new() -> Self {
        Self {
            by_status: (0..STATUS_SLOTS).map(|_| AtomicU64::new(0)).collect(),
            other_status: AtomicU64::new(0),
        }
    }

    fn record(&self, status: u16) {
        let counter = match status {
            FIRST_STATUS..=LAST_STATUS => &self.by_status[usize::from(status - FIRST_STATUS)],
            _ => &self.other_status,
        };
        counter.fetch_add(1, Ordering::Relaxed);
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
        EndpointHits {
            endpoint,
            hits,
            statuses,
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
    /// when no route matched.
    pub fn record(&self, route: Option<&str>, status: u16) {
        route
            .and_then(|path| self.index.get(path))
            .map_or(&self.unmatched, |&i| &self.routes[i].1)
            .record(status);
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
        stats.record(Some("/b/{x}"), 200);
        stats.record(Some("/b/{x}"), 404);
        stats.record(Some("/b/{x}"), 404);
        stats.record(Some("/a"), 200);
        stats.record(None, 404);
        stats.record(Some("/not-registered"), 500);
        stats.record(Some("/a"), 999);
        stats.record(Some("/b/{x}"), 301);

        let endpoints = stats.endpoint_hits();
        assert_eq!(
            endpoints,
            vec![
                EndpointHits {
                    endpoint: "/b/{x}",
                    hits: 4,
                    statuses: BTreeMap::from([(200, 1), (301, 1), (404, 2)]),
                },
                EndpointHits {
                    endpoint: "/a",
                    hits: 2,
                    statuses: BTreeMap::from([(200, 1)]),
                },
                EndpointHits {
                    endpoint: UNMATCHED_ROUTE,
                    hits: 2,
                    statuses: BTreeMap::from([(404, 1), (500, 1)]),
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
        let hits = EndpointHits {
            endpoint: "/a",
            hits: 2,
            statuses: BTreeMap::from([(200, 1), (404, 1)]),
        };
        assert_eq!(
            serde_json::to_string(&hits).unwrap(),
            r#"{"endpoint":"/a","hits":2,"statuses":{"200":1,"404":1}}"#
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
}
