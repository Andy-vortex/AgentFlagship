import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import {
  CRATE_LICENSES_FILE,
  KERNEL_PACKAGE,
  RUST_STD_FILE,
  checkCrateLicenses,
  checkElectronLicenses,
  checkPackagedCrateLicenses,
  collectCrates,
  licenseAllowed,
  licenseExpr,
  renderCrateLicenses,
  rustStdCopyrightPath,
  writeCrateLicenses,
} from './crate-licenses.mjs';
import { LICENSES_DIR } from './npm-licenses.mjs';

const REGISTRY_SOURCE = 'registry+https://github.com/rust-lang/crates.io-index';

function writeJson(filePath, value) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, `${JSON.stringify(value, null, 2)}\n`, 'utf8');
}

function makeCrates(t, spec = {}) {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'ao-crate-licenses-'));
  t.after(() => fs.rmSync(tmp, { recursive: true, force: true }));

  const root = path.join(tmp, 'repo');
  const regDir = path.join(tmp, 'reg');
  fs.mkdirSync(root, { recursive: true });
  fs.mkdirSync(regDir, { recursive: true });

  const kernelManifest = path.join(root, 'crates', 'kernel', 'Cargo.toml');
  fs.mkdirSync(path.dirname(kernelManifest), { recursive: true });
  fs.writeFileSync(kernelManifest, '[package]\nname = "agentflagship-kernel"\n', 'utf8');

  const items = spec.crates ?? [];
  const crateInfo = new Map();
  const autoCrates = {};

  for (const item of items) {
    const version = item.version ?? '1.0.0';
    const workspace = item.workspace === true;
    const id = item.id ?? `${item.name}@${version}`;
    const dir = workspace
      ? path.join(root, 'crates', item.name)
      : path.join(regDir, `${item.name}-${version}`);
    fs.mkdirSync(dir, { recursive: true });
    const manifestPath = path.join(dir, 'Cargo.toml');
    fs.writeFileSync(manifestPath, `[package]\nname = "${item.name}"\n`, 'utf8');

    const license = item.license === undefined ? 'MIT' : item.license;
    if (!workspace && item.licenseFile !== null) {
      const licName = item.licenseFile ?? 'LICENSE-MIT';
      const licContent = item.licenseContent ?? `MIT License\n\nCopyright (c) ${item.name}\n`;
      fs.writeFileSync(path.join(dir, licName), licContent, 'utf8');
    }
    if (item.noticeFile) {
      fs.writeFileSync(path.join(dir, item.noticeFile), item.noticeContent ?? 'NOTICE text\n', 'utf8');
    }

    crateInfo.set(id, {
      id,
      name: item.name,
      version,
      license,
      repository: item.repository ?? `https://example.invalid/${item.name}`,
      source: workspace ? null : REGISTRY_SOURCE,
      manifest_path: manifestPath,
      deps: item.deps ?? [],
      only: item.only ?? null,
    });

    if (!workspace && item.inRegistry !== false) {
      if (!autoCrates[item.name]) {
        const entry = { license: item.registryLicense ?? (licenseExpr(license) ?? license) };
        if (item.noticeFile && item.registerNotice !== false) entry.notice = true;
        if (item.licenseText) entry.licenseText = item.licenseText;
        autoCrates[item.name] = entry;
      }
    }
  }

  const rawCrates = spec.registryCrates ?? autoCrates;
  const sortedCrates = {};
  for (const k of Object.keys(rawCrates).sort()) {
    sortedCrates[k] = rawCrates[k];
  }
  const registry = {
    about: 'fixture crate registry',
    crates: spec.preserveRegistryOrder ? rawCrates : sortedCrates,
    sharedTexts: spec.sharedTexts ?? {},
  };
  writeJson(path.join(root, 'scripts', 'crate-licenses.json'), registry);

  const kernelId = `${KERNEL_PACKAGE}@0.1.0`;
  const kernelDeps = spec.kernelDeps ?? [];

  function resolveRef(dep) {
    const ref = typeof dep === 'string' ? { pkg: dep } : dep;
    const pkgId = crateInfo.has(ref.pkg) ? ref.pkg : `${ref.pkg}@1.0.0`;
    return {
      pkg: pkgId,
      kind: ref.kind ?? null,
      only: ref.only ?? null,
    };
  }

  function loadMetadata(_root, target) {
    const packages = [
      {
        id: kernelId,
        name: KERNEL_PACKAGE,
        version: '0.1.0',
        license: 'MIT',
        repository: null,
        source: null,
        manifest_path: kernelManifest,
      },
    ];
    const nodes = [];

    const activeIds = new Set();
    for (const info of crateInfo.values()) {
      if (info.only && !info.only.includes(target)) continue;
      activeIds.add(info.id);
      packages.push({
        id: info.id,
        name: info.name,
        version: info.version,
        license: info.license,
        repository: info.repository,
        source: info.source,
        manifest_path: info.manifest_path,
      });
    }

    const filterDeps = (deps) => {
      const out = [];
      for (const raw of deps) {
        const d = resolveRef(raw);
        if (d.only && !d.only.includes(target)) continue;
        if (!activeIds.has(d.pkg)) continue;
        out.push({ pkg: d.pkg, dep_kinds: [{ kind: d.kind, target: null }] });
      }
      return out;
    };

    nodes.push({ id: kernelId, deps: filterDeps(kernelDeps) });
    for (const info of crateInfo.values()) {
      if (!activeIds.has(info.id)) continue;
      nodes.push({ id: info.id, deps: filterDeps(info.deps) });
    }

    return { packages, resolve: { nodes } };
  }

  return { root, regDir, loadMetadata, registry };
}

test('collects the normal-dependency closure of the kernel for every packaged target, without build, dev and workspace crates', (t) => {
  const { root, loadMetadata } = makeCrates(t, {
    kernelDeps: [
      'z',
      'a',
      'contain',
      { pkg: 'w', only: ['x86_64-pc-windows-msvc'] },
      { pkg: 'd', kind: 'dev' },
      { pkg: 'e', kind: 'build' },
    ],
    crates: [
      { name: 'z', deps: ['c'] },
      { name: 'c', deps: [{ pkg: 'g', kind: 'build' }] },
      { name: 'a' },
      { name: 'contain', workspace: true, deps: ['f'] },
      { name: 'f' },
      { name: 'w', only: ['x86_64-pc-windows-msvc'] },
      { name: 'd', inRegistry: false },
      { name: 'e', inRegistry: false },
      { name: 'g', inRegistry: false },
    ],
  });

  const collected = collectCrates(root, loadMetadata);
  assert.deepEqual(collected.problems, []);
  assert.deepEqual(
    collected.crates.map((c) => `${c.name}@${c.version}`),
    ['a@1.0.0', 'c@1.0.0', 'f@1.0.0', 'w@1.0.0', 'z@1.0.0'],
  );
  const w = collected.crates.find((c) => c.name === 'w');
  const a = collected.crates.find((c) => c.name === 'a');
  assert.deepEqual(w.targets, ['x86_64-pc-windows-msvc']);
  assert.equal(a.targets.length, 4);
});

test('licences: an OR needs one allowed side, an AND needs both, WITH never passes', () => {
  const allowed = [
    'MIT',
    'Unlicense OR MIT',
    'MIT/Apache-2.0',
    'Apache-2.0 AND ISC',
    '(Apache-2.0 OR MIT) AND BSD-3-Clause',
    'Apache-2.0 WITH LLVM-exception OR BSL-1.0',
    'CDLA-Permissive-2.0',
    '(MIT OR Apache-2.0) AND Unicode-3.0',
  ];
  for (const expr of allowed) {
    assert.equal(licenseAllowed(expr), true, `expected allowed: ${expr}`);
  }

  const denied = [
    'GPL-3.0',
    'MIT AND GPL-3.0',
    'Apache-2.0 WITH LLVM-exception',
    '(MIT',
    'MIT)',
    'MIT OR',
    '',
    undefined,
  ];
  for (const expr of denied) {
    assert.equal(licenseAllowed(expr), false, `expected denied: ${String(expr)}`);
  }

  assert.equal(licenseExpr('MIT/Apache-2.0'), 'MIT OR Apache-2.0');
  assert.equal(licenseExpr('  MIT   OR  ISC '), 'MIT OR ISC');
});

test('check: an unregistered crate, a changed licence and a stale entry each fail', (t) => {
  const { root, loadMetadata, registry } = makeCrates(t, {
    kernelDeps: ['a', 'z'],
    crates: [
      { name: 'a', license: 'MIT' },
      { name: 'z', license: 'MIT' },
    ],
    registryCrates: {
      a: { license: 'ISC' },
      gone: { license: 'MIT' },
    },
  });

  const collected = collectCrates(root, loadMetadata);
  const problems = checkCrateLicenses(root, registry, collected);
  assert.equal(problems.length, 3);
  assert.ok(problems.some((p) => /z@1\.0\.0 .*not in/.test(p)));
  assert.ok(problems.some((p) => /a@1\.0\.0: crate says MIT, registry says ISC/.test(p)));
  assert.ok(problems.some((p) => /gone is no longer shipped/.test(p)));

  const fixedRegistry = {
    ...registry,
    crates: {
      a: { license: 'MIT' },
      z: { license: 'MIT' },
    },
  };
  assert.deepEqual(checkCrateLicenses(root, fixedRegistry, collected), []);
});

test('check: a licence outside the crate allow-list fails even when registered', (t) => {
  const { root, loadMetadata, registry } = makeCrates(t, {
    kernelDeps: ['g', 'h'],
    crates: [
      { name: 'g', license: 'GPL-3.0' },
      { name: 'h', license: 'MIT AND GPL-3.0' },
    ],
  });

  const collected = collectCrates(root, loadMetadata);
  const problems = checkCrateLicenses(root, registry, collected);
  assert.ok(problems.some((p) => /g@1\.0\.0: licence "GPL-3\.0" is not allowed/.test(p)));
  assert.ok(problems.some((p) => /h@1\.0\.0: licence "MIT AND GPL-3\.0" is not allowed/.test(p)));
});

test('notice: a NOTICE file must be registered, and its text reaches the summary', (t) => {
  const { root, loadMetadata, registry } = makeCrates(t, {
    kernelDeps: ['n', 'm'],
    crates: [
      {
        name: 'n',
        license: 'Apache-2.0',
        noticeFile: 'NOTICE',
        noticeContent: 'Copyright 2026 Example\n',
        registerNotice: false,
      },
      { name: 'm', license: 'MIT' },
    ],
  });

  const collected = collectCrates(root, loadMetadata);
  const missingNotice = checkCrateLicenses(root, registry, collected);
  assert.ok(missingNotice.some((p) => /set "notice": true/.test(p)));

  const withNotice = {
    ...registry,
    crates: {
      m: { license: 'MIT' },
      n: { license: 'Apache-2.0', notice: true },
    },
  };
  const rendered = renderCrateLicenses(root, withNotice, collected);
  assert.ok(rendered.text.includes('Copyright 2026 Example'));
  assert.ok(rendered.text.includes('----- NOTICE: NOTICE -----'));

  const falseNotice = {
    ...registry,
    crates: {
      m: { license: 'MIT', notice: true },
      n: { license: 'Apache-2.0', notice: true },
    },
  };
  const staleNotice = checkCrateLicenses(root, falseNotice, collected);
  assert.ok(staleNotice.some((p) => /says notice but/.test(p)));
});

test('licence text: a crate without a licence file needs a shared or inline text, and unused shared texts fail', (t) => {
  const { root, loadMetadata, registry } = makeCrates(t, {
    kernelDeps: ['r'],
    crates: [{ name: 'r', license: 'MIT', licenseFile: null }],
  });

  const collected = collectCrates(root, loadMetadata);
  const missingText = checkCrateLicenses(root, registry, collected);
  assert.ok(missingText.some((p) => /has no licence file/.test(p)));

  const sharedOk = {
    ...registry,
    crates: { r: { license: 'MIT', licenseText: { shared: 's' } } },
    sharedTexts: { s: 'X-SHARED-TEXT\n' },
  };
  assert.ok(renderCrateLicenses(root, sharedOk, collected).text.includes('X-SHARED-TEXT'));

  const sharedMissing = {
    ...registry,
    crates: { r: { license: 'MIT', licenseText: { shared: 'missing' } } },
    sharedTexts: {},
  };
  assert.ok(checkCrateLicenses(root, sharedMissing, collected).some((p) => /sharedTexts\.missing is missing/.test(p)));

  const sharedUnused = {
    ...registry,
    crates: { r: { license: 'MIT', licenseText: { shared: 's' } } },
    sharedTexts: { s: 'X-SHARED-TEXT\n', unused: 'UNUSED\n' },
  };
  assert.ok(checkCrateLicenses(root, sharedUnused, collected).some((p) => /sharedTexts\.unused is not used/.test(p)));

  const inlineOk = {
    ...registry,
    crates: { r: { license: 'MIT', licenseText: { inline: 'X-INLINE-TEXT\n' } } },
    sharedTexts: {},
  };
  assert.ok(renderCrateLicenses(root, inlineOk, collected).text.includes('X-INLINE-TEXT'));
});

test('render: the same crates give the same bytes, LF only, sorted, with their targets and no local paths', (t) => {
  const { root, regDir, loadMetadata, registry } = makeCrates(t, {
    kernelDeps: ['z@2.0.0', 'a', { pkg: 'w', only: ['x86_64-pc-windows-msvc'] }],
    crates: [
      { name: 'z', version: '2.0.0' },
      { name: 'a', version: '1.0.0' },
      { name: 'w', version: '1.0.0', only: ['x86_64-pc-windows-msvc'] },
    ],
  });

  const collected = collectCrates(root, loadMetadata);
  const first = renderCrateLicenses(root, registry, collected);
  const second = renderCrateLicenses(root, registry, collected);
  assert.equal(first.text, second.text);
  assert.equal(first.text.includes('\r'), false);
  assert.ok(first.text.includes('3 crates'));

  const headers = [...first.text.matchAll(/^={80}\n([^\n]+)$/gm)].map((m) => m[1]);
  assert.deepEqual(headers, ['a@1.0.0', 'w@1.0.0', 'z@2.0.0']);

  const wSection = first.text.slice(first.text.indexOf('w@1.0.0'), first.text.indexOf('z@2.0.0'));
  assert.ok(wSection.includes('Targets: x86_64-pc-windows-msvc'));
  const aSection = first.text.slice(first.text.indexOf('a@1.0.0'), first.text.indexOf('w@1.0.0'));
  assert.ok(aSection.includes('Targets: all'));

  assert.equal(first.text.includes(root), false);
  assert.equal(first.text.includes(regDir), false);
});

test('packaged: the crate files in the licences folder must equal what the checkout renders', (t) => {
  const { root, loadMetadata, registry } = makeCrates(t, {
    kernelDeps: ['a'],
    crates: [{ name: 'a' }],
  });

  const collected = collectCrates(root, loadMetadata);
  const rustStdPath = path.join(root, 'COPYRIGHT-library.html');
  fs.writeFileSync(rustStdPath, '<html>Copyright notices for The Rust Standard Library</html>\n', 'utf8');

  const resDir = path.join(root, 'res');
  const outDir = path.join(resDir, LICENSES_DIR);
  writeCrateLicenses(root, outDir, { registry, collected, rustStdPath });

  assert.deepEqual(checkPackagedCrateLicenses(resDir, root, { registry, collected, rustStdPath }), []);

  fs.unlinkSync(path.join(outDir, RUST_STD_FILE));
  const missingStd = checkPackagedCrateLicenses(resDir, root, { registry, collected, rustStdPath });
  assert.ok(missingStd.some((p) => /RUST-STD-COPYRIGHT\.html is missing/.test(p)));

  fs.copyFileSync(rustStdPath, path.join(outDir, RUST_STD_FILE));
  fs.appendFileSync(path.join(outDir, CRATE_LICENSES_FILE), 'x', 'utf8');
  const tampered = checkPackagedCrateLicenses(resDir, root, { registry, collected, rustStdPath });
  assert.ok(tampered.some((p) => /THIRD-PARTY-CRATE-LICENSES\.txt differs/.test(p)));
});

test('electron: both Electron licence files must be next to the app', (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'ao-electron-lic-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));

  const electronFile = path.join(dir, 'LICENSE.electron.txt');
  const chromiumFile = path.join(dir, 'LICENSES.chromium.html');
  fs.writeFileSync(electronFile, 'Copyright (c) Electron contributors\n\nPermission is hereby granted, free of charge\n', 'utf8');
  fs.writeFileSync(chromiumFile, '<html>The Chromium Authors</html>\n', 'utf8');

  assert.deepEqual(checkElectronLicenses(dir), []);

  fs.unlinkSync(chromiumFile);
  const missingChromium = checkElectronLicenses(dir);
  assert.ok(missingChromium.some((p) => /LICENSES\.chromium\.html is missing/.test(p)));

  fs.writeFileSync(chromiumFile, '<html>The Chromium Authors</html>\n', 'utf8');
  fs.writeFileSync(electronFile, '', 'utf8');
  const emptyElectron = checkElectronLicenses(dir);
  assert.ok(emptyElectron.some((p) => /LICENSE\.electron\.txt does not contain/.test(p)));
});

test('this checkout: every crate of the kernel is registered, allowed and has its texts', () => {
  const collected = collectCrates();
  assert.deepEqual(collected.problems, []);
  assert.deepEqual(checkCrateLicenses(undefined, undefined, collected), []);

  const rendered = renderCrateLicenses(undefined, undefined, collected);
  assert.ok(rendered.count >= 200, `expected >= 200 crates, got ${rendered.count}`);
  assert.ok(rendered.text.includes('oxc_parser@0.126.0'));
  assert.ok(rendered.text.includes('ring@'));
  assert.ok(rendered.text.includes('LICENSE-BoringSSL'));
  assert.ok(rendered.text.includes('libsqlite3-sys@'));
  assert.ok(rendered.text.includes('Targets: x86_64-pc-windows-msvc'));

  const stdPath = rustStdCopyrightPath();
  const stdHtml = fs.readFileSync(stdPath, 'utf8');
  assert.ok(stdHtml.includes('Copyright notices for The Rust Standard Library'));
});

// Both sha256 digests pin the verbatim upstream LICENSE files from oxc-project/oxc
// (836fe9d51c11981162461216f37a067fc14441a7) and oxc-project/oxc-index-vec
// (398e7357fdf40cc9e363b9269ba7e3c0abe6ca77); update the commit, body, and sha256 together on oxc upgrades.
test('registry: the oxc shared texts are the upstream LICENSE files verbatim', () => {
  const registryPath = path.join(import.meta.dirname, 'crate-licenses.json');
  const registry = JSON.parse(fs.readFileSync(registryPath, 'utf8'));

  assert.deepEqual(Object.keys(registry.sharedTexts), ['oxc', 'oxc-index-vec']);

  const expected = {
    oxc: {
      header: 'Upstream LICENSE of oxc-project/oxc at 836fe9d51c11981162461216f37a067fc14441a7 (the crate package carries no licence file):',
      sha256: '95ced5ecf1133fbf41d409b5555c86c344f83f3b019926057ddbc07cfdcc27b3',
    },
    'oxc-index-vec': {
      header: 'Upstream LICENSE of oxc-project/oxc-index-vec at 398e7357fdf40cc9e363b9269ba7e3c0abe6ca77 (the crate package carries no licence file):',
      sha256: '95ced5ecf1133fbf41d409b5555c86c344f83f3b019926057ddbc07cfdcc27b3',
    },
  };

  for (const [key, spec] of Object.entries(expected)) {
    const text = registry.sharedTexts[key];
    const sep = text.indexOf('\n\n');
    assert.ok(sep > 0, `expected header/body separator in sharedTexts.${key}`);
    const header = text.slice(0, sep);
    const body = text.slice(sep + 2);
    assert.equal(header, spec.header);
    const digest = createHash('sha256').update(body, 'utf8').digest('hex');
    assert.equal(digest, spec.sha256);
  }
});
