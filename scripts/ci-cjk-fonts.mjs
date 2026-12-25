// Installs the CJK fonts of the browser checks on an Ubuntu runner (.github/actions/cjk-fonts).
//
//   node scripts/ci-cjk-fonts.mjs <folder that the cache keeps>
//
// The package is pinned by URL and SHA-256 in font-package.json, so apt needs no package lists: a cached
// copy is installed without the network, and a missing or damaged one is downloaded once. Afterwards
// fontconfig must find every family; pages drawn without them would give results that mean nothing.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, rmSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export const fontPackage = JSON.parse(readFileSync(new URL('../.github/actions/cjk-fonts/font-package.json', import.meta.url), 'utf8'));
// Under the 5 minutes of the workflow step, so that a slow mirror is named here and not only as a timeout.
export const DOWNLOAD_SECONDS = 240;

const intact = (file, wanted) => existsSync(file) && createHash('sha256').update(readFileSync(file)).digest('hex') === wanted;

/** The families that are not in the output of `fc-list : family` (one font per line, its names separated by commas). */
export function missingFamilies(fcList, families) {
  const found = new Set(fcList.split('\n').flatMap(line => line.split(',')).map(name => name.trim()));
  return families.filter(name => !found.has(name));
}

/** `run(command, args)` returns what the command printed, and throws if it failed. */
export function installFonts(dir, { run, log = console.log, wanted = fontPackage }) {
  const file = path.join(dir, path.posix.basename(new URL(wanted.url).pathname));
  if (intact(file, wanted.sha256)) log(`${wanted.name}: from the cache, no network`);
  else {
    if (existsSync(file)) log(`::warning::${wanted.name}: the cached package is damaged; downloading it`);
    rmSync(file, { force: true });
    mkdirSync(dir, { recursive: true });
    const started = Date.now();
    try {
      run('curl', ['--fail', '--silent', '--show-error', '--location', '--connect-timeout', '20', '--max-time', String(DOWNLOAD_SECONDS), '--output', file, wanted.url]);
    } catch (cause) {
      throw new Error(`could not download ${wanted.url} within ${DOWNLOAD_SECONDS} s: the Ubuntu mirror is slow or down, no check has run yet`, { cause });
    }
    if (!intact(file, wanted.sha256)) throw new Error(`${wanted.url} is not the pinned package (SHA-256 differs)`);
    log(`${wanted.name}: downloaded ${(wanted.size / 1e6).toFixed(0)} MB in ${((Date.now() - started) / 1000).toFixed(1)} s`);
  }
  run('sudo', ['dpkg', '--install', file]);
  const missing = missingFamilies(run('fc-list', [':', 'family']), wanted.families);
  if (missing.length) throw new Error(`installed, but fontconfig does not find: ${missing.join(', ')}`);
  log(`fontconfig finds ${wanted.families.join(', ')}`);
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const dir = process.argv[2];
  if (!dir) throw new Error('usage: node scripts/ci-cjk-fonts.mjs <folder>');
  try {
    installFonts(dir, { run: (command, args) => execFileSync(command, args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'], maxBuffer: 1 << 26 }) });
  } catch (error) {
    console.log(`::error title=CJK fonts::${error.message}`);
    process.exitCode = 1;
  }
}
