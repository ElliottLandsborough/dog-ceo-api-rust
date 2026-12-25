import gzip, re, sys
from collections import Counter, defaultdict
from pathlib import Path
L = re.compile(r'^\S+ \S+ \S+ \[(?P<day>[^:]+):(?P<h>\d\d)[^\]]*\] "(?P<m>\S+) (?P<t>\S+) [^"]*" (?P<s>\d{3}) \S+ "(?P<ref>[^"]*)" "(?P<ua>[^"]*)"(?: "(?P<xff>[^"]*)")?')
c405 = Counter(); ip405 = Counter(); ua405 = Counter(); day405 = Counter()
bots = defaultdict(lambda: [Counter(), Counter(), Counter(), Counter()])  # day, ip, ua, ref
watch = {"/dog-api/documentation/api/integra/configuration", "/api/breeds/image/PierisSoignee", "/api/breeds/image/HeavensCohorts", "/api/breeds/list/all/breeds/image/random", "/api/breed/germanshepherd/images/random"}
xss = Counter(); xss_ip = Counter(); opt = Counter(); head_ua = Counter(); localhost_ua = Counter()
img = Counter()
for f in sorted(Path(sys.argv[1]).glob("access.log*")):
    fh = gzip.open(f, "rt", errors="replace") if f.suffix == ".gz" else open(f, errors="replace")
    for line in fh:
        m = L.match(line)
        if not m: continue
        path = m["t"].split("?")[0]; ip = (m["xff"] or "").split(",")[0]
        if m["s"] == "405":
            c405[(m["m"], path[:60])] += 1; ip405[ip] += 1; ua405[m["ua"][:80]] += 1; day405[m["day"]] += 1
        if path in watch and m["s"] == "404":
            b = bots[path]; b[0][m["day"]] += 1; b[1][ip] += 1; b[2][m["ua"][:80]] += 1; b[3][m["ref"][:60]] += 1
        if "%3C" in m["t"] or "<" in m["t"] or "onerror" in m["t"].lower() or "extractvalue" in m["t"]:
            xss[m["s"]] += 1; xss_ip[ip] += 1
        if m["m"] == "OPTIONS": opt[m["s"]] += 1
        if m["ref"].startswith("https://localhost"): localhost_ua[m["ua"][:70]] += 1
        if path.startswith("/img/") or path.startswith("//api//img"): img[(m["s"], path[:60])] += 1
def top(t, c, n=8):
    print(f"\n## {t}")
    for k, v in c.most_common(n): print(f"{v:>9,}  {k}")
top("405 by method+path", c405); top("405 IPs", ip405, 5); top("405 UAs", ua405, 5); top("405 by day", day405, 10)
for p, (d, i, u, r) in bots.items():
    print(f"\n#### {p}"); top("days", d, 10); top("ips", i, 4); top("uas", u, 3); top("refs", r, 3)
top("XSS/SQLi-looking requests by status", xss); top("their IPs", xss_ip, 5)
top("OPTIONS by status", opt); top("UAs with https://localhost referrer", localhost_ua, 5); top("/img paths", img, 10)
