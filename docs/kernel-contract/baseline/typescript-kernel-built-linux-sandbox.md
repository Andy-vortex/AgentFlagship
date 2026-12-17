# Kernel benchmark: node --import tsx <repo>/packages/kernel/dist/index.js

Compiled kernel (node --import tsx dist/index.js), the way the desktop app starts it from a source checkout; only the shared package is still transpiled at start. Shared 4-core cloud Linux sandbox, not a user machine.

- Date: 2026-12-17T16:52:18.660Z
- Machine: Intel(R) Xeon(R) Processor @ 2.30GHz, 4 logical cores, 15.7 GiB RAM, Linux 6.18.44-fc-v2771 (linux/x64)
- Node: v24.22.3; load average at start: 1.82 / 2.6 / 2.55, at end: 1.7 / 2.43 / 2.49
- Kernel command: `node --import tsx <repo>/packages/kernel/dist/index.js`; git commit 0dc1a1f51a7ab9e99ef2283f25d8ad5b58d26102
- Settings: 3 run(s) × 10 cold starts; 1 forced index builds per run; 200 requests per route after 20 warm-up requests, one at a time
- Synthetic repository: 1200 TypeScript files, 5.86 MiB, 170389 lines, seed 20261217, sha256 a4aacf94b6df6e96…
- Memory: resident set of the started process (VmRSS from /proc/<pid>/status)

All runs pooled. Times in milliseconds, memory in MiB.

| measure | median | p95 | min – max | stdev | samples | unit |
|---|---|---|---|---|---|---|
| Cold start: spawn to ready file | 1106.25 | 1527.22 | 984.74 – 1617.32 | 165.9 | 30 | ms |
| Resident memory right after ready | 243.1 | 252.1 | 227.6 – 254.4 | 8.9 | 30 | MiB |
| Code index, first build of the synthetic project (wall) | 3381 | 3775 | 3294 – 3819 | 281 | 3 | ms |
| Resident memory after the first index build | 292.1 | 294.7 | 282.8 – 295 | 6.4 | 3 | MiB |
| Latency GET /api/health (no database) | 0.638 | 1.192 | 0.338 – 5.033 | 0.339 | 600 | ms |
| Latency GET /api/sessions (database) | 0.656 | 1.005 | 0.449 – 2.976 | 0.198 | 600 | ms |
| Latency GET /api/repo/symbols/search (code index) | 13.977 | 20.174 | 13.142 – 26.458 | 2.199 | 600 | ms |

Index result: 1200 files, 20400 symbols, 4790 edges.

Per run (medians):

| run | cold start ms | RSS after ready MiB | first index ms | RSS after index MiB | GET /api/health ms | GET /api/sessions ms | GET /api/repo/symbols/search ms |
|---|---|---|---|---|---|---|---|
| 1 | 1225.17 | 246.69 | 3819 | 282.8 | 0.89 | 0.66 | 14.29 |
| 2 | 1105.93 | 244.97 | 3381 | 292.1 | 0.54 | 0.58 | 13.79 |
| 3 | 1046.49 | 242.26 | 3294 | 295.0 | 0.62 | 0.7 | 13.75 |

Produced by `pnpm --filter @agent-office/kernel-conformance bench` (packages/kernel-conformance/src/bench/main.ts). Raw samples are in the JSON file next to this one.
