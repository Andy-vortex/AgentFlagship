import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const read = (relativePath) => readFileSync(path.join(repoRoot, relativePath), 'utf8');

function collectUiSources(dir, out = []) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const fullPath = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      collectUiSources(fullPath, out);
    } else if (/\.(ts|tsx)$/.test(entry.name)) {
      out.push(fullPath);
    }
  }
  return out;
}

const {
  normalizeAppVersion,
  fetchBuildInfo,
} = await import('../packages/ui/src/utils/buildInfo.ts');

assert.equal(normalizeAppVersion('v1.0.2'), '1.0.2');
assert.equal(normalizeAppVersion(' 1.2.3-beta.1 '), '1.2.3-beta.1');

const buildInfo = await fetchBuildInfo(async () => ({
  ok: true,
  status: 200,
  json: async () => ({
    version: 'v1.0.2',
    buildTime: '2026-12-09T10:00:00.000Z',
    gitCommit: 'abc1234',
    channel: 'stable',
  }),
}));
assert.deepEqual(buildInfo, {
  version: '1.0.2',
  buildTime: '2026-12-09T10:00:00.000Z',
  gitCommit: 'abc1234',
  channel: 'stable',
});

const storeSource = read('packages/ui/src/store/useOfficeStore.ts');
assert.doesNotMatch(storeSource, /nextInspectorOpen\s*=\s*true/);

const uiSources = collectUiSources(path.join(repoRoot, 'packages/ui/src'));
const railToggleFiles = uiSources.filter((file) =>
  readFileSync(file, 'utf8').includes('data-testid="rail-expand-toggle"'),
);
assert.equal(
  railToggleFiles.length,
  1,
  `rail-expand-toggle 应仅有一处，实际：${railToggleFiles.map((f) => path.relative(repoRoot, f)).join(', ')}`,
);
assert.match(path.relative(repoRoot, railToggleFiles[0]), /LeftRail\.tsx$/);

const preloadSource = read('packages/desktop/src/preload.ts');
const desktopBridgeSource = read('packages/ui/src/utils/desktop.ts');
const mainSource = read('packages/desktop/src/main.ts');
assert.match(preloadSource, /getAppVersion/);
assert.match(desktopBridgeSource, /getAppVersion/);
assert.match(mainSource, /desktop:get-app-version/);

const settingsSource = read('packages/ui/src/components/SettingsModal.tsx');
assert.match(settingsSource, /key: 'update'/);
assert.match(settingsSource, /<UpdateTab \/>/);
assert.match(read('packages/desktop/scripts/prepare-bundle.mjs'), /build-info\.json/);

// The preview host page, the UI's injected meta tag and the Rust kernel header must carry one policy.
const { PREVIEW_CSP, PREVIEW_FRAME_PATH } = await import('../packages/ui/src/utils/previewCsp.ts');
const rustUiSource = read('crates/kernel/src/ui.rs');
const rustPreviewCspMatch = /pub\s+const\s+PREVIEW_FRAME_CSP\s*:\s*&str\s*=\s*"((?:[^"\\]|\\[\s\S])*)"\s*;/.exec(rustUiSource);
assert.ok(rustPreviewCspMatch, 'crates/kernel/src/ui.rs 缺少 PREVIEW_FRAME_CSP 定义');
const rustPreviewFrameCsp = rustPreviewCspMatch[1].replace(/\\\r?\n[ \t]*/g, '');
assert.equal(rustPreviewFrameCsp, `${PREVIEW_CSP}; frame-ancestors 'self'`);
assert.ok(
  rustUiSource.includes('preview_frame: root.join("preview-frame.html")') &&
    rustUiSource.includes('if target == self.preview_frame { PREVIEW_FRAME_CSP }'),
  'crates/kernel/src/ui.rs 未对 preview-frame.html 应用 PREVIEW_FRAME_CSP',
);
assert.ok(read('packages/ui/public' + PREVIEW_FRAME_PATH).includes(`http-equiv="Content-Security-Policy" content="${PREVIEW_CSP}"`));
assert.match(PREVIEW_CSP, /connect-src 'none'/);
console.log('app-shell verification passed');
