import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import React from 'react';
import type { AgentInfo, LocalFolderInspection, LocalLeftOutList, LocalProject, LocalProjectReport, LocalProjectVolume, ThreadNode } from '@agent-office/shared';
import { LOCAL_PROJECT_PROBLEM_CODES } from '@agent-office/shared/local-projects';
import type { LocalFolderApi } from '../src/localFolder/api.ts';
import {
  ASK_TITLE, CONSENT_TITLE, OLD_CONTENT_HINT, OLD_CONTENT_LINES, OLD_CONTENT_TITLE, MOST_BYTES, MOST_FILES, SINGLE_FILE_CEILING, SINGLE_FILE_DEFAULT, askLines, awayLabel, awayState, awayText, canRaiseLimit, consentLines, folderAwayText, folderStep, ignoreRuleFor, ignoredSection, leftAfter, leftOutSections, listNote, mayHaveOldContent, neededBytes, noteLines, phaseText,
  problemText, progressShare, progressText, projectAt, projectLabel, remainingText, REMOVE_LINES, reportChange, ruleText, shownPath, sizeText, skippedNames, summaryText, textHash, tooLargeText, volumeWarnings, wholePath,
} from '../src/localFolder/model.ts';
import { createPressGate } from '../src/components/world/pressGate.ts';
import { usePressGate } from '../src/components/world/usePressGate.ts';
import { createLocalFolderStore } from '../src/localFolder/store.ts';
import { plainGitStart } from '../src/utils/gitStartText.ts';
import { memberPresence } from '../src/utils/teamVoice.ts';

const MIB = 1024 * 1024;
const kernel = (file: string) => readFileSync(new URL('../../../crates/kernel/src/' + file, import.meta.url), 'utf8');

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
  kind: 'localFolder', reason: null, gitAvailable: true, gitState: 'ready', gitVersion: '2.47.0', gitReason: null, project: null, dataDir: 'C:\\data',
  volume: { fileSystem: null, writeBack: 'unknown', freeBytes: null, neededBytes: null, enough: null }, ...over,
});

test('every state of a folder has its own step', () => {
  assert.equal(folderStep(null, null), 'checking');
  assert.equal(folderStep(inspection({ kind: 'unsupported', reason: 'x', gitAvailable: false }), null), 'unsupported');
  assert.equal(folderStep(inspection({ gitAvailable: false, gitState: 'missing', gitVersion: null }), null), 'noGit');
  assert.equal(folderStep(inspection({ gitAvailable: false, gitState: 'tooOld', gitVersion: '2.17.1' }), null), 'noGit');
  // Not known to be missing: nobody is told to install it.
  assert.equal(folderStep(inspection({ gitAvailable: false, gitState: 'noAnswer', gitVersion: null }), null), 'gitSilent');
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
  for (const part of ['D:\\资料', 'C:\\data', '另存一份', '写回你的文件夹', '以点开头的隐藏临时文件', '.env', '50 MB', '只在云端', 'exFAT',
    '新建、修改或删除文件', '指向别处的链接', '桌面快捷方式这类小文件会照常另存',
    '这是一个新位置，需要重新导入', '旧对话没有丢']) assert.ok(text.includes(part), part);
  const { createHash } = await import('node:crypto');
  assert.equal(await textHash(CONSENT_TITLE, lines), createHash('sha256').update([CONSENT_TITLE, ...lines].join('\n')).digest('hex'));
  const ask = askLines(project({ ask: { id: 'q', files: 12345, bytes: 1.5 * 1024 * MIB } })).join('\n');
  assert.match(ask, /12,345 个文件，共 1\.5 GB/);
  assert.match(ask, /大约要占用 6\.5 GB 的空间/);
  assert.match(ask, /以后变得更大时会再问你一次/);
  assert.doesNotMatch(ask, /只对这一次|仍然这么大/, 'the yes is kept: only a larger folder asks again');
});

test('sizes, progress and the summary read naturally', () => {
  assert.deepEqual([0, 1023, 1024, 1536, 380 * MIB, 2 * 1024 * MIB].map(sizeText), ['0 字节', '1023 字节', '1 KB', '1.5 KB', '380 MB', '2 GB']);
  const copying = running({ status: 'COPYING', progress: { files: 500, bytes: MIB, totalFiles: 2000, totalBytes: 4 * MIB, startedAt: 1 } });
  assert.equal(progressText(copying), '正在复制：500 / 2,000 个文件 · 1 MB');
  assert.equal(progressShare(copying), 0.25);
  assert.equal(progressShare(running()), null);
  assert.equal(summaryText(report()), '已纳入 1,200 个文件（3 MB），没有漏掉的文件。');
  assert.equal(summaryText({ ...report(), ignored: 3 }), '已纳入 1,200 个文件（3 MB）；按忽略规则跳过 3 项。', 'something was skipped');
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
  assert.deepEqual(noteLines(noted), [{ key: 'kept', text: '2 个文件这次读不到，成员看到的还是上次的内容', paths: ['x', 'y'] }]);
});

test('the ticks become the smallest change', () => {
  const p = project({ include: ['a', 'b'] });
  assert.equal(reportChange(p, ['b', 'a'], false), null);
  assert.deepEqual(reportChange(p, ['a'], false), { include: ['a'] });
  assert.deepEqual(reportChange(p, ['a', 'c'], true), { include: ['a', 'c'], singleFileBytes: 200 * MIB });
  assert.equal(reportChange(project({ singleFileBytes: 200 * MIB }), [], true), null);
  assert.equal(ignoreRuleFor('素材 [旧]/'), '/素材\\ \\[旧\\]/');
});

const volume = (over: Partial<LocalProjectVolume> = {}): LocalProjectVolume => ({ ...inspection().volume, ...over });

test('the consent says, right after what is not copied, that what was imported once stays readable, as the panel does later', () => {
  const said = '导入过的内容会留在这个项目的内部历史里。以后把它加入忽略、取消勾选或从文件夹里删掉，只是不再同步新的，成员仍然能翻到以前那份；'
    + '现在没有办法单独清掉。不想让成员看到的，请在导入前先移出文件夹。';
  for (const disk of [undefined, volume(), volume({ writeBack: 'no' })]) {
    const lines = consentLines('D:\\资料', 'C:\\data', disk);
    // No way out is named that the panel does not have.
    assert.doesNotMatch(lines.join('\n'), /清掉旧内容|以后会|将来|即将/);
    assert.equal(lines.filter(line => line === said).length, 1, lines.join('\n'));
    assert.match(lines[lines.indexOf(said) - 1], /^默认不会另存：/);
  }
  // The section of the panel about old content says the same.
  const later = OLD_CONTENT_LINES.join('\n');
  for (const same of [/加入忽略、取消勾选或从文件夹里删掉/, /不再同步/, /成员仍然(?:读得到|能翻到)/, /(?:不能把它们从历史里|没有办法)单独清掉/, /移出文件夹/]) {
    assert.match(said, same);
    assert.match(later, same);
  }
});

test('a folder that was agreed to under an earlier text is not asked again', async () => {
  for (const old of [project(), project({ hasCopy: false, status: 'FAILED' }), running()]) assert.notEqual(folderStep(inspection(), old), 'consent');
  const h = harness({ inspect: async () => inspection({ project: project() }) });
  await h.store.getState().pick('D:\\资料');
  assert.deepEqual([h.names(), h.opened, h.store.getState().flow], [['inspect'], ['D:\\资料'], null]);
  await h.store.getState().showReport(project());
  await h.store.getState().again(null);
  assert.ok(h.names().includes('refresh') && !h.names().includes('create'), h.names().join());
});

test('a disk that cannot be written back to, or is too full, is said plainly; an unknown one is not guessed about', () => {
  const plain = consentLines('E:\\x', 'C:\\data', volume()).join('\n');
  // Said word for word; what each sentence rests on is in the kernel, which is held to it below.
  assert.ok(plain.includes('\n每次写回前，会先试一下这个磁盘能不能安全写回；不能就一个文件都不写，并告诉你原因。exFAT 或 FAT32 格式的 U 盘、移动硬盘一般能写回，'
    + '接在苹果电脑上时可能不行，部分网络共享也可能不行。遇到不行的，建议把文件夹复制到电脑自带的硬盘上再用。\n'), plain);
  assert.ok(plain.includes('\n文件夹在移动磁盘上时，写回过程中请不要拔盘。途中突然拔掉或断电，可能有的文件已经换成成员的版本、有的还没换，个别文件暂时不见。'
    + '把磁盘接回原来的位置（盘符和文件夹的位置都不变），再点一次写回或重启本软件，就会接着写完，或者把内容恢复成写回之前的；断电时不见了的文件，会尽量用写回之前的备份补回来，'
    + '那一刻你刚存的改动可能不在里面。收拾不了的会告诉你是哪几个。\n'), plain);
  assert.doesNotMatch(plain, /目前只能导入|写不回去/, 'a disk without hard links can be written back to');
  // The two reasons the kernel refuses a disk for: both say that nothing was written, and name the same kinds of disk.
  const refusals = [...kernel('local/writeback/mod.rs').matchAll(/const (?:HARD_LINKS_UNSUPPORTED|FOLDER_NOT_SYNCED)_MSG: &str = "([^"]+)"/g)].map(m => m[1]);
  assert.equal(refusals.length, 2);
  for (const why of refusals) assert.match(why, /所以没有写回，你的文件一个都没动。请把文件夹复制到电脑自带的硬盘上再试。$/);
  assert.match(refusals[0], /个别网络盘、苹果电脑上的 exFAT 或 FAT32 U 盘会这样/);
  assert.match(plain, /正常写完就没有了；如果中途断电或拔掉磁盘，它可能会留下，下次打开本软件时会接着处理/);
  assert.doesNotMatch(plain, /还剩/);
  const usb = consentLines('E:\\x', 'C:\\data', volume({ writeBack: 'no', fileSystem: 'exFAT', freeBytes: 5 * 1024 * MIB })).join('\n');
  assert.match(usb, /所在的磁盘（exFAT 格式）不支持安全写回：可以导入，但成员的改动写不回去。建议换成电脑自带磁盘上的文件夹/);
  assert.doesNotMatch(usb, /一般能写回|接着写完/, 'not on a disk known to refuse');
  assert.match(usb, /现在还剩 5 GB/);
  assert.deepEqual([volumeWarnings(null), volumeWarnings(volume()), volumeWarnings(volume({ writeBack: 'yes', enough: true }))], [[], [], []]);
  assert.deepEqual(volumeWarnings(volume({ writeBack: 'no', enough: false, freeBytes: 1024 * MIB, neededBytes: 5 * 1024 * MIB })), [
    '磁盘空间不够：大约需要 5 GB，现在只剩 1 GB。', '这个文件夹所在的磁盘不支持安全写回，成员的改动写不回去。建议换成电脑自带磁盘上的文件夹。',
  ]);
});

test('past the limits: how large it is, what is left without the picked folders, and no guess after a scan cut short', () => {
  const big = { ...report(), totalFiles: 48000, totalBytes: 3 * 1024 * MIB, largestDirs: [{ path: '素材/', files: 40000, bytes: 2 * 1024 * MIB }, { path: '旧/', files: 10, bytes: MIB }] };
  assert.equal(tooLargeText(big), '最多能导入 20,000 个文件、共 2 GB。这个文件夹有 48,000 个文件、共 3 GB（已经去掉默认不另存的内容）。');
  assert.match(tooLargeText({ ...big, truncated: true }), /这个文件夹至少有 48,000 个文件/);
  assert.match(tooLargeText(null), /^最多能导入/);
  assert.equal(leftAfter(big, []), '');
  assert.equal(leftAfter(big, ['素材/']), '去掉勾选的，还剩 8,000 个文件、共 1 GB。');
  assert.equal(leftAfter(big, ['旧/']), '去掉勾选的，还剩 47,990 个文件、共 3.0 GB，仍然超过上限，还要再去掉一些。');
  assert.match(leftAfter({ ...big, totalFiles: 9, totalBytes: 2 * 1024 * MIB + 2 * MIB, largestDirs: [{ path: '旧/', files: 1, bytes: MIB }] }, ['旧/']), /共 2 GB 多一点，仍然超过上限/);
  assert.doesNotMatch(leftAfter({ ...big, truncated: true }, ['素材/']), /还剩/);
});

test('every limit the user is told is the one in the source of the kernel, which does not send them', () => {
  const units: Record<string, number> = { MIB, GIB: 1024 * MIB };
  const number = (text: string) => text.split('*').reduce((n, part) => n * (units[part.trim()] ?? Number(part.replaceAll('_', ''))), 1);
  const found = (file: string, pattern: RegExp) => {
    const match = kernel(file).match(pattern);
    assert.ok(match, `${file}: ${pattern}`);
    return match.slice(1).map(number);
  };
  assert.deepEqual([MOST_FILES, MOST_BYTES], found('local/scan.rs', /V1: Thresholds = Thresholds \{[^}]*confirm_files: ([\d_]+), confirm_bytes: ([^}]+?) \}/));
  assert.deepEqual([SINGLE_FILE_DEFAULT], found('local/scan.rs', /SINGLE_FILE_DEFAULT: u64 = ([^;]+);/));
  assert.deepEqual([SINGLE_FILE_CEILING], found('local/scan.rs', /SINGLE_FILE_CEILING: u64 = ([^;]+);/));
  const [times, extra] = found('local/volume.rs', /content\.saturating_mul\(([^)]+)\)\.saturating_add\(([^)]+)\)/);
  assert.deepEqual([neededBytes(0), neededBytes(MIB)], [extra, MIB * times + extra]);
  // The same numbers in the words of the consent.
  const text = consentLines('D:\\x', 'C:\\data').join('\n');
  assert.ok(text.includes(`文件夹大小 ${times} 倍再加 ${sizeText(extra)}`));
  assert.ok(text.includes(`超过 ${sizeText(SINGLE_FILE_DEFAULT)} 的文件`));
  assert.match(tooLargeText(null), /20,000 个文件、共 2 GB/);
  // And the folder names it gives are on the kernel's list.
  const rules = kernel('local/scan.rs').match(/DEFAULT_RULES[^[]*\[&str\] = &\[([\s\S]*?)\n\];/)?.[1] ?? '';
  for (const name of text.match(/名叫 (.+?) 等的文件夹/)![1].split('、')) assert.ok(rules.includes(`"${name}/"`), name);
});

test('the names skipped by default, folders first; a rule that was switched off is not among them', () => {
  const rules = ['.git', 'build/', 'Thumbs.db', 'out/'].map(rule => ({ rule }));
  assert.deepEqual(skippedNames(rules, ['Thumbs.db']), ['build', 'out', '.git']);
});

test('a list that scrolls says how many there are', () => {
  assert.deepEqual([listNote(7, 7), listNote(200, 200), listNote(200, 1340)],
    ['', '共 200 个，往下滚动查看全部。', '共 1,340 个，这里列出前 200 个，还有 1,140 个没有列出。往下滚动查看。']);
});

test('the folders an ignore rule left out are listed by name; the files and what is past the limit are counted', () => {
  assert.equal(ignoredSection(report()), null);
  const folders = (paths: string[], total = paths.length, ignored = total) => ({ ...report(), ignored, ignoredFolders: list(paths.map(path => ({ path })), 'no', total) });
  const some = ignoredSection(folders(['build/', '网站/node_modules/'], 2, 5))!;
  assert.equal(some.title, '按忽略规则跳过的文件夹：2 个');
  assert.match(some.hint, /另外还跳过了 3 个单个的文件/);
  assert.deepEqual(some.list?.items.map(i => i.path), ['build/', '网站/node_modules/']);
  assert.doesNotMatch(ignoredSection(folders(['build/']))!.hint, /另外/);
  assert.deepEqual([ignoredSection(folders([], 0, 4))!.title, ignoredSection(folders([], 0, 4))!.list], ['按忽略规则跳过的：4 个文件', null]);
  // A report stored before the names were kept: not told as if no folder had been left out.
  const old = ignoredSection({ ...report(), ignored: 7 })!;
  assert.deepEqual([old.title, old.list], ['按忽略规则跳过的：7 项', null]);
  assert.match(old.hint, /只记了个数.*重新读取/);
});

test('what is left out now may have been imported before: every place that says so says that members can still read the old content', () => {
  const folders = (paths: string[], ignored: number) => ({ ...report(), ignored, ignoredFolders: list(paths.map(path => ({ path }))) });
  const sections = leftOutSections(report({ sensitive: list([{ path: '.env' }], 'tick'), tooLarge: list([{ path: 'big' }], 'raiseLimit') }), []);
  const hints = [ignoredSection(folders(['私人/'], 3))!, ignoredSection(folders([], 4))!, ignoredSection({ ...report(), ignored: 7 })!, ...sections].map(s => s.hint);
  assert.equal(hints.length, 5);
  for (const hint of hints) {
    assert.ok(hint.includes(OLD_CONTENT_HINT), hint);
    assert.doesNotMatch(hint, /看不到|没有交给/, 'not true of what was imported before');
  }
  assert.match(hints[0], /^这次没有导入它们，从现在起不再同步。/);
  assert.match(OLD_CONTENT_HINT, /旧内容还在项目历史里，成员仍然读得到/);
  assert.ok(OLD_CONTENT_HINT.includes(OLD_CONTENT_TITLE), 'it leads to the section by its name');
  // What cannot be done is said, what can be done is all there today, and nothing is promised for later.
  const text = OLD_CONTENT_LINES.join('\n');
  assert.match(text, /现在不能把它们从历史里单独清掉/);
  assert.match(text, /先把还没写回的成果写回，把这些内容移出文件夹，再给文件夹改个名字/);
  assert.match(text, /原来的项目、它的历史和旧对话都还在/);
  assert.doesNotMatch(text, /以后会|将来|即将|下个版本|看不到/);
  assert.deepEqual([
    mayHaveOldContent(project(), report()), mayHaveOldContent(project(), { ...report(), ignored: 1 }), mayHaveOldContent(project({ ignore: ['/私人/'] }), report()),
    mayHaveOldContent(project({ include: ['.env'] }), report()), mayHaveOldContent(project(), report({ tooLarge: list([{ path: 'big' }]) })),
  ], [false, true, true, true, true]);
});

test('a row the user ticks shows its whole path, and two different paths never look the same', () => {
  const [a, b] = ['甲', '乙'].map(mid => '深'.repeat(200) + mid + '层'.repeat(200) + '/secret.txt');
  assert.equal(shownPath(a), shownPath(b), 'cut in the middle they are one and the same');
  assert.deepEqual([wholePath(a), wholePath(b)], [a, b]);
  assert.equal(wholePath('密\n钥\r\u0000\u001B\t\u202E.key'), '密\\u000A钥\\u000D\\u0000\\u001B\\u0009\\u202E.key');
  // The page makes one space of several and drops the outer ones.
  const alike = ['a b', 'a  b', 'a\tb', ' a b', 'a b ', 'a\u00A0b'].map(wholePath);
  assert.deepEqual(alike, ['a b', 'a \\u0020b', 'a\\u0009b', '\\u0020a b', 'a b\\u0020', 'a\\u00A0b']);
  assert.equal(new Set(alike.map(s => s.replace(/\s+/g, ' ').trim())).size, alike.length);
});

test('a path is shown so that no name passes for another, however long it is', () => {
  assert.equal(shownPath('项目 测试/文件 名.txt'), '项目 测试/文件 名.txt');
  assert.equal(shownPath('<b>x</b>&amp;'), '<b>x</b>&amp;', 'markup is text, the page escapes it');
  assert.equal(shownPath('a\u202Egpj.exe\nb\u200B/'), 'a\\u202Egpj.exe\\u000Ab\\u200B/');
  const long = shownPath('头' + '😀'.repeat(40_000) + '尾/');
  assert.ok(long.startsWith('头😀') && long.endsWith('😀尾/'), long.slice(0, 20));
  assert.match(long, /…（中间省略 39,763 个字）…/);
  assert.ok([...long].length < 270 && long.isWellFormed(), String([...long].length));
  // Both ends full of hidden characters: each is written out whole.
  assert.match(shownPath('\u202E'.repeat(5000)), /^(\\u202E){120}…（中间省略 4,760 个字）…(\\u202E){120}$/);
});

test('the title bar tells how an import that was put away stands', () => {
  const ask = { id: 'q', files: 1, bytes: 1 };
  const all = [running(), project({ status: 'NEEDS_APPROVAL', hasCopy: false, ask }), project(), project({ status: 'FAILED', hasCopy: false }),
    project({ status: 'TOO_LARGE' }), project({ problem: { code: 'LOCAL_FOLDER_UNREADABLE', message: '' } })];
  assert.deepEqual(all.map(awayState), ['running', 'ask', 'done', 'failed', 'failed', 'failed']);
  assert.deepEqual(all.slice(0, 4).map(awayText), ['正在导入「资料」', '需要你确认：「资料」，点开看', '导入好了：「资料」，点开看', '没有导入成功：「资料」，点开看']);
  // The outcome comes first and does not depend on the name, so a long name cannot hide it.
  for (const length of [20, 60]) {
    const long = all.slice(0, 4).map(p => ({ ...p, path: 'D:\\' + '名'.repeat(length) }));
    assert.deepEqual(long.map(awayLabel), ['正在导入', '需要你确认', '导入好了', '没有导入成功']);
    for (const p of long) assert.ok(awayText(p).startsWith(awayLabel(p)));
    assert.equal(new Set(long.map(p => awayText(p).slice(0, 4))).size, 4);
  }
});

test('one press of a key takes one step: neither held down nor sent again does it agree to the next', () => {
  const gate = createPressGate<string>();
  assert.equal(gate.down('Enter', false, 'agree'), true);
  assert.equal(gate.down('Enter', true, 'answer'), false, 'the keyboard repeats it');
  assert.equal(gate.down('Enter', false, 'answer'), false, 'sent again without saying so');
  assert.equal(gate.down(' ', false, 'answer'), false, 'another key while the first is down');
  gate.up(' ', 'answer');
  gate.up('Enter', 'answer');
  assert.equal(gate.down('Enter', false, 'answer'), true, 'let go and pressed again');
});

/** Runs `usePressGate` for real on one button, without a page: `press` tells whether the button did something. */
function gatedButton(gated: boolean) {
  class FakeElement {
    contains(other: unknown) { return other === this; }
    closest() { return this; }
  }
  const page = globalThis as unknown as Record<string, unknown>;
  const before = { window: page.window, Element: page.Element };
  const listeners = new Map<string, ((e: unknown) => void)[]>();
  page.Element = FakeElement;
  page.window = { addEventListener: (type: string, on: (e: unknown) => void) => listeners.set(type, [...(listeners.get(type) ?? []), on]) };
  const button = new FakeElement();
  const internals = (React as unknown as Record<string, { ReactCurrentDispatcher: { current: unknown } }>).__SECRET_INTERNALS_DO_NOT_USE_OR_YOU_WILL_BE_FIRED;
  internals.ReactCurrentDispatcher.current = { useEffect: (run: () => void) => { run(); } };
  try {
    if (gated) usePressGate({ current: button as unknown as HTMLElement });
  } finally {
    internals.ReactCurrentDispatcher.current = null;
  }
  const send = (type: 'keydown' | 'keyup', target: unknown, repeat = false) => {
    let stopped = false;
    const stop = () => { stopped = true; };
    for (const on of listeners.get(type) ?? []) on({ key: 'Enter', repeat, target, isComposing: false, isTrusted: true, preventDefault: stop, stopPropagation: stop, stopImmediatePropagation: stop });
    return !stopped;
  };
  return { button, elsewhere: new FakeElement(), send, done: () => Object.assign(page, before) };
}

test('Enter held down on 取消 or 收起 does nothing on the button of the title bar that gets the focus back', () => {
  const read = (rel: string) => readFileSync(new URL('../src/components/' + rel, import.meta.url), 'utf8');
  for (const [file, id] of [
    ['TopBar.tsx', 'topbar-open-workspace-button'], ['LocalFolderDialog.tsx', 'local-import-pill'],
    ['ProjectWorkbench.tsx', 'project-overview'], ['world/WalletChip.tsx', 'wallet-chip'],
  ]) {
    const source = read(file);
    const ref = new RegExp(`<button\\s+ref=\\{(\\w+)\\}\\s+type="button"\\s+data-testid="${id}"`).exec(source)?.[1];
    const { button, elsewhere, send, done } = gatedButton(Boolean(ref) && new RegExp(`^  usePressGate\\(${ref}\\);$`, 'm').test(source));
    try {
      send('keydown', elsewhere);
      assert.equal(send('keydown', button, true), false, `${id}: the key that closed the panel repeats`);
      assert.equal(send('keydown', button), false, `${id}: sent again without saying so`);
      send('keyup', button);
      assert.equal(send('keydown', button), true, `${id}: a press of its own`);
      assert.equal(send('keydown', button, true), false, `${id}: and only once`);
    } finally {
      done();
    }
  }
});

test('a folder left out by mistake can be brought back', () => {
  const rule = ignoreRuleFor('素材 [旧]/');
  assert.deepEqual([ruleText(rule), ruleText('*.psd'), ruleText('/a.txt')], ['素材 [旧]/', '*.psd', '/a.txt']);
  const p = project({ ignore: [rule, '*.psd'] });
  assert.equal(reportChange(p, [], false, []), null);
  assert.deepEqual(reportChange(p, [], false, [rule]), { ignore: ['*.psd'] });
});

test('progress: the time left only once there is enough to go by, and a phase that is announced once', () => {
  const at = (files: number, bytes: number) => running({ status: 'COPYING', progress: { files, bytes, totalFiles: 1000, totalBytes: 1000, startedAt: 0 } });
  assert.equal(remainingText(running(), 60000), '');
  assert.equal(remainingText(at(10, 10), 60000), '', 'hardly begun');
  assert.equal(remainingText(at(500, 500), 3000), '', 'too early');
  assert.equal(remainingText(at(500, 500), 20000), '不到 1 分钟就好');
  assert.equal(remainingText(at(900, 250), 60000), '大约还要 3 分钟', 'the slower of files and bytes counts');
  assert.deepEqual([running(), at(1, 1), running({ status: 'RECORDING' }), running({ status: 'DELETING' })].map(phaseText), ['正在读取文件夹', '正在复制文件', '正在整理', '正在删除']);
});

test('every problem has words of its own, and no text shows an internal word', () => {
  const server = '服务端原文';
  for (const code of LOCAL_PROJECT_PROBLEM_CODES) {
    const text = problemText({ code, message: server });
    // Only a refused rule is told in the server's words: they name the rule.
    assert.equal(text === server, code === 'LOCAL_PROJECT_RULES_INVALID', code);
  }
  assert.match(problemText({ code: 'LOCAL_FOLDER_MISSING', message: '' }), /这?是一个新位置，需要重新导入；旧对话没有丢/);
  for (const file of ['localFolder/model.ts', 'components/LocalFolderDialog.tsx', 'components/ProjectWorkbench.tsx', 'api/errors.ts']) {
    assert.doesNotMatch(readFileSync(new URL('../src/' + file, import.meta.url), 'utf8'), /副本|内核/, file);
  }
});

test('a Git project that cannot be started on says so in plain words; everything else is untouched', () => {
  const failed = (why: string) => plainGitStart(`未启动：无法建立隔离 Git 工作树（${why}）`);
  assert.equal(failed('Cannot start on a detached Git HEAD: git symbolic-ref failed'), '未启动：项目没有停在分支上，先切回一个分支再派工');
  assert.equal(failed('disk full'), '未启动：无法建立隔离 Git 工作树（disk full）');
  // Both ends of it: the words the kernel really writes, and a member's own sentence.
  const dispatch = kernel('orchestrator/dispatch.rs');
  const outer = dispatch.match(/"(未启动：无法建立隔离 Git 工作树（\{err\}）)"/)?.[1];
  const detached = kernel('orchestrator/git_run.rs').split('Place::Detached { .. } => fail("')[1]?.split('"')[0];
  assert.ok(outer && detached && dispatch.includes('GitError::NoStart(why) => format!("未启动：{why}")'), 'the kernel writes this somewhere else now');
  // What the kernel says of a folder it cannot start on is shown as it is, and an earlier kernel's line as the same.
  const [, what, next] = kernel('worktree.rs').split(/pub fn what\(self\)|let next = match self/);
  const sentence = (at: string) => {
    const [first, then] = [what, next].map(part => part?.match(new RegExp(`NoStart::${at} => (?:\\{\\s*)?"([^"]+)"`))?.[1]);
    assert.ok(first && then, at);
    return `未启动：${first}。${then}。没有动你的文件夹。`;
  };
  for (const at of ['Gone', 'Unread', 'NotGit', 'NoCommit', 'Adrift', 'Storage']) assert.equal(plainGitStart(sentence(at)), sentence(at));
  // An earlier kernel did not look whether there is a history elsewhere: its line must not advise a first commit.
  for (const old of ['fatal: Needed a single revision', '项目还没有任何提交']) {
    assert.match(failed(old), /^未启动：当前分支上还没有提交.*请重新派工.*没有动你的文件夹。$/);
    assert.doesNotMatch(failed(old), /提交一次|任何提交/);
  }
  assert.equal(failed('这个文件夹不是 git 项目'), sentence('NotGit'));
  const agent = { id: 'codex', kind: 'cli', name: 'Codex', installed: true, status: 'IDLE' } as unknown as AgentInfo;
  const says = (why: string) => memberPresence({
    agent, isLeader: false, officeMember: undefined, latestThreads: [{ id: 't', agentId: 'codex', title: '接口', status: 'FAILED', updatedAt: 1, latestLine: why } as unknown as ThreadNode],
  }).sentence;
  assert.equal(says(outer.replace('{err}', detached)), '我这步没做成：未启动：项目没有停在分支上，先切回一个分支再派工');
  assert.equal(says(sentence('NoCommit')), '我这步没做成：' + sentence('NoCommit'));
  assert.match(readFileSync(new URL('../src/components/OfficeDirectoryView.tsx', import.meta.url), 'utf8'), /title=\{plainGitStart\(thr\.latestLine\)\}>\{plainGitStart\(thr\.latestLine\)\}/);
  assert.equal(plainGitStart('我在讲 Needed a single revision'), '我在讲 Needed a single revision');
});

test('a tab shows the name of the folder, on Windows too, and as much more as tells two apart', () => {
  const all = ['D:\\客户\\甲\\合同', 'D:\\客户\\乙\\合同', 'D:\\读书笔记', '/home/me/app'];
  assert.deepEqual(all.map(p => projectLabel(p, all)), ['甲/合同', '乙/合同', '读书笔记', 'app']);
  assert.equal(projectLabel('D:\\', ['D:\\']), 'D:\\');
});

test('a project is found by its folder whatever the separator, and on Windows whatever the case', () => {
  const all = [project({ path: 'D:\\资料\\A' }), project({ id: 'b', path: '/home/me/Docs' })];
  assert.equal(projectAt(all, 'd:/资料/a/')?.id, '0123456789ab');
  assert.equal(projectAt(all, '/home/me/Docs')?.id, 'b');
  assert.equal(projectAt(all, '/home/me/docs'), undefined);
  assert.equal(projectAt(all, 'D:\\资料'), undefined);
});

const HERE = { state: 'there', message: null } as const;

/** An API that records calls; each answer can be replaced. */
function harness(over: Partial<LocalFolderApi> = {}) {
  const calls: Array<[string, ...unknown[]]> = [];
  const opened: string[] = [];
  const base: LocalFolderApi = {
    inspect: async () => inspection(),
    list: async () => ({ projects: [] }),
    create: async () => ({ project: running() }),
    detail: async () => ({ project: project(), report: report(), volume: inspection().volume, defaultRules: [], folder: HERE, setAside: [] }),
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
  // The free space is part of the text the user sees, so it is part of the hash.
  const disk = volume({ writeBack: 'no', fileSystem: 'exFAT', freeBytes: 5 * 1024 * MIB });
  const h = harness({ inspect: async () => inspection({ volume: disk }) });
  await h.store.getState().pick('D:\\资料');
  assert.equal(folderStep(h.store.getState().flow!.inspection, null), 'consent');
  assert.deepEqual([h.names(), h.opened], [['inspect'], []]);
  await h.store.getState().agree();
  const hash = await textHash(CONSENT_TITLE, consentLines('D:\\资料', 'C:\\data', disk));
  assert.deepEqual(h.calls[1], ['create', { path: 'D:\\资料', consent: { accepted: true, textHash: hash } }]);
  assert.equal(h.store.getState().flow!.projectId, '0123456789ab');
  assert.ok(h.store.getState().projects['0123456789ab'].progress);
  // Put away while it runs: it never comes back by itself. A click opens the report, another one the project.
  h.store.getState().close();
  assert.deepEqual([h.store.getState().flow, h.store.getState().away], [null, ['0123456789ab']]);
  h.store.getState().receive(event(project()));
  await settle();
  assert.deepEqual([h.store.getState().flow, h.store.getState().away, h.opened], [null, ['0123456789ab'], []]);
  await h.store.getState().show('0123456789ab');
  assert.deepEqual([h.store.getState().flow!.report?.totalFiles, h.store.getState().away, h.opened], [1200, [], []]);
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
  const h = harness({ create: async () => ({ project: asking }), detail: async () => ({ project: asking, report: report(), volume: inspection().volume, defaultRules: [], folder: HERE, setAside: [] }) });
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
  // The kernel never deletes at the first word. With nothing on the disk the user has said it all; with something there, they are asked.
  for (const [more, calls] of [[{ files: 0 }, 2], [{ files: 1 }, 1], [{ files: 0, found: [{ kind: 'partial', text: '有一次没做完的导入留下的文件' }] }, 1]] as const) {
    const asked = harness({ remove: async (_id, seen) => { if (seen !== 'd1') throw refusal(more); return { ok: true }; } });
    asked.store.getState().receive(event(failed));
    await asked.store.getState().showReport(failed);
    asked.store.getState().receive(event(failed));
    await asked.store.getState().giveUp();
    assert.deepEqual([asked.names().filter(n => n === 'remove').length, asked.store.getState().flow === null], [calls, calls === 2]);
  }
});

test('a folder that is not there is told in words that are true, and a disk that is away is not called deleted', () => {
  assert.equal(folderAwayText(null), '');
  assert.equal(folderAwayText(HERE), '');
  assert.equal(folderAwayText({ state: 'diskAway', message: '磁盘没连上。' }), '磁盘没连上。', 'nothing about another place: this one comes back');
  assert.equal(folderAwayText({ state: 'noAnswer', message: '没有回应。' }), '没有回应。');
  for (const state of ['notThere', 'replaced'] as const) {
    assert.match(folderAwayText({ state, message: '原来的位置没有。' }), /^原来的位置没有。如果是搬走或改名了.*新位置，需要重新导入；旧对话没有丢/);
  }
  const missing = problemText({ code: 'LOCAL_FOLDER_MISSING', message: '' });
  for (const way of ['移动', '改名', '删除', '磁盘没接上']) assert.ok(missing.includes(way), way);
  // What removing takes and what it leaves.
  const lines = REMOVE_LINES.join('\n');
  for (const part of ['另存的那一份', '撤销以前写回用的记录', '找不回来', '以前的对话']) assert.ok(lines.includes(part), part);
  // Whether the user's own files are safe is only said by the kernel, which looked for the folder.
  assert.doesNotMatch(lines, /你自己的文件夹/);
});

const checked = (more: object = {}) => ({ digest: 'd1', path: 'D:\\data\\local\\0123456789ab', files: 2, bytes: 9, found: [], about: [], folder: HERE, changed: false, ...more });
const refusal = (more: object = {}) => Object.assign(new Error('还没有删'), { code: 'LOCAL_PROJECT_UNMERGED', check: checked(more) });

test('a project is removed only with the digest of what the user was shown', async () => {
  const away = { state: 'notThere', message: '找不到了。' } as const;
  const h = harness({
    detail: async () => ({ project: project(), report: report(), volume: inspection().volume, defaultRules: [], folder: away, setAside: [] }),
    remove: async (_id, seen) => { if (seen !== 'd1') throw refusal(); return { ok: true }; },
  });
  const s = h.store.getState;
  await s().showReport(project());
  assert.deepEqual([s().flow!.folder, h.names()], [away, ['detail']], 'looking at it removes nothing');
  await s().remove();
  assert.deepEqual([h.calls.at(-1), s().flow!.error, Object.keys(s().projects)], [['remove', '0123456789ab'], null, ['0123456789ab']]);
  assert.deepEqual(s().flow!.check, checked());
  s().keep();
  assert.deepEqual([s().flow!.check, h.names()], [null, ['detail', 'remove']], 'the no asks nobody');
  await s().remove();
  await s().remove(s().flow!.check!.digest);
  assert.deepEqual([h.calls.at(-1), s().flow, s().projects], [['remove', '0123456789ab', 'd1'], null, {}]);
  assert.deepEqual(h.opened, []);
});

test('a look that the user stopped is no failure: nothing was removed, and it can be asked again', async () => {
  const stop = Object.assign(new Error('已取消'), { code: 'LOCAL_PROJECT_CANCELLED' });
  let look = (_: unknown) => {};
  const h = harness({ remove: () => new Promise((_, reject) => { look = reject; }), cancel: async () => { throw new Error('too late'); } });
  const s = h.store.getState;
  await s().showReport(project());
  const asked = s().remove();
  await s().stopRemoving();
  assert.deepEqual([h.calls.at(-1), s().flow!.busy, s().flow!.stopped], [['cancel', '0123456789ab'], true, false], 'the removal itself answers');
  look(stop);
  await asked;
  assert.deepEqual([s().flow!.error, s().flow!.check, s().flow!.stopped, s().flow!.busy, Object.keys(s().projects)], [null, null, true, false, ['0123456789ab']]);
  const again = s().remove();
  assert.equal(s().flow!.stopped, false);
  look(refusal());
  await again;
  assert.deepEqual(s().flow!.check, checked());
});

test('ticks are stored first, then the copy is refreshed; an error stays in the panel', async () => {
  const h = harness({ refresh: async () => { throw new Error('这个文件夹正在导入'); } });
  await h.store.getState().showReport(project());
  await h.store.getState().again({ include: ['.env'] });
  assert.deepEqual(h.calls.slice(-2), [['update', '0123456789ab', { include: ['.env'] }], ['refresh', '0123456789ab']]);
  const flow = h.store.getState().flow!;
  assert.deepEqual([flow.busy, (flow.error as Error).message], [false, '这个文件夹正在导入']);
});

test('a reload after a lost connection finds the finished import: in the open panel, or in the title bar', async () => {
  for (const away of [false, true]) {
    const h = harness({ list: async () => ({ projects: [project()] }) });
    await h.store.getState().pick('D:\\资料');
    await h.store.getState().agree();
    if (away) h.store.getState().close();
    await h.store.getState().load();
    const s = h.store.getState();
    assert.deepEqual([s.flow?.report?.totalFiles, s.away.map(id => awayState(s.projects[id]))], away ? [undefined, ['done']] : [1200, []]);
  }
});

test('an import that was put away is not forgotten when another folder or report is opened', async () => {
  const second = running({ id: 'b', path: 'D:\\二' });
  const h = harness({ create: async ({ path }) => ({ project: path === 'D:\\二' ? second : running() }) });
  const s = h.store.getState;
  await s().pick('D:\\资料');
  await s().agree();
  s().close();
  await s().pick('D:\\二');
  assert.deepEqual(s().away, ['0123456789ab']);
  await s().agree();
  // Another folder while the panel is still open puts that one away as well.
  await s().pick('D:\\三');
  assert.deepEqual(s().away, ['0123456789ab', 'b']);
  s().receive(event(project({ status: 'NEEDS_APPROVAL', hasCopy: false, ask: { id: 'q', files: 1, bytes: 1 } })));
  assert.deepEqual([s().flow?.path, s().away.map(id => awayState(s().projects[id]))], ['D:\\三', ['ask', 'running']]);
  s().receive(event(null, 'b'));
  assert.deepEqual(s().away, ['0123456789ab'], 'a project that is gone has nothing to tell');
});

test('closed before the answer came: the import runs, and the title bar tells about it', async () => {
  let reply = (_: { project: LocalProject }) => {};
  const h = harness({ create: () => new Promise(resolve => { reply = resolve; }) });
  await h.store.getState().pick('D:\\资料');
  const agreed = h.store.getState().agree();
  while (!h.names().includes('create')) await settle();
  h.store.getState().close();
  reply({ project: running() });
  await agreed;
  assert.deepEqual([h.store.getState().flow, h.store.getState().away], [null, ['0123456789ab']]);
});

test('picking a folder with an open question again opens it, and the question stays in the title bar', async () => {
  const asking = project({ status: 'NEEDS_APPROVAL', ask: { id: 'q', files: 1, bytes: 1 } });
  const h = harness({ inspect: async () => inspection({ project: asking }) });
  await h.store.getState().showReport(project());
  await h.store.getState().again(null);
  h.store.getState().close();
  h.store.getState().receive(event(asking));
  await h.store.getState().pick('D:\\资料');
  assert.deepEqual([h.opened, h.store.getState().away], [['D:\\资料'], ['0123456789ab']]);
});

test('only the 「仍然导入」 button answers, and every way to pick a folder goes through the check', () => {
  const read = (rel: string) => readFileSync(new URL('../src/' + rel, import.meta.url), 'utf8');
  const dialog = read('components/LocalFolderDialog.tsx');
  assert.equal(dialog.match(/\.answer\(\)/g)?.length, 1);
  assert.match(dialog, /label="仍然导入"[\s\S]*?testId="local-folder-answer"[\s\S]*?onAgree=\{\(\) => \{ setNotTaken\(''\); void act\(\)\.answer\(\); \}\}/);
  assert.equal(dialog.match(/\.agree\(\)/g)?.length, 1);
  // One button agrees, and to the digest of the list that is on the screen (CopyCheck.tsx, leftover-copies.test.ts).
  assert.equal(dialog.match(/\.remove\([^)]/g)?.length, 1);
  assert.match(dialog, /<CopyAnswers check=\{flow\.check\}[^>]*yesId="local-folder-remove-yes"\s*onNo=\{[^\n]*\} onYes=\{digest => void act\(\)\.remove\(digest\)\}/);
  // The first click asks, also about what an earlier deletion has left.
  assert.match(dialog, /const askRemoval = \(\) => \{ setRemoving\(true\); void act\(\)\.remove\(\); \};/);
  // Another place for the folder goes through the same check as every other folder.
  assert.match(dialog, /await pickWorkspaceDirectory\(\);\s*if \(dir\) await act\(\)\.pick\(dir\)/);
  for (const file of ['App.tsx', 'components/TopBar.tsx']) {
    assert.match(read(file), /pickWorkspaceDirectory\(\);\s*if \(!?dir\)[^;]*;?\s*(await )?useLocalFolders\.getState\(\)\.pick\(dir\)|if \(dir\) await useLocalFolders\.getState\(\)\.pick\(dir\)/, file);
    assert.doesNotMatch(read(file), /openProject\(/, file);
  }
});
