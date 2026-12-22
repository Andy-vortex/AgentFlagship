// PA1: the plan card tells what approving means when the project is a local folder. The real card is rendered to
// HTML in this process, with the kernel's answer (POST /api/local-projects/inspect) put in place of the request.
// That a held key does not press the button in a real browser is checked in scripts/verify-delivery-browser.py.
import assert from 'node:assert/strict';
import { after, beforeEach, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { join } from 'node:path';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import type { ChatMessage, LocalFolderInspection, LocalProject, PlanPayload } from '@agent-office/shared';
import { createFolderLookup, folderName, registeredFolder } from '../src/utils/localFolderProject.ts';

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
const { ApproveButton, folderLookup } = await vite.ssrLoadModule('/src/components/PlanApproval.tsx');
const { apiClient } = await vite.ssrLoadModule('/src/api/client.ts');
const { useOfficeStore } = await vite.ssrLoadModule('/src/store/useOfficeStore.ts');
/** A server render reads the store's initial state, so that is the one to change. */
const inStore = (state: object) => Object.assign(useOfficeStore.getInitialState(), state);

const answer = (kind: LocalFolderInspection['kind'], path?: string) =>
  ({ kind, reason: null, project: path ? { id: 'p', path } as LocalProject : null }) as LocalFolderInspection;

const plan = (over: Partial<PlanPayload> = {}) => ({
  planId: 'plan-1', planMarkdown: '', revisionCount: 0, status: 'PENDING',
  proposedTasks: [{ id: 'a', title: '改说明', agentId: 'codex', agentName: 'codex', targetFiles: ['说明.txt'], dependsOn: [] }], ...over,
}) as unknown as PlanPayload;

/** The card of a session in `workspace`, after the kernel said what that folder is. */
async function card(workspace: string, inspection: LocalFolderInspection, over: Partial<PlanPayload> = {}): Promise<string> {
  apiClient.inspectLocalFolder = async (path: string) => { assert.equal(path, workspace); return inspection; };
  inStore({ activeSession: { id: 's', workspacePath: workspace } });
  await folderLookup.refresh(workspace);
  const message = { id: 'm', sessionId: 's', senderId: 'claude', senderName: '主控', type: 'PLAN_APPROVAL_CARD', content: '', timestamp: 1 } as unknown as ChatMessage;
  return renderToStaticMarkup(React.createElement(PlanApprovalCard, { message, plan: plan(over) }));
}

/** The notice's element, from its opening tag to the row of buttons, and its words. */
function notice(html: string) {
  const [, tag, id] = /(<div id="([^"]+)" role="note"[^>]*>)/.exec(html) ?? [];
  if (!tag) return null;
  const inner = html.slice(html.indexOf(tag) + tag.length, html.indexOf('<button', html.indexOf(tag)));
  return { id, inner, text: inner.replace(/<[^>]+>/g, '').replace(/\s+/g, ' ').trim() };
}
const approve = (html: string) => /<button[^>]*>(?:(?!<\/button>).)*确认方案，立即派发/.exec(html)?.[0].match(/<button[^>]*>/g)?.at(-1) ?? '';

beforeEach(() => inStore({ activeSession: null, sessions: [] }));

test('a local folder: the card says what approving does, word for word, with the folder\'s name', async () => {
  const html = await card('C:\\资料\\读书笔记', answer('localFolder', 'C:\\资料\\读书笔记'));
  assert.equal(notice(html)?.text,
    '确认后，成员做完并通过验收的改动会直接写进你的文件夹“读书笔记”，不会再问你一次。'
    + '被改掉或删掉的文件会先在这台电脑上存一份，写完后可以在交付回执里撤销（只保留最近 20 次、30 天内的）。 '
    + '你在这期间自己改过的文件不会被盖掉：成员也改了同一个时，这次一个文件都不写，先停下来问你。 '
    + '这一轮中途断过、你点了继续的，写之前也会再问你。');
  assert.doesNotMatch(notice(html)!.text, /内部副本|内核|journal|\brun\b/i);
});

test('screen readers: the approve button is described by the notice, which stands before it', async () => {
  const html = await card('/home/a/notes', answer('localFolder', '/home/a/notes'));
  const { id } = notice(html)!;
  assert.match(approve(html), new RegExp(`aria-describedby="${id}"`));
  assert.ok(html.indexOf(`id="${id}"`) < html.indexOf('确认方案，立即派发'));
});

test('a Git project, a folder nobody registered and an unknown one: no notice, nothing to describe', async () => {
  for (const [folder, inspection] of [['/git', answer('git')], ['/plain', answer('localFolder')], ['/gone', answer('unsupported')]] as const) {
    const html = await card(folder, inspection);
    assert.notEqual(approve(html), '', folder);
    assert.equal(notice(html), null, folder);
    assert.doesNotMatch(approve(html), /aria-describedby/, folder);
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

test('the kernel\'s answer: a failed question keeps the last one, a changed one tells the cards', async () => {
  assert.equal(registeredFolder({ ...answer('git'), project: { path: '/x' } as LocalProject }), null);
  let reply: () => Promise<LocalFolderInspection> = async () => answer('localFolder', '/real/x');
  const lookup = createFolderLookup(() => reply());
  let told = 0;
  const stop = lookup.subscribe(() => { told += 1; });
  assert.equal(lookup.get('/x'), undefined);
  await lookup.refresh('/x');
  reply = () => Promise.reject(new Error('offline'));
  await lookup.refresh('/x');
  assert.deepEqual([lookup.get('/x'), told], ['/real/x', 1]);
  reply = async () => answer('git');
  await lookup.refresh('/x');
  assert.deepEqual([lookup.get('/x'), told], [null, 2]);
  stop();
});

test('the approve button never takes the focus by itself and ignores a key that is held down', () => {
  let approved = 0;
  const { props } = ApproveButton({ label: '确认方案，立即派发', ready: true, disabled: false, onApprove: () => { approved += 1; } });
  const press = (key: string, repeat: boolean) => {
    let stopped = false;
    props.onKeyDown({ key, repeat, preventDefault: () => { stopped = true; } });
    return stopped;
  };
  assert.deepEqual([props.type, props.autoFocus], ['button', undefined]);
  assert.deepEqual([press('Enter', true), press(' ', true)], [true, true]);
  assert.deepEqual([press('Enter', false), press(' ', false), press('Tab', true)], [false, false, false]);
  props.onClick();
  assert.equal(approved, 1);
});
