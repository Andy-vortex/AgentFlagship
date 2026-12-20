# Kernel benchmark: node --import tsx <repo>/packages/kernel/dist/index.js

Local Windows measurement (built TS kernel via tsc packages/shared + packages/kernel, started with node --import tsx dist/index.js, --index-repeats 1; machine model omitted).

- Date: 2026-12-20T04:45:34.915Z
- Machine: local machine (model omitted), 32 logical cores, ~256 GiB RAM, Windows_NT 10.0.26300 (win32/x64)
- Node: v24.18.0; load average at start: n/a, at end: n/a
- Kernel command: `node --import tsx <repo>/packages/kernel/dist/index.js`; git commit fc2fcb373bffd2f02f358fa2e6614681b30d31c9
- Settings: 3 run(s) × 10 cold starts; 1 forced index builds per run; 200 requests per route after 20 warm-up requests, one at a time
- Synthetic repository: 1200 TypeScript files, 5.86 MiB, 170389 lines, seed 20261217, sha256 a4aacf94b6df6e96…
- Memory: resident set of the started process (WorkingSet64 via Get-Process)

All runs pooled. Times in milliseconds, memory in MiB.

| measure | median | p95 | min – max | stdev | samples | unit |
|---|---|---|---|---|---|---|
| Cold start: spawn to ready file | 1150.6 | 1307.13 | 997.99 – 1664.11 | 114.68 | 30 | ms |
| Resident memory right after ready | 208 | 209.7 | 207.3 – 213.3 | 1.1 | 30 | MiB |
| Code index, first build of the synthetic project (wall) | 5837 | 6282 | 5655 – 6331 | 350 | 3 | ms |
| Resident memory after the first index build | 260.6 | 261.1 | 255.8 – 261.1 | 2.9 | 3 | MiB |
| Latency GET /api/health (no database) | 15.364 | 16.063 | 0.442 – 17.094 | 3.009 | 600 | ms |
| Latency GET /api/sessions (database) | 15.344 | 16.13 | 0.439 – 17.66 | 3.278 | 600 | ms |
| Latency GET /api/repo/symbols/search (code index) | 32.819 | 47.406 | 17.893 – 194.559 | 10.183 | 600 | ms |

Index result: 1200 files, 20400 symbols, 4790 edges.

Per run (medians):

| run | cold start ms | RSS after ready MiB | first index ms | RSS after index MiB | GET /api/health ms | GET /api/sessions ms | GET /api/repo/symbols/search ms |
|---|---|---|---|---|---|---|---|
| 1 | 1157.63 | 207.94 | 5837 | 261.1 | 15.36 | 15.29 | 31.82 |
| 2 | 1152.27 | 208.06 | 5655 | 260.6 | 15.35 | 15.36 | 30.79 |
| 3 | 1125.66 | 208.07 | 6331 | 255.8 | 15.37 | 15.4 | 43.41 |

Produced by `pnpm --filter @agent-office/kernel-conformance bench` (packages/kernel-conformance/src/bench/main.ts). Raw samples are in the JSON file next to this one.
