// Licences of the Rust crates compiled into the kernel binary, the Rust standard library's copyright
// file, and the check of Electron's own licence files in a packaged app (block N2).
//
//   node scripts/crate-licenses.mjs                    check the crates against scripts/crate-licenses.json
//   node scripts/crate-licenses.mjs --missing          print registry entries for shipped crates not registered yet
//   node scripts/crate-licenses.mjs --write <dir>      write THIRD-PARTY-CRATE-LICENSES.txt and RUST-STD-COPYRIGHT.html into <dir>
//   node scripts/crate-licenses.mjs --packaged <dir>   check the crate licence files in the licences folder of a packaged app's resources <dir>
//   node scripts/crate-licenses.mjs --electron <dir>   check LICENSE.electron.txt and LICENSES.chromium.html in <dir>
//
// "Shipped" = the crates reached from KERNEL_PACKAGE through normal dependencies (also target-specific ones) for
// any of PACKAGED_TARGETS; build- and dev-dependencies are not followed. Crates without a source are this
// workspace's own code (MIT) and are left out. Proc-macro crates are listed too (a harmless over-count).
// Reads `cargo metadata --offline --locked --filter-platform <target>` once per target and the unpacked crate
// sources Cargo keeps in its registry; never downloads. On a machine that has not fetched every platform's
// crates, run `cargo fetch --locked` first. The registry is the reviewed record: a new crate, a changed licence
// or a new NOTICE fails the check until the registry says so.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { LICENSES_DIR, readText } from './npm-licenses.mjs';

export const ROOT = fileURLToPath(new URL('../', import.meta.url));
export const CRATE_REGISTRY_FILE = 'scripts/crate-licenses.json';
export const KERNEL_PACKAGE = 'agentflagship-kernel';
export const PACKAGED_TARGETS = Object.freeze([
  'aarch64-apple-darwin',
  'x86_64-apple-darwin',
  'x86_64-pc-windows-msvc',
  'x86_64-unknown-linux-gnu',
]);
export const CRATE_ALLOWED_LICENSES = Object.freeze([
  'MIT', 'Apache-2.0', 'BSD-2-Clause', 'BSD-3-Clause', '0BSD', 'ISC',
  'Zlib', 'BSL-1.0', 'Unicode-3.0', 'Unicode-DFS-2016', 'CDLA-Permissive-2.0',
]);
export const CRATE_LICENSES_FILE = 'THIRD-PARTY-CRATE-LICENSES.txt';
export const RUST_STD_FILE = 'RUST-STD-COPYRIGHT.html';
export const ELECTRON_LICENSE_FILES = Object.freeze(['LICENSE.electron.txt', 'LICENSES.chromium.html']);

const LICENSE_FILE = /^(licen[cs]e|copying)([.-].*)?$/i;
const NOTICE_FILE_RE = /^notice([.-].*)?$/i;
const RULE = '='.repeat(80);

const readJson = (p) => JSON.parse(fs.readFileSync(p, 'utf8'));
const byNameThenVersion = (a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : a.version < b.version ? -1 : a.version > b.version ? 1 : 0);

/** The licence expression as the registry writes it: legacy "/" read as OR, single spaces. Null when empty. */
export function licenseExpr(expr) {
  if (typeof expr !== 'string') return null;
  const out = expr.replace(/\//g, ' OR ').replace(/\s+/g, ' ').trim();
  return out || null;
}

/** True when the expression lets us use the crate under allowed licences only: an OR needs one allowed side, an AND needs both, WITH is never allowed. */
export function licenseAllowed(expr) {
  const norm = licenseExpr(expr);
  if (!norm) return false;
  const tokens = norm.replace(/\(/g, ' ( ').replace(/\)/g, ' ) ').trim().split(/\s+/);
  let i = 0;
  let bad = false;
  const term = () => {
    const t = tokens[i++];
    if (t === '(') {
      const v = orExpr();
      if (tokens[i++] !== ')') bad = true;
      return v;
    }
    if (t === undefined || t === ')' || t === 'OR' || t === 'AND' || t === 'WITH') { bad = true; return false; }
    if (tokens[i] === 'WITH') { i += 2; return false; }
    return CRATE_ALLOWED_LICENSES.includes(t);
  };
  const andExpr = () => {
    let v = term();
    while (tokens[i] === 'AND') { i++; const r = term(); v = v && r; }
    return v;
  };
  const orExpr = () => {
    let v = andExpr();
    while (tokens[i] === 'OR') { i++; const r = andExpr(); v = v || r; }
    return v;
  };
  const v = orExpr();
  return !bad && i === tokens.length && v;
}

/** `cargo metadata` for one target, offline and locked; the error says what to run when crates are missing. */
export function cargoMetadata(root, target) {
  try {
    return JSON.parse(execFileSync('cargo', ['metadata', '--offline', '--locked', '--format-version', '1', '--filter-platform', target], {
      cwd: root, encoding: 'utf8', maxBuffer: 256 * 1024 * 1024, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'],
    }));
  } catch (err) {
    const detail = String(err.stderr ?? err.message).trim().split('\n').slice(-3).join(' / ');
    throw new Error(`cargo metadata for ${target} failed (run \`cargo fetch --locked\` first): ${detail}`, { cause: err });
  }
}

function describe(pkg) {
  const dir = path.dirname(pkg.manifest_path);
  const files = fs.readdirSync(dir, { withFileTypes: true }).filter((e) => e.isFile()).map((e) => e.name).sort();
  return {
    name: pkg.name, version: pkg.version, dir, license: typeof pkg.license === 'string' ? pkg.license : null,
    repository: typeof pkg.repository === 'string' ? pkg.repository : null,
    licenseFiles: files.filter((f) => LICENSE_FILE.test(f)), noticeFiles: files.filter((f) => NOTICE_FILE_RE.test(f)),
    targets: [],
  };
}

/** Every crate the kernel binary is built from, once per name@version across PACKAGED_TARGETS, sorted. */
export function collectCrates(root = ROOT, loadMetadata = cargoMetadata) {
  const seen = new Map();
  const problems = [];
  for (const target of PACKAGED_TARGETS) {
    const meta = loadMetadata(root, target);
    const packages = new Map(meta.packages.map((p) => [p.id, p]));
    const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
    const start = meta.packages.find((p) => p.name === KERNEL_PACKAGE && p.source == null);
    if (!start) { problems.push(`${target}: ${KERNEL_PACKAGE} is not in cargo metadata`); continue; }
    const reached = new Set();
    const stack = [start.id];
    while (stack.length > 0) {
      const id = stack.pop();
      if (reached.has(id)) continue;
      reached.add(id);
      for (const dep of nodes.get(id)?.deps ?? []) {
        if (dep.dep_kinds.some((k) => k.kind == null)) stack.push(dep.pkg);
      }
    }
    for (const id of reached) {
      const pkg = packages.get(id);
      if (pkg.source == null) continue;
      const key = `${pkg.name}@${pkg.version}`;
      if (!seen.has(key)) seen.set(key, describe(pkg));
      seen.get(key).targets.push(target);
    }
  }
  return { crates: [...seen.values()].sort(byNameThenVersion), problems };
}

export function readCrateRegistry(root = ROOT) {
  return readJson(path.join(root, CRATE_REGISTRY_FILE));
}

function licenseTextProblem(c, entry, registry) {
  if (c.licenseFiles.length > 0) return null;
  const t = entry?.licenseText;
  if (t && typeof t.inline === 'string' && t.inline.trim()) return null;
  if (t && typeof t.shared === 'string') {
    const s = registry.sharedTexts?.[t.shared];
    return typeof s === 'string' && s.trim() ? null : `${c.name}@${c.version}: sharedTexts.${t.shared} is missing in ${CRATE_REGISTRY_FILE}`;
  }
  return `${c.name}@${c.version} has no licence file: record its text in ${CRATE_REGISTRY_FILE} (licenseText)`;
}

/** Problems between the crates and the registry (empty = all good). */
export function checkCrateLicenses(root = ROOT, registry = readCrateRegistry(root), collected = collectCrates(root)) {
  const { crates } = collected;
  const problems = [...collected.problems];
  const entries = registry.crates ?? {};
  const shippedNames = new Set(crates.map((c) => c.name));
  const noticeSeen = new Set();
  const sharedUsed = new Set();
  for (const c of crates) {
    const id = `${c.name}@${c.version}`;
    const entry = entries[c.name];
    if (!entry) { problems.push(`${id} (${c.license ?? 'no licence field'}) is shipped but not in ${CRATE_REGISTRY_FILE}`); continue; }
    const norm = licenseExpr(c.license);
    if (!licenseAllowed(norm)) problems.push(`${id}: licence "${c.license}" is not allowed (${CRATE_ALLOWED_LICENSES.join(', ')}; OR needs one allowed side, AND needs all, no WITH)`);
    else if (entry.license !== norm) problems.push(`${id}: crate says ${norm}, registry says ${entry.license}`);
    if (c.noticeFiles.length > 0) {
      noticeSeen.add(c.name);
      if (entry.notice !== true) problems.push(`${id} has ${c.noticeFiles.join(', ')}: set "notice": true in ${CRATE_REGISTRY_FILE}`);
    }
    if (typeof entry.licenseText?.shared === 'string') sharedUsed.add(entry.licenseText.shared);
    const t = licenseTextProblem(c, entry, registry);
    if (t) problems.push(t);
  }
  for (const [name, entry] of Object.entries(entries)) {
    if (!shippedNames.has(name)) problems.push(`${CRATE_REGISTRY_FILE}: ${name} is no longer shipped; remove it`);
    else if (entry.notice === true && !noticeSeen.has(name)) problems.push(`${CRATE_REGISTRY_FILE}: ${name} says notice but no shipped copy has a NOTICE file`);
  }
  for (const key of Object.keys(registry.sharedTexts ?? {})) {
    if (!sharedUsed.has(key)) problems.push(`${CRATE_REGISTRY_FILE}: sharedTexts.${key} is not used; remove it`);
  }
  const keys = Object.keys(entries);
  if (keys.join('\n') !== [...keys].sort().join('\n')) problems.push(`${CRATE_REGISTRY_FILE}: keep "crates" sorted by name`);
  return problems;
}

function licenseBlocks(c, entry, registry) {
  if (c.licenseFiles.length > 0) return c.licenseFiles.map((f) => `----- ${f} -----\n${readText(path.join(c.dir, f))}`);
  const t = entry.licenseText;
  const text = typeof t.inline === 'string' ? t.inline : registry.sharedTexts[t.shared];
  return [`----- licence text (the crate has no licence file; recorded in ${CRATE_REGISTRY_FILE}) -----\n${text.replace(/\s+$/, '')}\n`];
}

function entryText(c, entry, registry) {
  const targets = c.targets.length === PACKAGED_TARGETS.length ? 'all' : [...c.targets].sort().join(', ');
  const head = `${RULE}\n${c.name}@${c.version}\nLicense: ${licenseExpr(c.license)}\nRepository: ${c.repository ?? '(none)'}\nTargets: ${targets}\n`;
  const blocks = licenseBlocks(c, entry, registry);
  for (const f of c.noticeFiles) blocks.push(`----- NOTICE: ${f} -----\n${readText(path.join(c.dir, f))}`);
  return `${head}\n${blocks.join('\n')}`;
}

/** The summary text. Throws when the check finds problems. Same crates in, same bytes out. */
export function renderCrateLicenses(root = ROOT, registry = readCrateRegistry(root), collected = collectCrates(root)) {
  const problems = checkCrateLicenses(root, registry, collected);
  if (problems.length > 0) throw new Error(`crate-licenses: ${problems.length} problem(s):\n${problems.join('\n')}`);
  const { crates } = collected;
  const text = [
    'Third-party Rust crates in the AgentFlagship kernel: licences and NOTICE files',
    '第三方 Rust crate 的许可与 NOTICE（本应用的内核程序包含下列 crate 的代码，附各 crate 自带的许可文件和 NOTICE 原文）',
    `Generated by scripts/crate-licenses.mjs from cargo metadata and ${CRATE_REGISTRY_FILE}: ${crates.length} crates for ${PACKAGED_TARGETS.join(', ')}.`,
    `The Rust standard library compiled into the kernel: see ${RUST_STD_FILE} next to this file.`,
    '',
    ...crates.map((c) => entryText(c, registry.crates[c.name], registry)),
  ].join('\n');
  return { text, count: crates.length };
}

/** The standard library's copyright file of the toolchain this checkout builds with (part of the rustc component). */
export function rustStdCopyrightPath(root = ROOT) {
  const sysroot = execFileSync('rustc', ['--print', 'sysroot'], { cwd: root, encoding: 'utf8', windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] }).trim();
  const p = path.join(sysroot, 'share', 'doc', 'rust', 'COPYRIGHT-library.html');
  if (!fs.existsSync(p)) throw new Error(`crate-licenses: ${p} is missing (it ships with the rustc component)`);
  return p;
}

/** Writes THIRD-PARTY-CRATE-LICENSES.txt and RUST-STD-COPYRIGHT.html into `outDir`. */
export function writeCrateLicenses(root, outDir, options = {}) {
  const r = renderCrateLicenses(root, options.registry ?? readCrateRegistry(root), options.collected ?? collectCrates(root));
  const std = options.rustStdPath ?? rustStdCopyrightPath(root);
  fs.mkdirSync(outDir, { recursive: true });
  fs.writeFileSync(path.join(outDir, CRATE_LICENSES_FILE), r.text, 'utf8');
  fs.copyFileSync(std, path.join(outDir, RUST_STD_FILE));
  return { count: r.count, files: [CRATE_LICENSES_FILE, RUST_STD_FILE] };
}

/** Problems of the crate licence files inside a packaged app's resources directory. */
export function checkPackagedCrateLicenses(resourcesDir, root = ROOT, options = {}) {
  const dir = path.join(resourcesDir, LICENSES_DIR);
  const want = renderCrateLicenses(root, options.registry ?? readCrateRegistry(root), options.collected ?? collectCrates(root));
  const std = options.rustStdPath ?? rustStdCopyrightPath(root);
  const expected = [
    [CRATE_LICENSES_FILE, Buffer.from(want.text, 'utf8')],
    [RUST_STD_FILE, fs.readFileSync(std)],
  ];
  const problems = [];
  for (const [file, bytes] of expected) {
    const p = path.join(dir, file);
    if (!fs.existsSync(p)) problems.push(`${LICENSES_DIR}/${file} is missing`);
    else if (!fs.readFileSync(p).equals(bytes)) problems.push(`${LICENSES_DIR}/${file} differs from what this checkout renders`);
  }
  return problems;
}

/** Problems of Electron's own licence files, which electron-builder keeps next to the app (inside Contents/Resources on macOS). */
export function checkElectronLicenses(dir) {
  const problems = [];
  const want = { 'LICENSE.electron.txt': ['Permission is hereby granted', 'Electron'], 'LICENSES.chromium.html': ['Chromium'] };
  for (const file of ELECTRON_LICENSE_FILES) {
    const p = path.join(dir, file);
    if (!fs.existsSync(p)) { problems.push(`${file} is missing in ${dir}`); continue; }
    const text = fs.readFileSync(p, 'utf8');
    for (const s of want[file]) if (!text.includes(s)) problems.push(`${file} does not contain "${s}"`);
  }
  return problems;
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  const args = process.argv.slice(2);
  const fail = (lines) => { for (const l of lines) console.error('crate-licenses:', l); process.exit(1); };
  if (args[0] === '--missing') {
    const registry = readCrateRegistry();
    const out = {};
    for (const c of collectCrates().crates) {
      if (registry.crates?.[c.name] || out[c.name]) continue;
      out[c.name] = { license: licenseExpr(c.license) ?? c.license, ...(c.noticeFiles.length ? { notice: true } : {}), ...(c.licenseFiles.length ? {} : { licenseText: 'TODO' }) };
    }
    console.log(JSON.stringify(out, null, 2));
  } else if (args[0] === '--write' && args[1]) {
    const r = writeCrateLicenses(ROOT, path.resolve(args[1]));
    console.log(`crate-licenses: wrote ${r.files.join(', ')} for ${r.count} crates to ${args[1]}`);
  } else if (args[0] === '--packaged' && args[1]) {
    const problems = checkPackagedCrateLicenses(path.resolve(args[1]));
    if (problems.length) fail(problems);
    console.log(`crate-licenses: ${LICENSES_DIR}/ in ${args[1]} matches this checkout`);
  } else if (args[0] === '--electron' && args[1]) {
    const problems = checkElectronLicenses(path.resolve(args[1]));
    if (problems.length) fail(problems);
    console.log(`crate-licenses: ${ELECTRON_LICENSE_FILES.join(', ')} present in ${args[1]}`);
  } else if (args.length === 0) {
    const collected = collectCrates();
    const problems = checkCrateLicenses(ROOT, readCrateRegistry(), collected);
    if (problems.length) fail(problems);
    console.log(`crate-licenses: ${collected.crates.length} shipped crates match ${CRATE_REGISTRY_FILE}`);
  } else {
    fail(['usage: node scripts/crate-licenses.mjs [--missing | --write <dir> | --packaged <resources dir> | --electron <dir>]']);
  }
}
