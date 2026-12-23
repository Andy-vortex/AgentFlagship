// L12: what the user is told when Git is missing or too old. The guide only explains: official pages,
// commands to copy, and a button that hands back to the caller. Rendered from the real component.
import assert from 'node:assert/strict';
import { after, test } from 'node:test';
import { readFileSync } from 'node:fs';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { join } from 'node:path';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { GIT_GUIDE_HOSTS, GIT_MIN_VERSION, gitGuideSystem, gitInstallGuide, type GitGuideSystem } from '../src/components/gitGuideText.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null },
  optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const { GitInstallGuide } = await vite.ssrLoadModule('/src/components/GitInstallGuide.tsx');

const SYSTEMS: GitGuideSystem[] = ['windows', 'macos', 'linux'];
const CASES = SYSTEMS.flatMap(system => [null, '2.25.1'].map(found => ({ system, found })));
const render = (system: GitGuideSystem, foundVersion: string | null, extra = {}) =>
  renderToStaticMarkup(React.createElement(GitInstallGuide, { system, foundVersion, onRecheck: () => {}, ...extra }));
const commands = (system: GitGuideSystem, found: string | null) =>
  gitInstallGuide(system, found).ways.flatMap(w => w.commands.map(c => c.command));

test('links: https pages on the official hosts only, in the data and in what is rendered', () => {
  assert.deepEqual([...GIT_GUIDE_HOSTS].sort(), ['brew.sh', 'git-scm.com']);
  for (const { system, found } of CASES) {
    const data = gitInstallGuide(system, found).ways.flatMap(w => (w.link ? [w.link.url] : []));
    const shown = [...render(system, found).matchAll(/href="([^"]*)"/g)].map(m => m[1]);
    assert.ok(data.length > 0, `${system}: at least one page`);
    assert.deepEqual(shown, data);
    for (const url of data) {
      const { protocol, hostname } = new URL(url);
      assert.equal(protocol, 'https:', url);
      assert.ok(GIT_GUIDE_HOSTS.includes(hostname), url);
    }
    // No address hidden in a text or a command either.
    assert.doesNotMatch(JSON.stringify(gitInstallGuide(system, found).ways.map(w => [w.steps, w.commands])), /https?:|www\.|curl|wget/);
  }
});

test('no Git: each system gets its own way to install it', () => {
  assert.deepEqual(commands('windows', null), ['winget install --id Git.Git -e --source winget']);
  assert.deepEqual(commands('macos', null), ['xcode-select --install', 'brew install git']);
  assert.deepEqual(commands('linux', null), [
    'sudo apt update && sudo apt install git', 'sudo dnf install git', 'sudo pacman -S git', 'sudo zypper install git',
  ]);
  for (const system of SYSTEMS) {
    const guide = gitInstallGuide(system, null);
    assert.match(guide.title, /还需要一个小工具/);
    assert.match(guide.intro, /还没有找到它/);
    assert.match(guide.intro, /2\.31/);
  }
});

test('Git too old: says which version was found and which is needed, and how to update instead of install', () => {
  for (const system of SYSTEMS) {
    const guide = gitInstallGuide(system, '2.25.1');
    assert.match(guide.title, /太旧/);
    assert.match(guide.intro, /2\.25\.1[\s\S]*2\.31 或更新/);
    assert.match(guide.after, /^更新好后/);
  }
  assert.deepEqual(commands('windows', '2.25.1'), ['winget upgrade --id Git.Git -e --source winget']);
  // xcode-select --install refuses when the tools are there already.
  assert.deepEqual(commands('macos', '2.25.1'), ['brew install git']);
  assert.match(JSON.stringify(gitInstallGuide('macos', '2.25.1').ways), /软件更新/);
  assert.match(commands('linux', '2.25.1').join('\n'), /dnf upgrade git/);
});

test('wording: true on old and new systems, and an update is called an update', () => {
  // The Launchpad (启动台) is gone from recent macOS; Spotlight is on all of them.
  for (const { system, found } of CASES) assert.doesNotMatch(JSON.stringify(gitInstallGuide(system, found)), /启动台|开机密码/);
  assert.match(gitInstallGuide('macos', null).ways[0].steps[0], /Command＋空格，输入「终端」/);
  assert.match(gitInstallGuide('macos', '2.25.1').ways[0].steps[0], /没有列出的话，用下面的办法/);
  for (const way of gitInstallGuide('windows', '2.25.1').ways) assert.doesNotMatch(way.title, /用命令安装|^下载安装程序/);
  assert.match(gitInstallGuide('windows', '2.25.1').ways[1].title, /更新/);
  assert.match(gitInstallGuide('windows', null).ways[1].title, /安装/);
});

test('the version asked for is the one the kernel checks', () => {
  const routes = readFileSync(new URL('../../../crates/kernel/src/local/routes.rs', import.meta.url), 'utf8');
  const [, major, minor] = routes.match(/const MIN_GIT: \(u32, u32\) = \((\d+), (\d+)\)/) ?? [];
  assert.equal(GIT_MIN_VERSION, `${major}.${minor}`);
});

test('system: the desktop shell decides, a browser falls back to its own platform', () => {
  assert.equal(gitGuideSystem('macos', 'Win32'), 'macos');
  assert.equal(gitGuideSystem('linux', 'Win32'), 'linux');
  assert.equal(gitGuideSystem('web', 'Win32'), 'windows');
  assert.equal(gitGuideSystem('web', 'MacIntel'), 'macos');
  assert.equal(gitGuideSystem('web', 'Linux x86_64'), 'linux');
  // "Darwin" contains "win".
  assert.equal(gitGuideSystem('web', 'Darwin'), 'linux');
});

test('rendered: every command with its own copy button, and the steps', () => {
  for (const { system, found } of CASES) {
    const html = render(system, found);
    const guide = gitInstallGuide(system, found);
    const shown = [...html.matchAll(/<code[^>]*>([^<]*)<\/code>/g)].map(m => m[1].replaceAll('&amp;', '&'));
    assert.deepEqual(shown, commands(system, found));
    const names = [...html.matchAll(/aria-label="(复制[^"]*)"/g)].map(m => m[1]);
    assert.equal(names.length, shown.length);
    assert.equal(new Set(names).size, names.length, 'copy buttons can be told apart');
    for (const way of guide.ways) for (const step of way.steps) assert.ok(html.includes(step), step);
    assert.ok(html.includes(guide.intro) && html.includes(guide.after));
  }
});

type Node = { props?: { children?: unknown; [key: string]: unknown } } | Node[] | unknown;
function find(node: Node, testId: string): Record<string, unknown> | null {
  if (Array.isArray(node)) return node.map(n => find(n, testId)).find(Boolean) ?? null;
  const props = (node as { props?: Record<string, unknown> } | null)?.props;
  if (!props) return null;
  return props['data-testid'] === testId ? props : find(props.children, testId);
}

test('重新检测 calls back once per press and cannot be pressed while checking', () => {
  let asked = 0;
  const tree = GitInstallGuide({ system: 'windows', foundVersion: null, onRecheck: () => { asked += 1; } });
  const button = find(tree, 'git-recheck');
  assert.ok(button);
  assert.equal(button.disabled, false);
  assert.equal(asked, 0, 'nothing is asked by showing the guide');
  (button.onClick as () => void)();
  assert.equal(asked, 1);
  const busy = find(GitInstallGuide({ system: 'windows', foundVersion: null, onRecheck: () => {}, checking: true }), 'git-recheck');
  assert.equal(busy?.disabled, true);
  assert.equal(busy?.children, '正在检测…');
});
