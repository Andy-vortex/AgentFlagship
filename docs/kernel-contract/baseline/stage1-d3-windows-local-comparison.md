# Stage 1 re-measurement on Windows (D3a, local)

The TypeScript kernel (`packages/kernel`) was removed in D1 and is not rebuilt here. To compare the current Rust kernel against both the pre-switch Rust kernel and the stored TypeScript baseline from the same machine, we use a same-day bridge:

- Re-measure the Rust kernel at `fc2fcb373bffd2f02f358fa2e6614681b30d31c9` ("before", the commit of the stored S0b TypeScript and Rust baselines) and compare against the stored S0b Rust baseline to obtain a same-day drift factor.
- Measure the Rust kernel at `86148420802357ab8b7e9991c8867a692fad9fd9` ("now", after SP1 and D1) interleaved with the `fc2fcb3` runs so that the difference between the two reflects code changes (including SP1, which removed spawning `where.exe` during Windows CLI discovery in `crates/kernel/src/cli.rs:505`, commit `4b69be4`).
- Reference the stored S0b TypeScript baseline (`typescript-kernel-stage1-switch-windows-local-built.md`, measured at `fc2fcb3` on the same machine) scaled by the drift factor for timing metrics (resident memory is compared directly without scaling).

Commits: `fc2fcb373bffd2f02f358fa2e6614681b30d31c9` (before) and `86148420802357ab8b7e9991c8867a692fad9fd9` (now). Measurement date: 2026-12-21 (UTC).

## Environment

- Machine: local Windows machine (CPU model omitted), 32 logical cores, ~256 GiB RAM
- OS: Windows_NT `10.0.26300` (win32/x64)
- Node.js: `v24.18.0`
- Rust: `rustc 1.97.0 (2d8144b78 2026-07-07)`
- Release binary size (`cargo build --release --locked --offline -j 8 -p agentflagship-kernel`):
  - `fc2fcb3` (before): `22,322,688` bytes (`21.29 MiB`)
  - `8614842` (now): `23,180,800` bytes (`22.11 MiB`, `+3.8%`)

## Measurement discipline

- Idle definition (C2): 10-second whole-machine CPU busy percentage `<= 10.0%` and `0` active `cargo` / `rustc` / `agentflagship-kernel` processes.
- Interleaved order: `pre-1 -> head-1 -> head-2 -> pre-2` (default bench settings: 3 runs × 10 cold starts, 3 forced index builds per run, 20 warm-up + 200 measured requests per route).
- No rerun was triggered: all pre/post CPU readings were `<= 10.0%` and same-commit cold-start medians differed by `5.0%` (`fc2fcb3`) and `1.3%` (`8614842`), both within the `10%` stability threshold.

| Order | Invocation | Commit | Cold start median (ms) | Cold start min (ms) | RSS after ready median (MiB) | First index median (ms) | CPU busy before (%) | CPU busy after (%) |
|---|---|---|---|---|---|---|---|---|
| 1 | `bench-pre-1` | `fc2fcb3` | 2279.99 | 2053.69 | 15.1 | 1033 | 3.7 | 4.5 |
| 2 | `bench-head-1` | `8614842` | 350.05 | 320.49 | 15.4 | 930 | 4.5 | 6.1 |
| 3 | `bench-head-2` | `8614842` | 354.50 | 321.90 | 15.4 | 1001 | 6.1 | 3.0 |
| 4 | `bench-pre-2` | `fc2fcb3` | 2170.65 | 2049.51 | 15.2 | 1018 | 3.0 | 3.1 |

## Kernel benchmark

Merged 6-run (60 cold-start samples) files and stored S0b reference files:

- Rust before (`fc2fcb3`, re-run): [`rust-kernel-stage1-d3-fc2fcb3-windows-local-release.md`](./rust-kernel-stage1-d3-fc2fcb3-windows-local-release.md) / [`.json`](./rust-kernel-stage1-d3-fc2fcb3-windows-local-release.json)
- Rust now (`8614842`): [`rust-kernel-stage1-d3-windows-local-release.md`](./rust-kernel-stage1-d3-windows-local-release.md) / [`.json`](./rust-kernel-stage1-d3-windows-local-release.json)
- S0b stored Rust (`fc2fcb3`): [`rust-kernel-stage1-switch-windows-local-release.md`](./rust-kernel-stage1-switch-windows-local-release.md)
- S0b stored TypeScript built (`fc2fcb3`): [`typescript-kernel-stage1-switch-windows-local-built.md`](./typescript-kernel-stage1-switch-windows-local-built.md)

Drift factor: `2211.62 / 1746.86 = 1.27`. Because `|1.27 - 1| = 0.27 > 0.15`, the bridge to the TypeScript numbers is unreliable on this day.

| Measure | S0b TS built (`fc2fcb3`) | S0b Rust (`fc2fcb3`) | Rust before (`fc2fcb3`, re-run) | Rust now (`8614842`) | Now vs before |
|---|---|---|---|---|---|
| Cold start, ms | 1150.6 (p95 1307.13, min 997.99, sd 114.68) | 1746.86 (p95 1922.17, min 1680.32, sd 84.05) | 2211.62 (p95 2802.27, min 2049.51, sd 201.28) | 351.63 (p95 421.82, min 320.49, sd 40.09) | -84.1% |
| Resident memory after ready, MiB | 208 (p95 209.7, min 207.3, sd 1.1) | 16.1 (p95 16.9, min 14.5, sd 0.9) | 15.2 (p95 16.8, min 14.4, sd 0.9) | 15.4 (p95 16.7, min 14.8, sd 0.6) | +1.3% |
| First code index build, ms | 5837 (p95 6282, min 5655, sd 350) | 1273 (p95 1282, min 1237, sd 24) | 1024 (p95 1167, min 952, sd 91) | 980 (p95 1036, min 916, sd 48) | -4.3% |
| Forced re-index, ms | not measured (`--index-repeats 1`) | 1837 (p95 1919, min 1775, sd 55) | 1379 (p95 1560, min 1276, sd 99) | 1341 (p95 1576, min 1291, sd 106) | -2.8% |
| Resident memory after first index, MiB | 260.6 (p95 261.1, min 255.8, sd 2.9) | 23.0 (p95 23.4, min 21.9, sd 0.8) | 23.2 (p95 23.5, min 20.2, sd 1.3) | 22.3 (p95 22.7, min 21.6, sd 0.4) | -3.9% |
| Latency `GET /api/health`, ms | 15.364 (p95 16.063, min 0.442, sd 3.009) | 15.406 (p95 16.150, min 0.249, sd 2.922) | 15.435 (p95 16.227, min 0.230, sd 3.342) | 15.436 (p95 16.137, min 0.193, sd 2.772) | +0.0% |
| Latency `GET /api/sessions`, ms | 15.344 (p95 16.130, min 0.439, sd 3.278) | 15.366 (p95 16.113, min 0.295, sd 3.726) | 15.393 (p95 16.152, min 0.269, sd 3.511) | 15.384 (p95 16.120, min 0.237, sd 3.581) | -0.1% |
| Latency `GET /api/repo/symbols/search`, ms | 32.819 (p95 47.406, min 17.893, sd 10.183) | 31.301 (p95 40.313, min 20.529, sd 4.617) | 30.925 (p95 35.461, min 18.392, sd 3.571) | 30.862 (p95 34.120, min 18.228, sd 3.010) | -0.2% |

## Kernel stop (desktop launcher, headless)

Measured with `packages/desktop/test/kernel-launch.rust-smoke.mjs` (10 interleaved runs per commit, all 20 runs `# pass 1` / `# fail 0`). Run with `PATH` restricted to the Node.js directory and `System32`, and `APPDATA` pointed to an empty directory, so no ambient external CLIs were probed.

| Side | Metric | n | median (ms) | min (ms) | max (ms) | stdev (ms) |
|---|---|---|---|---|---|---|
| Rust before (`fc2fcb3`) | `stop` | 10 | 32 | 13 | 70 | 18.89 |
| Rust now (`8614842`) | `stop` | 10 | 20.5 | 13 | 35 | 8.52 |
| Rust before (`fc2fcb3`) | `ready` | 10 | 4545.5 | 4315 | 5907 | 531.83 |
| Rust now (`8614842`) | `ready` | 10 | 111 | 76 | 144 | 29.89 |

Note: `ready` is measured by polling `/api/health` in the desktop launcher and is not directly comparable to the bench cold-start timer (ready file).

## AF series and full_cycle

All commands were run on `8614842` with `cargo test --release --locked --offline -j 8 -p agentflagship-kernel`. There is no scheduler test with the same `AF15` label in the Rust kernel (the `AF15` comment in `crates/kernel/src/orchestrator/coverage.rs:255` refers to the acceptance test AF15, not the managed-run scheduler AF15).

| Suite / test | Passed | Failed | Ignored | Finished in (s) | Notes |
|---|---|---|---|---|---|
| `orchestrator::recovery_matrix_tests` | 23 | 0 | 0 | 46.28 | Includes 3 AF09 tests (1 repeat each) |
| `orchestrator::recovery_matrix_tests::af09` (`AF_AF09_REPEATS=10`) | 3 | 0 | 0 | 45.45 | 30 `AF09` lines: median `4133.5 ms`, min `3900 ms`, max `4834 ms` |
| `orchestrator::coverage::tests` | 8 | 0 | 0 | 1.34 | — |
| `orchestrator::git_run::tests` | 35 | 0 | 0 | 42.05 | — |
| `--test handoff_bench` | 2 | 0 | 0 | 21.08 | — |
| `--test full_cycle` (3 runs) | 1 / 1 / 1 | 0 / 0 / 0 | 0 / 0 / 0 | 10.63 / 10.43 / 10.27 | Median `10.43 s`, min `10.27 s`, max `10.63 s` |

Reference points for `full_cycle` (Windows CI, other machine, not judged for regression): `100–155 s` before containment, `13.5 s` after K3.

Failures: none.

## Behaviour baseline

Recounted from `docs/kernel-contract/parity.md` on `8614842`:

- `same`: `157`
- `differs`: `54`
- `missing`: `0`
- `total`: `211`

Matches the final row of the `## Counts` table in `docs/kernel-contract/parity.md` (157 / 54 / 0 / 211; end of R5b was 146 / 45 / 10 / 201).

## CI durations

Medians across 3 successful CI runs per group (pre-collected from GitHub Actions; not judged for regression due to runner variance):

- Group A (pre-switch, TS default, before S8): 3 runs of `2231fb5`
- Group B (post-S8, pre-D1, Rust default with TS still present): `893c0bb`, `b93015c`, `abafb61`
- Group C (post-D1, TS removed): `22e880a`, `4669f82`, `6d34a31`

| Job | Group A median | Group B median | Group C median |
|---|---|---|---|
| `(whole run)` | 33′47″ (2027 s) | 27′48″ (1668 s) | 17′07″ (1027 s) |
| `verify (windows-2025)` | 33′44″ (2024 s) | 27′28″ (1648 s) | 4′34″ (274 s) |
| `verify (ubuntu-24.04)` | 6′27″ (387 s) | 6′15″ (375 s) | 4′03″ (243 s) |
| `verify (macos-15-intel)` | 12′42″ (762 s) | 12′29″ (749 s) | 9′18″ (558 s) |
| `verify-desk-browser` | 10′19″ (619 s) | 12′50″ (770 s) | 7′41″ (461 s) |
| `rust-kernel (windows-2025)` | 7′11″ (431 s) | 9′18″ (558 s) | 10′11″ (611 s) |
| `rust-kernel (ubuntu-24.04)` | 4′06″ (246 s) | 3′13″ (193 s) | 4′24″ (264 s) |
| `rust-kernel (macos-15-intel)` | 10′40″ (640 s) | 9′15″ (555 s) | 8′04″ (484 s) |
| `rust-kernel-conformance (windows-2025, 1/7)` | 6′22″ (382 s) | 7′02″ (422 s) | 6′35″ (395 s) |
| `rust-kernel-conformance (windows-2025, 2/7)` | 5′07″ (307 s) | 5′12″ (312 s) | 6′14″ (374 s) |
| `rust-kernel-conformance (windows-2025, 3/7)` | 5′38″ (338 s) | 5′28″ (328 s) | 4′44″ (284 s) |
| `rust-kernel-conformance (windows-2025, 4/7)` | 5′37″ (337 s) | 5′44″ (344 s) | 4′37″ (277 s) |
| `rust-kernel-conformance (windows-2025, 5/7)` | 7′25″ (445 s) | 7′01″ (421 s) | 6′01″ (361 s) |
| `rust-kernel-conformance (windows-2025, 6/7)` | 6′09″ (369 s) | 6′25″ (385 s) | 4′49″ (289 s) |
| `rust-kernel-conformance (windows-2025, 7/7)` | 4′33″ (273 s) | 5′09″ (309 s) | 5′40″ (340 s) |
| `rust-kernel-conformance (ubuntu-24.04, 1/1)` | 10′48″ (648 s) | 9′55″ (595 s) | 10′10″ (610 s) |
| `rust-kernel-conformance (macos-15-intel, 1/1)` | 17′59″ (1079 s) | 15′57″ (957 s) | 17′04″ (1024 s) |
| `desktop-package (windows-2025)` | 3′59″ (239 s) | 5′05″ (305 s) | 5′00″ (300 s) |
| `desktop-package (ubuntu-24.04)` | 2′29″ (149 s) | 2′46″ (166 s) | 2′51″ (171 s) |
| `desktop-package (macos-15-intel)` | 5′22″ (322 s) | 7′37″ (457 s) | 6′36″ (396 s) |
