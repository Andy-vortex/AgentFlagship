# Kernel benchmark: <repo>/target/release/agentflagship-kernel

Rust kernel, stage 2 (release build, crates/kernel). It has no code index yet, so this run uses --no-index: no index rows and no code-index latency. Compare with baseline/typescript-kernel-built-linux-sandbox.md. Measured on a shared 4-core cloud Linux sandbox while other jobs ran; the load averages are below.

- Date: 2026-12-17T17:41:03.220Z
- Machine: Intel(R) Xeon(R) Processor @ 2.30GHz, 4 logical cores, 15.7 GiB RAM, Linux 6.18.44-fc-v2771 (linux/x64)
- Node: v24.22.3; load average at start: 1.14 / 1.41 / 1.23, at end: 1.13 / 1.4 / 1.23
- Kernel command: `<repo>/target/release/agentflagship-kernel`; git commit 2312d45cf31ee5e1d06449258f54a0ac91ef0763
- Settings: 3 run(s) × 10 cold starts; no index builds (--no-index); 200 requests per route after 20 warm-up requests, one at a time
- Synthetic repository: 1200 TypeScript files, 5.86 MiB, 170389 lines, seed 20261217, sha256 a4aacf94b6df6e96…
- Memory: resident set of the started process (VmRSS from /proc/<pid>/status)

All runs pooled. Times in milliseconds, memory in MiB.

| measure | median | p95 | min – max | stdev | samples | unit |
|---|---|---|---|---|---|---|
| Cold start: spawn to ready file | 182.8 | 214.1 | 166.24 – 224.24 | 14.58 | 30 | ms |
| Resident memory right after ready | 7.5 | 7.7 | 7.3 – 7.7 | 0.1 | 30 | MiB |
| Latency GET /api/health (no database) | 0.253 | 0.564 | 0.115 – 1.444 | 0.165 | 600 | ms |
| Latency GET /api/sessions (database) | 0.336 | 0.587 | 0.179 – 1.362 | 0.133 | 600 | ms |

Per run (medians):

| run | cold start ms | RSS after ready MiB | first index ms | RSS after index MiB | GET /api/health ms | GET /api/sessions ms |
|---|---|---|---|---|---|---|
| 1 | 174.16 | 7.44 | n/a | n/a | 0.43 | 0.47 |
| 2 | 178.86 | 7.58 | n/a | n/a | 0.24 | 0.3 |
| 3 | 201.8 | 7.58 | n/a | n/a | 0.16 | 0.26 |

Produced by `pnpm --filter @agent-office/kernel-conformance bench` (packages/kernel-conformance/src/bench/main.ts). Raw samples are in the JSON file next to this one.
