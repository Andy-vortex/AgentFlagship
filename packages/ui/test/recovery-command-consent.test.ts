import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { after, test } from 'node:test';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const ui = createRequire(`${root}package.json`);
const { createElement } = ui('react');
const { renderToStaticMarkup } = ui('react-dom/server');
const { createServer } = await import(new URL('../node_modules/vite/dist/node/index.js', import.meta.url).href);
const vite = await createServer({
  root,
  configFile: false,
  esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null },
  optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());

const { RecoveryCard } = await vite.ssrLoadModule('/src/components/RecoveryPanel.tsx');
const { useOfficeStore: store } = await vite.ssrLoadModule('/src/store/useOfficeStore.ts');
store.setState({
  ...store.getInitialState(),
  activeSession: { id: 's1', workspacePath: '/work' },
  workspacePath: '/work',
  wsStatus: 'connected',
});

const basePreview = {
  sessionId: 's1',
  workspace: '/work',
  runId: 'run_p1',
  goal: '检查命令测试',
  phase: 'BLOCKED',
  revision: 3,
  expectedSha: 'a'.repeat(40),
  candidateBranch: 'agentoffice/candidate/run_p1',
  reason: '检查命令尚未确认，候选已保留，不会执行命令也不会合入。',
  tasks: [{
    id: 't1',
    title: '写文件',
    status: 'reuse',
    reason: '交付文件已核对',
    agentId: 'codex',
    attempts: 1,
    remaining: 2,
    sha: 'a'.repeat(40),
    files: ['a.txt'],
  }],
  actions: ['end'],
};

const renderCard = (commandConsent: Record<string, unknown>, actions: string[] = ['end']) =>
  renderToStaticMarkup(createElement(RecoveryCard, { preview: { ...basePreview, actions, commandConsent } }));

test('RecoveryCard lists workspace commands with icon + text status, no new consent button, and Settings entry', () => {
  const icons = new Set<string>();
  for (const [status, label, buttonLabel] of [
    ['pending', '等你确认', '前往设置确认命令'],
    ['refused', '已选择不执行', '前往设置确认命令'],
    ['approved', '已允许执行', '查看工作区命令'],
  ] as const) {
    const actions = status === 'approved' ? ['end', 'resume'] : ['end'];
    const html = renderCard(
      {
        status,
        source: 'package.json',
        origin: 'package.json 里的 scripts',
        commands: [{ name: 'test', command: 'node check.cjs' }],
      },
      actions,
    );
    const badge = html.match(new RegExp(`<svg[^>]*aria-hidden="true"[^>]*>(.*?)</svg>${label}</span>`));
    assert.ok(badge, `${status}: status badge must pair an icon with Chinese text (${label})`);
    icons.add(badge[1]);
    assert.ok(html.includes('共 1 条命令'), `${status}: shows command count`);
    assert.ok(html.includes('来自 package.json 里的 scripts'), `${status}: shows command origin`);
    assert.ok(html.includes('test: node check.cjs'), `${status}: shows exact command`);
    assert.ok(html.includes(`>${buttonLabel}<`), `${status}: shows Settings entry (${buttonLabel})`);
    // Must NEVER add a direct consent button on the recovery card.
    assert.doesNotMatch(html, />允许执行<|>批准全部/, `${status}: must not add a consent button`);
    if (status === 'approved') {
      assert.ok(html.includes('>仅重新验收<'), 'approved: offers re-review only button');
    } else {
      assert.doesNotMatch(html, />仅重新验收<|>继续剩余任务</, `${status}: must not offer resume before consent`);
    }
  }
  assert.equal(icons.size, 3, 'pending / refused / approved must use three distinct icon shapes');
});

test('RecoveryCard renders command text untruncated, LTR bidi-override, and escapes invisible characters', () => {
  const html = renderCard({
    status: 'pending',
    source: 'package.json',
    origin: 'package.json 里的 scripts',
    commands: [{ name: 'test', command: 'node check.cjs\u202E && echo ok' }],
  });
  const pre = html.match(/<pre[^>]*>/)?.[0] ?? '';
  assert.match(pre, /direction:ltr;unicode-bidi:bidi-override/);
  assert.match(pre, /whitespace-break-spaces break-all/);
  assert.doesNotMatch(pre, /truncate|line-clamp|overflow-hidden|max-h-/);
  assert.ok(html.includes('test: node check.cjs\\u202E &amp;&amp; echo ok'), 'invisible char revealed');
});
