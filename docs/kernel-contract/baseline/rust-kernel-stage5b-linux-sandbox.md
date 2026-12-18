# Kernel benchmark: <repo>/target/release/agentflagship-kernel

Rust kernel stage 5b (parity round), release build, cloud Linux sandbox

- Date: 2026-12-18T01:42:51.890Z
- Machine: Intel(R) Xeon(R) Processor @ 2.10GHz, 4 logical cores, 15.7 GiB RAM, Linux 6.18.44-fc-v2836 (linux/x64)
- Node: v24.22.3; load average at start: 0.81 / 1.49 / 1.46, at end: 4.77 / 2.37 / 1.75
- Kernel command: `<repo>/target/release/agentflagship-kernel`; git commit 5c73bf52aef33220b22420bd0cfdace2c6230972
- Settings: 3 run(s) × 10 cold starts; 3 forced index builds per run; 200 requests per route after 20 warm-up requests, one at a time
- Synthetic repository: 1200 TypeScript files, 5.86 MiB, 170389 lines, seed 20261217, sha256 a4aacf94b6df6e96…
- Memory: resident set of the started process (VmRSS from /proc/<pid>/status)

All runs pooled. Times in milliseconds, memory in MiB.

| measure | median | p95 | min – max | stdev | samples | unit |
|---|---|---|---|---|---|---|
| Cold start: spawn to ready file | 196.76 | 205.81 | 187.04 – 208.89 | 6.24 | 30 | ms |
| Resident memory right after ready | 12.4 | 12.5 | 12.2 – 12.6 | 0.1 | 30 | MiB |
| Code index, first build of the synthetic project (wall) | 1139 | 1166 | 1042 – 1169 | 66 | 3 | ms |
| Code index, forced rebuild of the same, already indexed project (wall) | 1666 | 1718 | 1512 – 1718 | 96 | 6 | ms |
| Resident memory after the first index build | 29.1 | 29.2 | 29.1 – 29.2 | 0 | 3 | MiB |
| Latency GET /api/health (no database) | 0.245 | 0.495 | 0.15 – 0.817 | 0.11 | 600 | ms |
| Latency GET /api/sessions (database) | 0.459 | 0.856 | 0.285 – 1.47 | 0.172 | 600 | ms |
| Latency GET /api/repo/symbols/search (code index) | 17.321 | 18.665 | 14.432 – 21.814 | 1.28 | 600 | ms |

Index result: 1200 files, 20400 symbols, 4790 edges.

Per run (medians):

| run | cold start ms | RSS after ready MiB | first index ms | RSS after index MiB | GET /api/health ms | GET /api/sessions ms | GET /api/repo/symbols/search ms |
|---|---|---|---|---|---|---|---|
| 1 | 191.27 | 12.39 | 1169 | 29.2 | 0.38 | 0.62 | 15.99 |
| 2 | 196.76 | 12.37 | 1042 | 29.1 | 0.22 | 0.4 | 17.42 |
| 3 | 202.15 | 12.42 | 1139 | 29.1 | 0.2 | 0.43 | 18.12 |

Produced by `pnpm --filter @agent-office/kernel-conformance bench` (packages/kernel-conformance/src/bench/main.ts). Raw samples are in the JSON file next to this one.
