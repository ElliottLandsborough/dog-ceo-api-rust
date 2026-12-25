"""One-pass analysis of nginx access logs (combined format + trailing "X-Forwarded-For")."""
import gzip
import re
import sys
from collections import Counter, defaultdict
from pathlib import Path

LINE = re.compile(
    r'^(?P<remote>\S+) \S+ \S+ \[(?P<day>[^:]+):(?P<hour>\d\d):(?P<min>\d\d):\d\d [^\]]+\] '
    r'"(?P<req>[^"]*)" (?P<status>\d{3}) (?P<bytes>\d+|-) "(?P<ref>[^"]*)" "(?P<ua>[^"]*)"'
    r'(?: "(?P<xff>[^"]*)")?'
)

ROUTES = [
    (re.compile(r"^/api/breeds/image/random$"), "/api/breeds/image/random"),
    (re.compile(r"^/api/breeds/image/random/[^/]+$"), "/api/breeds/image/random/{count}"),
    (re.compile(r"^/api/breeds/list/all$"), "/api/breeds/list/all"),
    (re.compile(r"^/api/breeds/list/all/random$"), "/api/breeds/list/all/random"),
    (re.compile(r"^/api/breeds/list/all/random/[^/]+$"), "/api/breeds/list/all/random/{count}"),
    (re.compile(r"^/api/breeds/list$"), "/api/breeds/list"),
    (re.compile(r"^/api/breeds/list/random$"), "/api/breeds/list/random"),
    (re.compile(r"^/api/breeds/list/random/[^/]+$"), "/api/breeds/list/random/{count}"),
    (re.compile(r"^/api/breeds/list/subbreeds$"), "/api/breeds/list/subbreeds"),
    (re.compile(r"^/api/breed/[^/]+/list$"), "/api/breed/{breed}/list"),
    (re.compile(r"^/api/breed/[^/]+/list/random$"), "/api/breed/{breed}/list/random"),
    (re.compile(r"^/api/breed/[^/]+/list/random/[^/]+$"), "/api/breed/{breed}/list/random/{count}"),
    (re.compile(r"^/api/breed/[^/]+/images$"), "/api/breed/{breed}/images"),
    (re.compile(r"^/api/breed/[^/]+/images/random$"), "/api/breed/{breed}/images/random"),
    (re.compile(r"^/api/breed/[^/]+/images/random/[^/]+$"), "/api/breed/{breed}/images/random/{count}"),
    (re.compile(r"^/api/breed/[^/]+/[^/]+/images$"), "/api/breed/{breed}/{sub}/images"),
    (re.compile(r"^/api/breed/[^/]+/[^/]+/images/random$"), "/api/breed/{breed}/{sub}/images/random"),
    (re.compile(r"^/api/breed/[^/]+/[^/]+/images/random/[^/]+$"), "/api/breed/{breed}/{sub}/images/random/{count}"),
    (re.compile(r"^/api/breed/[^/]+/[^/]+$"), "/api/breed/{breed}/{sub} (info)"),
    (re.compile(r"^/api/breed/[^/]+$"), "/api/breed/{breed} (info)"),
    (re.compile(r"^/api/stats$"), "/api/stats"),
]
SCAN = re.compile(r"(\.env|wp-|\.php|\.git|\.\./|%2e%2e|/admin|/cgi-bin|\.aws|\.ssh|phpmyadmin|/vendor/|\.sql|\.bak|config\.json|/actuator|/boaform|/HNAP|/owa/)", re.I)
BREED_SEG = re.compile(r"^/api/breed/([^/]+)(?:/([^/]+))?/")


def route_of(path):
    for rx, name in ROUTES:
        if rx.match(path):
            return name
    return None


def site_of(path):
    if path.startswith("/api/breed") or path == "/api/stats" or path.startswith("/img/") or path in ("/", "/dog-api/", "/dog-api") or path.startswith("/dog-api/"):
        return "dog"
    if path.startswith("/api/"):
        return "other-api"  # e.g. troleum /api/stations
    return "other"


def opener(p):
    return gzip.open(p, "rt", errors="replace") if p.suffix == ".gz" else open(p, errors="replace")


def main(log_dir):
    files = sorted(Path(log_dir).glob("access.log*"))
    total = bad = 0
    per_day = Counter(); per_day_status = defaultdict(Counter); per_minute = Counter()
    status = Counter(); methods = Counter(); sites = Counter(); bytes_total = 0
    route_status = defaultdict(Counter)
    p404 = Counter(); p404_route = defaultdict(Counter); p404_unmatched = Counter()
    bad_breeds = Counter(); bad_subs = Counter(); bad_breed_examples = {}
    p400 = Counter(); p5xx = Counter(); p499 = Counter(); s5xx_day = Counter()
    ua = Counter(); ua404 = Counter(); ref = Counter(); ips = Counter(); ip404 = Counter()
    scans = Counter(); scan_ips = Counter(); queries = Counter(); query_paths = Counter()
    count_param = Counter(); upper = Counter()
    first = last = None
    for f in files:
        with opener(f) as fh:
            for line in fh:
                total += 1
                m = LINE.match(line)
                if not m:
                    bad += 1
                    continue
                d = m.group("day"); first = first or d; last = d
                st = int(m.group("status")); status[st] += 1
                per_day[d] += 1; per_day_status[d][st // 100 * 100] += 1
                per_minute[(d, m.group("hour"), m.group("min"))] += 1
                b = m.group("bytes"); bytes_total += int(b) if b != "-" else 0
                parts = m.group("req").split(" ")
                if len(parts) != 3:
                    methods["(malformed)"] += 1
                    p400[m.group("req")[:120]] += 1 if st == 400 else 0
                    continue
                method, target, _ = parts
                methods[method] += 1
                path, _, query = target.partition("?")
                site = site_of(path); sites[site] += 1
                ip = (m.group("xff") or m.group("remote")).split(",")[0].strip()
                agent = m.group("ua")
                ua[agent] += 1; ips[ip] += 1
                r = m.group("ref")
                if r not in ("-", ""):
                    ref[re.sub(r"^(https?://[^/]+).*", r"\1", r)] += 1
                route = route_of(path)
                if route:
                    route_status[route][st] += 1
                    if query:
                        queries[re.sub(r"=[^&]*", "=…", query)[:80]] += 1
                        query_paths[route] += 1
                    if any(c.isupper() for c in path):
                        upper[route] += 1
                    if route.endswith("{count}"):
                        count_param[path.rsplit("/", 1)[1][:20]] += 1
                if SCAN.search(target):
                    scans[path[:100]] += 1; scan_ips[ip] += 1
                if st == 404:
                    p404[path[:120]] += 1; ua404[agent] += 1; ip404[ip] += 1
                    if route:
                        p404_route[route][path[:120]] += 1
                        bm = BREED_SEG.match(path)
                        if bm:
                            bad_breeds[bm.group(1).lower()] += 1
                            if bm.group(2) and bm.group(2) not in ("images", "list"):
                                bad_subs[f"{bm.group(1).lower()}/{bm.group(2).lower()}"] += 1
                    elif site != "other-api":
                        p404_unmatched[path[:120]] += 1
                elif st == 400:
                    p400[target[:120]] += 1
                elif st == 499:
                    p499[path[:100]] += 1
                elif st >= 500:
                    p5xx[f"{st} {path[:100]}"] += 1; s5xx_day[d] += 1

    def top(c, n=20, title=""):
        print(f"\n## {title}")
        for k, v in c.most_common(n):
            print(f"{v:>10,}  {k}")

    print(f"files: {[f.name for f in files]}")
    print(f"lines: {total:,} (unparsed {bad:,}), {first} .. {last}, bytes sent {bytes_total/1e9:.2f} GB")
    print("\n## per day: total / 2xx / 3xx / 4xx / 5xx")
    for d in per_day:
        s = per_day_status[d]
        print(f"{d}  {per_day[d]:>10,}  {s[200]:>10,} {s[300]:>7,} {s[400]:>8,} {s[500]:>7,}")
    pm = per_minute.most_common(5)
    print("\npeak minutes:", [(f"{d} {h}:{mi}", c) for (d, h, mi), c in pm])
    top(status, 15, "status codes")
    top(methods, 10, "methods")
    top(sites, 5, "site (by path)")
    print("\n## dog.ceo API routes: hits, 404s, 404 %")
    for rname, c in sorted(route_status.items(), key=lambda kv: -sum(kv[1].values())):
        t = sum(c.values()); n404 = c[404]
        others = {k: v for k, v in c.items() if k not in (200, 404)}
        print(f"{t:>10,} {n404:>8,} {100*n404/t:6.1f}%  {rname}  {others if others else ''}")
    top(p404, 30, "top 404 paths (all, query stripped)")
    top(p404_unmatched, 25, "top 404 paths matching no dog.ceo API route")
    top(bad_breeds, 30, "breed segment in 404s on API breed routes")
    top(bad_subs, 20, "breed/sub-breed pairs in 404s")
    for rname in ("/api/breed/{breed}/images/random/{count}", "/api/breed/{breed}/{sub}/images/random"):
        top(p404_route[rname], 10, f"404 paths on {rname}")
    top(upper, 10, "API requests with uppercase in the path, by route")
    top(count_param, 15, "count values used on {count} routes")
    top(query_paths, 10, "API requests with a query string, by route")
    top(queries, 10, "query string shapes on API routes")
    top(p400, 15, "400 requests")
    top(p5xx, 15, "5xx")
    top(s5xx_day, 10, "5xx by day")
    top(p499, 10, "499 (client closed before response)")
    top(scans, 20, "scanner/attack-looking paths")
    top(scan_ips, 10, "IPs sending scanner-looking requests")
    top(ips, 15, "top client IPs (X-Forwarded-For)")
    top(ip404, 15, "top client IPs by 404s")
    top(ua, 20, "top user agents")
    top(ua404, 15, "top user agents by 404s")
    top(ref, 20, "top referrer sites")


if __name__ == "__main__":
    main(sys.argv[1])
