# Kernel benchmark: <repo>/target/release/agentflagship-kernel

Rust kernel, stage 4 (release build, crates/kernel: stage 3 plus the orchestrator: supervisor CLI planning, plan revise/cancel, routing policy, plugin grants, plan approval, worker runs in work trees, review, publishing and run recovery). It has no code index yet, so this run uses --no-index: no index rows and no code-index latency. Compare with baseline/rust-kernel-stage3-linux-sandbox.md and baseline/typescript-kernel-built-linux-sandbox.md. Measured on a shared 4-core cloud Linux sandbox while other jobs ran; the load averages are below. Most of the cold start is the start-up CLI scan: the suite puts about 30 stub CLIs (node scripts) first on PATH and each found CLI is probed with --version before the ready file is written.

- Date: 2026-12-17T21:43:18.926Z
- Machine: Intel(R) Xeon(R) Processor @ 2.30GHz, 4 logical cores, 15.7 GiB RAM, Linux 6.18.44-fc-v2771 (linux/x64)
- Node: v24.22.3; load average at start: 1.54 / 1.02 / 0.79, at end: 3.93 / 1.53 / 0.95
- Kernel command: `<repo>/target/release/agentflagship-kernel`; git commit 21c76c1b05744d53a1fae8e1461cd38708acb7fa
- Settings: 3 run(s) × 10 cold starts; no index builds (--no-index); 200 requests per route after 20 warm-up requests, one at a time
- Synthetic repository: 1200 TypeScript files, 5.86 MiB, 170389 lines, seed 20261217, sha256 a4aacf94b6df6e96…
- Memory: resident set of the started process (VmRSS from /proc/<pid>/status)

All runs pooled. Times in milliseconds, memory in MiB.

| measure | median | p95 | min – max | stdev | samples | unit |
|---|---|---|---|---|---|---|
| Cold start: spawn to ready file | 244.74 | 266.53 | 215.68 – 332.38 | 20.97 | 30 | ms |
| Resident memory right after ready | 11.1 | 11.3 | 10.9 – 11.5 | 0.1 | 30 | MiB |
| Latency GET /api/health (no database) | 0.429 | 0.891 | 0.166 – 2.589 | 0.221 | 600 | ms |
| Latency GET /api/sessions (database) | 0.653 | 0.945 | 0.204 – 2.097 | 0.215 | 600 | ms |

Per run (medians):

| run | cold start ms | RSS after ready MiB | first index ms | RSS after index MiB | GET /api/health ms | GET /api/sessions ms |
|---|---|---|---|---|---|---|
| 1 | 253.74 | 11.14 | n/a | n/a | 0.48 | 0.79 |
| 2 | 242.21 | 11.08 | n/a | n/a | 0.52 | 0.63 |
| 3 | 240.69 | 11.03 | n/a | n/a | 0.28 | 0.45 |

Produced by `pnpm --filter @agent-office/kernel-conformance bench` (packages/kernel-conformance/src/bench/main.ts). Raw samples are in the JSON file next to this one.
