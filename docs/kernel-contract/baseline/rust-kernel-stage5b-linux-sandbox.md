# Kernel benchmark: <repo>/target/release/agentflagship-kernel

Rust kernel stage 5b (parity round), release build, cloud Linux sandbox

- Date: 2026-12-18T01:32:35.867Z
- Machine: Intel(R) Xeon(R) Processor @ 2.10GHz, 4 logical cores, 15.7 GiB RAM, Linux 6.18.44-fc-v2836 (linux/x64)
- Node: v24.22.3; load average at start: 1.89 / 2.29 / 1.48, at end: 2.64 / 2.45 / 1.57
- Kernel command: `<repo>/target/release/agentflagship-kernel`; git commit e97df8c422ca219a7d56922bed9aa96e04103fc2
- Settings: 3 run(s) × 10 cold starts; 3 forced index builds per run; 200 requests per route after 20 warm-up requests, one at a time
- Synthetic repository: 1200 TypeScript files, 5.86 MiB, 170389 lines, seed 20261217, sha256 a4aacf94b6df6e96…
- Memory: resident set of the started process (VmRSS from /proc/<pid>/status)

All runs pooled. Times in milliseconds, memory in MiB.

| measure | median | p95 | min – max | stdev | samples | unit |
|---|---|---|---|---|---|---|
| Cold start: spawn to ready file | 220.99 | 251.69 | 199.77 – 256.24 | 16.39 | 30 | ms |
| Resident memory right after ready | 12.9 | 13 | 12.7 – 13 | 0.1 | 30 | MiB |
| Code index, first build of the synthetic project (wall) | 1201 | 1269 | 1168 – 1276 | 55 | 3 | ms |
| Code index, forced rebuild of the same, already indexed project (wall) | 1735 | 1777 | 1584 – 1779 | 78 | 6 | ms |
| Resident memory after the first index build | 29.7 | 29.7 | 29.6 – 29.7 | 0.1 | 3 | MiB |
| Latency GET /api/health (no database) | 0.455 | 0.672 | 0.192 – 5.44 | 0.255 | 600 | ms |
| Latency GET /api/sessions (database) | 0.664 | 1.087 | 0.34 – 6.368 | 0.338 | 600 | ms |
| Latency GET /api/repo/symbols/search (code index) | 18.926 | 22.914 | 14.997 – 38.628 | 2.455 | 600 | ms |

Index result: 1200 files, 20400 symbols, 4790 edges.

Per run (medians):

| run | cold start ms | RSS after ready MiB | first index ms | RSS after index MiB | GET /api/health ms | GET /api/sessions ms | GET /api/repo/symbols/search ms |
|---|---|---|---|---|---|---|---|
| 1 | 215.08 | 12.85 | 1201 | 29.7 | 0.53 | 0.81 | 18.76 |
| 2 | 215.02 | 12.93 | 1168 | 29.6 | 0.42 | 0.6 | 19.47 |
| 3 | 244.99 | 12.84 | 1276 | 29.7 | 0.33 | 0.63 | 18.58 |

Produced by `pnpm --filter @agent-office/kernel-conformance bench` (packages/kernel-conformance/src/bench/main.ts). Raw samples are in the JSON file next to this one.
