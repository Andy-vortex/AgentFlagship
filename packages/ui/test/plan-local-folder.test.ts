// PA1: the plan card tells what approving means when the project is a local folder. The real card is rendered to
// HTML in this process, with the kernel's answer (GET /api/sessions/{id}/plan/{planId}/card) put in place of the request.
// Keys on the card, mounted: plan-card-page.test.ts; in a real browser: scripts/verify-delivery-browser.py.
import assert from 'node:assert/strict';
import { after, beforeEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { join } from 'node:path';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import type { ChatMessage, LocalProject, LocalWriteBack, PlanPayload } from '@agent-office/shared';
import { ASK_LIMIT_MS, createFolderLookup, folderName, type FolderFacts } from '../src/utils/localFolderProject.ts';
import { installFakeClock } from './fixtures/fakeClock.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
const memory = new Map<string, string>();
Object.defineProperty(globalThis, 'localStorage', {
  configurable: true, writable: true,
  value: { getItem: (k: string) => memory.get(k) ?? null, setItem: (k: string, v: string) => { memory.set(k, String(v)); }, removeItem: (k: string) => { memory.delete(k); }, clear: () => memory.clear() },
});
const { createServer } = await import(pathToFileURL(join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null },
  optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());
const { PlanApprovalCard } = await vite.ssrLoadModule('/src/components/PlanCards.tsx');
const { ApproveButton, FolderNotice } = await vite.ssrLoadModule('/src/components/PlanApproval.tsx');
const { cardKey, folderLookup } = await vite.ssrLoadModule('/src/store/folderLookup.ts');
const { apiClient } = await vite.ssrLoadModule('/src/api/client.ts');
const { useOfficeStore } = await vite.ssrLoadModule('/src/store/useOfficeStore.ts');
const { useLocalFolders } = await vite.ssrLoadModule('/src/localFolder/index.ts');
/** A server render reads the store's initial state, so that is the one to change. */
const inStore = (state: object) => Object.assign(useOfficeStore.getInitialState(), state);

const answer = (kind: FolderFacts['kind'], path?: string, writeBack: LocalWriteBack = 'yes', fileSystem: string | null = null) =>
  ({ kind, project: path ? { id: 'p', path } : null, volume: { writeBack, fileSystem } }) as FolderFacts;
/** The question the card of `plan()` in `workspace` asks. */
const key = (workspace: string) => cardKey(workspace, 's', { planId: 'plan-1', revisionCount: 0 }, 'm');

const plan = (over: Partial<PlanPayload> = {}) => ({
  planId: 'plan-1', planMarkdown: '', revisionCount: 0, status: 'PENDING',
  proposedTasks: [{ id: 'a', title: '改说明', agentId: 'codex', agentName: 'codex', targetFiles: ['说明.txt'], dependsOn: [] }], ...over,
}) as unknown as PlanPayload;

/** The card of a session in `workspace` with what is known of that folder now. */
function shown(workspace: string, over: Partial<PlanPayload> = {}): string {
  inStore({ activeSession: { id: 's', workspacePath: workspace } });
  const message = { id: 'm', sessionId: 's', senderId: 'claude', senderName: '主控', type: 'PLAN_APPROVAL_CARD', content: '', timestamp: 1 } as unknown as ChatMessage;
  return renderToStaticMarkup(React.createElement(PlanApprovalCard, { message, plan: plan(over) }));
}
/** The same, after the kernel said what that folder is. */
async function card(workspace: string, inspection: FolderFacts, over: Partial<PlanPayload> = {}): Promise<string> {
  apiClient.planCard = async (...which: string[]) => { assert.deepEqual(which.slice(0, 3), ['s', 'plan-1', 'm']); return inspection; };
  await folderLookup.ask(key(workspace));
  return shown(workspace, over);
}

/** The notice's element, from its opening tag to the row of buttons, and its words. */
function notice(html: string) {
  const [, tag, id] = /(<div id="([^"]+)" role="note"[^>]*>)/.exec(html) ?? [];
  if (!tag) return null;
  const inner = html.slice(html.indexOf(tag) + tag.length, html.indexOf('<button', html.indexOf(tag)));
  return { id, inner, text: inner.replace(/<[^>]+>/g, '').replace(/\s+/g, ' ').trim() };
}
const words = (html: string) => html.replace(/<[^>]+>/g, ' ').replace(/\s+/g, ' ');
const UNKNOWN = '没能确认这个项目是不是本地文件夹。 如果是，确认后，成员做完并通过验收的改动会直接写进你的文件夹，不会再问你一次。';
const approve = (html: string) => /<button[^>]*>(?:(?!<\/button>).)*确认方案，立即派发/.exec(html)?.[0].match(/<button[^>]*>/g)?.at(-1) ?? '';

beforeEach(() => inStore({ activeSession: null, sessions: [] }));

test('a local folder: the card says what approving does, word for word, with the folder\'s name', async () => {
  const html = await card('C:\\资料\\读书笔记', answer('localFolder', 'C:\\资料\\读书笔记'));
  assert.equal(notice(html)?.text,
    '确认后，成员做完并通过验收的改动会直接写进你的文件夹“读书笔记”，不会再问你一次。'
    + '被改掉或删掉的文件会先在这台电脑上存一份，写完后可以在交付回执里撤销（只保留最近 20 次、30 天内的）。 '
    + '你在这期间自己改过的文件不会被盖掉：成员也改了同一个时，这次一个文件都不写，先停下来问你。 '
    + '成果里有不能写回的内容时（例如链接、名字像密钥的新文件），这一次整次不写。 '
    + '这一轮中途断过、你点了继续的，写之前也会再问你。');
});

test('screen readers: the approve button is described by the notice, which stands before it', async () => {
  const html = await card('/home/a/notes', answer('localFolder', '/home/a/notes'));
  const { id } = notice(html)!;
  assert.match(approve(html), new RegExp(`aria-describedby="${id}"`));
  assert.ok(html.indexOf(`id="${id}"`) < html.indexOf('确认方案，立即派发'));
});

test('a disk that cannot be written back to: never says the changes go into the folder, says where they are', async () => {
  const html = await card('/usb/notes', answer('localFolder', '/usb/notes', 'no', 'exFAT'));
  assert.equal(notice(html)?.text,
    '你的文件夹“notes”所在的磁盘（exFAT 格式）不支持安全写回：确认后成员照样会做，但改动写不回去，你的文件夹保持原样。'
    + '成果留在本软件里：在成员交付的“看过程”里点“看改动”，可以逐个文件看改了什么（太长的只显示开头，图片等看不到内容），要用得自己抄过去。'
    + '想让改动直接进文件夹，建议先换成电脑自带磁盘上的文件夹，再重新派工。');
  assert.doesNotMatch(notice(await card('/usb/notes', answer('localFolder', '/usb/notes', 'no')))!.text, /格式|null/);
  assert.doesNotMatch(approve(html), /disabled=""/);
});

test('a disk nobody knows about: the full notice and what happens when it cannot take the changes', async () => {
  const known = notice(await card('/a/notes', answer('localFolder', '/a/notes', 'yes')))!.text;
  const unknown = notice(await card('/a/notes', answer('localFolder', '/a/notes', 'unknown')))!.text;
  const extra = '还不知道这个文件夹所在的磁盘支不支持安全写回。如果不支持，这一次整次不写，你的文件夹保持原样。'
    + '成果留在本软件里：在成员交付的“看过程”里点“看改动”，可以逐个文件看改了什么（太长的只显示开头，图片等看不到内容），要用得自己抄过去。';
  assert.equal(unknown.replace(extra, ''), known);
  assert.notEqual(unknown, known);
  // A kernel that says nothing about the disk is not a kernel that says yes.
  assert.equal(notice(await card('/a/notes', { ...answer('localFolder', '/a/notes'), volume: undefined } as unknown as FolderFacts))!.text, unknown);
});

test('no word of the program\'s inside in any of the texts', async () => {
  for (const writeBack of ['yes', 'no', 'unknown'] as const) {
    assert.doesNotMatch(notice(await card('/a/notes', answer('localFolder', '/a/notes', writeBack)))!.text, /内部副本|内核|journal|\brun\b/i);
  }
});

test('while the kernel is asked: the approve button cannot be pressed and a status line says why', () => {
  const html = shown('/never/asked');
  assert.match(html, /<div role="status"><p id="([^"]+)"[^>]*>正在确认这个项目的类型<\/p><\/div>/);
  const id = /<p id="([^"]+)" data-testid="local-folder-asking"/.exec(html)![1];
  assert.match(approve(html), /disabled=""/);
  assert.match(approve(html), new RegExp(`aria-describedby="${id}"`));
  // Asking for another plan writes nothing and does not wait.
  assert.doesNotMatch(shown('/never/asked', { proposedTasks: [] }), /正在确认这个项目的类型/);
  assert.doesNotMatch(shown('/never/asked', { proposedTasks: [] }), /<button[^>]*disabled=""[^>]*>(?:(?!<\/button>).)*重新想一次/);
});

test('when nobody could tell: the careful notice, another try, and the button can be pressed', async () => {
  apiClient.planCard = () => Promise.reject(new Error('500'));
  await folderLookup.ask(key('/fails'));
  for (const html of [shown('/fails'), await card('/unplugged', answer('unsupported')), shown('')]) {
    assert.ok(words(html).includes(UNKNOWN), words(html));
    const id = /<div id="([^"]+)" data-testid="local-folder-unknown"/.exec(html)![1];
    assert.match(approve(html), new RegExp(`aria-describedby="${id}"`));
    assert.doesNotMatch(approve(html), /disabled=""/);
  }
  assert.match(shown('/fails'), /<button[^>]*>重试<\/button>/);
  // Without a workspace there is nothing to ask again.
  assert.doesNotMatch(shown(''), />重试</);
});

test('a Git project and a folder nobody registered: no notice, nothing to describe, the button can be pressed', async () => {
  for (const [folder, inspection] of [['/git', answer('git')], ['/plain', answer('localFolder')]] as const) {
    const html = await card(folder, inspection);
    assert.notEqual(approve(html), '', folder);
    assert.equal(notice(html), null, folder);
    assert.doesNotMatch(html, /没能确认|正在确认/, folder);
    assert.doesNotMatch(approve(html), /aria-describedby|disabled=""/, folder);
  }
});

test('only a card that waits for the yes tells it: not an approved one, not one without tasks', async () => {
  const local = answer('localFolder', '/home/a/notes');
  assert.equal(notice(await card('/home/a/notes', local, { status: 'APPROVED' })), null);
  const empty = await card('/home/a/notes', local, { proposedTasks: [] });
  assert.match(empty, /重新想一次/);
  assert.equal(notice(empty), null);
});

test('a long name and special characters: shown whole, wrapped, escaped, with the path as its title', async () => {
  const name = '很长的名字'.repeat(40) + ' <b>&"a"<i>';
  const html = await card('/home/a/' + name, answer('localFolder', '/home/a/' + name));
  const { inner } = notice(html)!;
  const escaped = name.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;').replaceAll('"', '&quot;');
  assert.ok(inner.includes(`<bdi title="/home/a/${escaped}">${escaped}</bdi>`), inner);
  assert.match(inner, /class="min-w-0 [^"]*\[overflow-wrap:anywhere\]/);
});

test('the name is the last part of the path, by the rules of its own system', () => {
  assert.equal(folderName('C:\\Users\\a\\我的 资料\\'), '我的 资料');
  assert.equal(folderName('\\\\server\\share\\稿子'), '稿子');
  assert.equal(folderName('/home/a/x\\y'), 'x\\y');
  assert.equal(folderName('D:\\'), 'D:\\');
  assert.equal(folderName('/'), '/');
});

test('every question starts over: asking, then the latest answer only, told to the cards', async () => {
  const replies: Array<(reply: FolderFacts | Error) => void> = [];
  const lookup = createFolderLookup(() => new Promise((resolve, reject) => {
    replies.push(reply => (reply instanceof Error ? reject(reply) : resolve(reply)));
  }));
  const states: string[] = [];
  lookup.subscribe(() => states.push(lookup.get('/x').state));
  assert.equal(lookup.get('/x').state, 'asking');
  const first = lookup.ask('/x');
  const second = lookup.ask('/x');
  replies[1](answer('localFolder', '/real/x', 'no', 'exFAT'));
  await second;
  replies[0](answer('git'));
  await first;
  assert.deepEqual(lookup.get('/x'), { state: 'local', id: 'p', path: '/real/x', writeBack: 'no', fileSystem: 'exFAT' });
  const third = lookup.ask('/x');
  assert.equal(lookup.get('/x').state, 'asking');
  replies[2](new Error('offline'));
  await third;
  assert.deepEqual(states, ['asking', 'asking', 'local', 'asking', 'failed']);
});

test('a kernel that does not answer in time counts as failed', async () => {
  const clock = installFakeClock();
  try {
    let aborted = false;
    const lookup = createFolderLookup((_path, signal) => new Promise((resolve, reject) => {
      // Nobody waits for this one: without the limit the late answer would count, and the test would say so.
      const late = setTimeout(() => resolve(answer('git')), ASK_LIMIT_MS + 5_000);
      signal.addEventListener('abort', () => { aborted = true; clearTimeout(late); reject(signal.reason); });
    }), ASK_LIMIT_MS);
    const pending = lookup.ask('/x');
    await clock.advance(ASK_LIMIT_MS - 1);
    assert.equal(lookup.get('/x').state, 'asking');
    await clock.advance(1);
    assert.equal(aborted, true);
    assert.equal(lookup.get('/x').state, 'failed');
    await pending;
    await clock.advance(10_000);
    assert.equal(lookup.get('/x').state, 'failed');
  } finally {
    clock.restore();
  }
});

test('a card on screen is asked again when a local folder project changes, through the office event', async () => {
  const asked: string[] = [];
  let reply = answer('localFolder');
  apiClient.planCard = async (session: string) => { asked.push(session); return reply; };
  const changed = async (id: string, path: string) => {
    useOfficeStore.getState().handleWsEvent({ type: 'LOCAL_PROJECT_UPDATED', id, project: null });
    const now = folderLookup.get(key(path)).state;
    await new Promise(setImmediate);
    return now;
  };
  const leave = folderLookup.watch(key('/on/screen'));
  await folderLookup.ask(key('/on/screen'));
  assert.equal(folderLookup.get(key('/on/screen')).state, 'other');
  // Registered while the card is there: the button waits, then the notice is there.
  reply = answer('localFolder', '/on/screen');
  assert.equal(await changed('p', '/on/screen'), 'asking');
  assert.match(notice(shown('/on/screen'))!.text, /直接写进你的文件夹“screen”/);
  // Another project's news does not concern it; its own does.
  assert.equal(await changed('another', '/on/screen'), 'local');
  assert.equal(asked.length, 2);
  reply = answer('localFolder');
  await changed('p', '/on/screen');
  assert.equal(folderLookup.get(key('/on/screen')).state, 'other');
  leave();
  // Nobody looks any more: not asked, and the next card does not start from an old answer.
  await changed('p', '/on/screen');
  assert.deepEqual([asked.length, folderLookup.get(key('/on/screen')).state], [3, 'asking']);
});

test('an import elsewhere: how far it is does not ask again for a Git project, its end does', async () => {
  let asked = 0;
  apiClient.planCard = async () => { asked += 1; return answer('git'); };
  const news = (id: string, progress: object | null) =>
    useOfficeStore.getState().handleWsEvent({ type: 'LOCAL_PROJECT_UPDATED', id, project: { id, path: '/else', progress } as unknown as LocalProject });
  const leave = folderLookup.watch(key('/git/card'));
  await folderLookup.ask(key('/git/card'));
  const states: string[] = [];
  const quiet = folderLookup.subscribe(() => states.push(folderLookup.get(key('/git/card')).state));
  for (let files = 0; files < 5; files++) news('elsewhere', { files, bytes: 0 });
  await new Promise(setImmediate);
  assert.deepEqual([asked, states], [1, []], 'the button stays as it is');
  assert.equal(useLocalFolders.getState().projects.elsewhere?.progress?.files, 4, 'the import panel hears each of them');
  news('elsewhere', null);
  await new Promise(setImmediate);
  assert.deepEqual([asked, states], [2, ['asking', 'other']], 'it may be this very folder that is a project now');
  // A folder that is a project itself is asked about as before.
  apiClient.planCard = async () => { asked += 1; return answer('localFolder', '/git/card'); };
  await folderLookup.ask(key('/git/card'));
  news('p', { files: 1, bytes: 0 });
  assert.equal(asked, 4);
  await new Promise(setImmediate);
  quiet();
  leave();
});

test('the digest of the answer is kept with it whatever the folder is, and goes with the next question', async () => {
  const lookup = createFolderLookup(async (workspace) => ({ ...answer(workspace === '/gone' ? 'unsupported' : 'git'), digest: 'd' + workspace, cost: { workerConcurrency: 5 } }));
  await lookup.ask('/git');
  await lookup.ask('/gone');
  assert.deepEqual(lookup.get('/git'), { state: 'other', shown: 'd/git', concurrency: 5 });
  assert.deepEqual(lookup.get('/gone'), { state: 'failed', shown: 'd/gone', concurrency: 5 });
  const again = lookup.ask('/git');
  assert.equal(lookup.get('/git').shown, undefined, 'an old digest is no answer to a new question');
  await again;
});

test('typing 确认方案 sends what the one card that waits shows; with two cards, or before its answer, nothing', async () => {
  const sent: Array<{ content: string; shown?: string }> = [];
  apiClient.sendMessage = async (_session: string, payload: { content: string }) => { sent.push(payload); };
  apiClient.planCard = async () => ({ ...answer('git'), digest: 'seen' });
  const message = (id: string, status: string) => ({ id, sessionId: 's', type: 'PLAN_APPROVAL_CARD', planPayload: plan({ status } as Partial<PlanPayload>) });
  const type = async (...messages: object[]) => {
    useOfficeStore.setState({ activeSession: { id: 's', workspacePath: '/typed' }, messages });
    await useOfficeStore.getState().sendMessage({ content: '确认方案' });
    return sent.at(-1)!.shown;
  };
  assert.equal(await type(message('m', 'PENDING')), undefined);
  const leave = folderLookup.watch(key('/typed'));
  await folderLookup.ask(key('/typed'));
  assert.equal(await type(message('old', 'APPROVED'), message('m', 'PENDING')), 'seen');
  assert.equal(await type(message('m', 'PENDING'), message('m2', 'PENDING')), undefined);
  assert.equal(await type(message('m', 'APPROVED')), undefined);
  leave();
});

test('the retry button asks again', () => {
  let asked = 0;
  const button = (state: string) => {
    let found: { props: { onClick: () => void } } | undefined;
    const Probe = () => {
      const tree = FolderNotice({ id: 'n', folder: { state }, onRetry: () => { asked += 1; } });
      const walk = (node: any): void => {
        if (Array.isArray(node)) return node.forEach(walk);
        if (node?.type === 'button') found = node;
        if (node?.props) walk(node.props.children);
      };
      walk(tree);
      return tree;
    };
    renderToStaticMarkup(React.createElement(Probe));
    return found;
  };
  button('failed')!.props.onClick();
  assert.equal(asked, 1);
  assert.deepEqual([button('asking'), button('other')], [undefined, undefined]);
});

test('the approve button never takes the focus by itself', () => {
  const html = renderToStaticMarkup(React.createElement(ApproveButton, {
    label: '确认方案，立即派发', ready: true, disabled: false, onApprove: () => {},
  }));
  assert.match(html, /^<button type="button"/);
  assert.doesNotMatch(html, /autofocus/i);
  assert.match(html, /data-agrees-to="plan-approve"/);
});
