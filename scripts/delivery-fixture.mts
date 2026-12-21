// Thin CLI entrypoint for browser verification fixtures (Rust kernel).
// Invoked by scripts/verify-*-browser.py, scripts/verify-office3d-perf.mjs, and scripts/ui-screenshots.py
// via: node --experimental-strip-types scripts/delivery-fixture.mts <port> <scenario> [--exit-when-stdin-closes]
import { runRustFixture } from './delivery-fixture-rust.mts';

const exitWhenStdinCloses = process.argv[4] === '--exit-when-stdin-closes';
await runRustFixture(
  Number(process.argv[2]),
  process.argv[3] || 'AWAITING_MERGE',
  exitWhenStdinCloses ? { exitWhenStdinCloses: true } : undefined,
);
