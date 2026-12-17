# Kernel benchmark: <repo>/target/release/agentflagship-kernel

Rust kernel stage 5 (code index), release build, cloud Linux sandbox

- Date: 2026-12-17T23:19:02.215Z
- Machine: Intel(R) Xeon(R) Processor @ 2.30GHz, 4 logical cores, 15.7 GiB RAM, Linux 6.18.44-fc-v2771 (linux/x64)
- Node: v24.22.3; load average at start: 1.7 / 1.23 / 0.95, at end: 1.43 / 1.21 / 0.95
- Kernel command: `<repo>/target/release/agentflagship-kernel`; git commit ba9774a0ad54bc4260d965054df939015760db64 (with local changes)
- Settings: 3 run(s) × 10 cold starts; 3 forced index builds per run; 200 requests per route after 20 warm-up requests, one at a time
- Synthetic repository: 1200 TypeScript files, 5.86 MiB, 170389 lines, seed 20261217, sha256 a4aacf94b6df6e96…
- Memory: resident set of the started process (VmRSS from /proc/<pid>/status)

All runs pooled. Times in milliseconds, memory in MiB.

| measure | median | p95 | min – max | stdev | samples | unit |
|---|---|---|---|---|---|---|
| Cold start: spawn to ready file | 187.4 | 199.28 | 162.72 – 263.11 | 17.05 | 30 | ms |
| Resident memory right after ready | 12 | 12.5 | 11.7 – 12.5 | 0.3 | 30 | MiB |
| Code index, first build of the synthetic project (wall) | 999 | 1053 | 996 – 1059 | 35 | 3 | ms |
| Code index, forced rebuild of the same, already indexed project (wall) | 1482 | 1635 | 1427 – 1656 | 85 | 6 | ms |
| Resident memory after the first index build | 28.5 | 28.5 | 28.1 – 28.5 | 0.2 | 3 | MiB |
| Latency GET /api/health (no database) | 0.264 | 0.565 | 0.13 – 0.825 | 0.143 | 600 | ms |
| Latency GET /api/sessions (database) | 0.396 | 0.698 | 0.176 – 1.2 | 0.158 | 600 | ms |
| Latency GET /api/repo/symbols/search (code index) | 16.153 | 18.38 | 14.571 – 23.793 | 1.105 | 600 | ms |

Index result: 1200 files, 20400 symbols, 4790 edges.

Per run (medians):

| run | cold start ms | RSS after ready MiB | first index ms | RSS after index MiB | GET /api/health ms | GET /api/sessions ms | GET /api/repo/symbols/search ms |
|---|---|---|---|---|---|---|---|
| 1 | 187.75 | 12.44 | 1059 | 28.5 | 0.46 | 0.55 | 16.48 |
| 2 | 191.8 | 12.01 | 999 | 28.1 | 0.26 | 0.39 | 15.48 |
| 3 | 176.71 | 11.93 | 996 | 28.5 | 0.15 | 0.26 | 16.2 |

Produced by `pnpm --filter @agent-office/kernel-conformance bench` (packages/kernel-conformance/src/bench/main.ts). Raw samples are in the JSON file next to this one.
