import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import {
  LICENSES_DIR,
  NOTICE_FILE,
  NOTICES_COPY,
  NPM_LICENSES_FILE,
  canonicalLicense,
  checkNpmLicenses,
  checkPackagedLicenses,
  collectShipped,
  renderNpmLicenses,
  writeNpmLicenses,
} from './npm-licenses.mjs';

function writeJson(filePath, value) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, `${JSON.stringify(value, null, 2)}\n`, 'utf8');
}

function makeRepo(t, spec = {}) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'ao-npm-licenses-'));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));

  writeJson(path.join(root, 'package.json'), { name: 'fixture-repo', private: true });
  writeJson(path.join(root, 'packages', 'ui', 'package.json'), {
    name: '@fixture/ui',
    dependencies: spec.uiDeps ?? {},
    devDependencies: spec.uiDevDeps ?? {},
  });
  writeJson(path.join(root, 'packages', 'shared', 'package.json'), {});
  writeJson(path.join(root, 'packages', 'desktop', 'package.json'), {});
  fs.writeFileSync(path.join(root, NOTICES_COPY), spec.noticesMd ?? 'Fixture notices\n', 'utf8');

  const pkgs = spec.packages ?? [];
  const lockLines = ['lockfileVersion: \'9.0\'', '', 'packages:'];
  const autoRegistry = {};

  for (const pkg of pkgs) {
    const version = pkg.version ?? '1.0.0';
    const license = pkg.license === undefined ? 'MIT' : pkg.license;
    const pkgDir = pkg.nestedIn
      ? path.join(root, 'node_modules', pkg.nestedIn, 'node_modules', pkg.name)
      : path.join(root, 'node_modules', pkg.name);
    fs.mkdirSync(pkgDir, { recursive: true });

    const pj = { name: pkg.name, version };
    if (license !== null) pj.license = license;
    if (pkg.dependencies) pj.dependencies = pkg.dependencies;
    if (pkg.repository) pj.repository = pkg.repository;
    writeJson(path.join(pkgDir, 'package.json'), pj);

    if (pkg.licenseFile !== null) {
      const licName = pkg.licenseFile ?? 'LICENSE';
      const licText = pkg.licenseContent ?? `MIT License\n\nCopyright (c) ${pkg.name}\n`;
      fs.writeFileSync(path.join(pkgDir, licName), licText, 'utf8');
    }
    if (pkg.noticeFile) {
      fs.writeFileSync(path.join(pkgDir, pkg.noticeFile), pkg.noticeContent ?? 'NOTICE text\n', 'utf8');
    }
    for (const [rel, content] of Object.entries(pkg.files ?? {})) {
      const target = path.join(pkgDir, rel);
      fs.mkdirSync(path.dirname(target), { recursive: true });
      fs.writeFileSync(target, content, 'utf8');
    }

    if (pkg.inLock !== false) {
      const lockKey = pkg.name.startsWith('@') ? `'${pkg.name}@${version}'` : `${pkg.name}@${version}`;
      lockLines.push(`  ${lockKey}:`);
      lockLines.push('    resolution: {integrity: sha512-fixture}');
    }

    if (pkg.inRegistry !== false && !pkg.devOnly && !pkg.name.startsWith('@types/')) {
      if (!autoRegistry[pkg.name]) {
        const entry = { license: pkg.registryLicense ?? (canonicalLicense(license) ?? license) };
        if (pkg.noticeFile) entry.notice = true;
        if (pkg.licenseText) entry.licenseText = pkg.licenseText;
        autoRegistry[pkg.name] = entry;
      }
    }
  }

  fs.writeFileSync(path.join(root, 'pnpm-lock.yaml'), `${lockLines.join('\n')}\n`, 'utf8');

  const sortedPackages = {};
  const sourcePackages = spec.registryPackages ?? autoRegistry;
  for (const k of Object.keys(sourcePackages).sort()) {
    sortedPackages[k] = sourcePackages[k];
  }
  const registry = {
    about: 'fixture registry',
    packages: spec.preserveRegistryOrder ? sourcePackages : sortedPackages,
    buildInjected: spec.buildInjected ?? {},
  };
  writeJson(path.join(root, 'scripts', 'npm-licenses.json'), registry);
  return root;
}

function makeClosureSpec() {
  return {
    uiDeps: { z: '^1.0.0', a: '^1.0.0', '@types/t': '^1.0.0' },
    uiDevDeps: { v: '^1.0.0' },
    packages: [
      { name: 'z', version: '1.0.0', dependencies: { b: '^2.0.0' } },
      { name: 'a', version: '1.0.0', dependencies: { b: '^1.0.0' } },
      { name: 'b', version: '2.0.0' },
      { name: 'b', version: '1.0.0', nestedIn: 'a' },
      { name: '@types/t', version: '1.0.0', devOnly: true },
      { name: 'v', version: '1.0.0', devOnly: true },
    ],
  };
}

test('collects the runtime closure of the shipped workspaces, without dev-only and type-only packages', (t) => {
  const root = makeRepo(t, makeClosureSpec());
  const { packages, problems } = collectShipped(root);
  assert.deepEqual(
    packages.map((p) => `${p.name}@${p.version}`),
    ['a@1.0.0', 'b@1.0.0', 'b@2.0.0', 'z@1.0.0'],
  );
  assert.deepEqual(problems, []);
});

test('check: an unregistered package, a changed licence and a stale entry each fail', (t) => {
  const root = makeRepo(t, {
    ...makeClosureSpec(),
    registryPackages: {
      a: { license: 'ISC' },
      b: { license: 'MIT' },
      gone: { license: 'MIT' },
    },
  });

  const problems = checkNpmLicenses(root);
  assert.equal(problems.length, 3, `expected 3 problems, got: ${problems.join('; ')}`);
  assert.ok(problems.some((p) => /z@1\.0\.0 .*not in/.test(p)), problems.join('\n'));
  assert.ok(problems.some((p) => /a@1\.0\.0: package says MIT, registry says ISC/.test(p)), problems.join('\n'));
  assert.ok(problems.some((p) => /gone is no longer shipped/.test(p)), problems.join('\n'));

  writeJson(path.join(root, 'scripts', 'npm-licenses.json'), {
    about: 'fixture registry',
    packages: {
      a: { license: 'MIT' },
      b: { license: 'MIT' },
      z: { license: 'MIT' },
    },
    buildInjected: {},
  });
  assert.deepEqual(checkNpmLicenses(root), []);
});

test('licences: only MIT, Apache-2.0, BSD-2/3-Clause, 0BSD, ISC and OR-combinations of them pass', (t) => {
  assert.equal(canonicalLicense('MIT'), 'MIT');
  assert.equal(canonicalLicense('apache-2.0'), 'Apache-2.0');
  assert.equal(canonicalLicense('(MIT OR Apache-2.0)'), 'MIT OR Apache-2.0');
  assert.equal(canonicalLicense('isc'), 'ISC');

  for (const bad of [
    'MIT AND GPL-3.0',
    'GPL-3.0',
    'SEE LICENSE IN LICENSE.txt',
    'Apache-2.0 WITH LLVM-exception',
    '',
    undefined,
    { type: 'MIT' },
  ]) {
    assert.equal(canonicalLicense(bad), null, `expected null for ${String(bad)}`);
  }

  const root = makeRepo(t, {
    uiDeps: { gplpkg: '^1.0.0' },
    packages: [{ name: 'gplpkg', version: '1.0.0', license: 'GPL-3.0', registryLicense: 'GPL-3.0' }],
  });
  const problems = checkNpmLicenses(root);
  assert.ok(problems.some((p) => /not allowed/.test(p)), problems.join('\n'));
});

test('notice: a NOTICE file must be registered, and its text reaches both output files', (t) => {
  const root = makeRepo(t, {
    uiDeps: { n: '^1.0.0', plain: '^1.0.0' },
    packages: [
      {
        name: 'n',
        version: '1.0.0',
        license: 'Apache-2.0',
        noticeFile: 'NOTICE',
        noticeContent: 'Copyright 2026 Example\n',
      },
      { name: 'plain', version: '1.0.0', license: 'MIT' },
    ],
    registryPackages: {
      n: { license: 'Apache-2.0' },
      plain: { license: 'MIT' },
    },
  });

  const missingNotice = checkNpmLicenses(root);
  assert.ok(missingNotice.some((p) => /set "notice": true/.test(p)), missingNotice.join('\n'));

  writeJson(path.join(root, 'scripts', 'npm-licenses.json'), {
    about: 'fixture registry',
    packages: {
      n: { license: 'Apache-2.0', notice: true },
      plain: { license: 'MIT' },
    },
    buildInjected: {},
  });
  const rendered = renderNpmLicenses(root);
  assert.ok(rendered.licenses.includes('Copyright 2026 Example'));
  assert.ok(rendered.notice.includes('Copyright 2026 Example'));
  assert.ok(!rendered.notice.includes('plain'));

  writeJson(path.join(root, 'scripts', 'npm-licenses.json'), {
    about: 'fixture registry',
    packages: {
      n: { license: 'Apache-2.0', notice: true },
      plain: { license: 'MIT', notice: true },
    },
    buildInjected: {},
  });
  const extraNotice = checkNpmLicenses(root);
  assert.ok(extraNotice.some((p) => /says notice but/.test(p)), extraNotice.join('\n'));
});

test('licence text: a package without a licence file needs its text recorded', (t) => {
  const readme = 'Intro line 1\nIntro line 2\n# MIT license\n\nCopyright (c) Example Author\n';
  const root = makeRepo(t, {
    uiDeps: { r: '^1.0.0' },
    packages: [
      {
        name: 'r',
        version: '1.0.0',
        license: 'MIT',
        licenseFile: null,
        files: { 'README.md': readme },
      },
    ],
    registryPackages: {
      r: { license: 'MIT' },
    },
  });

  const noText = checkNpmLicenses(root);
  assert.ok(noText.some((p) => /has no licence file/.test(p)), noText.join('\n'));

  writeJson(path.join(root, 'scripts', 'npm-licenses.json'), {
    about: 'fixture registry',
    packages: {
      r: { license: 'MIT', licenseText: { file: 'README.md', fromLine: '# MIT license' } },
    },
    buildInjected: {},
  });
  const fromReadme = renderNpmLicenses(root);
  assert.ok(fromReadme.licenses.includes('# MIT license'));
  assert.ok(fromReadme.licenses.includes('Copyright (c) Example Author'));
  assert.ok(!fromReadme.licenses.includes('Intro line 1'));
  assert.ok(!fromReadme.licenses.includes('Intro line 2'));

  writeJson(path.join(root, 'scripts', 'npm-licenses.json'), {
    about: 'fixture registry',
    packages: {
      r: { license: 'MIT', licenseText: { inline: 'X-INLINE-TEXT' } },
    },
    buildInjected: {},
  });
  const fromInline = renderNpmLicenses(root);
  assert.ok(fromInline.licenses.includes('X-INLINE-TEXT'));

  writeJson(path.join(root, 'scripts', 'npm-licenses.json'), {
    about: 'fixture registry',
    packages: {
      r: { license: 'MIT', licenseText: { file: 'README.md', fromLine: '# Not Here' } },
    },
    buildInjected: {},
  });
  const badLine = checkNpmLicenses(root);
  assert.ok(badLine.some((p) => /not found in README\.md/.test(p)), badLine.join('\n'));
});

test('lockfile: every shipped version must be in pnpm-lock.yaml', (t) => {
  const root = makeRepo(t, {
    uiDeps: { z: '^1.0.0', '@s/p': '^1.0.0' },
    packages: [
      { name: 'z', version: '1.0.0', dependencies: { b: '^2.0.0' } },
      { name: 'b', version: '2.0.0', inLock: false },
      { name: '@s/p', version: '1.0.0', inLock: true },
    ],
  });

  const problems = checkNpmLicenses(root);
  assert.equal(problems.length, 1, `expected 1 problem, got: ${problems.join('; ')}`);
  assert.match(problems[0], /b@2\.0\.0 is installed but not in pnpm-lock\.yaml/);
});

test('render: the same tree gives the same bytes, LF only, sorted, counted', (t) => {
  const root = makeRepo(t, makeClosureSpec());
  const first = renderNpmLicenses(root);
  const second = renderNpmLicenses(root);
  assert.equal(first.licenses, second.licenses);
  assert.equal(first.notice, second.notice);
  assert.ok(!first.licenses.includes('\r'));
  assert.ok(!first.notice.includes('\r'));
  assert.ok(first.licenses.includes('4 packages'));

  const headers = [...first.licenses.matchAll(/^={80}\n([a-z@][^\n]*@\d[^\n]*)\nLicense:/gm)].map((m) => m[1]);
  assert.deepEqual(headers, ['a@1.0.0', 'b@1.0.0', 'b@2.0.0', 'z@1.0.0']);
});

test('packaged: the licences folder of a packaged app must equal what the checkout renders', (t) => {
  const root = makeRepo(t, makeClosureSpec());
  const res = fs.mkdtempSync(path.join(os.tmpdir(), 'ao-npm-licenses-res-'));
  t.after(() => fs.rmSync(res, { recursive: true, force: true }));

  const licDir = path.join(res, LICENSES_DIR);
  writeNpmLicenses(root, licDir);
  fs.copyFileSync(path.join(root, NOTICES_COPY), path.join(licDir, NOTICES_COPY));
  assert.deepEqual(checkPackagedLicenses(res, root), []);

  const noticePath = path.join(licDir, NOTICE_FILE);
  const savedNotice = fs.readFileSync(noticePath, 'utf8');
  fs.unlinkSync(noticePath);
  const missing = checkPackagedLicenses(res, root);
  assert.ok(missing.some((p) => /NOTICE\.txt is missing/.test(p)), missing.join('\n'));

  fs.writeFileSync(noticePath, savedNotice, 'utf8');
  const licensesPath = path.join(licDir, NPM_LICENSES_FILE);
  fs.appendFileSync(licensesPath, 'X', 'utf8');
  const tampered = checkPackagedLicenses(res, root);
  assert.ok(tampered.some((p) => /differs/.test(p)), tampered.join('\n'));
});

test('build tools: vite and tailwindcss come from packages/ui devDependencies and are listed', (t) => {
  const root = makeRepo(t, {
    uiDeps: { a: '^1.0.0' },
    uiDevDeps: { v: '^1.0.0' },
    packages: [
      { name: 'a', version: '1.0.0' },
      { name: 'v', version: '1.0.0', devOnly: true },
    ],
    buildInjected: {
      v: { license: 'MIT', why: 'compiled helper' },
    },
  });

  const rendered = renderNpmLicenses(root);
  const buildSection = rendered.licenses.split('Build tools whose own code')[1] ?? '';
  assert.ok(buildSection.includes('v@1.0.0'));

  fs.rmSync(path.join(root, 'node_modules', 'v'), { recursive: true, force: true });
  const problems = checkNpmLicenses(root);
  assert.ok(problems.some((p) => /buildInjected v is not installed/.test(p)), problems.join('\n'));
});

test('this checkout: every shipped npm package is registered, allowed and has its texts', () => {
  assert.deepEqual(checkNpmLicenses(), []);
  const rendered = renderNpmLicenses();
  assert.ok(rendered.count >= 150, `expected >= 150 packages, got ${rendered.count}`);
  assert.ok(rendered.notice.includes('@pierre/highlights@'));
  assert.ok(rendered.notice.includes('@pierre/patches@'));
  assert.ok(rendered.notice.includes('@pierre/theme@'));
  assert.ok(rendered.licenses.includes('lru_map@0.4.1'));
  assert.ok(rendered.licenses.includes('Rasmus Andersson'));
  assert.ok(rendered.licenses.includes('@react-three/fiber@'));
  assert.ok(rendered.licenses.includes('vite@'));
  assert.ok(rendered.licenses.includes('tailwindcss@'));
});

// This sha256 pins the verbatim upstream LICENSE of pmndrs/react-three-fiber at tag v8.18.0
// (without a trailing newline); update the tag, body, and sha256 together on upgrades.
test('registry: the @react-three/fiber inline text is the upstream LICENSE file verbatim', () => {
  const registryPath = path.join(import.meta.dirname, 'npm-licenses.json');
  const registry = JSON.parse(fs.readFileSync(registryPath, 'utf8'));
  const inline = registry.packages['@react-three/fiber']?.licenseText?.inline;
  assert.equal(typeof inline, 'string');

  const sep = inline.indexOf('\n\n');
  assert.ok(sep > 0, 'expected header/body separator in @react-three/fiber inline text');
  const header = inline.slice(0, sep);
  const body = inline.slice(sep + 2);

  assert.equal(
    header,
    'Upstream LICENSE of pmndrs/react-three-fiber at tag v8.18.0 (the npm package carries no licence file):',
  );
  const digest = createHash('sha256').update(body, 'utf8').digest('hex');
  assert.equal(digest, '3be49993ceed3833bcba9ea89abeffa273e86a758c6d865a4500ee864cfa1996');
});
