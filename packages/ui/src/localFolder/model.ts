// Opening a folder that is not a Git repository: what each step shows, and the texts the user agrees
// to. Pure; the state lives in store.ts, the panel in components/LocalFolderDialog.tsx.
import type {
  LocalFolderInspection, LocalLeftOutList, LocalProject, LocalProjectReport, UpdateLocalProjectRequest,
} from '@agent-office/shared';

const MIB = 1024 * 1024;
export const SINGLE_FILE_CEILING = 200 * MIB;

export type FolderStep = 'checking' | 'unsupported' | 'noGit' | 'consent' | 'running' | 'ask' | 'tooLarge' | 'failed' | 'report';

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
  return inspection.gitAvailable ? 'consent' : 'noGit';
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

export const CONSENT_TITLE = '把这个文件夹交给成员？';

/** Everything the user agrees to before the internal copy is made; the panel shows exactly these lines. */
export function consentLines(path: string, dataDir: string): string[] {
  return [
    `文件夹：${path}`,
    `我们会在这台电脑上给它存一份内部副本（放在 ${dataDir}）。请留出大约文件夹大小 3 倍再加 2 GB 的空间。`,
    '成员只改副本。检查和复核都通过后，才把改动写回你的文件夹；你自己改过的内容不会被直接覆盖。',
    '写回的那一瞬间，文件旁边会短暂出现一个以点开头的临时文件，写完就没有了。除此之外，不会往你的文件夹里放别的东西。',
    '默认不复制：依赖和构建产物（例如 node_modules）、.env 等可能含密码的文件、超过 50 MB 的文件、只在云端的文件和快捷方式。导入后会分类列给你看，疑似敏感的可以逐个勾选纳入。',
    '如果文件夹在 exFAT 或 FAT32 的 U 盘、移动硬盘上，可以导入，但改动写不回去。',
    '如果这是搬过家或改过名的旧项目：这里算一个新位置，需要重新导入；旧对话没有丢，还在原来的路径下。',
  ];
}

export const ASK_TITLE = '这个文件夹比较大，仍然导入？';

/** The question about a large folder; again exactly what is shown. */
export function askLines(project: LocalProject): string[] {
  const ask = project.ask;
  if (!ask) return [];
  return [
    `文件夹：${project.path}`,
    `它有 ${countText(ask.files)} 个文件，共 ${sizeText(ask.bytes)}（已经去掉不复制的内容）。`,
    '首次导入会比较久，成员每次开工也会慢一些，可能因为准备太久而失败。',
    '这次确认只对这一次导入有效；以后刷新时如果仍然这么大，会再问你一次。',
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
      return '正在整理副本，文件多时要等一会儿…';
    case 'DELETING':
      return '正在删除内部副本…';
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

/** A rule that leaves out exactly this folder of the project (special characters escaped). */
export function ignoreRuleFor(path: string): string {
  return '/' + path.replace(/[\\*?[\]{} ]/g, '\\$&');
}

export interface LeftOutSection {
  key: keyof LocalProjectReport['leftOut'];
  title: string;
  hint: string;
  list: LocalLeftOutList;
}

const LEFT_OUT: Array<Pick<LeftOutSection, 'key' | 'title' | 'hint'>> = [
  { key: 'sensitive', title: '疑似敏感的文件', hint: '名字看起来像密码或密钥，成员看不到。确认没问题的可以逐个勾选纳入；勾选文件夹会纳入里面的文件，其中名字敏感的仍会单独列出。' },
  { key: 'tooLarge', title: '太大的文件', hint: '超过单个文件上限，成员看不到。' },
  { key: 'cloudOnly', title: '只在云端的文件', hint: '读取会触发下载，所以没有碰。先在网盘里把它们下载到本机，再刷新。' },
  { key: 'unreadable', title: '读不到的文件', hint: '正被别的程序占用或没有权限。处理好之后再刷新。' },
  { key: 'links', title: '快捷方式和链接', hint: '不会跟着链接去别的地方，也不能纳入。' },
  { key: 'unsupportedNames', title: '名字无法识别的文件', hint: '改成普通的名字后再刷新。' },
];

/** The kinds of left-out files that occur, in a fixed order. Files already ticked are listed first. */
export function leftOutSections(report: LocalProjectReport, include: readonly string[]): LeftOutSection[] {
  return LEFT_OUT.map(section => ({ ...section, list: report.leftOut[section.key] }))
    .filter(section => section.list.total > 0 || (section.key === 'sensitive' && include.length > 0));
}

const NOTES: Array<{ key: keyof LocalProjectReport['notes']; text: (n: string) => string }> = [
  { key: 'kept', text: n => `${n} 个文件这次读不到，副本里保留的是上次的内容` },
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
    (out ? `，另有 ${countText(out)} 项没有纳入` : '，没有漏掉的文件') +
    (report.ignored ? `；按忽略规则跳过 ${countText(report.ignored)} 项` : '') + '。';
}

/** Raising the per-file limit helps only when a left-out file fits under the ceiling. */
export function canRaiseLimit(project: LocalProject, report: LocalProjectReport): boolean {
  return project.singleFileBytes < SINGLE_FILE_CEILING && report.leftOut.tooLarge.items.some(i => (i.bytes ?? Infinity) <= SINGLE_FILE_CEILING);
}

/** What the ticks change, or `null` when they change nothing. */
export function reportChange(project: LocalProject, ticked: readonly string[], raiseLimit: boolean): UpdateLocalProjectRequest | null {
  const change: UpdateLocalProjectRequest = {};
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
