// Licences and NOTICE files of the npm packages the desktop app ships (block N1).
//
//   node scripts/npm-licenses.mjs                    check node_modules against scripts/npm-licenses.json
//   node scripts/npm-licenses.mjs --missing          print registry entries for shipped packages not registered yet
//   node scripts/npm-licenses.mjs --write <dir>      write THIRD-PARTY-NPM-LICENSES.txt and NOTICE.txt into <dir>
//   node scripts/npm-licenses.mjs --packaged <dir>   check the licences folder of a packaged app's resources <dir>
//
// "Shipped" = the runtime dependencies ("dependencies", transitively; optionalDependencies are not followed) of the
// workspaces whose code goes into the app (SHIPPED_WORKSPACES), plus the build tools whose own code the build
// puts into the app (registry "buildInjected"). Type-only packages (@types/*) are left out: they hold no code.
// Offline and read-only: reads package.json files, licence / NOTICE files and pnpm-lock.yaml, nothing else.
// The registry is the reviewed record: a new package, a changed licence or a new NOTICE fails the check
// until the registry says so. Only the licences in ALLOWED_LICENSES (and OR-combinations of them) pass.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export const ROOT = fileURLToPath(new URL('../', import.meta.url));
export const REGISTRY_FILE = 'scripts/npm-licenses.json';
export const SHIPPED_WORKSPACES = Object.freeze(['packages/ui', 'packages/shared', 'packages/desktop']);
export const ALLOWED_LICENSES = Object.freeze(['MIT', 'Apache-2.0', 'BSD-2-Clause', 'BSD-3-Clause', '0BSD', 'ISC']);
export const LICENSES_DIR = 'licenses';
export const NPM_LICENSES_FILE = 'THIRD-PARTY-NPM-LICENSES.txt';
export const NOTICE_FILE = 'NOTICE.txt';
export const NOTICES_COPY = 'THIRD-PARTY-NOTICES.md';

const LICENSE_FILE = /^(licen[cs]e|copying)([.-].*)?$/i;
const NOTICE_FILE_RE = /^notice([.-].*)?$/i;
const RULE = '='.repeat(80);

const readJson = (p) => JSON.parse(fs.readFileSync(p, 'utf8'));
/** File text with the BOM and CR removed and exactly one newline at the end. */
export function readText(p) {
  return `${fs.readFileSync(p, 'utf8').replace(/^\uFEFF/, '').replace(/\r\n?/g, '\n').replace(/\s+$/, '')}\n`;
}
const byNameThenVersion = (a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : a.version < b.version ? -1 : a.version > b.version ? 1 : 0);

/** The canonical form of an SPDX expression made only of allowed ids joined by OR, else null. */
export function canonicalLicense(expr) {
  if (typeof expr !== 'string') return null;
  const inner = expr.trim().replace(/^\((.*)\)$/, '$1').trim();
  if (!inner) return null;
  const parts = inner.split(/\s+OR\s+/);
  const out = [];
  for (const part of parts) {
    const id = ALLOWED_LICENSES.find((a) => a.toLowerCase() === part.trim().toLowerCase());
    if (!id) return null;
    out.push(id);
  }
  return out.join(' OR ');
}

/** Node's lookup of package `name` from directory `dir`: dir/node_modules/name, then each parent's. */
export function resolveFrom(dir, name) {
  let d = dir;
  for (;;) {
    if (path.basename(d) !== 'node_modules') {
      const c = path.join(d, 'node_modules', name);
      if (fs.existsSync(path.join(c, 'package.json'))) return fs.realpathSync(c);
    }
    const up = path.dirname(d);
    if (up === d) return null;
    d = up;
  }
}

function describe(dir) {
  const pj = readJson(path.join(dir, 'package.json'));
  const files = fs.readdirSync(dir, { withFileTypes: true }).filter((e) => e.isFile()).map((e) => e.name).sort();
  const repo = typeof pj.repository === 'string' ? pj.repository : pj.repository?.url ?? null;
  return {
    name: pj.name, version: pj.version, dir, license: typeof pj.license === 'string' ? pj.license : null, repository: repo,
    licenseFiles: files.filter((f) => LICENSE_FILE.test(f)), noticeFiles: files.filter((f) => NOTICE_FILE_RE.test(f)),
    deps: Object.keys(pj.dependencies ?? {}),
  };
}

/** Every package the shipped workspaces need at run time, once per installed copy, sorted; plus lookup problems. */
export function collectShipped(root = ROOT) {
  const seen = new Map();
  const problems = [];
  const visit = (fromDir, name, via) => {
    if (name.startsWith('@types/')) return;
    const dir = resolveFrom(fromDir, name);
    if (!dir) {
      problems.push(`${name} (needed by ${via}) is not installed`);
      return;
    }
    if (seen.has(dir)) return;
    const p = describe(dir);
    seen.set(dir, p);
    for (const dep of p.deps) visit(dir, dep, `${p.name}@${p.version}`);
  };
  for (const ws of SHIPPED_WORKSPACES) {
    const wsDir = path.join(root, ws);
    if (!fs.existsSync(path.join(wsDir, 'package.json'))) continue;
    const pj = readJson(path.join(wsDir, 'package.json'));
    for (const [name, spec] of Object.entries(pj.dependencies ?? {})) {
      if (String(spec).startsWith('workspace:')) continue;
      visit(wsDir, name, ws);
    }
  }
  return { packages: [...seen.values()].sort(byNameThenVersion), problems };
}

export function readRegistry(root = ROOT) {
  return readJson(path.join(root, REGISTRY_FILE));
}

/** The build tools of the registry's "buildInjected", looked up from packages/ui. */
function collectInjected(root, registry, problems) {
  const out = [];
  for (const name of Object.keys(registry.buildInjected ?? {})) {
    const dir = resolveFrom(path.join(root, 'packages', 'ui'), name);
    if (!dir) { problems.push(`buildInjected ${name} is not installed for packages/ui`); continue; }
    out.push(describe(dir));
  }
  return out.sort(byNameThenVersion);
}

function lockHas(lockText, name, version) {
  const esc = (s) => s.replace(/[.*+?^${}()|[\]\\/]/g, '\\$&');
  return new RegExp(`^ {2}'?${esc(name)}@${esc(version)}'?:`, 'm').test(lockText);
}

function licenseTextProblem(p, entry) {
  if (p.licenseFiles.length > 0) return null;
  const t = entry?.licenseText;
  if (t && typeof t.inline === 'string' && t.inline.trim()) return null;
  if (t && typeof t.file === 'string' && typeof t.fromLine === 'string') {
    const f = path.join(p.dir, t.file);
    if (!fs.existsSync(f)) return `${p.name}@${p.version}: licenseText.file ${t.file} is missing`;
    if (!readText(f).split('\n').includes(t.fromLine)) return `${p.name}@${p.version}: line "${t.fromLine}" not found in ${t.file}`;
    return null;
  }
  return `${p.name}@${p.version} has no licence file: record its text in ${REGISTRY_FILE} (licenseText)`;
}

/** Problems between what is installed and the registry (empty = all good). */
export function checkNpmLicenses(root = ROOT, registry = readRegistry(root)) {
  const { packages, problems } = collectShipped(root);
  const injected = collectInjected(root, registry, problems);
  const lock = fs.readFileSync(path.join(root, 'pnpm-lock.yaml'), 'utf8');
  const entries = registry.packages ?? {};
  const shippedNames = new Set(packages.map((p) => p.name));
  const noticeSeen = new Set();
  const check = (p, entry, where) => {
    const id = `${p.name}@${p.version}`;
    if (!entry) { problems.push(`${id} (${p.license ?? 'no licence field'}) is shipped but not in ${REGISTRY_FILE} ${where}`); return; }
    const canonical = canonicalLicense(p.license);
    if (!canonical) problems.push(`${id}: licence "${p.license}" is not allowed (${ALLOWED_LICENSES.join(', ')}, or OR of them)`);
    else if (entry.license !== canonical) problems.push(`${id}: package says ${canonical}, registry says ${entry.license}`);
    if (p.noticeFiles.length > 0) {
      noticeSeen.add(p.name);
      if (entry.notice !== true) problems.push(`${id} has ${p.noticeFiles.join(', ')}: set "notice": true in ${REGISTRY_FILE}`);
    }
    const t = licenseTextProblem(p, entry);
    if (t) problems.push(t);
    if (!lockHas(lock, p.name, p.version)) problems.push(`${id} is installed but not in pnpm-lock.yaml`);
  };
  for (const p of packages) check(p, entries[p.name], 'packages');
  for (const p of injected) check(p, registry.buildInjected[p.name], 'buildInjected');
  for (const [name, entry] of Object.entries(entries)) {
    if (!shippedNames.has(name)) problems.push(`${REGISTRY_FILE}: ${name} is no longer shipped; remove it`);
    else if (entry.notice === true && !noticeSeen.has(name)) problems.push(`${REGISTRY_FILE}: ${name} says notice but no shipped copy has a NOTICE file`);
  }
  const keys = Object.keys(entries);
  if (keys.join('\n') !== [...keys].sort().join('\n')) problems.push(`${REGISTRY_FILE}: keep "packages" sorted by name`);
  return problems;
}

function licenseBlocks(p, entry) {
  if (p.licenseFiles.length > 0) return p.licenseFiles.map((f) => `----- ${f} -----\n${readText(path.join(p.dir, f))}`);
  const t = entry.licenseText;
  if (typeof t.inline === 'string') return [`----- licence text (the package has no licence file; recorded in ${REGISTRY_FILE}) -----\n${t.inline.replace(/\s+$/, '')}\n`];
  const lines = readText(path.join(p.dir, t.file)).split('\n');
  return [`----- licence text (from ${t.file}, the package has no licence file) -----\n${lines.slice(lines.indexOf(t.fromLine)).join('\n')}`];
}

function entryText(p, entry, withNotice) {
  const head = `${RULE}\n${p.name}@${p.version}\nLicense: ${canonicalLicense(p.license)}\nRepository: ${p.repository ?? '(none)'}\n`;
  const blocks = licenseBlocks(p, entry);
  if (withNotice) for (const f of p.noticeFiles) blocks.push(`----- NOTICE: ${f} -----\n${readText(path.join(p.dir, f))}`);
  return `${head}\n${blocks.join('\n')}`;
}

/** The two files' text. Throws when the check finds problems. Same tree in, same bytes out. */
export function renderNpmLicenses(root = ROOT, registry = readRegistry(root)) {
  const problems = checkNpmLicenses(root, registry);
  if (problems.length > 0) throw new Error(`npm-licenses: ${problems.length} problem(s):\n${problems.join('\n')}`);
  const { packages } = collectShipped(root);
  const injected = collectInjected(root, registry, []);
  const withNotice = [...packages, ...injected].filter((p) => p.noticeFiles.length > 0);
  const licenses = [
    'Third-party npm packages in AgentFlagship: licences and NOTICE files',
    '第三方 npm 包的许可与 NOTICE（本应用包含下列 npm 包的代码，附各包自带的许可文件和 NOTICE 原文）',
    `Generated by scripts/npm-licenses.mjs from node_modules and ${REGISTRY_FILE}: ${packages.length} packages, ${injected.length} build tools.`,
    '',
    ...packages.map((p) => entryText(p, registry.packages[p.name], true)),
    `${RULE}\nBuild tools whose own code the build puts into the app / 构建工具写进应用里的代码\n`,
    ...injected.map((p) => entryText(p, registry.buildInjected[p.name], true)),
  ].join('\n');
  const notice = [
    'NOTICE files of the npm packages in AgentFlagship (Apache-2.0 section 4(d)) / npm 包的 NOTICE 原文',
    `Generated by scripts/npm-licenses.mjs: ${withNotice.length} packages.`,
    '',
    ...withNotice.map((p) => `${RULE}\n${p.name}@${p.version} (${canonicalLicense(p.license)})\n\n${p.noticeFiles.map((f) => `----- ${f} -----\n${readText(path.join(p.dir, f))}`).join('\n')}`),
  ].join('\n');
  return { licenses, notice, count: packages.length };
}

/** Writes THIRD-PARTY-NPM-LICENSES.txt and NOTICE.txt into `outDir`. */
export function writeNpmLicenses(root, outDir) {
  const r = renderNpmLicenses(root);
  fs.mkdirSync(outDir, { recursive: true });
  fs.writeFileSync(path.join(outDir, NPM_LICENSES_FILE), r.licenses, 'utf8');
  fs.writeFileSync(path.join(outDir, NOTICE_FILE), r.notice, 'utf8');
  return { count: r.count, files: [NPM_LICENSES_FILE, NOTICE_FILE] };
}

/** Problems of the licences folder inside a packaged app's resources directory. */
export function checkPackagedLicenses(resourcesDir, root = ROOT) {
  const dir = path.join(resourcesDir, LICENSES_DIR);
  const want = renderNpmLicenses(root);
  const expected = [
    [NPM_LICENSES_FILE, want.licenses],
    [NOTICE_FILE, want.notice],
    [NOTICES_COPY, fs.readFileSync(path.join(root, NOTICES_COPY), 'utf8')],
  ];
  const problems = [];
  for (const [file, text] of expected) {
    const p = path.join(dir, file);
    if (!fs.existsSync(p)) problems.push(`${LICENSES_DIR}/${file} is missing`);
    else if (fs.readFileSync(p, 'utf8') !== text) problems.push(`${LICENSES_DIR}/${file} differs from what this checkout renders`);
  }
  return problems;
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  const args = process.argv.slice(2);
  const fail = (lines) => { for (const l of lines) console.error('npm-licenses:', l); process.exit(1); };
  if (args[0] === '--missing') {
    const registry = readRegistry();
    const out = {};
    for (const p of collectShipped().packages) {
      if (registry.packages?.[p.name]) continue;
      out[p.name] = { license: canonicalLicense(p.license) ?? p.license, ...(p.noticeFiles.length ? { notice: true } : {}) };
    }
    console.log(JSON.stringify(out, null, 2));
  } else if (args[0] === '--write' && args[1]) {
    const r = writeNpmLicenses(ROOT, path.resolve(args[1]));
    console.log(`npm-licenses: wrote ${r.files.join(', ')} for ${r.count} packages to ${args[1]}`);
  } else if (args[0] === '--packaged' && args[1]) {
    const problems = checkPackagedLicenses(path.resolve(args[1]));
    if (problems.length) fail(problems);
    console.log(`npm-licenses: ${LICENSES_DIR}/ in ${args[1]} matches this checkout`);
  } else if (args.length === 0) {
    const problems = checkNpmLicenses();
    if (problems.length) fail(problems);
    console.log(`npm-licenses: ${collectShipped().packages.length} shipped packages match ${REGISTRY_FILE}`);
  } else {
    fail(['usage: node scripts/npm-licenses.mjs [--missing | --write <dir> | --packaged <resources dir>]']);
  }
}
