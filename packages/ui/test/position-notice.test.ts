// R7MR Part 3: publish / overwrite confirmation dialog shows all out-of-scope files + reason without truncation.
import assert from 'node:assert/strict';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import path from 'node:path';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import type { RecoveryPreview } from '@agent-office/shared';

const root = fileURLToPath(new URL('../', import.meta.url));
const { createServer } = await import(pathToFileURL(path.join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null },
  optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());

const { RecoveryConfirmation } = await vite.ssrLoadModule('/src/components/RecoveryPanel.tsx');

function makePreview(over: Partial<RecoveryPreview> = {}): RecoveryPreview {
  return {
    sessionId: 's1',
    workspace: '/repo',
    runId: 'run_p1',
    goal: '更新模块',
    phase: 'REVIEWED',
    revision: 3,
    expectedSha: 'a'.repeat(40),
    candidateBranch: 'agentoffice/run-run_p1-abc',
    reason: '已通过复核，等待确认合入',
    tasks: [
      {
        id: 'a1',
        title: 'a1',
        status: 'reuse',
        reason: '交付文件已核对',
        agentId: 'codex',
        attempts: 1,
        remaining: 5,
        files: ['src/f1.ts'],
      },
    ],
    actions: ['publish', 'end'],
    ...over,
  };
}

test('RecoveryConfirmation lists all 60 out-of-scope files without truncation, with icon and text', () => {
  const files = Array.from({ length: 60 }, (_, i) => `src/out-of-scope-${String(i + 1).padStart(2, '0')}.ts`);
  const preview = makePreview({
    positionNotice: [
      {
        taskId: 'a1',
        files,
        reason: '“CODEX”的职位“员工”或个人限制只允许改 docs/。可以在“设置 → 团队 → 组织架构”里改。',
      },
    ],
    shown: 'abc-def',
  });
  const html = renderToStaticMarkup(
    React.createElement(RecoveryConfirmation, {
      preview,
      action: 'publish',
      onCancel: () => {},
      disabled: false,
    }),
  );
  assert.match(html, /data-testid="position-notice"/);
  assert.match(html, /<svg\b/);
  assert.match(html, /职位限制提醒：现在的职位已不许改以下 60 个文件/);
  assert.match(html, /overflow-auto/);
  assert.match(html, /只允许改 docs\//);
  assert.doesNotMatch(html, /等 60 个文件/);
  for (const file of files) {
    assert.ok(html.includes(file), `missing file ${file}`);
  }
});

test('RecoveryConfirmation without positionNotice matches pre-change output and does not crash', () => {
  const plain = makePreview();
  const withUndef = makePreview({ positionNotice: undefined });
  const htmlPlain = renderToStaticMarkup(
    React.createElement(RecoveryConfirmation, {
      preview: plain,
      action: 'publish',
      onCancel: () => {},
      disabled: false,
    }),
  );
  const htmlUndef = renderToStaticMarkup(
    React.createElement(RecoveryConfirmation, {
      preview: withUndef,
      action: 'publish',
      onCancel: () => {},
      disabled: false,
    }),
  );
  assert.doesNotMatch(htmlPlain, /data-testid="position-notice"/);
  assert.equal(htmlPlain, htmlUndef);
});

test('RecoveryConfirmation shows positionNotice on localFolder overwrite action too', () => {
  const preview = makePreview({
    targetKind: 'localFolder',
    actions: ['publish', 'overwrite', 'end'],
    positionNotice: [
      { taskId: 'a1', files: ['a.txt', 'b.txt'], reason: '“CODEX”的职位“员工”不允许改文件。' },
    ],
  });
  const html = renderToStaticMarkup(
    React.createElement(RecoveryConfirmation, {
      preview,
      action: 'overwrite',
      onCancel: () => {},
      disabled: false,
    }),
  );
  assert.match(html, /data-testid="position-notice"/);
  assert.ok(html.includes('a.txt') && html.includes('b.txt'));
});
