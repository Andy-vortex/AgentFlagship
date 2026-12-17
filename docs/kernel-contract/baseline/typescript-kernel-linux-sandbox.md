# Kernel benchmark: node --import tsx <repo>/packages/kernel/src/index.ts

Shared 4-core cloud Linux sandbox used for development, not a user machine. Other jobs may have run at the same time; the load averages below say how busy it was. Compare kernels on the same machine, not across machines.

- Date: 2026-12-17T16:23:20.665Z
- Machine: Intel(R) Xeon(R) Processor @ 2.30GHz, 4 logical cores, 15.7 GiB RAM, Linux 6.18.44-fc-v2771 (linux/x64)
- Node: v24.22.3; load average at start: 1.12 / 2.17 / 3.76, at end: 2.79 / 2.06 / 2.91
- Kernel command: `node --import tsx <repo>/packages/kernel/src/index.ts`; git commit 2946c66789e05301eaa1fdb2e513a887bba79d2c
- Settings: 3 run(s) × 10 cold starts; 3 forced index builds per run; 200 requests per route after 20 warm-up requests, one at a time
- Synthetic repository: 1200 TypeScript files, 5.86 MiB, 170389 lines, seed 20261217, sha256 a4aacf94b6df6e96…
- Memory: resident set of the started process (VmRSS from /proc/<pid>/status)

All runs pooled. Times in milliseconds, memory in MiB.

| measure | median | p95 | min – max | stdev | samples | unit |
|---|---|---|---|---|---|---|
| Cold start: spawn to ready file | 1337.61 | 1641.58 | 980.4 – 1801.74 | 190.08 | 30 | ms |
| Resident memory right after ready | 243.8 | 249.1 | 237.3 – 249.5 | 3.3 | 30 | MiB |
| Code index, first build of the synthetic project (wall) | 4316 | 4733 | 3858 – 4779 | 461 | 3 | ms |
| Code index, forced rebuild of the same, already indexed project (wall) | 90177 | 98393 | 85556 – 99731 | 5148 | 6 | ms |
| Resident memory after the first index build | 295.4 | 296.6 | 293.1 – 296.7 | 1.9 | 3 | MiB |
| Latency GET /api/health (no database) | 0.946 | 1.956 | 0.48 – 12.598 | 0.717 | 600 | ms |
| Latency GET /api/sessions (database) | 0.841 | 1.861 | 0.525 – 8.633 | 0.699 | 600 | ms |
| Latency GET /api/repo/symbols/search (code index) | 21.899 | 36.171 | 20.108 – 55.528 | 5.323 | 600 | ms |

Index result: 1200 files, 20400 symbols, 4790 edges.

Per run (medians):

| run | cold start ms | RSS after ready MiB | first index ms | RSS after index MiB | GET /api/health ms | GET /api/sessions ms | GET /api/repo/symbols/search ms |
|---|---|---|---|---|---|---|---|
| 1 | 1517.79 | 244.6 | 4779 | 295.4 | 1.4 | 1.2 | 23.21 |
| 2 | 1339.8 | 242.29 | 3858 | 296.7 | 0.7 | 0.76 | 21.4 |
| 3 | 1291.17 | 245.88 | 4316 | 293.1 | 0.81 | 0.71 | 22.95 |

Produced by `pnpm --filter @agent-office/kernel-conformance bench` (packages/kernel-conformance/src/bench/main.ts). Raw samples are in the JSON file next to this one.
