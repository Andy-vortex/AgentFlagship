# Kernel benchmark: <repo>/target/release/agentflagship-kernel.exe

Local Windows re-measurement for D3a of the Rust kernel at 8614842 (after SP1 and D1), release build from cargo build --release --locked --offline -j 8 -p agentflagship-kernel; two bench invocations interleaved with the fc2fcb3 ones (order pre, now, now, pre) and merged; machine model omitted.

- Date: 2026-12-21T04:39:18.525Z
- Machine: local machine (model omitted), 32 logical cores, ~256 GiB RAM, Windows_NT 10.0.26300 (win32/x64)
- Node: v24.18.0; load average at start: n/a, at end: n/a
- Kernel command: `<repo>/target/release/agentflagship-kernel.exe`; git commit 86148420802357ab8b7e9991c8867a692fad9fd9
- Settings: 6 run(s) × 10 cold starts; 3 forced index builds per run; 200 requests per route after 20 warm-up requests, one at a time
- Synthetic repository: 1200 TypeScript files, 5.86 MiB, 170389 lines, seed 20261217, sha256 a4aacf94b6df6e96…
- Memory: resident set of the started process (WorkingSet64 via Get-Process)

All runs pooled. Times in milliseconds, memory in MiB.

| measure | median | p95 | min – max | stdev | samples | unit |
|---|---|---|---|---|---|---|
| Cold start: spawn to ready file | 351.63 | 421.82 | 320.49 – 519.43 | 40.09 | 60 | ms |
| Resident memory right after ready | 15.4 | 16.7 | 14.8 – 17.1 | 0.6 | 60 | MiB |
| Code index, first build of the synthetic project (wall) | 980 | 1036 | 916 – 1047 | 48 | 6 | ms |
| Code index, forced rebuild of the same, already indexed project (wall) | 1341 | 1576 | 1291 – 1596 | 106 | 12 | ms |
| Resident memory after the first index build | 22.3 | 22.7 | 21.6 – 22.8 | 0.4 | 6 | MiB |
| Latency GET /api/health (no database) | 15.436 | 16.137 | 0.193 – 17.265 | 2.772 | 1200 | ms |
| Latency GET /api/sessions (database) | 15.384 | 16.12 | 0.237 – 16.971 | 3.581 | 1200 | ms |
| Latency GET /api/repo/symbols/search (code index) | 30.862 | 34.12 | 18.228 – 43.065 | 3.01 | 1200 | ms |

Index result: 1200 files, 20400 symbols, 4790 edges.

Per run (medians):

| run | cold start ms | RSS after ready MiB | first index ms | RSS after index MiB | GET /api/health ms | GET /api/sessions ms | GET /api/repo/symbols/search ms |
|---|---|---|---|---|---|---|---|
| 1 | 351.33 | 15.4 | 930 | 22.2 | 15.44 | 15.31 | 30.82 |
| 2 | 338.72 | 15.33 | 916 | 21.6 | 15.47 | 15.48 | 30.89 |
| 3 | 383.75 | 15.79 | 974 | 22.1 | 15.38 | 15.34 | 30.72 |
| 4 | 393.98 | 15.35 | 1047 | 22.3 | 15.34 | 15.35 | 30.84 |
| 5 | 344.06 | 15.37 | 1001 | 22.3 | 15.5 | 15.41 | 30.77 |
| 6 | 349.79 | 15.35 | 985 | 22.8 | 15.41 | 15.44 | 31.19 |

Produced by `pnpm --filter @agent-office/kernel-conformance bench` (packages/kernel-conformance/src/bench/main.ts). Raw samples are in the JSON file next to this one.
