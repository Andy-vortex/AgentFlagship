// Opening a folder that is not a Git repository: what each step shows, and the texts the user agrees
// to. Pure; the state lives in store.ts, the panel in components/LocalFolderDialog.tsx.
import type {
  LocalCopyCheck,
  LocalFolderInspection, LocalLeftOutList, LocalProject, LocalProjectDetail, LocalProjectReport, LocalProjectVolume, LocalSetAside, UpdateLocalProjectRequest,
} from '@agent-office/shared';
import { revealInvisibleCommandCharacters } from '@agent-office/shared/consent';

const MIB = 1024 * 1024;
const GIB = 1024 * MIB;
// The kernel does not send these limits; local-folder.test.ts holds each one to the kernel's source.
export const SINGLE_FILE_DEFAULT = 50 * MIB;
export const SINGLE_FILE_CEILING = 200 * MIB;
/** Past either, nothing lets a folder in (`Thresholds::V1` in crates/kernel/src/local/scan.rs). */
export const MOST_FILES = 20_000;
export const MOST_BYTES = 2 * GIB;
/** Room an import needs, as the kernel counts it (`needed_bytes` in crates/kernel/src/local/volume.rs). */
const NEED_TIMES = 3;
const NEED_EXTRA = 2 * GIB;
export const neededBytes = (content: number) => content * NEED_TIMES + NEED_EXTRA;

export type FolderStep = 'checking' | 'unsupported' | 'noGit' | 'gitSilent' | 'consent' | 'running' | 'ask' | 'tooLarge' | 'failed' | 'report';

/** What the panel shows for the folder being opened (or, with a copy already there, for its report). */
export function folderStep(inspection: LocalFolderInspection | null, project: LocalProject | null): FolderStep {
  if (project) {
    if (project.progress) return 'running';
    if (project.ask) return 'ask';
    if (project.status === 'TOO_LARGE') return 'tooLarge';
    return project.hasCopy ? 'report' : 'failed';
  }
  if (!inspection) return 'checking';
  if (inspection.kind === 'unsupported') return 'unsupported';
  switch (inspection.gitState) {
    case 'ready': return 'consent';
    // Both are known: the guide says which one it is.
    case 'missing':
    case 'tooOld': return 'noGit';
    // Nothing is known, so nobody is told to install what may well be there.
    default: return 'gitSilent';
  }
}

/** Git was asked and gave no answer; the first line says why. */
export const GIT_SILENT_TITLE = '这次没有等到 Git 的结果';
export function gitSilentLines(inspection: LocalFolderInspection): string[] {
  return [
    `${inspection.gitReason ?? 'Git 没有给出结果'}。`,
    '这不等于这台电脑没有装 Git，只是这一次没有问到，所以先停在这里。你的文件夹没有动过。',
    '过一会儿点「再试一次」。一直这样的话，重启电脑后再试。',
  ];
}

export function sizeText(bytes: number): string {
  if (bytes < 1024) return `${bytes} 字节`;
  const units = ['KB', 'MB', 'GB', 'TB'];
  let value = bytes / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value >= 100 || Number.isInteger(value) ? Math.round(value) : value.toFixed(1)} ${units[unit]}`;
}

export const countText = (n: number) => n.toLocaleString('en-US');

/** The last part of a path, with either separator. */
export function folderName(path: string): string {
  return path.split(/[\\/]/).filter(Boolean).pop() || path;
}

const PATH_SHOWN = 240;

/**
 * A path from the user's disk, all of it. What cannot be seen, or turns the reading direction round, is written out
 * (`\u202E`), and so are tabs and the spaces a page swallows, so that no name passes for another. For every row the
 * user ticks: two names cut in the middle can look the same.
 */
export function wholePath(path: string): string {
  return revealInvisibleCommandCharacters(path).replace(/\t/g, '\\u0009').replace(/(?<=^| ) | $/g, '\\u0020');
}

/** The same for a row that is only read: a very long path is cut in the middle and says so. */
export function shownPath(path: string): string {
  // Cut between characters, never inside one, and before writing out, so that no `\u202E` is cut in two.
  const all = [...path];
  const half = PATH_SHOWN / 2;
  if (all.length <= PATH_SHOWN) return wholePath(path);
  const [start, end] = [all.slice(0, half), all.slice(-half)].map(part => wholePath(part.join('')));
  return `${start}…（中间省略 ${countText(all.length - PATH_SHOWN)} 个字）…${end}`;
}

/** The shortest end of a path that no other project of the list shares, for its tab. */
export function projectLabel(path: string, paths: readonly string[]): string {
  const parts = (p: string) => p.split(/[\\/]/).filter(Boolean);
  const own = parts(path);
  for (let n = 1; n < own.length; n++) {
    const suffix = own.slice(-n).join('/');
    if (!paths.some(other => other !== path && parts(other).slice(-n).join('/') === suffix)) return suffix;
  }
  return path;
}

export const CONSENT_TITLE = '把这个文件夹交给成员？';

/** Everything the user agrees to before the internal copy is made; the panel shows exactly these lines. */
export function consentLines(path: string, dataDir: string, volume?: LocalProjectVolume): string[] {
  return [
    `文件夹：${path}`,
    `我们会把里面的文件另存一份到本软件自己的文件夹（${dataDir}），成员只在这一份上改。请留出大约文件夹大小 ${NEED_TIMES} 倍再加 ${sizeText(NEED_EXTRA)} 的空间${
      typeof volume?.freeBytes === 'number' ? `，那块磁盘现在还剩 ${sizeText(volume.freeBytes)}` : ''}。`,
    '检查和复核都通过后，才把改动写回你的文件夹。写回时可能在你的文件夹里新建、修改或删除文件；你自己改过的内容不会被直接覆盖。',
    '写回的那一瞬间，文件旁边会短暂出现一个以点开头的隐藏临时文件，正常写完就没有了；如果中途断电或拔掉磁盘，它可能会留下，下次打开本软件时会接着处理。除此之外，本软件不会在你的文件夹里放自己的东西。',
    '默认不会另存：名叫 node_modules、build、dist、out、target 等的文件夹（一般是程序自动生成的），.env 等可能含密码的文件，超过 ' +
      `${sizeText(SINGLE_FILE_DEFAULT)} 的文件，只在云端的文件，以及指向别处的链接。桌面快捷方式这类小文件会照常另存。导入后会分类列给你看，疑似敏感的可以逐个勾选纳入。`,
    // So today, and the same as OLD_CONTENT_LINES below: change them together.
    '导入过的内容会留在这个项目的内部历史里。以后把它加入忽略、取消勾选或从文件夹里删掉，只是不再同步新的，成员仍然能翻到以前那份；现在没有办法单独清掉。不想让成员看到的，请在导入前先移出文件夹。',
    // Each sentence is what the kernel does now (local/writeback, local/publish.rs, local/settle.rs): change them together.
    ...(volume?.writeBack === 'no'
      ? [`这个文件夹所在的磁盘${volume.fileSystem ? `（${volume.fileSystem} 格式）` : ''}不支持安全写回：可以导入，但成员的改动写不回去。建议换成电脑自带磁盘上的文件夹。`]
      : [
        '每次写回前，会先试一下这个磁盘能不能安全写回；不能就一个文件都不写，并告诉你原因。exFAT 或 FAT32 格式的 U 盘、移动硬盘一般能写回，接在苹果电脑上时可能不行，部分网络共享也可能不行。遇到不行的，建议把文件夹复制到电脑自带的硬盘上再用。',
        '文件夹在移动磁盘上时，写回过程中请不要拔盘。途中突然拔掉或断电，可能有的文件已经换成成员的版本、有的还没换，个别文件暂时不见。把磁盘接回原来的位置（盘符和文件夹的位置都不变），再点一次写回或重启本软件，就会接着写完，或者把内容恢复成写回之前的；断电时不见了的文件，会尽量用写回之前的备份补回来，那一刻你刚存的改动可能不在里面。收拾不了的会告诉你是哪几个。',
      ]),
    '如果这是搬过家或改过名的旧项目：这是一个新位置，需要重新导入。旧对话没有丢，还在原来的路径下。',
  ];
}

/** Beside 「开始导入」 while the consent does not fit: that it goes on, and why the button is off until its last line was in sight. */
export const CONSENT_BELOW = '下面还有内容，请往下看。';
export const CONSENT_UNREAD = '看到最后一项，才能点「开始导入」。';

export const ASK_TITLE = '这个文件夹比较大，仍然导入？';

/** The question about a large folder; again exactly what is shown. */
export function askLines(project: LocalProject): string[] {
  const ask = project.ask;
  if (!ask) return [];
  return [
    `文件夹：${project.path}`,
    `它有 ${countText(ask.files)} 个文件，共 ${sizeText(ask.bytes)}（已经去掉不复制的内容）。`,
    `导入会比较久，大约要占用 ${sizeText(neededBytes(ask.bytes))} 的空间；成员每次开工也会慢一些，可能因为准备太久而失败。`,
    '你同意后，以后刷新只要不超过现在这个大小就不再问；以后变得更大时会再问你一次。',
  ];
}

/** SHA-256 of the text the user saw, as the request carries it. */
export async function textHash(title: string, lines: readonly string[]): Promise<string> {
  const digest = await crypto.subtle.digest('SHA-256', new TextEncoder().encode([title, ...lines].join('\n')));
  return [...new Uint8Array(digest)].map(b => b.toString(16).padStart(2, '0')).join('');
}

export function progressText(project: LocalProject): string {
  const p = project.progress;
  if (!p) return '';
  switch (project.status) {
    case 'COPYING':
      return `正在复制：${countText(p.files)} / ${countText(p.totalFiles ?? 0)} 个文件 · ${sizeText(p.bytes)}`;
    case 'RECORDING':
      return '文件已经复制完，正在整理，文件多时要等一会儿…';
    case 'DELETING':
      return '正在删除给成员用的那一份…';
    default:
      return p.files > 0 ? `正在读取文件夹：${countText(p.files)} 个文件 · ${sizeText(p.bytes)}` : '正在读取文件夹…';
  }
}

/** 0…1 while the total is known and files are being copied; `null` otherwise. */
export function progressShare(project: LocalProject): number | null {
  const p = project.progress;
  if (!p || project.status !== 'COPYING' || !p.totalFiles) return null;
  return Math.min(1, p.files / p.totalFiles);
}

/** The phase alone, for screen readers: the counting line changes every second and is not announced. */
export function phaseText(project: LocalProject): string {
  switch (project.status) {
    case 'COPYING': return '正在复制文件';
    case 'RECORDING': return '正在整理';
    case 'DELETING': return '正在删除';
    default: return '正在读取文件夹';
  }
}

export type AwayState = 'running' | 'ask' | 'failed' | 'done';

/** How an import whose panel was put away stands, for the title bar. */
export function awayState(project: LocalProject): AwayState {
  if (project.progress) return 'running';
  if (project.ask) return 'ask';
  return project.status === 'READY' && project.hasCopy && !project.problem ? 'done' : 'failed';
}

/** The outcome alone, without the name: a long name must never push it out of sight. */
export function awayLabel(project: LocalProject): string {
  switch (awayState(project)) {
    case 'running': return project.status === 'DELETING' ? '正在删除' : '正在导入';
    case 'ask': return '需要你确认';
    case 'failed': return '没有导入成功';
    default: return '导入好了';
  }
}

export function awayText(project: LocalProject): string {
  const running = awayState(project) === 'running';
  return `${awayLabel(project)}${running ? '' : '：'}「${folderName(project.path)}」${running ? '' : '，点开看'}`;
}

/** The names the default list skips, folders first, without the rules the user switched off. */
export function skippedNames(rules: ReadonlyArray<{ rule: string }>, disabled: readonly string[]): string[] {
  const names = rules.map(r => r.rule).filter(rule => !disabled.includes(rule));
  return [...names.filter(n => n.endsWith('/')), ...names.filter(n => !n.endsWith('/'))].map(n => n.replace(/\/$/, ''));
}

/** Under a list that scrolls: how many there are, so that nobody takes the visible rows for all of them. */
export function listNote(shown: number, total: number): string {
  if (total > shown) return `共 ${countText(total)} 个，这里列出前 ${countText(shown)} 个，还有 ${countText(total - shown)} 个没有列出。往下滚动查看。`;
  return shown > 7 ? `共 ${countText(shown)} 个，往下滚动查看全部。` : '';
}

/** Rough time left while files are copied, once there is enough to go by; '' otherwise. */
export function remainingText(project: LocalProject, now: number): string {
  const share = progressShare(project);
  const p = project.progress;
  if (!p || share === null) return '';
  const done = Math.min(share, p.totalBytes ? p.bytes / p.totalBytes : 1);
  const spent = now - p.startedAt;
  if (done < 0.05 || spent < 5000) return '';
  const minutes = Math.ceil((spent * (1 - done)) / done / 60000);
  return minutes <= 1 ? '不到 1 分钟就好' : `大约还要 ${countText(minutes)} 分钟`;
}

/** What to do when the folder has moved: another place is another project, and nothing of the old one is lost. */
export const MOVED_TEXT = '如果是搬走或改名了，请打开新位置：那是一个新位置，需要重新导入；旧对话没有丢，还在原来的路径下。';

/** The folder is not where it was, or nobody can tell: told in the words that came with it, and what can be done. '' when it is there. */
export function folderAwayText(folder: LocalProjectDetail['folder'] | null): string {
  if (!folder || folder.state === 'there') return '';
  return (folder.message ?? '') + (folder.state === 'notThere' || folder.state === 'replaced' ? MOVED_TEXT : '');
}

/** The button, by the name the kernel gives it in its messages (`recognize.rs`). */
export const RECOGNIZE_LABEL = '这就是我的项目文件夹，重新认它';
export const recognizedText = '认下了：以后就写回这个文件夹。没写回的成果，可以在恢复区再点“写回文件夹”。';

/** Whether the user has to say first whose folder that is. */
export function asksWhoseFolder(folder: LocalProjectDetail['folder'] | null): folder is LocalProjectDetail['folder'] & { shown: string } {
  return (folder?.state === 'otherFolder' || folder?.state === 'unsureFolder') && !!folder.shown;
}

export const FOLDER_BACK_TEXT = '上次读取时没有找到这个文件夹，现在它在了。重新读取一次就行。';

export const REMOVE_TITLE = '移除这个项目？';

/** What removing a project takes and what it leaves; where the user's own files are is told by the kernel, which looked (`LocalCopyCheck.about`). */
export const REMOVE_LINES = [
  '会删掉：本软件为这个项目另存的那一份，以及撤销以前写回用的记录。删掉后找不回来。',
  '会留下：以前的对话。',
];

/** What came with a refused deletion; `null` when it was refused for another reason. */
export function checkOf(error: unknown): LocalCopyCheck | null {
  const { code, check } = (error ?? {}) as { code?: string; check?: LocalCopyCheck };
  return code === 'LOCAL_PROJECT_UNMERGED' && check && typeof check.digest === 'string' ? check : null;
}

export const STOPPED_TEXT = '已取消，什么都没有动。';

/** The user stopped the look before anything was deleted. */
export const wasStopped = (error: unknown): boolean => (error as { code?: string } | null)?.code === 'LOCAL_PROJECT_CANCELLED';

/** Why the last import, refresh or delete did not end well, in the panel's own words. */
export function problemText(problem: NonNullable<LocalProject['problem']>): string {
  switch (problem.code) {
    case 'LOCAL_PROJECT_TOO_LARGE': return '这个文件夹太大，不能导入。';
    case 'LOCAL_PROJECT_DISK_FULL': return '磁盘放不下，这次导入已经撤销。清理出一些空间后再试。';
    case 'LOCAL_PROJECT_CANCELLED': return '你取消了这次读取。';
    case 'LOCAL_PROJECT_INTERRUPTED': return '上次导入没有做完就停下了，需要重新导入。';
    case 'LOCAL_PROJECT_CHANGED': return '你改了要导入的内容，需要重新读取一次。';
    case 'LOCAL_PROJECT_COPY_FAILED': return '文件没有另存成功。请再试一次；如果总是这样，重启本软件后再试。';
    // The kernel's own sentence: how Git ended, and that nothing was touched.
    case 'GIT_NOT_RESPONDING': return `${problem.message}。`;
    case 'LOCAL_PROJECT_DELETE_FAILED': return `${problem.message}。软件不会自己接着删。要删的话，关掉可能正在用它的程序，再点一次「移除这个项目」，看过现在有的内容再确认；还要用的话，重新读取一次。`;
    case 'LOCAL_PROJECT_REMOVAL_STOPPED': return `${problem.message}。要接着用，点「重新读取文件夹」，会改回原来的名字；不要它的话，点「移除这个项目」，看过里面的内容再确认。`;
    case 'LOCAL_FOLDER_MISSING': return '文件夹找不到了：可能被移动、改名或删除，也可能是它所在的磁盘没接上。' + MOVED_TEXT;
    case 'LOCAL_FOLDER_IS_GIT': return '这个文件夹现在在一个 Git 仓库里，不再按普通文件夹读取。';
    case 'LOCAL_FOLDER_UNREADABLE': return '读不了这个文件夹，请检查权限。';
    default: return problem.message;
  }
}

/** A removal that stopped on its way, for the card of the project; '' for every other project. */
export function removalStoppedText(project: LocalProject): string {
  switch (project.problem?.code) {
    case 'LOCAL_PROJECT_REMOVAL_STOPPED': return '上次移除停在了半路，里面的文件都还在，现在不能派工';
    case 'LOCAL_PROJECT_DELETE_FAILED': return '上次移除没有做完，现在不能派工';
    default: return '';
  }
}

/** What was moved out of the copy because it may be nowhere else. */
export function setAsideText(one: LocalSetAside): string {
  const names = one.names.map(shownPath).join('、');
  return `有 ${countText(one.files)} 个文件只在给成员用的那一份里有，更新时怕弄丢，原样挪了出来：${names}${one.files > one.names.length ? ' 等' : ''}。要留的请从下面这个文件夹拿走，不要的可以自己删掉。`;
}

/** What the kernel measured about the disk, when it means trouble; nothing while it is unknown. */
export function volumeWarnings(volume: LocalProjectVolume | null): string[] {
  if (!volume) return [];
  const out: string[] = [];
  if (volume.enough === false && volume.freeBytes !== null && volume.neededBytes !== null) {
    out.push(`磁盘空间不够：大约需要 ${sizeText(volume.neededBytes)}，现在只剩 ${sizeText(volume.freeBytes)}。`);
  }
  if (volume.writeBack === 'no') out.push(`这个文件夹所在的磁盘${volume.fileSystem ? `（${volume.fileSystem} 格式）` : ''}不支持安全写回，成员的改动写不回去。建议换成电脑自带磁盘上的文件夹。`);
  return out;
}

/** How large the refused folder is, and the limits. */
export function tooLargeText(report: LocalProjectReport | null): string {
  const limit = `最多能导入 ${countText(MOST_FILES)} 个文件、共 ${sizeText(MOST_BYTES)}`;
  if (!report) return `${limit}。把用不着的大文件夹去掉，再重新导入。`;
  return `${limit}。这个文件夹${report.truncated ? '至少' : ''}有 ${countText(report.totalFiles)} 个文件、共 ${sizeText(report.totalBytes)}（已经去掉默认不另存的内容）。`;
}

/** What would be left without the picked folders. */
export function leftAfter(report: LocalProjectReport, picked: readonly string[]): string {
  const gone = report.largestDirs.filter(d => picked.includes(d.path));
  if (!gone.length) return '';
  if (report.truncated) return '文件太多，没有全部数完；去掉勾选的之后再数一次。';
  const files = report.totalFiles - gone.reduce((n, d) => n + d.files, 0);
  const bytes = report.totalBytes - gone.reduce((n, d) => n + d.bytes, 0);
  return `去掉勾选的，还剩 ${countText(files)} 个文件、共 ${bytes > MOST_BYTES && bytes < MOST_BYTES * 1.05 ? `${sizeText(MOST_BYTES)} 多一点` : sizeText(bytes)}${files > MOST_FILES || bytes > MOST_BYTES ? '，仍然超过上限，还要再去掉一些' : ''}。`;
}

/** A rule that leaves out exactly this folder of the project (special characters escaped). */
export function ignoreRuleFor(path: string): string {
  return '/' + path.replace(/[\\*?[\]{} ]/g, '\\$&');
}

/** A stored rule as the user knows it: the folder's own path when `ignoreRuleFor` made it. */
export function ruleText(rule: string): string {
  return rule.startsWith('/') && rule.endsWith('/') ? rule.slice(1).replace(/\\([\\*?[\]{} ])/g, '$1') : rule;
}

export interface LeftOutSection {
  key: keyof LocalProjectReport['leftOut'];
  title: string;
  hint: string;
  list: LocalLeftOutList;
}

export const OLD_CONTENT_TITLE = '以前导入过、现在不想让成员读到的内容';

/** Wherever the panel says that something is left out: true of new content only, the copy keeps its Git history. */
export const OLD_CONTENT_HINT = `以前导入过的，旧内容还在项目历史里，成员仍然读得到，见最下面的「${OLD_CONTENT_TITLE}」。`;

/** What is so today, and the way out there is today; packages/kernel-conformance/test/local-ignored-later.test.ts holds the kernel to it. */
export const OLD_CONTENT_LINES = [
  '加入忽略、取消勾选或从文件夹里删掉，管的都是以后：重新读取之后不再同步。之前已经导入过的旧版本还在项目历史里，成员仍然读得到。本软件现在不能把它们从历史里单独清掉。',
  '眼下能做的：先把还没写回的成果写回，把这些内容移出文件夹，再给文件夹改个名字，用本软件重新打开。它会当作新项目重新导入，新项目的历史里没有这些旧内容。',
  '原来的项目、它的历史和旧对话都还在本软件里，不要再用它派工。已经被读过的收不回来；如果里面有密码或密钥，请换成新的。',
];

/** Whether anything is left out that may have been imported before. */
export function mayHaveOldContent(project: LocalProject, report: LocalProjectReport): boolean {
  return report.ignored > 0 || project.ignore.length > 0 || leftOutSections(report, project.include).length > 0;
}

const LEFT_OUT: Array<Pick<LeftOutSection, 'key' | 'title' | 'hint'>> = [
  { key: 'sensitive', title: '疑似敏感的文件', hint: '名字看起来像密码或密钥，所以这次没有导入。确认没问题的可以逐个勾选纳入，纳入后成员和它们用的模型服务都能看到内容。勾选文件夹会纳入里面的文件，其中名字敏感的仍会单独列出。' + OLD_CONTENT_HINT },
  { key: 'tooLarge', title: '太大的文件', hint: '超过单个文件上限，这次没有导入。' + OLD_CONTENT_HINT },
  { key: 'cloudOnly', title: '只在云端的文件', hint: '读取会触发下载，所以没有碰。先在网盘里把它们下载到本机，再重新读取。' },
  { key: 'unreadable', title: '读不到的文件', hint: '正被别的程序占用或没有权限。处理好之后再重新读取。' },
  { key: 'links', title: '指向别处的链接', hint: '不会跟着链接去别的地方，也不能纳入。' },
  { key: 'unsupportedNames', title: '名字无法识别的文件', hint: '改成普通的名字后再重新读取。' },
];

/** The kinds of left-out files that occur, in a fixed order. Files already ticked are listed first. */
export function leftOutSections(report: LocalProjectReport, include: readonly string[]): LeftOutSection[] {
  return LEFT_OUT.map(section => ({ ...section, list: report.leftOut[section.key] }))
    .filter(section => section.list.total > 0 || (section.key === 'sensitive' && include.length > 0));
}

/** What the ignore rules left out: the folders by name, the files as a number. `null` when nothing was. */
export function ignoredSection(report: LocalProjectReport): { title: string; hint: string; list: LocalLeftOutList | null } | null {
  if (!report.ignored) return null;
  const list = report.ignoredFolders;
  // Stored by a version that only counted: that is not "no folder".
  if (!list) return { title: `按忽略规则跳过的：${countText(report.ignored)} 项`, hint: '那次读取只记了个数。重新读取一次文件夹，这里就会列出跳过的文件夹。' + OLD_CONTENT_HINT, list: null };
  const files = report.ignored - list.total;
  if (!list.total) return { title: `按忽略规则跳过的：${countText(files)} 个文件`, hint: '跳过的都是单个的文件，没有整个跳过的文件夹。' + OLD_CONTENT_HINT, list: null };
  return {
    title: `按忽略规则跳过的文件夹：${countText(list.total)} 个`,
    hint: `这次没有导入它们，从现在起不再同步。${OLD_CONTENT_HINT}${files > 0 ? `另外还跳过了 ${countText(files)} 个单个的文件，这里不列出。` : ''}`,
    list,
  };
}

const NOTES: Array<{ key: keyof LocalProjectReport['notes']; text: (n: string) => string }> = [
  { key: 'kept', text: n => `${n} 个文件这次读不到，成员看到的还是上次的内容` },
  { key: 'nestedRepos', text: n => `${n} 个子文件夹自己带版本记录，写回时会改到它们的文件` },
  { key: 'readOnly', text: n => `${n} 个文件是只读的，写回时不会改它们` },
  { key: 'hardLinks', text: n => `${n} 个文件和别处共用同一份内容，写回时不会改它们` },
  { key: 'longPaths', text: n => `${n} 个文件的路径很长，有些成员的工具可能打不开` },
];

export function noteLines(report: LocalProjectReport): Array<{ key: string; text: string; paths: string[] }> {
  return NOTES.filter(n => report.notes[n.key].total > 0)
    .map(n => ({ key: n.key, text: n.text(countText(report.notes[n.key].total)), paths: report.notes[n.key].items.map(i => i.path) }));
}

export function summaryText(report: LocalProjectReport): string {
  const out = leftOutSections(report, []).reduce((n, s) => n + s.list.total, 0);
  return `已纳入 ${countText(report.totalFiles)} 个文件（${sizeText(report.totalBytes)}）` +
    (out ? `，另有 ${countText(out)} 项没有纳入` : report.ignored ? '' : '，没有漏掉的文件') +
    (report.ignored ? `；按忽略规则跳过 ${countText(report.ignored)} 项` : '') + '。';
}

/** Raising the per-file limit helps only when a left-out file fits under the ceiling. */
export function canRaiseLimit(project: LocalProject, report: LocalProjectReport): boolean {
  return project.singleFileBytes < SINGLE_FILE_CEILING && report.leftOut.tooLarge.items.some(i => (i.bytes ?? Infinity) <= SINGLE_FILE_CEILING);
}

/** What the ticks change, or `null` when they change nothing. */
export function reportChange(
  project: LocalProject, ticked: readonly string[], raiseLimit: boolean, restored: readonly string[] = [],
): UpdateLocalProjectRequest | null {
  const change: UpdateLocalProjectRequest = {};
  if (project.ignore.some(rule => restored.includes(rule))) change.ignore = project.ignore.filter(rule => !restored.includes(rule));
  if (ticked.length !== project.include.length || ticked.some(p => !project.include.includes(p))) change.include = [...ticked];
  if (raiseLimit && project.singleFileBytes < SINGLE_FILE_CEILING) change.singleFileBytes = SINGLE_FILE_CEILING;
  return Object.keys(change).length ? change : null;
}

/** Paths as they compare between the project list and the registry: one separator, Windows drives without case. */
function comparable(path: string): string {
  const p = path.replace(/\\/g, '/').replace(/(?<=[^/:])\/+$/, '');
  return /^[a-z]:/i.test(p) || p.startsWith('//') ? p.toLowerCase() : p;
}

export function projectAt(projects: Iterable<LocalProject>, path: string): LocalProject | undefined {
  const wanted = comparable(path);
  for (const project of projects) if (comparable(project.path) === wanted) return project;
  return undefined;
}
