# API health report

A snapshot of how dog.ceo's API is used and where its errors come from,
kept so it can be compared with later reports. It records what the logs
show and does not recommend changes.

- **Period:** 16 Dec 2026 14:22 UTC to 25 Dec 2026 16:37 UTC (about 9 days
  and 2 hours), unless a section says otherwise. [The past
  year](#the-past-year) and [Images](#images) cover longer.
- **Sources:** the load balancer's nginx access logs (combined format, with the
  visitor's address from `X-Forwarded-For`), `/api/stats` from the API itself,
  and Cloudflare's analytics. Cloudflare sits in front of everything, so it
  also sees the images and any request that never reached the server. For
  17 to 24 Dec its estimate for dog.ceo is within 0.5% of the nginx logs.
- **Scope:** the access log does not record the hostname, and the same nginx
  also serves troleum.org. Requests are told apart by path: `/api/breed…`,
  `/api/breeds…`, `/api/stats`, `/img/` and `/dog-api/` are dog.ceo. The
  requests outside those paths number 41,211, which covers troleum.org and
  scanner traffic to both sites, so troleum.org does not affect the figures
  below.
- **Privacy:** no IP addresses are published. Offending clients are identified
  by user agent, referring site or the path they request.
- **How it was made:** [tools/log-analysis/](tools/log-analysis/) has the
  scripts. Run them on a later set of data to produce comparable figures.

## Summary

| | |
|---|---|
| Requests | 15,716,536 (about 1.7 million a day) |
| Data sent | 2.55 GB |
| `200 OK` | 15,293,747 (97.3%) |
| `404 Not Found` | 229,963 (1.5%) |
| `405 Method Not Allowed` | 166,785 (1.1%) |
| Server errors (5xx) | 196, all `502` |
| Busiest minute | 3,783 requests (63 a second), 18 Dec 15:20 UTC |
| Requests from the 13 busiest client IPs | 6,947,129 (44%) |

## The past year

From Cloudflare, 12 Dec 2025 to 25 Dec 2026 (379 days). These are exact counts
for the API, the website and the images together: **1.47 billion requests** and
**5.6 TB** of data. 88% of responses were JSON and 5% were images.

| Month | Requests a day | Data a day | Visitors a day | 404s | 5xx |
|---|---:|---:|---:|---:|---:|
| Dec 2025 (from the 12th) | 2,162,720 | 11.1 GB | 20,243 | 3.7% | 0.2% |
| Jan 2026 | 4,074,477 | 12.3 GB | 87,310 | 2.1% | 0.2% |
| Feb | 4,165,172 | 11.5 GB | 171,738 | 1.7% | 0.2% |
| Mar | 4,555,640 | 12.2 GB | 43,802 | 4.1% | 0.6% |
| Apr | 4,905,979 | 12.4 GB | 32,206 | 3.9% | 0.3% |
| May | 5,907,496 | 13.0 GB | 43,184 | 4.3% | 0.1% |
| Jun | 5,472,592 | 13.0 GB | 43,079 | 3.4% | 1.7% |
| Jul | 5,534,284 | 14.8 GB | 35,456 | 13.5% | 11.2% |
| Aug | 4,726,489 | 11.4 GB | 29,636 | 4.6% | 0.01% |
| Sep | 2,011,849 | 10.2 GB | 13,958 | 15.2% | 0.02% |
| Oct | 1,712,513 | 11.3 GB | 15,517 | 3.0% | 0.03% |
| Nov | 1,812,901 | 19.9 GB | 19,914 | 9.1% | 0.09% |
| Dec (to the 25th) | 2,542,614 | 43.6 GB | 24,417 | 7.7% | 0.03% |

Visitors are the different IP addresses Cloudflare saw each day.

What stands out:

- **31 Jan to 4 Feb:** a surge of requests from Russia, with over a million
  visitors on 1 Feb.
- **2 to 7 July:** an outage. Cloudflare could not get a valid answer from the
  server for 17.6 million requests (error `520`), which was nearly all traffic
  from 3 to 6 July. It is most of the year's server errors.
- **10 to 14 July:** the busiest days of the year, up to 10.5 million requests
  on 11 July. About half were 404s, nearly all answered from Cloudflare's cache.
- **Mid to late August:** requests fell from about 6 million a day to about 2
  million, and visitors from about 38,000 a day to about 14,000. The Philippines,
  Brazil, Mexico and Indonesia fell most sharply, which looks like one popular
  app no longer calling the API.
- **November and December:** requests are rising again, and data sent has gone
  from 11 GB a day in October to 44 GB, because more images are being loaded.

### Where requests come from

| Country | Whole period | | Country | December 2026 |
|---|---:|---|---|---:|
| United States | 23.9% | | United States | 55.5% |
| Philippines | 9.4% | | China | 6.5% |
| Brazil | 6.6% | | Brazil | 6.4% |
| China | 4.8% | | Netherlands | 4.5% |
| Netherlands | 3.0% | | Ireland | 3.7% |
| Germany | 2.9% | | Norway | 3.3% |
| Mexico | 2.3% | | Canada | 2.6% |
| India | 2.3% | | Germany | 2.1% |

## Images

Images are served from images.dog.ceo by Cloudflare and never reach the API's
server, so the logs behind the rest of this report do not include them. These
are Cloudflare's estimates for 11 Nov to 25 Dec 2026 (45 days).

| | |
|---|---|
| Requests | 30.9 million (about 690,000 a day) |
| Data sent | 1.47 TB (the API and website sent 0.08 TB) |
| Answered from Cloudflare's cache | 95% |
| `200 OK` | 22.6 million (73%) |
| `404 Not Found` | 8.1 million (26%) |

Nearly all the 404s are for four images that do not exist:

| Missing image | 404s | When |
|---|---:|---|
| `/breeds/germanshepherd/n02106662_10134.jpg` | 5,395,754 | 16 to 18 Nov and 1 to 8 Dec, nearly all from one browser version |
| `/breeds/poodle-toy/Cookie.jpg` | 1,164,400 | Nearly all on 22 Nov. The file is `cookie.jpg`, and names are case sensitive |
| `/breeds/bichon-frise/n02085782_1006.jpg` | 846,260 | 16 and 17 Nov |
| `/breeds/bichon-frise/n02085620_199.jpg` | 239,320 | 14 Nov |

The most requested image that does exist is
`/breeds/dane-great/n02109047_8912.jpg`: 2.5 million requests, about 56,000 a
day, and 186 GB, or 13% of all image data.

## Requests per day

Dec 16 starts at 14:22 UTC and Dec 25 ends at 16:37 UTC, so both are partial.

| Day | Total | 2xx | 3xx | 4xx | 5xx |
|---|---:|---:|---:|---:|---:|
| Dec 16 | 737,301 | 719,752 | 586 | 16,833 | 130 |
| Dec 17 | 1,704,882 | 1,667,505 | 1,909 | 35,456 | 12 |
| Dec 18 | 1,768,768 | 1,705,476 | 1,328 | 61,918 | 46 |
| Dec 19 | 1,732,416 | 1,689,201 | 1,185 | 42,030 | 0 |
| Dec 20 | 1,685,883 | 1,635,404 | 1,247 | 49,232 | 0 |
| Dec 21 | 1,830,597 | 1,782,457 | 1,851 | 46,289 | 0 |
| Dec 22 | 1,768,556 | 1,729,631 | 1,630 | 37,295 | 0 |
| Dec 23 | 1,672,242 | 1,629,355 | 2,168 | 40,719 | 0 |
| Dec 24 | 1,743,455 | 1,697,751 | 1,469 | 44,235 | 0 |
| Dec 25 | 1,072,436 | 1,045,527 | 1,245 | 25,656 | 8 |

## Status codes and methods

| Status | Requests | | Method | Requests |
|---|---:|---|---|---:|
| 200 | 15,293,747 | | GET | 14,136,287 |
| 404 | 229,963 | | HEAD | 1,405,129 |
| 405 | 166,785 | | POST | 85,116 |
| 301 | 12,296 | | PUT | 81,674 |
| 204 | 8,312 (all `OPTIONS` preflights) | | OPTIONS | 8,313 |
| 499 | 2,380 (client closed early) | | malformed | 13 |
| 304 | 2,307 | | DELETE | 4 |
| 403 | 286 | | | |
| 400 | 233 | | | |
| 502 | 196 | | | |
| 307 | 15 | | | |
| 414 | 13 | | | |
| 431 | 2 | | | |
| 408 | 1 | | | |

## Endpoints

Hits and 404s per API route. "Other" lists the main remaining status codes.

| Route | Hits | 404s | 404 % | Other |
|---|---:|---:|---:|---|
| `/api/breeds/image/random` | 7,717,500 | 0 | 0.0% | 204: 4,449, 405: 2,088, 499: 444, 502: 122 |
| `/api/breed/{breed}/images/random` | 5,661,156 | 38,364 | 0.7% | 204: 1,847, 499: 1,574, 502: 19 |
| `/api/breeds/list/all` | 1,208,701 | 0 | 0.0% | 405: 82,774, 204: 299, 499: 41, 502: 32 |
| `/api/breed/{breed}/list` | 299,711 | 486 | 0.2% | 502: 4 |
| `/api/breed/{breed}/{sub}/images/random` | 141,200 | 3,379 | 2.4% | 204: 1,338, 499: 62 |
| `/api/breed/{breed}/{sub}/images/random/{count}` | 54,771 | 853 | 1.6% | 499: 42 |
| `/api/breeds/image/random/{count}` | 44,276 | 0 | 0.0% | 499: 32 |
| `/api/breed/{breed}/images` | 29,611 | 1,534 | 5.2% | 499: 99, 204: 85 |
| `/api/breed/{breed}/images/random/{count}` | 27,986 | 1,875 | 6.7% | 204: 171, 499: 49 |
| `/api/breed/{breed}/{sub}/images` | 27,985 | 353 | 1.3% | 204: 44 |
| `/api/stats` | 2,716 | 2 | 0.1% | |
| `/api/breeds/list/random` | 2,614 | 0 | 0.0% | |
| `/api/breeds/list/subbreeds` | 1,002 | 484 | 48.3% | 400: 205, 405: 13 |
| `/api/breed/{breed}/{sub}` (info, since removed) | 667 | 667 | 100% | |
| `/api/breed/{breed}` (info, since removed) | 655 | 654 | 99.8% | |
| `/api/breeds/list` | 451 | 0 | 0.0% | |
| `/api/breed/{breed}/list/random` | 66 | 35 | 53.0% | |
| `/api/breed/{breed}/list/random/{count}` | 56 | 30 | 53.6% | |
| `/api/breeds/list/random/{count}` | 50 | 0 | 0.0% | |
| `/api/breeds/list/all/random/{count}` | 24 | 0 | 0.0% | |
| `/api/breeds/list/all/random` | 23 | 0 | 0.0% | |

Counts asked for on the `{count}` routes: 20 (38,946), 5 (17,566), 10
(13,700), 3 (12,060), 4 (7,162), 6 (6,437), 8 (4,908), 2 (4,646), 30 (4,210),
1 (4,131), 50 (3,679).

Breed names with capital letters, which the API accepts: about 2,400 requests,
mostly on `/api/breed/{breed}/{sub}/images/random` (1,124).

## The 404s

### Biggest sources

| Path | 404s | Who |
|---|---:|---|
| `/dog-api/documentation/api/integra/configuration` | 59,790 | One IP, user agent `ReactorNetty/1.2.14` (a Java client), about 6,000 a day every day |
| `/api/breeds/image/PierisSoignee` | 47,307 | Bot network, see below |
| `/api/breeds/image/HeavensCohorts` | 31,924 | Bot network, see below |
| `/api/breeds/list/all/breeds/image/random` | 6,131 | One IP, `python-requests/2.31.0`, on 24 Dec only |
| `/api/breed/germanshepherd/images/random` | 4,974 | Mostly `Tidbyt/1.0 random-dogs` (2,461) and visitors from furfinder.us (864) |
| `//api//img//deerhound-scottish//n02092002_6780.jpg` | 1,728 | An image URL built with doubled slashes |
| `/api/breed/bloodhound/images/random` | 1,077 | |
| `/api/breed/terrier/bull/images/random` | 902 | |
| `/api/breed/basset/images/random` | 890 | |
| `/api/breeds/image/BhumijBoojum` | 810 | Bot network |
| `/json` | 767 | |
| `/api/breeds/imag` followed by a long run of percent-encoded Chinese text | 662 | Spam |
| `/img/dog.jpg` | 539 | |
| `/api/` | 510 | |
| `/api/breeds/image/LipoidMawseed` | 504 | Bot network |
| `/api/breeds/list/subbreeds` | 484 | Breed names that do not exist |

### The bot network

Requests to `/api/breeds/image/<two random words>` (`PierisSoignee`,
`HeavensCohorts`, `BhumijBoojum`, `LipoidMawseed`, `DabbaRikisha`,
`FortePicoid`, `NumbersRecoupe`, `WorkbagRotten`, `SpitsFluing` and more).

- Over 81,000 404s from `GET`, plus most of the 405s from `POST` and `PUT` to
  the same paths and to `/api/breeds/list/all` (82,774 405s on that route).
- 161,059 of the 166,785 405s carry one of the two user agents it uses:
  `Firefox/122.0` on Windows (96,004) and `Edg/125.0` on Windows ARM64
  (65,055).
- Rotating IPs, no referrer, and a steady rate on every day of the period.

### Breed names that do not exist

About 45,000 404s on breed routes name a breed or sub-breed that does not
exist. Most are real breeds under their everyday name. The API's breeds are
main breed plus optional sub-breed, as listed by `/api/breeds/list/all`.

| Requested | 404s | The breed's actual path |
|---|---:|---|
| `germanshepherd` | 5,448 | `german/shepherd` |
| `terrier/…` (mostly `terrier/bull`: 958, `terrier/airedale`: 126) | 1,213 | `bullterrier`, `airedale` |
| `bloodhound` | 1,091 | `hound/blood` |
| `basset` | 912 | `hound/basset` |
| `retriever/…` (mostly `retriever/labrador`: 486) | 506 | `labrador` |
| `bichon` (mostly `bichon/frise`: 228) | 453 | `frise/bichon` |
| `rhodesianridgeback` | 381 | `ridgeback/rhodesian` |
| `germanshorthairedpointer` | 351 | `pointer/german` |
| `scottishterrier` | 345 | `terrier/scottish` |
| `pharaohhound` | 329 | none |
| `siberianhusky` | 304 | `husky` |
| `oldenglishsheepdog` | 300 | `sheepdog/english` |
| `cavalierkingcharlesspaniel` | 296 | none |
| `shibainu` | 294 | `shiba` |
| `italiangreyhound` | 285 | `greyhound/italian` |
| `hound/…` (bad sub-breeds) | 282 | |
| `ibizanhound` | 276 | `hound/ibizan` |
| `lhasaapso` | 276 | `lhasa` |
| `cat` | 274 | none (not a dog) |
| `cockerspaniel` | 274 | `spaniel/cocker` |
| `alaskanmalamute` | 273 | `malamute` |
| `bullmastiff` | 266 | `mastiff/bull` |
| `dobermanpinscher` | 264 | `doberman` |
| `giantschnauzer` | 264 | `schnauzer/giant` |
| `bassethound` | 255 | `hound/basset` |
| `collie(rough)` | 255 | none |
| `spaniel/…` (bad sub-breeds, e.g. `spaniel/english`, `spaniel/springer`) | 251 | `springer` |
| `irishwolfhound` | 250 | `wolfhound/irish` |
| `chinesecrested` | 246 | none |
| `golden-retriever` | 245 | `retriever/golden` |

On `/api/breed/{breed}/images/random/{count}` (6.7% 404s) the misses are
`cavalier`, `germanshepherd`, `bully`, `leonberger` (the breed is `leonberg`)
and `spaniel-cocker`.

Other breed and sub-breed pairs that 404: `shepherd/german` (123),
`spaniel/english` (70), `spaniel/springer` (66), `corgi/pembroke` (57, on
routes other than the fixed `/breed/corgi/pembroke/images/random`),
`golden/retriever` (57), `shepherd/australian` (54), `cane/corso` (53),
`spaniel/cavalier` (50), `spitz/finnish` (48).

### Other paths that match no route

`/search` (175), `/openapi.json` (173), `/api/breeds/list/all/unknown-endpoint`
(165), `/api/breeds/list/all/single` (164), `/dog-api/123` (137),
`/robots.txt` (131), `/config.json` (128), `/.well-known/traffic-advice`
(119), `/swagger.json` (111).

## 400s

233 in total, all on `/api/breeds/list/subbreeds`, for a missing or empty
`breeds` value or the wrong parameter shape: `breeds[]=`, `breeds[0]=`,
`breeds[foo]=`, `breeds=["bulldog","terrier"]`, `breed=`, `Breeds=`, `&&&`,
`breeds=+`. Each of these cases appears exactly 13 times, the pattern of an
automated test run repeatedly. Most came from one IPv6 address.

## Server errors

196 `502`s, all while the API was unavailable behind nginx:

| Day | 502s |
|---|---:|
| Dec 16 | 130 |
| Dec 17 | 12 |
| Dec 18 | 46 |
| Dec 19 to 24 | 0 |
| Dec 25 | 8 (5 at 10:54 and 3 at 11:19 UTC, the times of two deploys) |

Most were on `/api/breeds/image/random` (122) and `/api/breeds/list/all` (32).

The logs only show requests that reached nginx. Cloudflare also counts those
where it could not reach the server at all (errors `520` to `523`): about 1,000
from 16 to 25 Dec, and about 42,400 from 11 Nov to 25 Dec, which is 0.06% of
dog.ceo's requests. 36,960 of them were on 13 Nov.

## Response times

As Cloudflare sees them, from asking the server to getting its answer, for
successful dog.ceo requests from 11 Nov to 25 Dec. Each figure is the average of
the daily ones.

| Median | 95th percentile | 99th percentile |
|---:|---:|---:|
| 97 ms | 265 ms | 462 ms |

Nearly all of that is the network between Cloudflare and the server: the API
itself answers about 99.9% of requests in under 0.1 ms (see
[below](#apistats-the-next-day)).

## Clients that gave up (499)

2,380 requests where the client closed the connection before the response.
Most were `/api/breed/terrier/images/random` (632) and
`/api/breeds/image/random` (444).

## Security probes

All of these got 404s unless stated.

- **Scanners** looking for secrets and admin pages: `/config.json` (143),
  `/wp-admin/install.php` (133), `/.git/config` (116), `/.env` (114),
  WordPress plugin `readme.txt` files, `/phpinfo.php` (79), `/actuator/env`
  (77), `/.env.production` (63), `/xmlrpc.php` (59), `/backup.sql` (52),
  `/dump.sql` (52), `/api/.env` (52), `/.env.local` (51),
  `/firebase-config.json` (51), `/wp-content/debug.log` (50).
- **XSS probes:** about 1,100 requests from one IP with an
  `<img src=x onerror=…>` payload in breed names, for example
  `/api/breed/english%3Cimg/src=x%20onerror=…`.
- **SQL injection probes** on the website's `/dog-api` page, in `utm_`
  parameters (`extractvalue(1,concat(…))`). Some got `200` or `301`: the page
  is static and does not read its query string.
- **403s:** 286.

## Who uses the API

### User agents

| User agent | Requests |
|---|---:|
| `Symfony HttpClient (Curl)` | 1,655,548 |
| `curl/8.19.0` | 1,236,963 |
| `curl/8.23.0` | 922,785 |
| `curl/8.18.0` | 842,502 |
| `Ignition` | 738,763 |
| `curl/8.20.0` | 687,567 |
| Chrome 118 on Windows | 679,498 |
| `Datadog/Synthetics` | 598,825 |
| `ServiceNow/1.0` | 333,676 |
| Edge 125 on Windows | 277,652 |
| `got` (Node.js) | 272,146 |
| `Dart/3.12 (dart:io)` | 262,766 |
| Firefox 127 on Windows | 250,081 |
| Firefox 122 on Windows | 192,194 |
| Chrome 159 on Windows | 135,707 |
| Chrome 119 on Linux | 133,575 |
| `Blackbox-Exporter/0.28.0` | 129,247 |
| Edge 125 on Windows ARM64 | 127,343 |
| Edge 124 on Windows ARM64 | 120,712 |
| `Tidbyt/1.0 random-dogs` | 86,507 |

The 13 busiest client IPs sent 44% of all requests, each between 155,000 and
1.43 million.

### Referring sites

| Referrer | Requests |
|---|---:|
| `https://localhost` | 3,867,278 |
| terminalfeed.io | 55,040 |
| `http://127.0.0.1:5500` | 47,024 |
| www.alergickypes.cz | 42,211 |
| dog.ceo | 33,408 |
| app.cst-assistant.com | 30,174 |
| pandora.margonem.pl | 24,871 |
| repawzacademy-preview.vercel.app | 21,685 |
| `http://localhost:5173` | 17,163 |
| coedemostand.vercel.app | 6,294 |
| A Cloudflare Workers site (`*.workers.dev`) | 5,982 |
| blog.hafco.cz | 4,571 |
| `http://localhost:8080` | 4,469 |
| `http://127.0.0.1:8765` | 4,384 |
| adirectory.dog | 3,778 |
| furfinder.us | 3,691 |
| my-pets-shop.vercel.app | 3,676 |

The `https://localhost` referrer, a quarter of all traffic, comes from Android
apps running in a WebView, almost all on Samsung phones with Android 16
(models SM-S948U, SM-S928U, SM-S908U, SM-S918U and SM-S926U).

### Query strings

1,013,992 API requests had a query string, nearly all on
`/api/breeds/list/all` (503,987) and `/api/breeds/image/random` (426,379).
193,132 included the cache-buster `_t=` and 218,981 had `utm_` tracking
parameters. The API ignores both.

## `/api/stats` at the time

The API's own figures at 25 Dec 16:22 UTC, five hours after a deploy.

| | |
|---|---|
| Uptime | 5h2m38s |
| Memory | 14.0 MiB (peak 14.2 MiB) |
| Requests | 317,709 (17.5 a second) |
| Status codes | 200: 313,774, 404: 3,922, 400: 13 |

| Endpoint | Hits | Statuses |
|---|---:|---|
| `/breeds/image/random` | 165,001 | 200: 165,001 |
| `/breed/{breed}/images/random` | 120,739 | 200: 119,793, 404: 946 |
| `/breeds/list/all` | 16,349 | 200: 16,349 |
| `/breed/{breed}/list` | 5,752 | 200: 5,734, 404: 18 |
| `/breed/{breed}/{sub_breed}/images/random` | 4,115 | 200: 3,831, 404: 284 |
| `/breeds/image/random/{count}` | 1,105 | 200: 1,105 |
| `/breed/{breed}/images` | 751 | 200: 721, 404: 30 |
| `/breed/{breed}/{sub_breed}/images` | 570 | 200: 555, 404: 15 |
| `/breed/{breed}/images/random/{count}` | 563 | 200: 361, 404: 202 |
| `/breed/{breed}/{sub_breed}/images/random/{count}` | 217 | 200: 205, 404: 12 |
| `/breeds/list/subbreeds` | 65 | 200: 16, 400: 13, 404: 36 |
| `/breeds/list/random` | 63 | 200: 63 |
| `/breed/{breed}` (info, since removed) | 19 | 404: 19 |
| `/breed/{breed}/{sub_breed}` (info, since removed) | 18 | 404: 18 |
| `/stats` | 11 | 200: 11 |
| `/breeds/list` | 10 | 200: 10 |
| `/breed/{breed}/list/random` | 9 | 200: 3, 404: 6 |
| `/breed/{breed}/list/random/{count}` | 9 | 200: 3, 404: 6 |
| `/breeds/list/random/{count}` | 6 | 200: 6 |
| `/breeds/list/all/random` | 3 | 200: 3 |
| `/breeds/list/all/random/{count}` | 3 | 200: 3 |
| `/breed/corgi/pembroke/images/random` | 1 | 200: 1 |
| (unmatched) | 2,330 | 404: 2,330 |

## `/api/stats` the next day

A reading at 26 Dec 13:55 UTC, on a newer version (0.1.3) that also shows
response times and the reasons for 404s.

| | |
|---|---|
| Uptime | 10h6m18s |
| Memory | 15.1 MiB (peak 16.3 MiB) |
| Requests | 606,237 (16.7 a second) |
| Status codes | 200: 601,835, 404: 4,402 |
| Answered in under 0.1 ms | 99.9% |
| Slowest | under 5 ms |

82% of the 404s (3,599) were unknown paths under `/breeds/image/`, the pattern
the bot network uses. Another 454 (10%) were breed names that do not exist, of
which 268 looked like `german/shepherd`.
