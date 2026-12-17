# Kernel benchmark: <repo>/target/release/agentflagship-kernel

Rust kernel, stage 4 (release build, crates/kernel: stage 3 plus the orchestrator up to the plan approval gate: supervisor CLI planning, plan revise/cancel, routing policy, plugin grants). It has no code index yet, so this run uses --no-index: no index rows and no code-index latency. Compare with baseline/rust-kernel-stage3-linux-sandbox.md and baseline/typescript-kernel-built-linux-sandbox.md. Measured on a shared 4-core cloud Linux sandbox while other jobs ran; the load averages are below. Most of the cold start is the start-up CLI scan: the suite puts about 30 stub CLIs (node scripts) first on PATH and each found CLI is probed with --version before the ready file is written.

- Date: 2026-12-17T19:56:24.718Z
- Machine: Intel(R) Xeon(R) Processor @ 2.30GHz, 4 logical cores, 15.7 GiB RAM, Linux 6.18.44-fc-v2771 (linux/x64)
- Node: v24.22.3; load average at start: 2.4 / 3.51 / 2.64, at end: 5.06 / 4.05 / 2.82
- Kernel command: `<repo>/target/release/agentflagship-kernel`; git commit 7fde62f939b01e5ffdd7662643eb5e84716cb515
- Settings: 3 run(s) × 10 cold starts; no index builds (--no-index); 200 requests per route after 20 warm-up requests, one at a time
- Synthetic repository: 1200 TypeScript files, 5.86 MiB, 170389 lines, seed 20261217, sha256 a4aacf94b6df6e96…
- Memory: resident set of the started process (VmRSS from /proc/<pid>/status)

All runs pooled. Times in milliseconds, memory in MiB.

| measure | median | p95 | min – max | stdev | samples | unit |
|---|---|---|---|---|---|---|
| Cold start: spawn to ready file | 215.22 | 271.45 | 191.19 – 288.66 | 25.59 | 30 | ms |
| Resident memory right after ready | 9.8 | 9.9 | 9.6 – 9.9 | 0.1 | 30 | MiB |
| Latency GET /api/health (no database) | 0.383 | 0.672 | 0.177 – 2.278 | 0.184 | 600 | ms |
| Latency GET /api/sessions (database) | 0.477 | 0.732 | 0.183 – 2.069 | 0.167 | 600 | ms |

Per run (medians):

| run | cold start ms | RSS after ready MiB | first index ms | RSS after index MiB | GET /api/health ms | GET /api/sessions ms |
|---|---|---|---|---|---|---|
| 1 | 237.34 | 9.79 | n/a | n/a | 0.42 | 0.51 |
| 2 | 209.58 | 9.76 | n/a | n/a | 0.35 | 0.4 |
| 3 | 236.04 | 9.78 | n/a | n/a | 0.34 | 0.52 |

Produced by `pnpm --filter @agent-office/kernel-conformance bench` (packages/kernel-conformance/src/bench/main.ts). Raw samples are in the JSON file next to this one.
