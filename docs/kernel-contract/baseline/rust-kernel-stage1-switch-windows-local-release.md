# Kernel benchmark: <repo>/target/release/agentflagship-kernel.exe

Local Windows measurement (release build from cargo build --release --locked -j 8 -p agentflagship-kernel; machine model omitted).

- Date: 2026-12-20T04:42:52.046Z
- Machine: local machine (model omitted), 32 logical cores, ~256 GiB RAM, Windows_NT 10.0.26300 (win32/x64)
- Node: v24.18.0; load average at start: n/a, at end: n/a
- Kernel command: `<repo>/target/release/agentflagship-kernel.exe`; git commit fc2fcb373bffd2f02f358fa2e6614681b30d31c9
- Settings: 3 run(s) × 10 cold starts; 3 forced index builds per run; 200 requests per route after 20 warm-up requests, one at a time
- Synthetic repository: 1200 TypeScript files, 5.86 MiB, 170389 lines, seed 20261217, sha256 a4aacf94b6df6e96…
- Memory: resident set of the started process (WorkingSet64 via Get-Process)

All runs pooled. Times in milliseconds, memory in MiB.

| measure | median | p95 | min – max | stdev | samples | unit |
|---|---|---|---|---|---|---|
| Cold start: spawn to ready file | 1746.86 | 1922.17 | 1680.32 – 2026.63 | 84.05 | 30 | ms |
| Resident memory right after ready | 16.1 | 16.9 | 14.5 – 17.1 | 0.9 | 30 | MiB |
| Code index, first build of the synthetic project (wall) | 1273 | 1282 | 1237 – 1283 | 24 | 3 | ms |
| Code index, forced rebuild of the same, already indexed project (wall) | 1837 | 1919 | 1775 – 1923 | 55 | 6 | ms |
| Resident memory after the first index build | 23 | 23.4 | 21.9 – 23.4 | 0.8 | 3 | MiB |
| Latency GET /api/health (no database) | 15.406 | 16.15 | 0.249 – 16.827 | 2.922 | 600 | ms |
| Latency GET /api/sessions (database) | 15.366 | 16.113 | 0.295 – 17.687 | 3.726 | 600 | ms |
| Latency GET /api/repo/symbols/search (code index) | 31.301 | 40.313 | 20.529 – 49.021 | 4.617 | 600 | ms |

Index result: 1200 files, 20400 symbols, 4790 edges.

Per run (medians):

| run | cold start ms | RSS after ready MiB | first index ms | RSS after index MiB | GET /api/health ms | GET /api/sessions ms | GET /api/repo/symbols/search ms |
|---|---|---|---|---|---|---|---|
| 1 | 1718.93 | 15.84 | 1273 | 23.4 | 15.38 | 15.43 | 31.46 |
| 2 | 1740.8 | 15.65 | 1237 | 23.0 | 15.48 | 15.25 | 31.23 |
| 3 | 1846.78 | 16.27 | 1283 | 21.9 | 15.34 | 15.36 | 31.09 |

Produced by `pnpm --filter @agent-office/kernel-conformance bench` (packages/kernel-conformance/src/bench/main.ts). Raw samples are in the JSON file next to this one.
