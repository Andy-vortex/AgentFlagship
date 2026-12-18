import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { startKernelServer } from '../src/server.js';
import { CliScanner } from '../src/scanner/cli-scanner.js';
import { PREVIEW_DOCUMENT_CSP, PREVIEW_FRAME_HEADER_CSP, inlineScriptHashes } from '../src/ui-csp.js';

const themeScript = "document.documentElement.dataset.theme='dark';";
const indexHtml = `<!doctype html><html><head><script>${themeScript}</script>
<script type="module" crossorigin src="/assets/index.js"></script></head><body><div id="root"></div></body></html>`;
const sha = (text: string) => `'sha256-${createHash('sha256').update(text).digest('base64')}'`;
const directive = (policy: string, name: string) =>
  policy.split(';').map((part) => part.trim()).find((part) => part.split(' ')[0] === name);

test('只有内联且无 src 的脚本进入哈希白名单', () => {
  assert.deepEqual(inlineScriptHashes(indexHtml), [sha(themeScript)]);
  assert.deepEqual(inlineScriptHashes('<SCRIPT >a()</SCRIPT ><script src="/x.js"></script>'), [sha('a()')]);
});

test('内核托管的界面带严格的内容安全策略，预览宿主页单独禁止联网', async (t) => {
  const root = realpathSync.native(mkdtempSync(path.join(os.tmpdir(), 'af-csp-')));
  const home = process.env.HOME, userProfile = process.env.USERPROFILE;
  process.env.HOME = process.env.USERPROFILE = root;
  t.after(() => {
    if (home === undefined) delete process.env.HOME; else process.env.HOME = home;
    if (userProfile === undefined) delete process.env.USERPROFILE; else process.env.USERPROFILE = userProfile;
    rmSync(root, { recursive: true, force: true });
  });
  t.mock.method(CliScanner.prototype, 'scanCliTools', async () => []);
  const dist = path.join(root, 'dist');
  mkdirSync(path.join(dist, 'assets'), { recursive: true });
  writeFileSync(path.join(dist, 'index.html'), indexHtml);
  writeFileSync(path.join(dist, 'preview-frame.html'), '<!doctype html><script>1</script>');
  writeFileSync(path.join(dist, 'assets', 'index.js'), 'export {};');
  const workspace = path.join(root, 'project');
  mkdirSync(workspace);
  const kernel = await startKernelServer({ port: 0, workspacePath: workspace, dbPath: ':memory:', uiDistDir: dist });
  t.after(async () => kernel.close());
  const base = 'http://127.0.0.1:' + kernel.port;

  for (const url of ['/', '/some/client/route', '/assets/index.js']) {
    const res = await fetch(base + url);
    assert.equal(res.status, 200, url);
    const policy = res.headers.get('content-security-policy') ?? '';
    assert.equal(directive(policy, 'script-src'), `script-src 'self' ${sha(themeScript)}`, url);
    assert.doesNotMatch(policy, /unsafe-eval/);
    assert.equal(directive(policy, 'img-src'), "img-src 'self' data: blob:");
    assert.equal(directive(policy, 'object-src'), "object-src 'none'");
    assert.equal(directive(policy, 'frame-ancestors'), "frame-ancestors 'none'");
    await res.arrayBuffer();
  }
  const frame = await fetch(base + '/preview-frame.html');
  assert.equal(frame.headers.get('content-security-policy'), PREVIEW_FRAME_HEADER_CSP);
  assert.ok(PREVIEW_FRAME_HEADER_CSP.startsWith(PREVIEW_DOCUMENT_CSP + ';'));
  assert.equal(directive(PREVIEW_FRAME_HEADER_CSP, 'frame-ancestors'), "frame-ancestors 'self'");
  assert.equal(directive(PREVIEW_DOCUMENT_CSP, 'connect-src'), "connect-src 'none'");
  assert.equal(directive(PREVIEW_DOCUMENT_CSP, 'default-src'), "default-src 'none'");
  await frame.arrayBuffer();
});
