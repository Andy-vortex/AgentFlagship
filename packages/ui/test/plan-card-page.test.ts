// PA1: the real plan card mounted by React on the small page of fixtures/miniPage.ts, where effects run and keys are
// pressed: which cards ask what their folder is, and that a held key does not approve (components/heldKeys.ts).
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { ChatMessage, LocalFolderInspection, PlanPayload } from '@agent-office/shared';
import { User, openMiniPage, settle } from './fixtures/miniPage.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true, writable: true, value: { getItem: () => null, setItem() {}, removeItem() {}, clear() {} },
});
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null }, optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
// Before there is a page: loading it puts the theme on one, which the small page has no place for.
const { useOfficeStore } = await vite.ssrLoadModule('/src/store/useOfficeStore.ts');
const { document } = openMiniPage();
const { createRoot } = await import('react-dom/client');
await vite.ssrLoadModule('/src/components/heldKeys.ts');
const { PlanApprovalCard } = await vite.ssrLoadModule('/src/components/PlanCards.tsx');
const { ApproveButton } = await vite.ssrLoadModule('/src/components/PlanApproval.tsx');
const { folderLookup } = await vite.ssrLoadModule('/src/store/folderLookup.ts');
const { apiClient } = await vite.ssrLoadModule('/src/api/client.ts');

async function mounted(node: React.ReactNode, run: () => Promise<void>) {
  const container = document.createElement('div');
  document.body.appendChild(container);
  const app = createRoot(container as unknown as Element);
  app.render(node);
  await settle();
  try { await run(); } finally { app.unmount(); await settle(); document.body.removeChild(container); }
}

test('only a card that waits for the yes asks what its folder is; one that is dealt with asks nothing', async () => {
  const asked: string[] = [];
  apiClient.inspectLocalFolder = async (path: string) => {
    asked.push(path);
    return { kind: 'git', reason: null, project: null, volume: null } as unknown as LocalFolderInspection;
  };
  const tasks = [{ id: 'a', title: '改说明', agentId: 'codex', agentName: 'codex', targetFiles: [], dependsOn: [] }];
  for (const [status, proposedTasks, times] of [['PENDING', tasks, 1], ['APPROVED', tasks, 0], ['REJECTED', tasks, 0], ['PENDING', [], 0]] as const) {
    const workspace = `/card/${status}/${proposedTasks.length}`;
    useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 's', workspacePath: workspace } });
    const message = { id: 'm', sessionId: 's', senderId: 'claude', senderName: '主控', type: 'PLAN_APPROVAL_CARD', content: '', timestamp: 1 } as unknown as ChatMessage;
    const plan = { planId: 'p', planMarkdown: '', revisionCount: 0, status, proposedTasks } as unknown as PlanPayload;
    await mounted(React.createElement(PlanApprovalCard, { message, plan }), async () => {
      assert.equal(asked.filter((path) => path === workspace).length, times, workspace);
    });
  }
});

test('the approve button ignores a key that is held down', async () => {
  let approved = 0;
  const user = new User();
  const button = React.createElement(ApproveButton, { label: '确认方案，立即派发', ready: false, disabled: false, onApprove: () => { approved += 1; } });
  await mounted(React.createElement('div', null, button, React.createElement('button', { id: 'elsewhere' })), async () => {
    const approve = document.querySelector('button')!;
    const elsewhere = document.querySelector('[id="elsewhere"]')!;
    for (const key of ['Enter', ' ']) {
      for (const says of [true, false]) {
        approved = 0;
        elsewhere.focus();
        await user.down(key);
        approve.focus();
        await user.keep(key, says);
        await user.up(key);
        assert.equal(approved, 0, 'pressed elsewhere, still down when the focus comes');
        await user.down(key);
        await user.keep(key, says);
        await user.up(key);
        assert.equal(approved, 1, 'pressed here and held: once');
      }
    }
  });
});

// The kernel's own event makes a card on screen ask again. A browser blurs a disabled button only with the next frame;
// the small page never does by itself, as when the answer comes before that frame (CI run 51637888254).
test('a card that asks again gives up the focus of its approve button before the answer', async () => {
  const workspace = '/card/again';
  const answers: ((answer: LocalFolderInspection) => void)[] = [];
  apiClient.inspectLocalFolder = () => new Promise<LocalFolderInspection>((done) => { answers.push(done); });
  const git = { kind: 'git', reason: null, project: null, volume: null } as unknown as LocalFolderInspection;
  let approved = 0;
  apiClient.approvePlan = async () => { approved += 1; };
  useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 's', workspacePath: workspace } });
  const message = { id: 'm', sessionId: 's', senderId: 'claude', senderName: '主控', type: 'PLAN_APPROVAL_CARD', content: '', timestamp: 1 } as unknown as ChatMessage;
  const tasks = [{ id: 'a', title: '改说明', agentId: 'codex', agentName: 'codex', targetFiles: [], dependsOn: [] }];
  const plan = { planId: 'p', planMarkdown: '', revisionCount: 0, status: 'PENDING', proposedTasks: tasks } as unknown as PlanPayload;
  await mounted(React.createElement(PlanApprovalCard, { message, plan }), async () => {
    const approve = document.body.querySelectorAll('button').find((b) => b.textContent.includes('确认方案'))!;
    const focused = () => document.activeElement === approve;
    answers.shift()!(git);
    await settle();
    assert.equal(approve.hasAttribute('disabled'), false);
    approve.focus();
    assert.equal(focused(), true);
    void folderLookup.ask(workspace);
    await settle();
    assert.equal(approve.hasAttribute('disabled'), true, 'asked again');
    assert.equal(focused(), false, 'the focus stayed on the button while it was asked');
    answers.shift()!(git);
    await settle();
    assert.equal(approve.hasAttribute('disabled'), false);
    await new User().tap('Enter');
    assert.equal(approved, 0, 'Enter approved a card that had just changed');
  });
});
