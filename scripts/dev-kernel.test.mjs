import assert from 'node:assert/strict';
import path from 'node:path';
import test from 'node:test';
import { resolveDevKernelBinary, rustKernelBinaryName } from './dev-kernel.mjs';

test('resolveDevKernelBinary: uses target/release, respects AF_KERNEL_BIN, never falls back to target/debug', () => {
  assert.equal(rustKernelBinaryName('win32'), 'agentflagship-kernel.exe');
  assert.equal(rustKernelBinaryName('linux'), 'agentflagship-kernel');

  const repoRoot = path.resolve('/repo');
  const release = path.join(repoRoot, 'target', 'release', 'agentflagship-kernel');
  const debug = path.join(repoRoot, 'target', 'debug', 'agentflagship-kernel');
  const has = (...files) => (file) => files.includes(file);

  assert.equal(
    resolveDevKernelBinary({ repoRoot, env: {}, platform: 'linux', exists: has(release) }),
    release,
  );

  const elsewhere = path.resolve('/builds');
  const built = path.join(elsewhere, 'release', 'agentflagship-kernel');
  assert.equal(resolveDevKernelBinary({ repoRoot, env: { CARGO_TARGET_DIR: elsewhere }, platform: 'linux', exists: has(release, built) }), built);
  assert.throws(() => resolveDevKernelBinary({ repoRoot, env: { CARGO_TARGET_DIR: elsewhere }, platform: 'linux', exists: has(release) }), /not found/);

  const override = path.resolve('/custom/agentflagship-kernel');
  assert.equal(
    resolveDevKernelBinary({ repoRoot, env: { AF_KERNEL_BIN: override }, platform: 'linux', exists: has(release, override) }),
    override,
  );

  assert.throws(
    () => resolveDevKernelBinary({ repoRoot, env: { AF_KERNEL_BIN: override }, platform: 'linux', exists: has(release) }),
    /AF_KERNEL_BIN points to a missing Rust kernel binary/,
  );

  assert.throws(
    () => resolveDevKernelBinary({ repoRoot, env: {}, platform: 'linux', exists: has(debug) }),
    /cargo build --release -p agentflagship-kernel/,
  );
});
