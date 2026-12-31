// L9B / L9B2: WriteBack file groups, truthful titles/null states, conflict guidance, and Settings local folders tab.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import { after, test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';
import path from 'node:path';
import React from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import type { DeliveryReceipt, LocalProject, WriteBack } from '@agent-office/shared';
import {
  WRITE_BACK_FOLD_LIMIT,
  conflictsGuideText,
  formatSyncTime,
  localFolderStatus,
  visibleGroupItems,
  writeBackGroups,
} from '../src/localFolder/writeBackView.ts';

const root = fileURLToPath(new URL('../', import.meta.url));
const { createServer } = await import(pathToFileURL(path.join(root, 'node_modules/vite/dist/node/index.js')).href);
const vite = await createServer({
  root, configFile: false, logLevel: 'error', esbuild: { jsx: 'automatic' },
  server: { middlewareMode: true, hmr: false, watch: null },
  optimizeDeps: { noDiscovery: true, include: [] },
});
after(() => vite.close());

const { WriteBackResult } = await vite.ssrLoadModule('/src/components/DeliveryBoard.tsx');
const { LocalFoldersTab } = await vite.ssrLoadModule('/src/components/LocalFoldersTab.tsx');

function receiptWith(writeBack: WriteBack): DeliveryReceipt {
  return {
    sessionId: 's1',
    runId: 'run-1',
    revision: 1,
    reason: 'MERGED',
    execution: 'returned',
    review: 'passed',
    integration: 'merged',
    completed: 1,
    total: 1,
    authorized: [],
    verified: [],
    canCheck: false,
    attention: false,
    targetKind: 'localFolder',
    writeBack,
  };
}

function makeProject(over: Partial<LocalProject> = {}): LocalProject {
  return {
    id: '0123456789ab',
    path: 'D:\\我的资料\\活动策划',
    status: 'READY',
    hasCopy: true,
    problem: null,
    progress: null,
    ask: null,
    ignore: [],
    include: [],
    disabledRules: [],
    singleFileBytes: 50 * 1024 * 1024,
    lastSyncAt: 1700000000000,
    createdAt: 1700000000000,
    ...over,
  };
}

test('WriteBackResult renders message at top and grouped file lists with icons, counts, folding, and safe names', () => {
  const manyFiles = Array.from({ length: 8 }, (_, i) => ({
    path: `src/file-${i + 1}.ts`,
    kind: (i === 0 ? 'added' : i === 7 ? 'deleted' : 'modified') as 'added' | 'modified' | 'deleted',
  }));
  const wb: WriteBack = {
    id: 'wb-1',
    state: 'written',
    at: 1700000000000,
    message: '已写回你的文件夹：改了 6 个文件、新建 1 个、删除 1 个。',
    files: manyFiles,
    fileCount: 8,
    userChangedElsewhere: ['notes/mine.md'],
    kept: ['docs/odd\u202ename.txt'],
    busy: ['locked.xlsx'],
    notRestored: [],
    rescued: ['C:\\data\\local\\0123\\history\\wb-1\\old.txt'],
  };
  const html = renderToStaticMarkup(React.createElement(WriteBackResult, { item: receiptWith(wb) }));

  // Message stays at top
  assert.match(html, /已写回你的文件夹：改了 6 个文件/);
  assert.ok(html.indexOf('已写回你的文件夹：改了 6 个文件') < html.indexOf('data-testid="wb-group-files"'));
  // Non-empty groups appear with data-testid and counts
  assert.match(html, /data-testid="wb-group-files"/);
  assert.match(html, /data-testid="wb-group-elsewhere"/);
  assert.match(html, /data-testid="wb-group-kept"/);
  assert.match(html, /data-testid="wb-group-busy"/);
  assert.match(html, /data-testid="wb-group-rescued"/);
  // Empty groups are NOT rendered
  assert.doesNotMatch(html, /data-testid="wb-group-notRestored"/);
  assert.doesNotMatch(html, /data-testid="wb-group-conflicts"/);
  assert.doesNotMatch(html, /data-testid="wb-group-replaced"/);
  // Folding: 8 files -> shows first 5 and "还有 3 个"
  assert.match(html, /src\/file-5\.ts/);
  assert.doesNotMatch(html, /src\/file-6\.ts/);
  assert.match(html, /还有 3 个/);
  // Weird bidi filename is escaped so it cannot spoof display
  assert.match(html, /\\u202E/);
  assert.doesNotMatch(html, /\u202e/);
});

test('writeBackGroups handles all kernel fields, omits empty ones, escapes weird names, and folds cleanly', () => {
  const longPath = '很深的目录/'.repeat(60) + 'a\nb\tc\u202e.txt';
  const wb: WriteBack = {
    state: 'unfinished',
    at: 1,
    message: '写回中途出了问题',
    files: Array.from({ length: 6 }, (_, i) => ({ path: `f${i}.txt`, kind: 'modified' })),
    fileCount: 600,
    notRestored: [longPath],
    replaced: 'C:\\data\\replaced\\wb-1',
    undo: { id: 'un-1', state: 'undone', kept: ['u1.txt'], rescued: ['C:\\data\\r1'] },
  };
  const groups = writeBackGroups(wb);
  assert.deepEqual(groups.map(g => g.key), ['files', 'notRestored', 'replaced', 'undoKept', 'undoRescued']);
  assert.equal(groups[0].count, 600);
  assert.match(groups[0].truncatedNote ?? '', /共 600 个，这里列出前 6 个/);
  // Long + control + bidi path is safely truncated and escaped
  const escaped = groups[1].items[0].displayPath;
  assert.match(escaped, /中间省略/);
  assert.match(escaped, /\\u000A/);
  assert.match(escaped, /\\u0009/);
  assert.match(escaped, /\\u202E/);
  assert.equal(groups[1].items[0].path, longPath, 'raw path preserved for copy');
  // Folding helper
  const folded = visibleGroupItems(groups[0].items, false);
  assert.equal(folded.shown.length, WRITE_BACK_FOLD_LIMIT);
  assert.equal(folded.hiddenCount, 1);
  const expanded = visibleGroupItems(groups[0].items, true);
  assert.equal(expanded.shown.length, 6);
  assert.equal(expanded.hiddenCount, 0);
});

test('WriteBackResult with conflicts lists conflicts with truthful recovery guidance and no overwrite button', () => {
  const wbOverwrite: WriteBack = {
    id: 'wb-2',
    state: 'conflict',
    at: 1700000000000,
    message: '没有写回，你的文件夹保持原样。',
    conflicts: [
      { path: 'a.txt', text: '你也改了它' },
      { path: 'b.txt', text: '你已经把它删掉或改名了' },
    ],
    canOverwrite: true,
  };
  const htmlOverwrite = renderToStaticMarkup(React.createElement(WriteBackResult, { item: receiptWith(wbOverwrite) }));
  assert.match(htmlOverwrite, /data-testid="wb-group-conflicts"/);
  assert.match(htmlOverwrite, /a\.txt/);
  assert.match(htmlOverwrite, /你也改了它/);
  assert.match(htmlOverwrite, /b\.txt/);
  assert.match(htmlOverwrite, /你已经把它删掉或改名了/);
  assert.match(htmlOverwrite, /data-testid="wb-conflicts-guide"/);
  assert.match(htmlOverwrite, /恢复区/);
  assert.match(htmlOverwrite, /写回文件夹/);
  assert.match(htmlOverwrite, /处理冲突的文件/);
  assert.match(htmlOverwrite, /保留现场并结束/);
  assert.doesNotMatch(htmlOverwrite, /wb-conflict-review/);
  assert.doesNotMatch(htmlOverwrite, /<button[^>]*>[^<]*覆盖/);

  const wbNoOverwrite: WriteBack = {
    ...wbOverwrite,
    canOverwrite: false,
  };
  const htmlNoOverwrite = renderToStaticMarkup(React.createElement(WriteBackResult, { item: receiptWith(wbNoOverwrite) }));
  assert.match(htmlNoOverwrite, /data-testid="wb-conflicts-guide"/);
  assert.match(htmlNoOverwrite, /写回文件夹/);
  assert.match(htmlNoOverwrite, /处理冲突的文件/);
  assert.match(htmlNoOverwrite, /留我的/);
  assert.match(htmlNoOverwrite, /保留现场并结束/);
});

test('WriteBackResult conflicts guidance only shows when state is conflict; stopped/non-conflict uses past-tense title without guide', () => {
  const conflicts = [
    { path: 'a.txt', text: '你也改了它' },
    { path: 'b.txt', text: '你已经把它删掉或改名了' },
  ];
  const wbConflict: WriteBack = {
    id: 'wb-c1',
    state: 'conflict',
    at: 1700000000000,
    message: '没有写回，你的文件夹保持原样。',
    conflicts,
    canOverwrite: true,
  };
  const htmlConflict = renderToStaticMarkup(React.createElement(WriteBackResult, { item: receiptWith(wbConflict) }));
  assert.match(htmlConflict, /data-testid="wb-group-conflicts"/);
  assert.match(htmlConflict, /有冲突的文件（没盖）/);
  assert.match(htmlConflict, /data-testid="wb-conflicts-guide"/);
  assert.match(htmlConflict, /请到恢复区处理/);
  assert.doesNotMatch(htmlConflict, /data-testid="wb-conflicts-note"/);

  for (const state of ['stopped', 'unfinished', 'written'] as const) {
    const wbEnded: WriteBack = {
      id: 'wb-c1',
      state,
      at: 1700000000000,
      message: '这一轮已经结束，没有写回，你的文件夹保持原样。',
      conflicts,
      canOverwrite: true,
    };
    const groups = writeBackGroups(wbEnded);
    const conflictGroup = groups.find(g => g.key === 'conflicts');
    assert.ok(conflictGroup, `conflicts group should still list files for state=${state}`);
    assert.equal(conflictGroup.title, '当时有冲突的文件');
    assert.doesNotMatch(conflictGroup.title, /没盖/);
    assert.equal(conflictGroup.guide, undefined);
    assert.equal(conflictGroup.note, '这些文件现在是谁的内容，以上面的说明为准。');

    const htmlEnded = renderToStaticMarkup(React.createElement(WriteBackResult, { item: receiptWith(wbEnded) }));
    assert.match(htmlEnded, /data-testid="wb-group-conflicts"/);
    assert.match(htmlEnded, /当时有冲突的文件/);
    assert.doesNotMatch(htmlEnded, /没盖/);
    assert.match(htmlEnded, /data-testid="wb-conflicts-note"/);
    assert.match(htmlEnded, /这些文件现在是谁的内容，以上面的说明为准。/);
    assert.match(htmlEnded, /a\.txt/);
    assert.match(htmlEnded, /b\.txt/);
    assert.doesNotMatch(htmlEnded, /data-testid="wb-conflicts-guide"/);
    assert.doesNotMatch(htmlEnded, /请到恢复区处理/);
  }
});

test('WriteBackResult with state "written" and carried-over conflicts omits "没盖", has no guide, and shows note with icon', () => {
  const wbWritten: WriteBack = {
    id: 'wb-c2',
    state: 'written',
    at: 1700000000000,
    message: '已按你的选择用成员的版本写回你的文件夹。',
    conflicts: [{ path: 'report.md', text: '你也改了它' }],
    canOverwrite: false,
  };
  const conflictGroup = writeBackGroups(wbWritten).find(g => g.key === 'conflicts');
  assert.ok(conflictGroup);
  assert.equal(conflictGroup.title, '当时有冲突的文件');
  assert.doesNotMatch(conflictGroup.title, /没盖/);
  assert.equal(conflictGroup.guide, undefined);
  assert.equal(conflictGroup.note, '这些文件现在是谁的内容，以上面的说明为准。');

  const html = renderToStaticMarkup(React.createElement(WriteBackResult, { item: receiptWith(wbWritten) }));
  assert.match(html, /data-testid="wb-group-conflicts"/);
  assert.match(html, /当时有冲突的文件/);
  assert.doesNotMatch(html, /没盖/);
  assert.doesNotMatch(html, /data-testid="wb-conflicts-guide"/);
  assert.doesNotMatch(html, /请到恢复区处理/);
  assert.match(html, /data-testid="wb-conflicts-note"[^>]*><svg\b/);
  assert.match(html, /这些文件现在是谁的内容，以上面的说明为准。/);
});

test('WriteBackResult with state "unfinished" and carried-over conflicts omits "没盖", has no guide, and shows note with icon', () => {
  const wbUnfinished: WriteBack = {
    id: 'wb-c3',
    state: 'unfinished',
    at: 1700000000000,
    message: '写回中途出了问题，请按上方说明处理。',
    conflicts: [{ path: 'draft.md', text: '你也改了它' }],
    canOverwrite: true,
  };
  const conflictGroup = writeBackGroups(wbUnfinished).find(g => g.key === 'conflicts');
  assert.ok(conflictGroup);
  assert.equal(conflictGroup.title, '当时有冲突的文件');
  assert.doesNotMatch(conflictGroup.title, /没盖/);
  assert.equal(conflictGroup.guide, undefined);
  assert.equal(conflictGroup.note, '这些文件现在是谁的内容，以上面的说明为准。');

  const html = renderToStaticMarkup(React.createElement(WriteBackResult, { item: receiptWith(wbUnfinished) }));
  assert.match(html, /data-testid="wb-group-conflicts"/);
  assert.match(html, /当时有冲突的文件/);
  assert.doesNotMatch(html, /没盖/);
  assert.doesNotMatch(html, /data-testid="wb-conflicts-guide"/);
  assert.doesNotMatch(html, /请到恢复区处理/);
  assert.match(html, /data-testid="wb-conflicts-note"[^>]*><svg\b/);
  assert.match(html, /这些文件现在是谁的内容，以上面的说明为准。/);
});

const FILES_TITLE_BY_STATE: ReadonlyArray<[WriteBack['state'], string]> = [
  ['written', '已写回的文件'],
  ['writing', '正在写回的文件'],
  ['unfinished', '本次计划写回的文件（中途未完成）'],
  ['restored', '本次拟写回、中断后已恢复原样的文件'],
  ['conflict', '这一轮要写回、还没写进去的文件'],
  ['refused', '这一轮要写回、还没写进去的文件'],
  ['busy', '这一轮要写回、还没写进去的文件'],
  ['failed', '这一轮要写回、还没写进去的文件'],
  ['stopped', '这一轮要写回、还没写进去的文件'],
];

for (const [state, expectedTitle] of FILES_TITLE_BY_STATE) {
  test(`files group title is truthful for WriteBack state "${state}"`, () => {
    const wb: WriteBack = {
      state,
      at: 1700000000000,
      message: '测试回执',
      files: [{ path: 'src/a.ts', kind: 'modified' }],
    };
    const groups = writeBackGroups(wb);
    const filesGroup = groups.find(g => g.key === 'files');
    assert.ok(filesGroup, `files group should exist for state=${state}`);
    assert.equal(filesGroup.title, expectedTitle);
  });
}

test('userChangedElsewhere null shows icon and unknown notice, while empty array shows nothing', () => {
  const wbNull: WriteBack = {
    state: 'written',
    at: 1700000000000,
    message: '已写回你的文件夹。',
    userChangedElsewhere: null,
  };
  const htmlNull = renderToStaticMarkup(React.createElement(WriteBackResult, { item: receiptWith(wbNull) }));
  assert.match(htmlNull, /data-testid="wb-elsewhere-unknown"/);
  assert.match(htmlNull, /<svg\b/);
  assert.match(htmlNull, /没法判断你同期有没有改别的文件/);
  assert.doesNotMatch(htmlNull, /data-testid="wb-group-elsewhere"/);

  const wbEmpty: WriteBack = {
    state: 'written',
    at: 1700000000000,
    message: '已写回你的文件夹。',
    userChangedElsewhere: [],
  };
  const htmlEmpty = renderToStaticMarkup(React.createElement(WriteBackResult, { item: receiptWith(wbEmpty) }));
  assert.doesNotMatch(htmlEmpty, /data-testid="wb-elsewhere-unknown"/);
  assert.doesNotMatch(htmlEmpty, /data-testid="wb-group-elsewhere"/);
  assert.doesNotMatch(htmlEmpty, /没法判断你同期有没有改别的文件/);
});

test('notRestored title warns files may have member content, and unconfirmed note avoids duplicating message', () => {
  const wbUnexplained: WriteBack = {
    state: 'unfinished',
    at: 1700000000000,
    message: '写回中途出了问题。',
    notRestored: ['src/app.ts'],
    unconfirmed: true,
  };
  const htmlUnexplained = renderToStaticMarkup(React.createElement(WriteBackResult, { item: receiptWith(wbUnexplained) }));
  assert.match(htmlUnexplained, /data-testid="wb-group-notRestored"/);
  assert.match(htmlUnexplained, /可能已写入成员内容、尚未恢复原样的文件/);
  assert.match(htmlUnexplained, /data-testid="wb-notRestored-unconfirmed"/);

  const wbExplained: WriteBack = {
    ...wbUnexplained,
    message: '写回的记录读不出来了，没法确认写到了哪一步。',
  };
  const htmlExplained = renderToStaticMarkup(React.createElement(WriteBackResult, { item: receiptWith(wbExplained) }));
  assert.match(htmlExplained, /可能已写入成员内容、尚未恢复原样的文件/);
  assert.doesNotMatch(htmlExplained, /data-testid="wb-notRestored-unconfirmed"/);
});

test('localFolderStatus maps every LocalProject state to distinct kind and label', () => {
  assert.equal(localFolderStatus(makeProject()).kind, 'ready');
  assert.equal(localFolderStatus(makeProject({ problem: { code: 'LOCAL_FOLDER_MISSING', message: 'gone' } })).kind, 'readyProblem');
  assert.equal(localFolderStatus(makeProject({ status: 'COPYING', progress: { files: 1, bytes: 10, totalFiles: 2, totalBytes: 20, startedAt: 1 } })).kind, 'running');
  assert.equal(localFolderStatus(makeProject({ status: 'DELETING' })).kind, 'deleting');
  assert.equal(localFolderStatus(makeProject({ status: 'NEEDS_APPROVAL', ask: { id: 'q', files: 5, bytes: 100 } })).kind, 'ask');
  assert.equal(localFolderStatus(makeProject({ status: 'TOO_LARGE' })).kind, 'tooLarge');
  assert.equal(localFolderStatus(makeProject({ status: 'FAILED', hasCopy: false })).kind, 'failed');
  assert.equal(formatSyncTime(null), '尚未同步');
  assert.notEqual(formatSyncTime(1700000000000), '尚未同步');
});

test('LocalFoldersTab renders path, status icon + text, sync time, refresh and remove entries', () => {
  const ready = makeProject();
  const troubled = makeProject({
    id: 'abcdef012345',
    path: 'E:\\外接盘\\素材\u202e目录',
    lastSyncAt: null,
    problem: { code: 'LOCAL_FOLDER_UNREADABLE', message: '无权限' },
  });
  const html = renderToStaticMarkup(React.createElement(LocalFoldersTab, { initialProjects: [ready, troubled] }));
  assert.match(html, /data-testid="settings-local-folders"/);
  assert.match(html, /D:\\我的资料\\活动策划/);
  assert.match(html, /已就绪/);
  assert.match(html, /已就绪（上次刷新有问题）/);
  assert.match(html, /尚未同步/);
  assert.match(html, /data-testid="settings-local-refresh"/);
  assert.match(html, /data-testid="settings-local-remove"/);
  assert.match(html, /移除本地副本…/);
  assert.match(html, /不会动你自己的文件夹/);
  // Weird bidi path escaped
  assert.match(html, /\\u202E/);
  assert.doesNotMatch(html, /\u202e/);
});

function groupSvgInner(html: string, key: string): string {
  const start = html.indexOf(`data-testid="wb-group-${key}"`);
  assert.ok(start >= 0, `missing wb-group-${key}`);
  const slice = html.slice(start);
  const m = slice.match(/<svg[^>]*>([\s\S]*?)<\/svg>/);
  assert.ok(m, `missing svg inside wb-group-${key}`);
  return m[1];
}

test('WriteBack denied alone renders denied group with truthful title and no busy group', () => {
  const wb: WriteBack = {
    state: 'failed',
    at: 1700000000000,
    message: '没有写回，你的文件夹保持原样。系统不让程序在子文件夹“sub”里新建文件。',
    denied: ['sub/a.txt'],
  };
  const groups = writeBackGroups(wb);
  assert.deepEqual(groups.map(g => g.key), ['denied']);
  assert.equal(groups[0].count, 1);
  assert.match(groups[0].title, /系统不让/);

  const html = renderToStaticMarkup(React.createElement(WriteBackResult, { item: receiptWith(wb) }));
  assert.match(html, /data-testid="wb-group-denied"/);
  assert.match(html, /data-testid="wb-group-count-denied"[^>]*>1 项</);
  assert.match(html, /系统不让/);
  assert.match(html, /sub\/a\.txt/);
  assert.doesNotMatch(html, /data-testid="wb-group-busy"/);
});

test('WriteBack denied and busy together render adjacent groups with distinct icons and own counts', () => {
  const wb: WriteBack = {
    state: 'failed',
    at: 1700000000000,
    message: '没有写回，你的文件夹保持原样。系统不让程序读取“d1.txt、d2.txt”。“b1.txt”正被其他程序打开。',
    denied: ['d1.txt', 'd2.txt'],
    busy: ['b1.txt'],
  };
  const groups = writeBackGroups(wb);
  assert.deepEqual(groups.map(g => g.key), ['busy', 'denied']);
  assert.equal(groups[0].count, 1);
  assert.equal(groups[1].count, 2);

  const html = renderToStaticMarkup(React.createElement(WriteBackResult, { item: receiptWith(wb) }));
  assert.match(html, /data-testid="wb-group-busy"/);
  assert.match(html, /data-testid="wb-group-denied"/);
  assert.match(html, /data-testid="wb-group-count-busy"[^>]*>1 项</);
  assert.match(html, /data-testid="wb-group-count-denied"[^>]*>2 项</);
  assert.notEqual(groupSvgInner(html, 'denied'), groupSvgInner(html, 'busy'), 'denied and busy must use distinct icon shapes');
});

test('WriteBack denied empty array or omitted produces no denied group', () => {
  for (const denied of [undefined, [] as string[]]) {
    const wb: WriteBack = {
      state: 'failed',
      at: 1700000000000,
      message: '没有写回，你的文件夹保持原样。',
      ...(denied !== undefined ? { denied } : {}),
    };
    assert.equal(writeBackGroups(wb).find(g => g.key === 'denied'), undefined);
    const html = renderToStaticMarkup(React.createElement(WriteBackResult, { item: receiptWith(wb) }));
    assert.doesNotMatch(html, /data-testid="wb-group-denied"/);
  }
});

test('WriteBack denied folds lists longer than 5 and keeps count equal to list length', () => {
  const denied = Array.from({ length: 7 }, (_, i) => `dir/denied-${i + 1}.txt`);
  const wb: WriteBack = {
    state: 'failed',
    at: 1700000000000,
    message: '没有写回，你的文件夹保持原样。共 600 个文件被拒绝。',
    denied,
  };
  const groups = writeBackGroups(wb);
  const deniedGroup = groups.find(g => g.key === 'denied');
  assert.ok(deniedGroup);
  assert.equal(deniedGroup.count, 7);
  assert.equal(deniedGroup.truncatedNote, undefined);

  const folded = visibleGroupItems(deniedGroup.items, false);
  assert.equal(folded.shown.length, WRITE_BACK_FOLD_LIMIT);
  assert.equal(folded.hiddenCount, 2);
  const expanded = visibleGroupItems(deniedGroup.items, true);
  assert.equal(expanded.shown.length, 7);
  assert.equal(expanded.hiddenCount, 0);

  const html = renderToStaticMarkup(React.createElement(WriteBackResult, { item: receiptWith(wb) }));
  assert.match(html, /dir\/denied-5\.txt/);
  assert.doesNotMatch(html, /dir\/denied-6\.txt/);
  assert.match(html, /data-testid="wb-group-expand-denied"/);
  assert.match(html, /还有 2 个/);
});

test('WriteBack denied escapes control and bidi chars in display while preserving raw path for copy', () => {
  const rawPath = 'sub/a\nb\tc\u202e.txt';
  const wb: WriteBack = {
    state: 'failed',
    at: 1700000000000,
    message: '没有写回，你的文件夹保持原样。',
    denied: [rawPath],
  };
  const groups = writeBackGroups(wb);
  const deniedGroup = groups.find(g => g.key === 'denied');
  assert.ok(deniedGroup);
  assert.equal(deniedGroup.items[0].path, rawPath);
  assert.match(deniedGroup.items[0].displayPath, /\\u000A/);
  assert.match(deniedGroup.items[0].displayPath, /\\u0009/);
  assert.match(deniedGroup.items[0].displayPath, /\\u202E/);
  assert.doesNotMatch(deniedGroup.items[0].displayPath, /\u202e/);

  const html = renderToStaticMarkup(React.createElement(WriteBackResult, { item: receiptWith(wb) }));
  assert.match(html, /<bdi[^>]*>[^<]*\\u000A[^<]*\\u0009[^<]*\\u202E[^<]*<\/bdi>/);
  assert.doesNotMatch(html, /\u202e/);
});

test('conflictsGuideText button and option names match RecoveryPanel.tsx and ConflictDecide.tsx', () => {
  const recoverySrc = fs.readFileSync(path.join(root, 'src/components/RecoveryPanel.tsx'), 'utf8');
  const decideSrc = fs.readFileSync(path.join(root, 'src/components/ConflictDecide.tsx'), 'utf8');

  const labelsBlock = recoverySrc.split('const actionLabels = {')[1]?.split('};')[0];
  assert.ok(labelsBlock, 'RecoveryPanel.tsx must define actionLabels');
  const extractAction = (key: string) => {
    const m = labelsBlock.match(new RegExp(`\\b${key}\\s*:\\s*'([^']+)'`));
    assert.ok(m, `RecoveryPanel.tsx actionLabels missing ${key}`);
    return m[1];
  };
  const btnOverwrite = extractAction('overwrite');
  const btnEnd = extractAction('end');
  const publishMatch = recoverySrc.match(
    /if\s*\(\s*action\s*===\s*'publish'\s*&&\s*preview\.targetKind\s*===\s*'localFolder'\s*\)\s*return\s+confirming\s*\?\s*'[^']+'\s*:\s*'([^']+)'/,
  );
  assert.ok(publishMatch, 'RecoveryPanel.tsx actionText localFolder publish label not found');
  const btnPublish = publishMatch[1];

  const badgeBlock = decideSrc.split('const CHOICE_BADGE')[1]?.split('};')[0];
  assert.ok(badgeBlock, 'ConflictDecide.tsx must define CHOICE_BADGE');
  const extractChoice = (key: string) => {
    const m = badgeBlock.match(new RegExp(`\\b${key}\\s*:\\s*\\{[^}]*\\blabel\\s*:\\s*'([^']+)'`));
    assert.ok(m, `ConflictDecide.tsx CHOICE_BADGE missing ${key} label`);
    return m[1];
  };
  const optUseMember = extractChoice('useMember');
  const optKeepMine = extractChoice('keepMine');

  const guideAll = conflictsGuideText({ state: 'conflict', canOverwrite: true });
  const guidePartial = conflictsGuideText({ state: 'conflict', canOverwrite: false });
  assert.ok(guideAll && guidePartial);

  for (const [label, guide] of [
    ['canOverwrite=true', guideAll],
    ['canOverwrite=false', guidePartial],
  ] as const) {
    assert.ok(guide.includes(`「${btnOverwrite}」`), `${label}: missing overwrite button ${btnOverwrite}: ${guide}`);
    assert.ok(guide.includes(`「${btnPublish}」`), `${label}: missing publish button ${btnPublish}: ${guide}`);
    assert.ok(guide.includes(`「${btnEnd}」`), `${label}: missing end button ${btnEnd}: ${guide}`);
    assert.ok(guide.includes('也能在交付回执里撤销'), `${label}: missing undo note: ${guide}`);
  }
  assert.ok(guideAll.includes(`「${optUseMember}」`), `canOverwrite=true missing ${optUseMember}: ${guideAll}`);
  assert.ok(guideAll.includes(`「${optKeepMine}」`), `canOverwrite=true missing ${optKeepMine}: ${guideAll}`);
  assert.ok(guidePartial.includes(`不能改用成员版本的文件只能选「${optKeepMine}」`), `canOverwrite=false missing ${optKeepMine} note: ${guidePartial}`);
});
