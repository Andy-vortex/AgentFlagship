# Kernel benchmark: node --import tsx <repo>/packages/kernel/src/index.ts

Local Windows measurement (source checkout via tsx, --index-repeats 1 as in typescript-kernel-built-linux-sandbox; machine model omitted).

- Date: 2026-12-20T04:25:00.734Z
- Machine: local machine (model omitted), 32 logical cores, ~256 GiB RAM, Windows_NT 10.0.26300 (win32/x64)
- Node: v24.18.0; load average at start: n/a, at end: n/a
- Kernel command: `node --import tsx <repo>/packages/kernel/src/index.ts`; git commit 00040935894a545403957d5d2c4e459cee4c10e7 (with local changes)
- Settings: 3 run(s) × 10 cold starts; 1 forced index builds per run; 200 requests per route after 20 warm-up requests, one at a time
- Synthetic repository: 1200 TypeScript files, 5.86 MiB, 170389 lines, seed 20261217, sha256 a4aacf94b6df6e96…
- Memory: resident set of the started process (WorkingSet64 via Get-Process)

All runs pooled. Times in milliseconds, memory in MiB.

| measure | median | p95 | min – max | stdev | samples | unit |
|---|---|---|---|---|---|---|
| Cold start: spawn to ready file | 1152.96 | 1361.79 | 1088.28 – 1434.32 | 81.47 | 30 | ms |
| Resident memory right after ready | 236.4 | 262.7 | 235.2 – 262.8 | 11.2 | 30 | MiB |
| Code index, first build of the synthetic project (wall) | 4844 | 5126 | 4550 – 5158 | 304 | 3 | ms |
| Resident memory after the first index build | 282.5 | 339.5 | 278.7 – 345.8 | 37.7 | 3 | MiB |
| Latency GET /api/health (no database) | 15.425 | 16.189 | 0.343 – 16.857 | 2.871 | 600 | ms |
| Latency GET /api/sessions (database) | 15.503 | 16.244 | 0.369 – 16.896 | 3.141 | 600 | ms |
| Latency GET /api/repo/symbols/search (code index) | 30.916 | 32.769 | 17.198 – 51.177 | 3.183 | 600 | ms |

Index result: 1200 files, 20400 symbols, 4790 edges.

Per run (medians):

| run | cold start ms | RSS after ready MiB | first index ms | RSS after index MiB | GET /api/health ms | GET /api/sessions ms | GET /api/repo/symbols/search ms |
|---|---|---|---|---|---|---|---|
| 1 | 1141.6 | 236.23 | 4844 | 345.8 | 15.49 | 15.51 | 30.89 |
| 2 | 1205.51 | 236.76 | 5158 | 278.7 | 15.35 | 15.47 | 30.93 |
| 3 | 1135.36 | 236.64 | 4550 | 282.5 | 15.42 | 15.52 | 30.86 |

Produced by `pnpm --filter @agent-office/kernel-conformance bench` (packages/kernel-conformance/src/bench/main.ts). Raw samples are in the JSON file next to this one.
