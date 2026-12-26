"""Summarises an archive of dog.ceo's Cloudflare analytics for HEALTH.md.

Usage: python3 cloudflare_report.py <archive folder>

The folder holds one subfolder per report, each with a CSV file per month.
The daily_* reports are exact and cover the whole zone (the API, the website
and the images). The others are Cloudflare's estimates, split by hostname.
"""
import csv
import sys
from collections import Counter, defaultdict
from pathlib import Path

API, IMAGES = "dog.ceo", "images.dog.ceo"
# Cloudflare's own errors when it cannot get an answer from the server.
UNREACHABLE = {"520", "521", "522", "523", "524"}


def rows(folder, report):
    for file in sorted((folder / report).glob("*.csv")):
        with file.open(newline="") as handle:
            yield from csv.DictReader(handle)


def is_early_hints(row):
    """Cloudflare looks in its cache for "early hints" and logs each miss as a
    504 on dog.ceo. No visitor sees them, and the daily totals leave them out."""
    return row["host"] == API and row["status"] == "504"


def table(title, counter, limit):
    total = sum(counter.values())
    print(f"\n## {title} (total {total:,})")
    for key, count in counter.most_common(limit):
        print(f"{count:>14,} {100 * count / total:6.2f}%  {key}")


def year(folder):
    totals = list(rows(folder, "daily_totals"))
    months = defaultdict(Counter)
    for row in totals:
        month = months[row["date"][:7]]
        month["days"] += 1
        for key in ("requests", "bytes", "unique_visitors", "cached_bytes"):
            month[key] += int(row[key])
    statuses = Counter()
    for row in rows(folder, "daily_by_status"):
        count, status = int(row["requests"]), row["status"]
        statuses[status] += count
        months[row["date"][:7]]["404" if status == "404" else status[0] + "xx"] += count
    countries, recent_countries, types = Counter(), Counter(), Counter()
    last_month = totals[-1]["date"][:7]
    for row in rows(folder, "daily_by_country"):
        countries[row["country"]] += int(row["requests"])
        if row["date"][:7] == last_month:
            recent_countries[row["country"]] += int(row["requests"])
    for row in rows(folder, "daily_by_content_type"):
        types[row["content_type"]] += int(row["requests"])

    print(f"# Whole zone, {totals[0]['date']} to {totals[-1]['date']} ({len(totals)} days)")
    print(f"requests {sum(int(r['requests']) for r in totals):,}, "
          f"data {sum(int(r['bytes']) for r in totals) / 1e12:.2f} TB")
    print("\n## Per day, by month: requests, GB, visitors, 404 %, 5xx %, data from cache %")
    for name, m in months.items():
        days, requests = m["days"], m["requests"]
        print(f"{name} ({days} days)  {requests / days:>10,.0f}  {m['bytes'] / days / 1e9:5.1f}"
              f"  {m['unique_visitors'] / days:>8,.0f}  {100 * m['404'] / requests:5.2f}"
              f"  {100 * m['5xx'] / requests:6.3f}  {100 * m['cached_bytes'] / m['bytes']:5.1f}")
    print("\n## Busiest days")
    for row in sorted(totals, key=lambda r: -int(r["requests"]))[:5]:
        print(row["date"], f"{int(row['requests']):,}")
    table("status codes", statuses, 14)
    table("content types", types, 4)
    table("countries", countries, 12)
    table(f"countries in {last_month}", recent_countries, 12)


def hosts(folder):
    statuses, dates = defaultdict(Counter), set()
    unreachable, daily = defaultdict(Counter), defaultdict(Counter)
    for row in rows(folder, "by_status"):
        dates.add(row["date"])
        if is_early_hints(row):
            statuses["early hints"]["504"] += int(row["requests"])
            continue
        statuses[row["host"]][row["status"]] += int(row["requests"])
        daily[row["host"]][row["date"]] += int(row["requests"])
        if row["host"] == API and row["status"] in UNREACHABLE:
            unreachable[row["date"]][row["status"]] += int(row["requests"])
    print(f"\n# By hostname (estimates), {min(dates)} to {max(dates)} ({len(dates)} days)")
    print(f"early hints lookups left out: {sum(statuses['early hints'].values()):,}")
    for host in (API, IMAGES):
        table(f"{host} status codes", statuses[host], 12)
    print("\n## dog.ceo requests per day")
    print({date: count for date, count in sorted(daily[API].items())})
    print("\n## dog.ceo server unreachable, per day")
    for date, counts in sorted(unreachable.items()):
        print(date, sum(counts.values()), dict(counts))

    data, cache = Counter(), Counter()
    for row in rows(folder, "by_host"):
        data[row["host"]] += int(row["bytes"])
    for row in rows(folder, "by_cache_status"):
        if row["host"] == IMAGES:
            cache[row["cache_status"]] += int(row["requests"])
    print("\n## data sent, GB", {host: round(data[host] / 1e9, 1) for host in (API, IMAGES)})
    table("images by cache status", cache, 8)

    paths, sizes, missing = Counter(), Counter(), Counter()
    missing_days = defaultdict(set)
    for row in rows(folder, "top_paths"):
        if row["host"] == IMAGES:
            paths[row["path"]] += int(row["requests"])
            sizes[row["path"]] += int(row["bytes"])
    for row in rows(folder, "errors_by_path"):
        if row["host"] == IMAGES and row["status"] == "404":
            missing[row["path"]] += int(row["requests"])
            missing_days[row["path"]].add(row["date"])
    table("images most requested", paths, 12)
    table("images using most data (bytes)", sizes, 15)
    table("missing images", missing, 15)
    print({path: len(missing_days[path]) for path, _ in missing.most_common(6)}, "days seen")


def origin(folder):
    """The API's answer time as Cloudflare sees it, including the network."""
    weighted, weight = Counter(), 0
    for row in rows(folder, "origin"):
        if (row["host"], row["edge_status"], row["origin_status"], row["cache_status"]) == (
                API, "200", "200", "dynamic"):
            count = int(row["requests"])
            weight += count
            for key in ("origin_ms_avg", "origin_ms_p50", "origin_ms_p95", "origin_ms_p99"):
                weighted[key] += float(row[key]) * count
    print("\n## dog.ceo 200s from the server, ms (daily figures, averaged by requests)")
    print({key: round(value / weight) for key, value in weighted.items()})


if __name__ == "__main__":
    archive = Path(sys.argv[1])
    year(archive)
    hosts(archive)
    origin(archive)
