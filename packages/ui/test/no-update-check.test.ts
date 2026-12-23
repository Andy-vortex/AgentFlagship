// UP1: the app never looks for updates. 「关于与更新」 shows the version and says where a new one comes
// from; nothing in the desktop shell, the UI or the shared package asks a release page.
import assert from 'node:assert/strict';
import { after, test } from 'node:test';
import { readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath, pathToFileURL } from 'node:url';
import path from 'node:path';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';

const root = fileURLToPath(new URL('../', import.meta.url));
const packages = path.join(root, '..');
const { createServer } = await import(pathToFileURL(path.join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null },
  optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const { UpdateTab } = await vite.ssrLoadModule('/src/components/UpdateTab.tsx');

test('关于与更新: the version and the plain note, with no button, no link and no address', () => {
  const html = renderToStaticMarkup(React.createElement(UpdateTab));
  const text = html.replace(/<[^>]*>/g, '');
  const { version } = JSON.parse(readFileSync(path.join(packages, '../package.json'), 'utf8'));
  assert.ok(text.includes('v' + version), text);
  assert.ok(text.includes('这个版本不会自动检查或下载更新。要更新，请从你拿到这个软件的地方获取新版。'), text);
  assert.doesNotMatch(html, /<button|<a[\s>]|href=|role="(button|link)"/);
  assert.doesNotMatch(text, /检查更新|下载安装包|新版本|https?:|GitHub|Release|fork|上游|IPC/i);
});

// What an update check looks like in source: a release page or its API, an updater library, or a
// message channel named after updates.
const RELEASE_ADDRESS = /github\.com\/(?:repos\/)?[^\s/]+\/[^\s/]+\/releases\b|\/releases\/(?:latest|download)\b/i;
const UPDATER = /electron-updater|\bautoUpdater\b|update-electron-app/;
const UPDATE_CHANNEL = /['"`][a-z0-9-]+:[a-z0-9:-]*(?:update|upgrade|release)[a-z0-9:-]*['"`]|\bcheckFor\w*Updates?\b/i;
const hits = (text: string) => [RELEASE_ADDRESS, UPDATER, UPDATE_CHANNEL].filter(p => p.test(text)).map(String);

const SKIP = new Set(['node_modules', 'dist', 'release', 'test', '.vite']);
function sources(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap(entry => {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) return SKIP.has(entry.name) ? [] : sources(full);
    return /\.(?:[cm]?[jt]sx?|json|html|css|ya?ml)$/.test(entry.name) ? [full] : [];
  });
}

test('the patterns recognise an update check', () => {
  for (const bad of [
    "fetch('https://api.github.com/repos/a/b/releases/latest')", 'https://api.github.com/repos/${repo}/releases',
    'https://github.com/a/b/releases', 'https://github.com/a/b/releases/download/v1/x.dmg',
    "import { autoUpdater } from 'electron-updater'",
    "ipcMain.handle('desktop:check-update', run)", "ipcRenderer.invoke('desktop:update-status')", 'checkForAppUpdate()',
  ]) assert.ok(hits(bad).length > 0, bad);
  for (const fine of ["'desktop:get-app-version'", "'desktop:kernel-status'", 'https://github.com/a/b/issues']) {
    assert.deepEqual(hits(fine), [], fine);
  }
});

test('desktop, ui and shared: no release address, no updater and no update channel in the source', () => {
  for (const [name, known] of [
    ['desktop', 'src/main.ts'], ['desktop', 'src/preload.ts'], ['desktop', 'package.json'],
    ['ui', 'src/components/UpdateTab.tsx'], ['ui', 'index.html'], ['shared', 'package.json'],
  ]) assert.ok(sources(path.join(packages, name)).includes(path.join(packages, name, known)), `${name}/${known} is scanned`);
  const found = ['desktop', 'ui', 'shared'].flatMap(name => sources(path.join(packages, name)))
    .flatMap(file => hits(readFileSync(file, 'utf8')).map(p => `${path.relative(packages, file)}: ${p}`));
  assert.deepEqual(found, []);
});
