// PA1: the real plan card mounted by React on the small page of fixtures/miniPage.ts, where effects run and keys are
// pressed: which cards ask what their folder is, and that a held key does not approve (components/heldKeys.ts).
import assert from 'node:assert/strict';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import React from 'react';
import type { ChatMessage, LineupEntry, PlanCardShown, PlanPayload } from '@agent-office/shared';
import { PageEvent, User, installGuardClock, openMiniPage, settle } from './fixtures/miniPage.ts';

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
const guard = installGuardClock(document);
/** The page's changes of `disabled`, told as a browser tells them: right after the code that made them, before the next event. */
class DisabledObserver {
  private readonly tell: (changes: object[]) => void;
  constructor(tell: (changes: object[]) => void) { this.tell = tell; }
  observe(page: unknown, how: object) {
    assert.equal(page === document, true);
    assert.deepEqual(how, { subtree: true, attributes: true, attributeFilter: ['disabled'], attributeOldValue: true });
    const { setAttribute, removeAttribute } = Element.prototype;
    const changed = (target: Element, name: string, oldValue: string | null) => {
      if (name === 'disabled') queueMicrotask(() => this.tell([{ target, oldValue }]));
    };
    Element.prototype.setAttribute = function (name, value) { const old = this.getAttribute(name); setAttribute.call(this, name, value); changed(this, name, old); };
    Element.prototype.removeAttribute = function (name) { const old = this.getAttribute(name); removeAttribute.call(this, name); if (old !== null) changed(this, name, old); };
  }
}
Object.assign(globalThis, { MutationObserver: DisabledObserver });
Object.defineProperty(Element.prototype, 'parentElement', { configurable: true, get(this: Element) { return this.parentNode instanceof Element ? this.parentNode : null; } });
const { createRoot } = await import('react-dom/client');
await vite.ssrLoadModule('/src/components/pressOrigin.ts');
await vite.ssrLoadModule('/src/components/heldKeys.ts');
(await vite.ssrLoadModule('/src/components/disabledFocus.ts')).followDisabledButtons();
const { PlanApprovalCard } = await vite.ssrLoadModule('/src/components/PlanCards.tsx');
const { ApproveButton } = await vite.ssrLoadModule('/src/components/PlanApproval.tsx');
const { cardKey, folderLookup } = await vite.ssrLoadModule('/src/store/folderLookup.ts');
const { apiClient } = await vite.ssrLoadModule('/src/api/client.ts');
const { kernelHttpError } = await vite.ssrLoadModule('/src/api/errors.ts');

/** What the kernel answers for the card of a Git project, with `digest` to bring back. */
const git = (digest = 'd', workerConcurrency = 3) =>
  ({ digest, kind: 'git', project: null, volume: { writeBack: 'unknown', fileSystem: null }, cost: { workerConcurrency }, routes: {}, limits: null }) as PlanCardShown;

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
  apiClient.planCard = async (_session: string, planId: string) => { asked.push(planId); return git(); };
  const tasks = [{ id: 'a', title: '改说明', agentId: 'codex', agentName: 'codex', targetFiles: [], dependsOn: [] }];
  for (const [status, proposedTasks, times] of [['PENDING', tasks, 1], ['APPROVED', tasks, 0], ['REJECTED', tasks, 0], ['PENDING', [], 0]] as const) {
    const workspace = `/card/${status}/${proposedTasks.length}`;
    useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 's', workspacePath: workspace } });
    const message = { id: 'm', sessionId: 's', senderId: 'claude', senderName: '主控', type: 'PLAN_APPROVAL_CARD', content: '', timestamp: 1 } as unknown as ChatMessage;
    const plan = { planId: workspace, planMarkdown: '', revisionCount: 0, status, proposedTasks } as unknown as PlanPayload;
    await mounted(React.createElement(PlanApprovalCard, { message, plan }), async () => {
      assert.equal(asked.filter((path) => path === workspace).length, times, workspace);
    });
  }
});

test('a card whose approval came to nothing says why and where the project is, and can be approved', async () => {
  const tasks = [{ id: 'a', title: '改说明', agentId: 'codex', agentName: 'codex', targetFiles: [], dependsOn: [] }];
  const why = '审批后的仓库或基线已变化。';
  for (const [status, notBegun, told] of [
    ['PENDING', { why, branch: 'main', commit: '0123456789' }, `上次批准没有开始，方案回到了待批准。${why}项目现在在分支 main（提交 0123456）。`],
    ['PENDING', { why }, `上次批准没有开始，方案回到了待批准。${why}点批准`],
    ['PENDING', undefined, null],
    ['CANCELLED', { why }, null],
  ] as const) {
    useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 's', workspacePath: '/card/not-begun' } });
    const message = { id: 'm', sessionId: 's', senderId: 'claude', senderName: '主控', type: 'PLAN_APPROVAL_CARD', content: '', timestamp: 1 } as unknown as ChatMessage;
    const plan = { planId: 'p', planMarkdown: '', revisionCount: 0, status, proposedTasks: tasks, notBegun } as unknown as PlanPayload;
    await mounted(React.createElement(PlanApprovalCard, { message, plan }), async () => {
      const text = document.body.textContent ?? '';
      assert.equal(text.includes('上次批准没有开始'), told !== null, `${status}: ${text}`);
      if (told) assert.ok(text.includes(told), text);
      if (told) assert.ok(text.includes('确认方案，立即派发'), text);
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
        elsewhere.dispatchEvent(new PageEvent('keydown', { key: 'Tab' }));
        elsewhere.dispatchEvent(new PageEvent('focusout'));
        approve.focus();
        approve.dispatchEvent(new PageEvent('focusin'));
        approve.dispatchEvent(new PageEvent('keyup', { key: 'Tab' }));
        await guard.ready();
        await user.down(key);
        await user.keep(key, says);
        await user.up(key);
        assert.equal(approved, 1, 'pressed here and held: once');
      }
    }
  });
});

// The small page draws no frames: a disabled button keeps the focus there unless somebody takes it away, as in a browser
// when the answer comes before the next frame (CI runs 51637888254 and 51677216588).
test('a card that asks again: neither a new Enter nor one that is held approves when the button is back at once', async () => {
  const workspace = '/card/again';
  const answers: (() => void)[] = [];
  apiClient.planCard = () => new Promise<PlanCardShown>((done) => { answers.push(() => done(git())); });
  let approved = 0;
  apiClient.approvePlan = async () => { approved += 1; };
  useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 's', workspacePath: workspace } });
  const message = { id: 'm', sessionId: 's', senderId: 'claude', senderName: '主控', type: 'PLAN_APPROVAL_CARD', content: '', timestamp: 1 } as unknown as ChatMessage;
  const tasks = [{ id: 'a', title: '改说明', agentId: 'codex', agentName: 'codex', targetFiles: [], dependsOn: [] }];
  const plan = { planId: 'p', planMarkdown: '', revisionCount: 0, status: 'PENDING', proposedTasks: tasks } as unknown as PlanPayload;
  const user = new User();
  await mounted(React.createElement(PlanApprovalCard, { message, plan }), async () => {
    const approve = document.body.querySelectorAll('button').find((b) => b.textContent.includes('确认方案'))!;
    const place = () => document.activeElement.getAttribute('aria-label');
    const answer = async () => { answers.shift()!(); await settle(); assert.equal(approve.hasAttribute('disabled'), false); };
    const askAgain = async () => {
      approve.focus();
      void folderLookup.ask(cardKey(workspace, 's', plan, 'm'));
      await settle();
      assert.equal(approve.hasAttribute('disabled'), true);
    };
    await answer();
    await askAgain();
    await answer();
    await user.tap('Enter');
    assert.equal(approved, 0, 'a new Enter approved a card that had just changed');
    assert.equal(place(), '确认这个方案', 'the focus is not lost: it is on what the button is about');
    for (const key of ['Enter', ' ']) {
      await askAgain();
      await user.down(key);
      await answer();
      await user.keep(key, true);
      approve.focus();
      await user.keep(key, true);
      await user.up(key);
      assert.equal(approved, 0, 'pressed while the button was off, still down when it was back');
    }
    await guard.key(approve, 'Enter');
    assert.equal(approved, 1, 'who goes to the button and presses it approves');
  });
});

// The kernel's gate behind all of this: the approval carries the digest of the card, and is refused when that is outdated.
test('an approval brings back what the card showed; refused, the card says so, takes the focus and shows what holds now', async () => {
  const message = { id: 'm', sessionId: 's', senderId: 'claude', senderName: '主控', type: 'PLAN_APPROVAL_CARD', content: '', timestamp: 1 } as unknown as ChatMessage;
  const tasks = [{ id: 'a', title: '改说明', agentId: 'codex', agentName: 'codex', targetFiles: [], dependsOn: [] }];
  const plan = { planId: 'p', planMarkdown: '', revisionCount: 0, status: 'PENDING', proposedTasks: tasks } as unknown as PlanPayload;
  const sent: unknown[] = [];
  let asked = 0;
  let refusal: unknown;
  let whileSending = () => {};
  apiClient.planCard = async () => git('digest-' + ++asked);
  apiClient.approvePlan = async (_session: string, payload: { shown?: string }) => { sent.push(payload.shown); whileSending(); if (refusal) throw refusal; };
  apiClient.getSession = async () => ({ messages: [{ ...message, content: 'fresh' }] });
  useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 's', workspacePath: '/card/refused' }, messages: [message], errorBanner: null });
  const user = new User();
  const elsewhere = React.createElement('button', { id: 'elsewhere' });
  await mounted(React.createElement('div', null, React.createElement(PlanApprovalCard, { message, plan }), elsewhere), async () => {
    const approve = document.body.querySelectorAll('button').find((b) => b.textContent.includes('确认方案'))!;
    const told = () => document.querySelector('[data-testid="plan-asked-again"]');
    const press = async () => { await guard.key(approve, 'Enter'); await settle(); await settle(); };
    refusal = kernelHttpError(409, { code: 'SHOWN_CHANGED', error: '你确认的内容在你看过以后变了（文件夹和写回的说明），什么都没有做。' }, '');
    await press();
    assert.deepEqual([sent, asked], [['digest-1'], 2]);
    assert.match(told()!.textContent, /^内容变了，请重新确认你确认的内容在你看过以后变了（文件夹和写回的说明）/);
    assert.equal(told()!.getAttribute('role'), 'alert');
    assert.equal(document.activeElement === told(), true, 'the focus is on the sentence');
    assert.equal(useOfficeStore.getState().errorBanner, null, 'said once, on the card');
    assert.equal(useOfficeStore.getState().messages[0].content, 'fresh', 'the plan of the card is the kernel\'s, too');
    await user.tap('Enter');
    assert.equal(sent.length, 1, 'Enter on the sentence approves nothing');

    refusal = kernelHttpError(409, { code: 'SHOWN_MISSING', error: '这次确认没有带上卡片当时显示的内容。' }, '');
    await press();
    assert.deepEqual([sent.at(-1), asked], ['digest-2', 3], 'the next yes is for what the card shows now');
    assert.match(told()!.textContent, /^没有核对到你看到的内容/);
    assert.equal(document.activeElement === told(), true, 'refused again: told again');

    // Who went on to something else while it was sent is not called back.
    const other = document.querySelector('[id="elsewhere"]')!;
    whileSending = () => other.focus();
    await press();
    assert.equal(document.activeElement === other, true);
    whileSending = () => {};

    // Anything else that goes wrong is told as before.
    refusal = kernelHttpError(404, { error: '此方案已取消或已被修订，不能执行。' }, '');
    await press();
    assert.equal(told() === null, true);
    assert.match(useOfficeStore.getState().errorBanner, /已被修订/);
    refusal = undefined;
    await press();
    assert.equal(told() === null, true);
  });
});

test('a card asks again when the rules behind its cost change, and tells the number of the same answer', async () => {
  const asked: number[] = [];
  apiClient.planCard = async () => { asked.push(asked.length); return git('d', 1); };
  const message = { id: 'm', sessionId: 's', senderId: 'claude', senderName: '主控', type: 'PLAN_APPROVAL_CARD', content: '', timestamp: 1 } as unknown as ChatMessage;
  const tasks = [{ id: 'a', title: '改说明', agentId: 'codex', agentName: 'codex', targetFiles: [], dependsOn: [] }];
  const plan = { planId: 'p', planMarkdown: '', revisionCount: 0, status: 'PENDING', proposedTasks: tasks } as unknown as PlanPayload;
  useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 's', workspacePath: '/card/cost' } });
  const policy = useOfficeStore.getState().routingPolicy;
  useOfficeStore.setState({ agents: [{ id: 'codex', name: 'codex', displayName: 'codex', kind: 'cli', installed: true, status: 'IDLE', executablePath: '/codex' }] });
  await mounted(React.createElement(PlanApprovalCard, { message, plan }), async () => {
    assert.equal(asked.length, 1);
    assert.match(document.querySelector('[data-testid="route-preview"]')!.textContent, /并发上限为 1/, 'the page itself still believes ' + policy.workerConcurrency);
    useOfficeStore.setState({ routingPolicy: { ...policy, updatedAt: 5, planningTimeoutSeconds: 99 } });
    await settle();
    assert.equal(asked.length, 1, 'nothing the card tells');
    useOfficeStore.setState({ routingPolicy: { ...policy, workerConcurrency: 6 } });
    await settle();
    assert.equal(asked.length, 2);
    const rules = [{ enabled: !policy.enabled }, { preferFreeForWorkers: !policy.preferFreeForWorkers }, { fallbackToCheapForWorkers: !policy.fallbackToCheapForWorkers },
      { workerCliOnly: !policy.workerCliOnly }, { manualFallback: { targetKind: 'cli', agentId: 'gemini', modelId: 'x' } }, { supervisorPreferredModel: 'other' },
      { maxTokensPerModel: 12345 }, { exhaustedThresholdPercent: 77 }];
    for (const [i, rule] of rules.entries()) {
      useOfficeStore.setState({ routingPolicy: { ...policy, workerConcurrency: 6, ...rule } as typeof policy });
      await settle();
      assert.equal(asked.length, 3 + i, JSON.stringify(rule));
    }
  });
  useOfficeStore.setState({ routingPolicy: policy, agents: [] });
});

test('while a card asks again, what stood above the buttons keeps its place', async () => {
  const local = { ...git(), kind: 'localFolder', project: { id: 'p', path: '/keeps' }, volume: { writeBack: 'yes', fileSystem: null } } as PlanCardShown;
  let answer: (facts: PlanCardShown) => void = () => {};
  apiClient.planCard = () => new Promise<PlanCardShown>((resolve) => { answer = resolve; });
  Object.defineProperty(Element.prototype, 'offsetHeight', { configurable: true, value: 190 });
  const message = { id: 'm', sessionId: 's', senderId: 'claude', senderName: '主控', type: 'PLAN_APPROVAL_CARD', content: '', timestamp: 1 } as unknown as ChatMessage;
  const tasks = [{ id: 'a', title: '改说明', agentId: 'codex', agentName: 'codex', targetFiles: [], dependsOn: [] }];
  for (const [workspace, facts, quiet] of [['/keeps', local, false], ['/git', git(), true]] as const) {
    useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 's', workspacePath: workspace } });
    const plan = { planId: workspace, planMarkdown: '', revisionCount: 0, status: 'PENDING', proposedTasks: tasks } as unknown as PlanPayload;
    await mounted(React.createElement(PlanApprovalCard, { message, plan }), async () => {
      const asking = () => document.querySelector('[data-testid="local-folder-asking"]');
      const place = () => (asking() as unknown as HTMLElement).parentElement!.parentElement!.parentElement!.style.minHeight || undefined;
      assert.deepEqual([place(), asking()!.getAttribute('class') === 'sr-only'], [undefined, false], 'the first question says what it does');
      answer(facts);
      await settle();
      assert.equal(asking() === null, true);
      void folderLookup.ask(cardKey(workspace, 's', plan, 'm'));
      await settle();
      assert.deepEqual([place(), asking()!.getAttribute('class') === 'sr-only'], ['190px', quiet]);
      answer(facts);
      await settle();
    });
  }
  delete (Element.prototype as { offsetHeight?: number }).offsetHeight;
});

test('写回文件夹 brings back what the list showed; refused, the list says so and takes the focus from the button that is gone', async () => {
  const { RecoveryPanel } = await vite.ssrLoadModule('/src/components/RecoveryPanel.tsx');
  const row = (shown: string) => ({ sessionId: 's', workspace: '/w', runId: 'r', goal: '改说明', phase: 'REVIEWED', revision: 3, expectedSha: 'a', reason: '等你确认',
    tasks: [], actions: ['publish', 'end'], targetKind: 'localFolder', shown });
  const sent: Array<{ action: string; shown?: string }> = [];
  let refusal: unknown = kernelHttpError(409, { code: 'SHOWN_CHANGED', error: '你确认的内容在你看过以后变了（写到哪个文件夹）。' }, '');
  apiClient.confirmRecovery = async (_s: string, _r: string, payload: { action: string; shown?: string }) => { sent.push(payload); if (refusal) throw refusal; return { ok: true, duplicate: false }; };
  apiClient.listRecoveries = async () => [row('now')];
  useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 's', workspacePath: '/w' }, recoveries: [row('then')], deliveries: [] });
  const user = new User();
  await mounted(React.createElement(RecoveryPanel), async () => {
    const press = async (label: string) => {
      document.body.querySelectorAll('button').find((b) => b.textContent === label)!.focus();
      await user.tap('Enter');
      await settle();
      await settle();
    };
    await press('写回文件夹');
    await press('确认写回');
    const alert = document.querySelector('[role="alert"]')!;
    assert.match(alert.textContent, /内容变了，请重新确认/);
    assert.equal(document.activeElement === alert, true);
    refusal = kernelHttpError(409, { code: 'RECOVERY_CONFLICT', error: '恢复版本已变化，请刷新后重试' }, '');
    await press('写回文件夹');
    await press('确认写回');
    assert.equal(useOfficeStore.getState().recoveryAskedAgain, false);
    refusal = undefined;
    await press('保留现场并结束');
    await press('确认结束');
    assert.deepEqual(sent.map((r) => [r.action, r.shown]), [['publish', 'then'], ['publish', 'now'], ['end', undefined]]);
  });
});

// HK1, finding 3: the form closed although nothing had been taken, and the second click of a double click cancelled the plan.
test('feedback that is refused stays in its form; a double click sends it once and never presses what comes in its place', async () => {
  const message = { id: 'm', sessionId: 's', senderId: 'claude', senderName: '主控', type: 'PLAN_APPROVAL_CARD', content: '', timestamp: 1 } as unknown as ChatMessage;
  const tasks = [{ id: 'a', title: '改说明', agentId: 'codex', agentName: 'codex', targetFiles: [], dependsOn: [] }];
  const plan = (more: object = {}) => ({ planId: 'p', planMarkdown: '', revisionCount: 0, status: 'PENDING', proposedTasks: tasks, ...more }) as unknown as PlanPayload;
  const did: string[] = [];
  let refusal: unknown;
  let whileSending = () => {};
  apiClient.planCard = async () => git();
  apiClient.revisePlan = async (_s: string, payload: { feedback: string }) => { did.push(payload.feedback); whileSending(); if (refusal) throw refusal; };
  apiClient.cancelPlan = async () => { did.push('CANCEL'); };
  apiClient.approvePlan = async () => { did.push('APPROVE'); };
  useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 's', workspacePath: '/card/feedback' }, errorBanner: null });
  const user = new User();
  let show: (next: PlanPayload) => void = () => {};
  function Card() {
    const [now, setNow] = React.useState(plan());
    show = setNow;
    return React.createElement('div', null, React.createElement(PlanApprovalCard, { message, plan: now }), React.createElement('button', { id: 'elsewhere' }));
  }
  await mounted(React.createElement(Card), async () => {
    const button = (label: string) => document.body.querySelectorAll('button').find((b) => b.textContent.includes(label))!;
    const field = () => document.querySelector('textarea');
    const note = () => document.querySelector('[data-testid="plan-feedback-refused"]');
    await user.mouse(button('提出修改意见'));
    assert.equal(note() === null, true);
    await user.write(field()!, '测试单独交给一位');
    for (const status of [500, 409]) {
      did.length = 0;
      refusal = kernelHttpError(status, { error: 'no' }, '');
      await user.mouse(button('把意见交给它'));
      assert.equal(!!field(), true, 'the form stays');
      await user.mouse(button('把意见交给它'), 2);
      // The chat has moved the card on, and the second press falls beside the button: the focus stays on the words too.
      await user.mouse(note()!, 2);
      assert.deepEqual(did, ['测试单独交给一位'], 'one double click, sent once');
      assert.equal(field()?.value, '测试单独交给一位', 'the words are still there');
      assert.equal(document.activeElement === field(), true, 'the focus is on the words');
      assert.match(note()?.textContent ?? '', /没有提交成功/);
      assert.equal(field()!.getAttribute('aria-describedby'), note()!.getAttribute('id'), 'read out with the field');
    }
    // A double click on words chooses a word: that is left to the browser.
    await user.mouse(note()!);
    const press = new PageEvent('mousedown', { detail: 2, button: 0 });
    note()!.dispatchEvent(press);
    assert.equal(press.defaultPrevented, false);
    const elsewhere = document.querySelector('[id="elsewhere"]')!;
    whileSending = () => elsewhere.focus();
    await user.mouse(button('把意见交给它'));
    assert.equal(document.activeElement === elsewhere, true, 'who went on is not called back');
    whileSending = () => {};

    did.length = 0;
    refusal = undefined;
    await user.mouse(button('把意见交给它'));
    assert.equal(field() === null, true, 'taken: the form closes');
    await user.mouse(button('取消'), 2);
    await user.mouse(button('确认方案'), 2);
    assert.deepEqual(did, ['测试单独交给一位'], 'the second click cancels and approves nothing');
    await user.mouse(button('取消'));
    assert.equal(did.at(-1), 'CANCEL', 'a click of its own does');
    await user.mouse(button('提出修改意见'));
    assert.deepEqual([field()!.value, note() === null], ['', true]);
    await user.mouse(button('先不改了'));

    // An empty plan is thought over again, and the new one is there before the second click.
    show(plan({ proposedTasks: [] }));
    await settle();
    did.length = 0;
    await guard.click(button('重新想一次'));
    show(plan({ revisionCount: 1 }));
    await settle();
    await user.mouse(button('确认方案'), 2);
    assert.equal(did.length, 1);
    // Approved: the card folds up, and is not opened again by the same double click.
    show(plan({ status: 'APPROVED' }));
    await settle();
    await user.mouse(button('看完整方案'), 2);
    assert.equal(!!button('看完整方案'), true);
    await user.mouse(button('看完整方案'));
    assert.equal(!!button('收起方案'), true);
  });
});

// PA1-B's acceptance: the choice was cleared under a button that never went off, and the next Enter approved the default.
test('a choice of members that lapses turns the button off, is told beside it, and is part of what is agreed to', async () => {
  const message = { id: 'm', sessionId: 's', senderId: 'claude', senderName: '主控', type: 'PLAN_APPROVAL_CARD', content: '', timestamp: 1 } as unknown as ChatMessage;
  const tasks = [{ id: 'a', title: '改说明', agentId: 'codex', agentName: 'codex', targetFiles: [], dependsOn: [] }];
  const plan = { planId: 'p', planMarkdown: '', revisionCount: 0, status: 'PENDING', proposedTasks: tasks } as unknown as PlanPayload;
  const asked: unknown[] = [];
  const sent: unknown[] = [];
  let stamp = 'one';
  apiClient.planCard = async (_s: string, _p: string, _m: string, _signal: unknown, chosen?: object) => { asked.push(chosen); return git('digest-' + asked.length); };
  apiClient.dispatchPreview = async () => ({ stamp, hints: [{ taskId: 'a', suggested: 'gemini', reason: '', samples: [], candidates: ['gemini', 'codex'] }] });
  apiClient.approvePlan = async (_s: string, body: { shown?: string; dispatchSelection?: object }) => { sent.push([body.shown, body.dispatchSelection]); };
  useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 's', workspacePath: '/card/lapse' }, memories: [] });
  const user = new User();
  await mounted(React.createElement(PlanApprovalCard, { message, plan }), async () => {
    const button = (label: string) => document.body.querySelectorAll('button').find((b) => b.textContent.includes(label))!;
    const lapsed = () => document.querySelector('[data-testid="plan-choice-lapsed"]');
    const choose = async (value: string) => {
      const select = document.querySelector('select')!;
      select.value = value;
      select.dispatchEvent(new PageEvent('change'));
      await settle();
    };
    await user.mouse(button('刷新建议'));
    await choose('accept');
    const choice = { dispatchSelection: { stamp: 'one', choices: [{ taskId: 'a', action: 'accept', member: 'gemini' }] } };
    assert.deepEqual(asked, [undefined, choice], 'another choice, another question');
    // The reading is asked for by the mouse; meanwhile the focus is on the approve button.
    const approve = button('确认方案');
    let read = () => {};
    apiClient.dispatchPreview = () => new Promise((done) => { read = () => done({ stamp: 'two', hints: [] }); });
    await user.mouse(button('刷新建议'));
    approve.focus();
    read();
    await settle();
    assert.match(lapsed()?.textContent ?? '', /你的选择已失效/);
    assert.equal(lapsed()!.getAttribute('role'), 'alert');
    await user.tap('Enter');
    assert.deepEqual(sent, [], 'a new Enter approved the default instead of the choice');
    assert.equal(document.activeElement.getAttribute('aria-label'), '确认这个方案');
    assert.equal(asked.at(-1), undefined);
    await guard.key(approve, 'Enter');
    assert.deepEqual(sent, [['digest-3', undefined]], 'whoever goes back to the button agrees to the default');
    stamp = 'two';
  });
});

// PA1-B's acceptance: 5 of 5 such clicks approved what nobody had read.
test('a click that began on other content than it ends on agrees to nothing, and says so', async () => {
  const message = { id: 'm', sessionId: 's', senderId: 'claude', senderName: '主控', type: 'PLAN_APPROVAL_CARD', content: '', timestamp: 1 } as unknown as ChatMessage;
  const tasks = [{ id: 'a', title: '改说明', agentId: 'codex', agentName: 'codex', targetFiles: [], dependsOn: [] }];
  const plan = { planId: 'p', planMarkdown: '', revisionCount: 0, status: 'PENDING', proposedTasks: tasks } as unknown as PlanPayload;
  const did: string[] = [];
  let digest = 'one';
  apiClient.planCard = async () => git(digest);
  apiClient.approvePlan = async (_s: string, body: { shown?: string }) => { did.push('approve ' + body.shown); };
  apiClient.cancelPlan = async () => { did.push('cancel'); };
  useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 's', workspacePath: '/card/press' } });
  const user = new User();
  await mounted(React.createElement(PlanApprovalCard, { message, plan }), async () => {
    const button = (label: string) => document.body.querySelectorAll('button').find((b) => b.textContent.includes(label))!;
    const told = () => document.querySelector('[data-testid="plan-asked-again"]');
    const pressWhile = async (label: string, next: string) => {
      const btn = button(label);
      const b = btn.getBoundingClientRect();
      const x = b.left + b.width / 2, y = b.top + b.height / 2;
      document.body.dispatchEvent(new PageEvent('pointermove', { pointerType: 'mouse', clientX: 500, clientY: 500, screenX: 500, screenY: 500, buttons: 0 }));
      await guard.ready();
      btn.dispatchEvent(new PageEvent('pointermove', { pointerType: 'mouse', clientX: x, clientY: y, screenX: x, screenY: y, buttons: 0 }));
      btn.dispatchEvent(new PageEvent('pointerdown', { button: 0, pointerType: 'mouse', clientX: x, clientY: y, screenX: x, screenY: y, buttons: 1 }));
      btn.dispatchEvent(new PageEvent('mousedown', { detail: 1, button: 0, clientX: x, clientY: y }));
      await settle();
      digest = next;
      await folderLookup.ask(cardKey('/card/press', 's', plan, 'm'));
      await settle();
      btn.dispatchEvent(new PageEvent('pointerup', { button: 0, pointerType: 'mouse', clientX: x, clientY: y, screenX: x, screenY: y, buttons: 0 }));
      btn.dispatchEvent(new PageEvent('click', { detail: 1, button: 0, clientX: x, clientY: y }));
      await settle();
    };
    for (const label of ['确认方案', '取消']) {
      await pressWhile(label, label);
      assert.deepEqual(did, [], label);
      assert.match(told()?.textContent ?? '', /内容变了，请重新确认.*没有算数/);
    }
    await pressWhile('确认方案', digest);
    assert.deepEqual(did, ['approve 取消'], 'asked again, the same answer: the click counts');
    await user.mouse(button('取消'));
    assert.equal(did.at(-1), 'cancel');
  });
});

test('in the recovery list the second click of a double click never answers the question that the first one opened', async () => {
  const { RecoveryPanel } = await vite.ssrLoadModule('/src/components/RecoveryPanel.tsx');
  const row = { sessionId: 's', workspace: '/w', runId: 'r', goal: '改说明', phase: 'REVIEWED', revision: 3, expectedSha: 'a', reason: '等你确认',
    tasks: [], actions: ['publish', 'end'], targetKind: 'localFolder', shown: 'x' };
  const sent: string[] = [];
  apiClient.confirmRecovery = async (_s: string, _r: string, payload: { action: string }) => { sent.push(payload.action); return { ok: true, duplicate: false }; };
  apiClient.listRecoveries = async () => [row];
  useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 's', workspacePath: '/w' }, recoveries: [row], deliveries: [], recoveryError: null });
  const user = new User();
  await mounted(React.createElement(RecoveryPanel), async () => {
    const button = (label: string) => document.body.querySelectorAll('button').find((b) => b.textContent === label)!;
    for (const [first, second, action] of [['写回文件夹', '确认写回', 'publish'], ['保留现场并结束', '确认结束', 'end']]) {
      sent.length = 0;
      await user.mouse(button(first));
      await user.mouse(button(second), 2);
      assert.deepEqual(sent, [], second);
      await user.mouse(button(second));
      await settle();
      assert.deepEqual(sent, [action]);
      // Sent, and the row is back: the same double click opens nothing again.
      await user.mouse(button(first), 2);
      assert.equal(!!button(first), true);
    }
  });
});

test('any button that is disabled gives the focus to the nearest place with a name, also when it is enabled again at once', async () => {
  const at = async (change: (button: Element, fields: Element) => void | Promise<void>, named = true) => {
    const [place, fields, button] = [document.createElement('section'), document.createElement('fieldset'), document.createElement('button')];
    if (named) place.setAttribute('aria-label', 'place');
    fields.appendChild(button);
    place.appendChild(fields);
    document.body.appendChild(place);
    button.focus();
    await change(button as unknown as Element, fields as unknown as Element);
    await settle();
    const now = document.activeElement;
    const where = now === button ? 'button' : now === place ? 'place' : now.localName;
    document.body.removeChild(place);
    return where;
  };
  assert.equal(await at((button) => button.setAttribute('disabled', '')), 'place', 'disabled');
  assert.equal(await at((button) => { button.setAttribute('disabled', ''); button.removeAttribute('disabled'); }), 'place', 'disabled and enabled at once');
  assert.equal(await at((_, fields) => { fields.setAttribute('aria-label', 'fields'); fields.setAttribute('disabled', ''); }), 'place', 'its fieldset disabled: not the fieldset');
  assert.equal(await at((button) => button.setAttribute('disabled', ''), false), 'body', 'nothing around it has a name');
  assert.equal(await at((button) => button.setAttribute('title', 'x')), 'button', 'something else changed');
  const back = async (button: Element) => { button.setAttribute('disabled', ''); await settle(); button.removeAttribute('disabled'); await settle(); (button as HTMLElement).focus(); };
  assert.equal(await at(back), 'button', 'given back to it once it is on again: it stays');
  assert.equal(await at(async (button) => { await back(button); button.setAttribute('disabled', ''); }), 'place', 'and leaves again when it goes off again');
});

test('a field that is disabled while it sends is left alone: only buttons give up the focus', async () => {
  const input = document.createElement('input');
  document.body.appendChild(input);
  input.focus();
  input.setAttribute('disabled', '');
  await settle();
  assert.equal(document.activeElement === input, true);
  document.body.removeChild(input);
});

test('Tab goes on from the button that was left, also while it is off; not where a dialog has decided', async () => {
  const [place, before, button, dialog] = [document.createElement('section'), document.createElement('button'), document.createElement('button'), document.createElement('button')];
  place.setAttribute('aria-label', 'place');
  for (const el of [before, button]) place.appendChild(el);
  document.body.appendChild(place);
  document.body.appendChild(dialog);
  const leave = async (on: boolean) => {
    button.focus();
    button.setAttribute('disabled', '');
    await settle();
    if (on) button.removeAttribute('disabled');
    assert.equal(document.activeElement === place, true);
  };
  const user = new User();
  await leave(true);
  await user.down('Tab');
  assert.equal(document.activeElement === button, true, 'the browser moves on from the button');
  await leave(false);
  await user.down('Tab');
  const stands = document.activeElement;
  assert.deepEqual([stands.localName, stands.tabIndex, stands.nextSibling === button, stands.parentNode === place], ['span', -1, true, true], 'or from right before it');
  stands.dispatchEvent(new PageEvent('blur', { bubbles: false }));
  assert.equal(place.childNodes.length, 2, 'and nothing of it stays');
  button.removeAttribute('disabled');
  await leave(true);
  const decide = (e: PageEvent) => { e.preventDefault(); dialog.focus(); place.focus(); };
  window.addEventListener('keydown', decide as never, true);
  await user.down('Tab');
  window.removeEventListener('keydown', decide as never, true);
  assert.equal(document.activeElement === place, true, 'the dialog moved the focus itself');
  document.body.removeChild(place);
  document.body.removeChild(dialog);
});

test('while an item of the shop cannot be bought, the focus waits where Enter asks to buy nothing', async () => {
  const { ShopItemRow } = await vite.ssrLoadModule('/src/components/world/ShopItemRow.tsx');
  const item = { id: 'mug', name: '马克杯', category: 'furniture', price: 10, payer: 'member', description: '' };
  let asked = 0;
  const row = (inFlight: boolean) => React.createElement(ShopItemRow as React.FC<Record<string, unknown>>, { item, index: 0, current: true, tile: false, status: { kind: 'buyable' }, currency: '金币', flow: null, inFlight,
    onBuy: () => { asked += 1; }, onConfirm() {}, onCancel() {} });
  let show: (inFlight: boolean) => void = () => {};
  function Row() { const [off, setOff] = React.useState(false); show = setOff; return row(off); }
  const user = new User();
  await mounted(React.createElement(Row), async () => {
    const buy = document.querySelector('[data-testid="shop-buy"]')!;
    buy.focus();
    show(true);
    await settle();
    show(false);
    await settle();
    assert.equal(document.activeElement.getAttribute('aria-label'), '马克杯的操作');
    await user.tap('Enter');
    assert.equal(asked, 0);
    document.querySelector('[role="gridcell"]')!.focus();
    await user.tap('Enter');
    assert.equal(asked, 1, 'on the item itself Enter asks');
  });
});

test('a locked item: 买 is off, and why stands in the row, not only on hover', async () => {
  const { ShopItemRow } = await vite.ssrLoadModule('/src/components/world/ShopItemRow.tsx');
  const item = { id: 'room.lounge', name: '休息区升级', category: 'room', price: 900, payer: 'treasury', description: '' };
  let asked = 0;
  const user = new User();
  for (const tile of [false, true]) for (const [status, off] of [[{ kind: 'locked', requires: ['大开间'] }, true], [{ kind: 'insufficient', short: 5 }, false], [{ kind: 'buyable' }, false]] as const) {
    asked = 0;
    await mounted(React.createElement(ShopItemRow as React.FC<Record<string, unknown>>, { item, index: 0, current: true, tile, status, currency: '金币', flow: null, inFlight: false,
      onBuy: () => { asked += 1; }, onConfirm() {}, onCancel() {} }), async () => {
      const buy = document.querySelector('[data-testid="shop-buy"]')!;
      assert.deepEqual([buy.hasAttribute('disabled'), buy.getAttribute('aria-disabled')], [off, off ? 'true' : null], status.kind);
      document.querySelector('[role="gridcell"]')!.focus();
      await user.tap('Enter');
      assert.equal(asked, off ? 0 : 1, `${status.kind}: Enter on the item`);
      if (!off) return;
      const why = document.getElementById(buy.getAttribute('aria-describedby') ?? '');
      assert.equal(why?.textContent, '未解锁：先买「大开间」');
      assert.equal(why?.getAttribute('data-testid'), 'shop-item-state', 'in the row');
    });
  }
});

// AP1-R: the yes is for who does each task with which model, and the card says so.
const cardMessage = { id: 'm', sessionId: 's', senderId: 'claude', senderName: '主控', type: 'PLAN_APPROVAL_CARD', content: '', timestamp: 1 } as unknown as ChatMessage;
const cardPlan = { planId: 'p', planMarkdown: '', revisionCount: 0, status: 'PENDING',
  proposedTasks: ['a', 'b'].map((id) => ({ id, title: '任务' + id, agentId: 'codex', agentName: 'codex', targetFiles: [], dependsOn: [] })) } as unknown as PlanPayload;
const mini: LineupEntry = { agentId: 'codex', agentName: 'Codex', targetKind: 'cli', modelId: 'gpt-5-mini', tier: 'cheap' };
const pro: LineupEntry = { ...mini, modelId: 'gpt-5-pro', tier: 'flagship' };
const own: LineupEntry = { agentId: 'claude', agentName: '主控', targetKind: 'cli', ownDefault: true, onlyAlone: true };
const cardButton = (label: string) => document.body.querySelectorAll('button').find((b) => b.textContent.includes(label))!;
const isOff = (label: string) => cardButton(label).hasAttribute('disabled');

test('the card says who does each task with which model and who takes over; another list is told as news', async () => {
  let answer = { ...git('one'), routes: { a: [mini, own], b: [mini] } };
  const sent: unknown[] = [];
  apiClient.planCard = async () => answer;
  apiClient.approvePlan = async (_s: string, body: { shown?: string }) => { sent.push(body.shown); };
  const agent = (more: object) => ({ id: 'codex', name: 'codex', displayName: 'codex', kind: 'cli', installed: true, status: 'IDLE', executablePath: '/codex', taskModel: 'gpt-5-mini', ...more });
  const policy = useOfficeStore.getState().routingPolicy;
  useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 's', workspacePath: '/card/lineup' }, agents: [agent({})], routingPolicy: { ...policy, maxTokensPerModel: 100 } });
  await mounted(React.createElement(PlanApprovalCard, { message: cardMessage, plan: cardPlan }), async () => {
    const lists = () => document.body.querySelectorAll('[data-testid="lineup"]').map((n) => n.textContent);
    const news = () => document.querySelector('[data-testid="card-updated"]')?.textContent;
    assert.deepEqual(lists().map((t) => t.replace(/^执行：[^·]+· /, '')), [
      'gpt-5-mini（便宜档）后备 1 个，前一个在忙或不可用时依次接手；都不可用时会停下来问你主控 · 它自己的默认模型（用哪个由这个工具决定），只在没有别的成员时',
      'gpt-5-mini（便宜档）没有后备：在忙就等它，不可用时会停下来问你。',
    ]);
    assert.equal(news(), undefined, 'a card that is read for the first time has no news');
    // What the user can set or see change, each once; an answer of a model, which only uses something up, is none.
    let asked = 0;
    apiClient.planCard = async () => { asked += 1; return answer; };
    for (const [more, times] of [
      [{ quota: { modelId: 'x', usedTokens: 20 } }, 0], [{ taskModel: 'gpt-5-pro' }, 1], [{ taskModel: 'gpt-5-pro', installed: false }, 1],
      [{ taskModel: 'gpt-5-pro' }, 1], [{ taskModel: 'gpt-5-pro', quota: { modelId: 'x', usedTokens: 100 } }, 1],
    ] as const) {
      asked = 0;
      useOfficeStore.setState({ agents: [agent(more)] });
      await settle();
      assert.equal(asked, times, JSON.stringify(more));
    }
    answer = { ...git('two'), routes: { a: [pro, own], b: [mini] } };
    useOfficeStore.setState({ agents: [agent({ taskModel: 'o3' })] });
    await settle();
    assert.match(lists()[0], /gpt-5-pro（旗舰档）/);
    assert.match(news() ?? '', /^设置变了，卡片已更新。谁来做或用什么模型和刚才不一样了：任务a。请看过现在的内容再确认。$/);
    assert.equal((document.querySelector('[data-testid="card-updated"]') as unknown as HTMLElement).parentElement!.getAttribute('role'), 'status', 'read out');
    assert.equal(document.querySelector('[data-testid="card-updated"]')!.querySelectorAll('svg').length, 1, 'marked by a shape, not only by a colour');
    await guard.click(cardButton('确认方案'));
    assert.deepEqual(sent, ['two']);
  });
  useOfficeStore.setState({ agents: [], routingPolicy: policy });
});

test('where nobody can do a task the button is off with the reason, and comes back with somebody who can', async () => {
  let answer = { ...git('none'), routes: { a: [] as LineupEntry[], b: [mini] } };
  const sent: unknown[] = [];
  apiClient.planCard = async () => answer;
  apiClient.approvePlan = async (_s: string, body: { shown?: string }) => { sent.push(body.shown); };
  useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 's', workspacePath: '/card/nobody' }, agents: [] });
  await mounted(React.createElement(PlanApprovalCard, { message: cardMessage, plan: cardPlan }), async () => {
    const reason = () => document.querySelector('[data-testid="plan-nobody"]');
    assert.equal(isOff('确认方案'), true);
    assert.match(reason()?.textContent ?? '', /^还不能确认：现在没有成员和模型能做 任务a。/);
    assert.equal(reason()!.querySelectorAll('svg').length, 1, 'marked by a shape');
    assert.equal(cardButton('确认方案').getAttribute('aria-describedby'), reason()!.getAttribute('id'));
    assert.equal(isOff('提出修改意见'), false);
    await new User().mouse(cardButton('确认方案'));
    assert.deepEqual(sent, []);
    answer = { ...git('some'), routes: { a: [mini], b: [mini] } };
    useOfficeStore.setState({ agents: [{ id: 'codex', name: 'codex', displayName: 'codex', kind: 'cli', installed: true, status: 'IDLE', executablePath: '/codex', taskModel: 'x' }] });
    await settle();
    assert.equal(reason() === null, true);
    assert.equal(isOff('确认方案'), false);
    await guard.click(cardButton('确认方案'));
    assert.deepEqual(sent, ['some']);
  });
  useOfficeStore.setState({ agents: [] });
});

test('without an answer of the kernel the yes says that it saw nothing; it makes no digest up', async () => {
  const sent: unknown[] = [];
  apiClient.planCard = async () => { throw kernelHttpError(500, {}, ''); };
  apiClient.approvePlan = async (_s: string, body: object) => { sent.push(body); throw kernelHttpError(409, { code: 'SHOWN_MISSING', error: '没有带上' }, ''); };
  useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 's', workspacePath: '/card/unknown' }, messages: [cardMessage] });
  await mounted(React.createElement(PlanApprovalCard, { message: cardMessage, plan: cardPlan }), async () => {
    await guard.click(cardButton('确认方案'));
    await settle();
    assert.equal(sent.length, 1);
    assert.equal((sent[0] as { shown?: string }).shown, undefined);
    const told = document.querySelector('[data-testid="plan-asked-again"]')!;
    assert.match(told.textContent, /没有核对到你看到的内容/);
    assert.equal(told.querySelectorAll('svg').length, 1, 'the notice has its mark');
  });
});

// The last tests of this file: from here on there is a session, and with it a version to wait for.
test('until the kernel has said its version the button is off with the reason beside it, and no click is kept for later', async () => {
  const { kernelVersion, setKernelSession } = await vite.ssrLoadModule('/src/api/session.ts');
  const { KernelStatusBanner } = await vite.ssrLoadModule('/src/components/KernelStatusBanner.tsx');
  const { RecoveryPanel } = await vite.ssrLoadModule('/src/components/RecoveryPanel.tsx');
  const { PROTOCOL_VERSION } = await vite.ssrLoadModule('@agent-office/shared');
  setKernelSession('x'.repeat(43));
  let answer: (version: number | Error) => void = () => {};
  let questions = 0;
  const original = globalThis.fetch;
  globalThis.fetch = ((path: string) => {
    assert.equal(path, '/api/health');
    questions += 1;
    return new Promise((done, fail) => { answer = (v) => (v instanceof Error ? fail(v) : done(Response.json({ ok: true, protocolVersion: v }))); });
  }) as typeof fetch;
  const sent: string[] = [];
  apiClient.planCard = async () => git('d');
  apiClient.approvePlan = async () => { sent.push('approve'); };
  apiClient.confirmRecovery = async () => { sent.push('recover'); return { ok: true }; };
  const row = { sessionId: 's', workspace: '/card/version', runId: 'r', goal: '改说明', phase: 'REVIEWED', revision: 1, expectedSha: 'a', reason: '', tasks: [], actions: ['publish'] };
  apiClient.listRecoveries = async () => [row];
  useOfficeStore.setState({ wsStatus: 'connected', activeSession: { id: 's', workspacePath: '/card/version' }, recoveries: [row], deliveries: [], recoveryError: null, recoveryLoading: false, recoveryPending: null });
  const user = new User();
  const gates = () => document.body.querySelectorAll('[data-testid="kernel-gate"]');
  const banner = () => document.body.querySelectorAll('[data-testid="other-kernel"]').length;
  try {
    kernelVersion.forget();
    const page = React.createElement('div', null, React.createElement(PlanApprovalCard, { message: cardMessage, plan: cardPlan }), React.createElement(RecoveryPanel));
    await mounted(React.createElement('div', null, page, React.createElement(KernelStatusBanner)), async () => {
      const both = (off: boolean, when: string) => assert.deepEqual([isOff('确认方案'), isOff('合入候选提交')], [off, off], when);
      const says = async (text: RegExp, when: string) => {
        await settle();
        both(true, when);
        assert.deepEqual(gates().map((g) => [text.test(g.textContent), g.querySelectorAll('svg').length]), [[true, 1], [true, 1]], when);
        const described = cardButton('确认方案').getAttribute('aria-describedby');
        assert.match(document.querySelector(`[id="${described}"]`)?.textContent ?? '', text, when + ': read out with the button');
      };
      const clicks = async () => {
        await user.mouse(cardButton('确认方案'));
        await user.mouse(cardButton('合入候选提交'));
        cardButton('确认方案').focus();
        await user.tap('Enter');
      };
      await says(/还没有读到本地服务的版本/, 'not asked yet');
      await clicks();
      void kernelVersion.matches().catch(() => {});
      await says(/正在核对.*按钮能用以后请再按一次/, 'asked');
      await clicks();
      // The mouse is down while the button is off and comes up when it is back.
      await user.mouseDown(cardButton('确认方案'));
      answer(PROTOCOL_VERSION);
      await settle();
      await user.mouseUp(cardButton('确认方案'));
      await settle();
      both(false, 'answered');
      assert.deepEqual([gates().length, banner(), sent], [0, 0, []], 'nothing pressed before the answer is sent after it');
      await guard.click(cardButton('确认方案'));
      assert.deepEqual(sent, ['approve'], 'a click of its own is');

      kernelVersion.forget();
      await says(/还没有读到本地服务的版本/, 'the connection is gone');
      questions = 0;
      await user.mouse(cardButton('重新核对'));
      await says(/正在核对/, 'asked by hand');
      assert.equal(questions, 1);
      answer(new TypeError('fetch failed'));
      await says(/还没有读到本地服务的版本/, 'no answer');
      await user.mouse(cardButton('重新核对'));
      answer(PROTOCOL_VERSION - 1);
      await settle();
      both(true, 'another version');
      assert.deepEqual([gates().length, banner()], [0, 3], 'told on the card, in the list and at the top of the window');
      assert.deepEqual(sent, ['approve']);
    });
  } finally {
    globalThis.fetch = original;
  }
});

test('a kernel that never says its version is not waited for without end', async (t) => {
  const { kernelVersion, VERSION_LIMIT_MS } = await vite.ssrLoadModule('/src/api/session.ts');
  assert.ok(VERSION_LIMIT_MS <= 15_000);
  const limits: number[] = [];
  const gone = new AbortController();
  t.mock.method(AbortSignal, 'timeout', (ms: number) => { limits.push(ms); return gone.signal; });
  const original = globalThis.fetch;
  globalThis.fetch = ((_path: string, init: RequestInit) => new Promise((_done, fail) => {
    init.signal!.addEventListener('abort', () => fail(new DOMException('no answer', 'TimeoutError')));
  })) as typeof fetch;
  try {
    kernelVersion.forget();
    const question = kernelVersion.matches().then(() => 'answered', () => 'no answer');
    assert.equal(kernelVersion.state(), 'asking');
    gone.abort();
    assert.deepEqual([await question, kernelVersion.state(), limits], ['no answer', 'unread', [VERSION_LIMIT_MS]]);
  } finally {
    globalThis.fetch = original;
  }
});
