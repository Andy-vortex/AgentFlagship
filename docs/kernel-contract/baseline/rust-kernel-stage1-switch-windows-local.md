# Kernel benchmark: <repo>/target/debug/agentflagship-kernel.exe

Local Windows measurement (dev/debug build from cargo build --locked -j 8 -p agentflagship-kernel; machine model omitted).

- Date: 2026-12-20T04:21:55.039Z
- Machine: local machine (model omitted), 32 logical cores, ~256 GiB RAM, Windows_NT 10.0.26300 (win32/x64)
- Node: v24.18.0; load average at start: n/a, at end: n/a
- Kernel command: `<repo>/target/debug/agentflagship-kernel.exe`; git commit 00040935894a545403957d5d2c4e459cee4c10e7 (with local changes)
- Settings: 3 run(s) × 10 cold starts; 3 forced index builds per run; 200 requests per route after 20 warm-up requests, one at a time
- Synthetic repository: 1200 TypeScript files, 5.86 MiB, 170389 lines, seed 20261217, sha256 a4aacf94b6df6e96…
- Memory: resident set of the started process (WorkingSet64 via Get-Process)

All runs pooled. Times in milliseconds, memory in MiB.

| measure | median | p95 | min – max | stdev | samples | unit |
|---|---|---|---|---|---|---|
| Cold start: spawn to ready file | 1957.43 | 2290.59 | 1589.07 – 2334.72 | 227.5 | 30 | ms |
| Resident memory right after ready | 23.9 | 24.7 | 22.2 – 24.7 | 0.9 | 30 | MiB |
| Code index, first build of the synthetic project (wall) | 1518 | 1649 | 1480 – 1664 | 97 | 3 | ms |
| Code index, forced rebuild of the same, already indexed project (wall) | 2184 | 2310 | 2101 – 2319 | 84 | 6 | ms |
| Resident memory after the first index build | 30.3 | 31.3 | 29.9 – 31.4 | 0.8 | 3 | MiB |
| Latency GET /api/health (no database) | 15.432 | 16.11 | 0.311 – 16.824 | 3.219 | 600 | ms |
| Latency GET /api/sessions (database) | 15.414 | 16.187 | 0.421 – 16.98 | 3.718 | 600 | ms |
| Latency GET /api/repo/symbols/search (code index) | 32.454 | 49.484 | 27.818 – 98.88 | 8.649 | 600 | ms |

Index result: 1200 files, 20400 symbols, 4790 edges.

Per run (medians):

| run | cold start ms | RSS after ready MiB | first index ms | RSS after index MiB | GET /api/health ms | GET /api/sessions ms | GET /api/repo/symbols/search ms |
|---|---|---|---|---|---|---|---|
| 1 | 2046 | 23.05 | 1664 | 30.3 | 15.43 | 15.4 | 31.79 |
| 2 | 2000.07 | 23.98 | 1518 | 29.9 | 15.47 | 15.38 | 34.24 |
| 3 | 1657.28 | 22.47 | 1480 | 31.4 | 15.39 | 15.45 | 33.15 |

Produced by `pnpm --filter @agent-office/kernel-conformance bench` (packages/kernel-conformance/src/bench/main.ts). Raw samples are in the JSON file next to this one.
