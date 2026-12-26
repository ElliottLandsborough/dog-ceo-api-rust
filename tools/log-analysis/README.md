# Log analysis

The scripts behind [HEALTH.md](../../HEALTH.md). The first two read nginx
access logs (combined format with a trailing `"X-Forwarded-For"` field), plain
or `.gz`, from one folder. The third reads an archive of Cloudflare's analytics:
one folder per report, each with a CSV file per month.

```bash
python3 -I tools/log-analysis/analyse_logs.py logs > logs/analysis/report.txt
python3 -I tools/log-analysis/drill_down.py logs > logs/analysis/drill_down.txt
python3 -I tools/log-analysis/cloudflare_report.py ../dog-ceo-stats/cloudflare > logs/analysis/cloudflare.txt
```

- `analyse_logs.py`: totals per day, status codes, methods, hits and 404s per
  API route, top 404 paths, missing breed names, 400s, 5xx, 499s, scanner
  paths, user agents, referrers and query strings.
- `drill_down.py`: who sends the 405s and the biggest 404 paths (by day, IP,
  user agent and referrer), XSS and SQL injection attempts, `OPTIONS`
  requests and the `https://localhost` referrer.
- `cloudflare_report.py`: a year of requests, data, visitors, errors and
  countries, then the images, unreachable-server errors and response times.

The output of the first two includes IP addresses. Keep it in `logs/`, which git and Docker
ignore, and leave IPs out of anything published.
