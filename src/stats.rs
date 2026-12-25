//! `GET /stats`: uptime, memory, loaded data and per-endpoint hit counts.
//!
//! Counts live in memory only and start from zero each time the process starts
//! (so after every deploy).

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ahash::AHashMap;
use serde::Serialize;

/// The bucket for requests that matched no route (404 fallback).
pub const UNMATCHED_ROUTE: &str = "(unmatched)";

/// Hit counters, one per route pattern (such as `/breed/{breed}/images`), plus
/// totals by status class.
///
/// Counts are keyed by the route pattern, never the raw URL: the set of
/// patterns is fixed at startup, so made-up URLs cannot grow memory. Every
/// counter is created up front, so recording a hit takes no lock.
pub struct RequestStats {
    started_at: Instant,
    started_at_unix: u64,
    routes: Vec<(&'static str, AtomicU64)>,
    index: AHashMap<&'static str, usize>,
    unmatched: AtomicU64,
    status_2xx: AtomicU64,
    status_3xx: AtomicU64,
    status_4xx: AtomicU64,
    status_5xx: AtomicU64,
}

impl RequestStats {
    pub fn new(route_paths: impl IntoIterator<Item = &'static str>) -> Self {
        let routes: Vec<(&'static str, AtomicU64)> = route_paths
            .into_iter()
            .map(|path| (path, AtomicU64::new(0)))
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
            unmatched: AtomicU64::new(0),
            status_2xx: AtomicU64::new(0),
            status_3xx: AtomicU64::new(0),
            status_4xx: AtomicU64::new(0),
            status_5xx: AtomicU64::new(0),
        }
    }

    /// Records one request. `route` is the matched route pattern, or `None`
    /// when no route matched.
    pub fn record(&self, route: Option<&str>, status: u16) {
        let counter = route
            .and_then(|path| self.index.get(path))
            .map_or(&self.unmatched, |&i| &self.routes[i].1);
        counter.fetch_add(1, Ordering::Relaxed);

        let class = match status {
            200..=299 => &self.status_2xx,
            300..=399 => &self.status_3xx,
            400..=499 => &self.status_4xx,
            500..=599 => &self.status_5xx,
            _ => return,
        };
        class.fetch_add(1, Ordering::Relaxed);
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
            .map(|(path, count)| EndpointHits {
                endpoint: path,
                hits: count.load(Ordering::Relaxed),
            })
            .collect();
        hits.sort_by(|a, b| b.hits.cmp(&a.hits).then(a.endpoint.cmp(b.endpoint)));
        hits.push(EndpointHits {
            endpoint: UNMATCHED_ROUTE,
            hits: self.unmatched.load(Ordering::Relaxed),
        });
        hits
    }

    pub fn status_counts(&self) -> StatusCounts {
        StatusCounts {
            status_2xx: self.status_2xx.load(Ordering::Relaxed),
            status_3xx: self.status_3xx.load(Ordering::Relaxed),
            status_4xx: self.status_4xx.load(Ordering::Relaxed),
            status_5xx: self.status_5xx.load(Ordering::Relaxed),
        }
    }
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct EndpointHits {
    pub endpoint: &'static str,
    pub hits: u64,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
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
    fn counts_hits_by_route_and_status_class() {
        let stats = RequestStats::new(["/a", "/b/{x}"]);
        stats.record(Some("/b/{x}"), 200);
        stats.record(Some("/b/{x}"), 404);
        stats.record(Some("/a"), 200);
        stats.record(None, 404);
        stats.record(Some("/not-registered"), 500);

        assert_eq!(
            stats.endpoint_hits(),
            vec![
                EndpointHits {
                    endpoint: "/b/{x}",
                    hits: 2
                },
                EndpointHits {
                    endpoint: "/a",
                    hits: 1
                },
                EndpointHits {
                    endpoint: UNMATCHED_ROUTE,
                    hits: 2
                },
            ]
        );
        assert_eq!(
            stats.status_counts(),
            StatusCounts {
                status_2xx: 2,
                status_3xx: 0,
                status_4xx: 2,
                status_5xx: 1
            }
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
        assert_eq!(human_duration(Duration::from_secs(3723)), "1h2m3s");
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(20 * 1024 * 1024 + 300 * 1024), "20.3 MiB");
    }
}
