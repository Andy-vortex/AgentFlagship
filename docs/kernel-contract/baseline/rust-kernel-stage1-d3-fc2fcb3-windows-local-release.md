# Kernel benchmark: <repo>/target/release/agentflagship-kernel.exe

Local Windows re-measurement for D3a of the Rust kernel at fc2fcb3 (the commit of the stored TypeScript baseline), release build from cargo build --release --locked --offline -j 8 -p agentflagship-kernel; two bench invocations interleaved with the 8614842 ones (order pre, now, now, pre) and merged; machine model omitted.

- Date: 2026-12-21T04:35:48.014Z
- Machine: local machine (model omitted), 32 logical cores, ~256 GiB RAM, Windows_NT 10.0.26300 (win32/x64)
- Node: v24.18.0; load average at start: n/a, at end: n/a
- Kernel command: `<repo>/target/release/agentflagship-kernel.exe`; git commit fc2fcb373bffd2f02f358fa2e6614681b30d31c9
- Settings: 6 run(s) × 10 cold starts; 3 forced index builds per run; 200 requests per route after 20 warm-up requests, one at a time
- Synthetic repository: 1200 TypeScript files, 5.86 MiB, 170389 lines, seed 20261217, sha256 a4aacf94b6df6e96…
- Memory: resident set of the started process (WorkingSet64 via Get-Process)

All runs pooled. Times in milliseconds, memory in MiB.

| measure | median | p95 | min – max | stdev | samples | unit |
|---|---|---|---|---|---|---|
| Cold start: spawn to ready file | 2211.62 | 2802.27 | 2049.51 – 2867.97 | 201.28 | 60 | ms |
| Resident memory right after ready | 15.2 | 16.8 | 14.4 – 17.2 | 0.9 | 60 | MiB |
| Code index, first build of the synthetic project (wall) | 1024 | 1167 | 952 – 1212 | 91 | 6 | ms |
| Code index, forced rebuild of the same, already indexed project (wall) | 1379 | 1560 | 1276 – 1649 | 99 | 12 | ms |
| Resident memory after the first index build | 23.2 | 23.5 | 20.2 – 23.5 | 1.3 | 6 | MiB |
| Latency GET /api/health (no database) | 15.435 | 16.227 | 0.23 – 17.079 | 3.342 | 1200 | ms |
| Latency GET /api/sessions (database) | 15.393 | 16.152 | 0.269 – 16.794 | 3.511 | 1200 | ms |
| Latency GET /api/repo/symbols/search (code index) | 30.925 | 35.461 | 18.392 – 51.588 | 3.571 | 1200 | ms |

Index result: 1200 files, 20400 symbols, 4790 edges.

Per run (medians):

| run | cold start ms | RSS after ready MiB | first index ms | RSS after index MiB | GET /api/health ms | GET /api/sessions ms | GET /api/repo/symbols/search ms |
|---|---|---|---|---|---|---|---|
| 1 | 2346.76 | 15.22 | 1033 | 23.4 | 15.47 | 15.41 | 31.06 |
| 2 | 2596.11 | 14.94 | 1212 | 23.3 | 15.55 | 15.4 | 30.93 |
| 3 | 2217.81 | 15.55 | 952 | 20.2 | 15.47 | 15.47 | 30.84 |
| 4 | 2197.85 | 15.82 | 982 | 23.5 | 15.34 | 15.32 | 31.12 |
| 5 | 2172.68 | 15.73 | 1018 | 23.1 | 15.36 | 15.38 | 30.94 |
| 6 | 2094.98 | 15.06 | 1029 | 23.1 | 15.43 | 15.39 | 30.76 |

Produced by `pnpm --filter @agent-office/kernel-conformance bench` (packages/kernel-conformance/src/bench/main.ts). Raw samples are in the JSON file next to this one.
