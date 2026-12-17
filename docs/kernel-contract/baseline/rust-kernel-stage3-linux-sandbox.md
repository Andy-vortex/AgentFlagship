# Kernel benchmark: <repo>/target/release/agentflagship-kernel

Rust kernel, stage 3 (release build, crates/kernel: process layer, terminals, CLI install, workspace command consent, work trees). It has no code index yet, so this run uses --no-index: no index rows and no code-index latency. Compare with baseline/rust-kernel-stage2-linux-sandbox.md and baseline/typescript-kernel-built-linux-sandbox.md. Measured on a shared 4-core cloud Linux sandbox while other jobs ran; the load averages are below. Most of the cold start is the start-up CLI scan: the suite puts about 30 stub CLIs (node scripts) first on PATH and each found CLI is probed with --version before the ready file is written; without those stubs a start takes about 40 ms.

- Date: 2026-12-17T18:35:41.373Z
- Machine: Intel(R) Xeon(R) Processor @ 2.30GHz, 4 logical cores, 15.7 GiB RAM, Linux 6.18.44-fc-v2771 (linux/x64)
- Node: v24.22.3; load average at start: 1.45 / 1.05 / 0.92, at end: 6.76 / 2.19 / 1.29
- Kernel command: `<repo>/target/release/agentflagship-kernel`; git commit 2bcb46ba0f92dae2eac1bd894e1ec54639ad79d0
- Settings: 3 run(s) × 10 cold starts; no index builds (--no-index); 200 requests per route after 20 warm-up requests, one at a time
- Synthetic repository: 1200 TypeScript files, 5.86 MiB, 170389 lines, seed 20261217, sha256 a4aacf94b6df6e96…
- Memory: resident set of the started process (VmRSS from /proc/<pid>/status)

All runs pooled. Times in milliseconds, memory in MiB.

| measure | median | p95 | min – max | stdev | samples | unit |
|---|---|---|---|---|---|---|
| Cold start: spawn to ready file | 189.17 | 213.55 | 170.32 – 216.24 | 14.4 | 30 | ms |
| Resident memory right after ready | 8.3 | 8.4 | 8.2 – 8.5 | 0.1 | 30 | MiB |
| Latency GET /api/health (no database) | 0.333 | 0.663 | 0.141 – 2.625 | 0.198 | 600 | ms |
| Latency GET /api/sessions (database) | 0.435 | 0.853 | 0.199 – 3.371 | 0.256 | 600 | ms |

Per run (medians):

| run | cold start ms | RSS after ready MiB | first index ms | RSS after index MiB | GET /api/health ms | GET /api/sessions ms |
|---|---|---|---|---|---|---|
| 1 | 195.34 | 8.27 | n/a | n/a | 0.48 | 0.42 |
| 2 | 190.21 | 8.35 | n/a | n/a | 0.3 | 0.3 |
| 3 | 175.43 | 8.31 | n/a | n/a | 0.25 | 0.72 |

Produced by `pnpm --filter @agent-office/kernel-conformance bench` (packages/kernel-conformance/src/bench/main.ts). Raw samples are in the JSON file next to this one.
