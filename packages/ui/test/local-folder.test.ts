import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import type { LocalFolderInspection, LocalLeftOutList, LocalProject, LocalProjectReport } from '@agent-office/shared';
import type { LocalFolderApi } from '../src/localFolder/api.ts';
import {
  ASK_TITLE, CONSENT_TITLE, askLines, canRaiseLimit, consentLines, folderStep, ignoreRuleFor, leftOutSections, noteLines, progressShare, progressText,
  projectAt, reportChange, sizeText, summaryText, textHash,
} from '../src/localFolder/model.ts';
import { createLocalFolderStore } from '../src/localFolder/store.ts';

const MIB = 1024 * 1024;

function project(over: Partial<LocalProject> = {}): LocalProject {
  return {
    id: '0123456789ab', path: 'D:\\资料', status: 'READY', hasCopy: true, problem: null, progress: null, ask: null, ignore: [], include: [],
    disabledRules: [], singleFileBytes: 50 * MIB, lastSyncAt: 1, createdAt: 1, ...over,
  };
}
const running = (over: Partial<LocalProject> = {}) => project({
  status: 'SCANNING', hasCopy: false, lastSyncAt: null, progress: { files: 0, bytes: 0, totalFiles: null, totalBytes: null, startedAt: 1 }, ...over,
});
const list = (items: LocalLeftOutList['items'] = [], include: LocalLeftOutList['include'] = 'no', total = items.length): LocalLeftOutList => ({ total, items, include });
function report(over: Partial<LocalProjectReport['leftOut']> = {}): LocalProjectReport {
  return {
    scannedAt: 1, tier: 'direct', totalFiles: 1200, totalBytes: 3 * MIB, truncated: false, largestDirs: [], ignored: 0,
    leftOut: { sensitive: list([], 'tick'), tooLarge: list([], 'raiseLimit'), cloudOnly: list(), unreadable: list(), links: list(), unsupportedNames: list(), ...over },
    notes: { nestedRepos: list(), readOnly: list(), hardLinks: list(), longPaths: list(), kept: list() },
  };
}
const inspection = (over: Partial<LocalFolderInspection> = {}): LocalFolderInspection => ({
  kind: 'localFolder', reason: null, gitAvailable: true, gitVersion: '2.47.0', project: null, dataDir: 'C:\\data',
  volume: { fileSystem: null, writeBack: 'unknown', freeBytes: null, neededBytes: null, enough: null }, ...over,
});

test('every state of a folder has its own step', () => {
  assert.equal(folderStep(null, null), 'checking');
  assert.equal(folderStep(inspection({ kind: 'unsupported', reason: 'x', gitAvailable: false }), null), 'unsupported');
  assert.equal(folderStep(inspection({ gitAvailable: false }), null), 'noGit');
  assert.equal(folderStep(inspection(), null), 'consent');
  assert.equal(folderStep(inspection(), running()), 'running');
  assert.equal(folderStep(inspection(), project({ status: 'NEEDS_APPROVAL', hasCopy: false, ask: { id: 'q', files: 1, bytes: 1 } })), 'ask');
  assert.equal(folderStep(inspection(), project({ status: 'TOO_LARGE', hasCopy: true })), 'tooLarge');
  assert.equal(folderStep(inspection(), project({ status: 'FAILED', hasCopy: false })), 'failed');
  assert.equal(folderStep(null, project()), 'report');
});

test('the consent says what happens to the folder, and the hash is of exactly that text', async () => {
  const lines = consentLines('D:\\资料', 'C:\\data');
  const text = lines.join('\n');
  for (const part of ['D:\\资料', 'C:\\data', '内部副本', '写回', '临时文件', '.env', '50 MB', '只在云端', 'exFAT', '重新导入']) assert.ok(text.includes(part), part);
  const { createHash } = await import('node:crypto');
  assert.equal(await textHash(CONSENT_TITLE, lines), createHash('sha256').update([CONSENT_TITLE, ...lines].join('\n')).digest('hex'));
  const ask = askLines(project({ ask: { id: 'q', files: 12345, bytes: 1.5 * 1024 * MIB } })).join('\n');
  assert.match(ask, /12,345 个文件，共 1\.5 GB/);
  assert.match(ask, /只对这一次导入有效/);
});

test('sizes, progress and the summary read naturally', () => {
  assert.deepEqual([0, 1023, 1024, 1536, 380 * MIB, 2 * 1024 * MIB].map(sizeText), ['0 字节', '1023 字节', '1 KB', '1.5 KB', '380 MB', '2 GB']);
  const copying = running({ status: 'COPYING', progress: { files: 500, bytes: MIB, totalFiles: 2000, totalBytes: 4 * MIB, startedAt: 1 } });
  assert.equal(progressText(copying), '正在复制：500 / 2,000 个文件 · 1 MB');
  assert.equal(progressShare(copying), 0.25);
  assert.equal(progressShare(running()), null);
  assert.equal(summaryText(report()), '已纳入 1,200 个文件（3 MB），没有漏掉的文件。');
  assert.equal(summaryText({ ...report({ links: list([{ path: 'a' }]), cloudOnly: list([{ path: 'b' }], 'no', 7) }), ignored: 3 }),
    '已纳入 1,200 个文件（3 MB），另有 8 项没有纳入；按忽略规则跳过 3 项。');
});

test('each reason a file was left out has its own section; only sensitive files are ticked', () => {
  const full = report({
    sensitive: list([{ path: '.env' }], 'tick'), tooLarge: list([{ path: 'big', bytes: 60 * MIB }], 'raiseLimit'), cloudOnly: list([{ path: 'c' }]),
    unreadable: list([{ path: 'u', reason: '没有读取权限' }]), links: list([{ path: 'l' }]), unsupportedNames: list([{ path: 'n' }]),
  });
  assert.deepEqual(leftOutSections(full, []).map(s => s.key), ['sensitive', 'tooLarge', 'cloudOnly', 'unreadable', 'links', 'unsupportedNames']);
  assert.deepEqual(leftOutSections(report(), []), []);
  assert.deepEqual(leftOutSections(report(), ['.env']).map(s => s.key), ['sensitive'], 'a tick can be taken back when nothing else is left out');
  assert.ok(canRaiseLimit(project(), full));
  assert.ok(!canRaiseLimit(project({ singleFileBytes: 200 * MIB }), full));
  assert.ok(!canRaiseLimit(project(), report({ tooLarge: list([{ path: 'huge', bytes: 201 * MIB }], 'raiseLimit') })), 'no limit lets this one in');
  const noted = report();
  noted.notes.kept = list([{ path: 'x' }, { path: 'y' }]);
  assert.deepEqual(noteLines(noted), [{ key: 'kept', text: '2 个文件这次读不到，副本里保留的是上次的内容', paths: ['x', 'y'] }]);
});

test('the ticks become the smallest change', () => {
  const p = project({ include: ['a', 'b'] });
  assert.equal(reportChange(p, ['b', 'a'], false), null);
  assert.deepEqual(reportChange(p, ['a'], false), { include: ['a'] });
  assert.deepEqual(reportChange(p, ['a', 'c'], true), { include: ['a', 'c'], singleFileBytes: 200 * MIB });
  assert.equal(reportChange(project({ singleFileBytes: 200 * MIB }), [], true), null);
  assert.equal(ignoreRuleFor('素材 [旧]/'), '/素材\\ \\[旧\\]/');
});

test('a project is found by its folder whatever the separator, and on Windows whatever the case', () => {
  const all = [project({ path: 'D:\\资料\\A' }), project({ id: 'b', path: '/home/me/Docs' })];
  assert.equal(projectAt(all, 'd:/资料/a/')?.id, '0123456789ab');
  assert.equal(projectAt(all, '/home/me/Docs')?.id, 'b');
  assert.equal(projectAt(all, '/home/me/docs'), undefined);
  assert.equal(projectAt(all, 'D:\\资料'), undefined);
});

/** An API that records calls; each answer can be replaced. */
function harness(over: Partial<LocalFolderApi> = {}) {
  const calls: Array<[string, ...unknown[]]> = [];
  const opened: string[] = [];
  const base: LocalFolderApi = {
    inspect: async () => inspection(),
    list: async () => ({ projects: [] }),
    create: async () => ({ project: running() }),
    detail: async () => ({ project: project(), report: report(), volume: inspection().volume, defaultRules: [] }),
    update: async (_id, change) => ({ project: project(change as Partial<LocalProject>) }),
    remove: async () => ({ ok: true }),
    answer: async () => ({ project: running() }),
    cancel: async () => ({ project: project() }),
    refresh: async () => ({ project: running({ hasCopy: true }) }),
    ...over,
  };
  const api = Object.fromEntries(Object.entries(base).map(([name, fn]) =>
    [name, (...args: unknown[]) => { calls.push([name, ...args]); return (fn as (...a: unknown[]) => unknown)(...args); }])) as unknown as LocalFolderApi;
  const store = createLocalFolderStore(api, async path => { opened.push(path); });
  return { store, calls, opened, names: () => calls.map(c => c[0]) };
}
const event = (p: LocalProject | null, id = '0123456789ab') => ({ type: 'LOCAL_PROJECT_UPDATED' as const, id, project: p });
const settle = () => new Promise(resolve => setImmediate(resolve));

test('a Git folder and a folder with a copy open at once; nothing is asked and nothing imported', async () => {
  for (const [answer, path] of [
    [inspection({ kind: 'git' }), 'D:\\repo'],
    [inspection({ project: project({ path: 'D:\\Real' }) }), 'D:\\Real'],
  ] as const) {
    const h = harness({ inspect: async () => answer });
    await h.store.getState().pick('D:\\repo');
    assert.deepEqual([h.opened, h.names(), h.store.getState().flow], [[path], ['inspect'], null]);
  }
});

test('nothing is created before the user agrees, and the request carries the hash of the shown text', async () => {
  const h = harness();
  await h.store.getState().pick('D:\\资料');
  assert.equal(folderStep(h.store.getState().flow!.inspection, null), 'consent');
  assert.deepEqual([h.names(), h.opened], [['inspect'], []]);
  await h.store.getState().agree();
  const hash = await textHash(CONSENT_TITLE, consentLines('D:\\资料', 'C:\\data'));
  assert.deepEqual(h.calls[1], ['create', { path: 'D:\\资料', consent: { accepted: true, textHash: hash } }]);
  assert.equal(h.store.getState().flow!.projectId, '0123456789ab');
  assert.ok(h.store.getState().projects['0123456789ab'].progress);
  // Put away while it runs, back with the report when it ends; the project opens only on a click.
  h.store.getState().close();
  assert.equal(h.store.getState().flow?.hidden, true);
  h.store.getState().receive(event(project()));
  await settle();
  assert.deepEqual([h.store.getState().flow!.hidden, h.store.getState().flow!.report?.totalFiles, h.opened], [false, 1200, []]);
  await h.store.getState().open();
  assert.deepEqual([h.opened, h.store.getState().flow], [['D:\\资料'], null]);
});

test('an event that overtakes the answer of the request wins', async () => {
  const h: ReturnType<typeof harness> = harness({
    create: async () => {
      h.store.getState().receive(event(running()));
      h.store.getState().receive(event(project()));
      return { project: running() };
    },
  });
  await h.store.getState().pick('D:\\资料');
  await h.store.getState().agree();
  assert.equal(h.store.getState().projects['0123456789ab'].status, 'READY');
  assert.equal(h.store.getState().flow!.report?.totalFiles, 1200);
});

test('the yes to a large folder is sent only by answer(), for the question shown', async () => {
  const asking = project({ status: 'NEEDS_APPROVAL', hasCopy: false, ask: { id: 'q1', files: 15000, bytes: MIB } });
  const h = harness({ create: async () => ({ project: asking }), detail: async () => ({ project: asking, report: report(), volume: inspection().volume, defaultRules: [] }) });
  await h.store.getState().pick('D:\\资料');
  await h.store.getState().agree();
  assert.equal(folderStep(null, h.store.getState().projects[asking.id]), 'ask');
  assert.ok(!h.names().includes('answer'));
  await h.store.getState().answer();
  assert.deepEqual(h.calls.at(-1), ['answer', asking.id, { askId: 'q1', accepted: true, textHash: await textHash(ASK_TITLE, askLines(asking)) }]);
  await h.store.getState().answer();
  assert.deepEqual([h.names().filter(n => n === 'answer').length, h.store.getState().flow!.error], [1, null], 'no open question, no answer');
});

test('giving up removes only a project without a copy', async () => {
  const failed = project({ status: 'FAILED', hasCopy: false });
  const h = harness();
  h.store.getState().receive(event(failed));
  await h.store.getState().showReport(failed);
  h.store.getState().receive(event(failed));
  await h.store.getState().giveUp();
  assert.deepEqual([h.calls.at(-1), h.store.getState().flow, h.store.getState().projects], [['remove', failed.id], null, {}]);
  const kept = harness();
  await kept.store.getState().showReport(project());
  await kept.store.getState().giveUp();
  assert.ok(!kept.names().includes('remove'));
});

test('ticks are stored first, then the copy is refreshed; an error stays in the panel', async () => {
  const h = harness({ refresh: async () => { throw new Error('这个文件夹正在导入'); } });
  await h.store.getState().showReport(project());
  await h.store.getState().again({ include: ['.env'] });
  assert.deepEqual(h.calls.slice(-2), [['update', '0123456789ab', { include: ['.env'] }], ['refresh', '0123456789ab']]);
  const flow = h.store.getState().flow!;
  assert.deepEqual([flow.busy, (flow.error as Error).message], [false, '这个文件夹正在导入']);
});

test('a reload after a lost connection finds the finished import', async () => {
  const h = harness({ list: async () => ({ projects: [project()] }) });
  await h.store.getState().pick('D:\\资料');
  await h.store.getState().agree();
  h.store.getState().close();
  await h.store.getState().load();
  assert.deepEqual([h.store.getState().flow?.hidden, h.store.getState().flow?.report?.totalFiles], [false, 1200]);
});

test('only the 「仍然导入」 button answers, and every way to pick a folder goes through the check', () => {
  const read = (rel: string) => readFileSync(new URL('../src/' + rel, import.meta.url), 'utf8');
  const dialog = read('components/LocalFolderDialog.tsx');
  assert.equal(dialog.match(/\.answer\(\)/g)?.length, 1);
  assert.match(dialog, /data-testid="local-folder-answer"[^>]*onClick=\{\(\) => void act\(\)\.answer\(\)\}>仍然导入</);
  assert.equal(dialog.match(/\.agree\(\)/g)?.length, 1);
  for (const file of ['App.tsx', 'components/TopBar.tsx']) {
    assert.match(read(file), /pickWorkspaceDirectory\(\);\s*if \(!?dir\)[^;]*;?\s*(await )?useLocalFolders\.getState\(\)\.pick\(dir\)|if \(dir\) await useLocalFolders\.getState\(\)\.pick\(dir\)/, file);
    assert.doesNotMatch(read(file), /openProject\(/, file);
  }
});
