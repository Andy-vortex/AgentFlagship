import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { after, test } from 'node:test';

// The consent panels, loaded through Vite like the other UI checks: no port, no browser, no kernel.
const root = fileURLToPath(new URL('../packages/ui/', import.meta.url));
const ui = createRequire(`${root}package.json`);
const { createElement } = ui('react');
const { renderToStaticMarkup } = ui('react-dom/server');
// A module address, not a file path: a Windows drive letter would read as a URL scheme.
const { createServer } = await import(new URL('../packages/ui/node_modules/vite/dist/node/index.js', import.meta.url).href);
const vite = await createServer({
  root, configFile: false, esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null },
  optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const { WorkspaceCommandsPanel } = await vite.ssrLoadModule('/src/components/WorkspaceCommandsPanel.tsx');

test('the command panel says that allowing a command runs the candidate code, not only the line shown', () => {
  const html = renderToStaticMarkup(createElement(WorkspaceCommandsPanel, { workspacePath: '/work' }));
  assert.match(html, /你确认的只是这一行命令文字没变/);
  assert.match(html, /每次验收都会用它运行执行成员这一轮改过的候选代码/);
  assert.match(html, /撤销后，下次遇到会重新询问/);
});

test('invisible and direction-changing characters in a command are shown as escapes', async () => {
  const { commandText } = await vite.ssrLoadModule('/src/components/WorkspaceCommandsPanel.tsx');
  const request = { id: 'r', workspaceKey: '/work', source: 'package.json', origin: 'package.json 里的 scripts',
    contentHash: 'h', status: 'pending', createdAt: 1,
    commands: [{ name: 'test', command: 'node check.cjs \u2066&& rm -rf ~\u2069\u202E #sj.kcehc' }, { name: 'b\u200Build', command: 'tsc\uFEFF' }] };
  const shown = commandText(request);
  assert.equal(shown, 'test: node check.cjs \\u2066&& rm -rf ~\\u2069\\u202E #sj.kcehc\nb\\u200Build: tsc\\uFEFF');
  assert.doesNotMatch(shown, /[\u200B\u2066\u2069\u202E\uFEFF]/u);
});
