// What the kernel says in a terminal about a member started without full containment is no part of a report.
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const { sanitizeSupervisorReport } = await vite.ssrLoadModule('/src/components/ChatFormatting.tsx');

test('the lines about a degraded start are not shown as the text of a report', () => {
  const log =
    '\r\n\x1b[33m[降级启动]\x1b[0m 系统没能给它完整的进程收容，这次先这样运行。\r\n登录页写好了。\r\n' +
    '\r\n\x1b[90m[进程退出 code=0]\x1b[0m\r\n\r\n\x1b[33m[降级启动]\x1b[0m 主进程已结束；这次是降级启动的，没能确认它启动的其他进程都退出了。\r\n';
  assert.equal(sanitizeSupervisorReport(log), '登录页写好了。');
});
