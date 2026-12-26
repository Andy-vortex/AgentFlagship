// Starts the release Rust kernel binary in --dev-ui mode for `pnpm dev` / `pnpm dev:kernel`.
// Looks up AF_KERNEL_BIN or <repo>/target/release/agentflagship-kernel[.exe], with CARGO_TARGET_DIR in
// place of target when it is set, and fails clearly when missing (never falls back to target/debug).
import { spawn } from 'node:child_process';
import { existsSync, statSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const defaultRepoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

export function rustKernelBinaryName(platform = process.platform) {
  return platform === 'win32' ? 'agentflagship-kernel.exe' : 'agentflagship-kernel';
}

export function resolveDevKernelBinary({
  repoRoot = defaultRepoRoot,
  env = process.env,
  platform = process.platform,
  exists = (file) => existsSync(file) && statSync(file).isFile(),
} = {}) {
  const override = env.AF_KERNEL_BIN?.trim();
  if (override) {
    const bin = path.resolve(override);
    if (exists(bin)) return bin;
    throw new Error(`AF_KERNEL_BIN points to a missing Rust kernel binary: ${bin}`);
  }
  const bin = path.join(path.resolve(repoRoot, env.CARGO_TARGET_DIR || 'target'), 'release', rustKernelBinaryName(platform));
  if (exists(bin)) return bin;
  throw new Error(
    `Rust kernel release binary not found: ${bin}. Build it first with: cargo build --release -p agentflagship-kernel (target/debug is not used as a fallback).`,
  );
}

function main() {
  let bin;
  try {
    bin = resolveDevKernelBinary();
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exit(1);
  }
  const child = spawn(bin, ['--dev-ui', ...process.argv.slice(2)], {
    cwd: defaultRepoRoot,
    env: process.env,
    stdio: 'inherit',
    windowsHide: true,
  });
  child.on('error', (error) => {
    console.error(`Failed to start Rust kernel (${bin}): ${error.message}`);
    process.exit(1);
  });
  child.on('exit', (code, signal) => {
    if (signal) {
      process.kill(process.pid, signal);
      return;
    }
    process.exit(code ?? 0);
  });
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) {
  main();
}
