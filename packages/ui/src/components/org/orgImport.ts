// What the export button writes and how the import preview says each change (POST /api/org/check). Pure, so
// node can test it. Every word that comes out of a file stays plain text: nothing here builds markup or links.
import type { OrgBadge, OrgExportDocument, OrgGrantKey, OrgImportChange, OrgImportField, OrgImportValue, OrgPayChange, OrgProblem, OrgTaskRole } from '@agent-office/shared';
import { ORG_LIMITS, ORG_USER_NODE } from '@agent-office/shared/org';
import { ORG_BADGE_NAME } from '../../org/badges.ts';
import type { OrgApiError } from '../../org/api.ts';
import { describeFailure } from '../../api/errors.ts';
import { PAY_TEXT, payDoes, payIntro } from './orgPay.ts';
import { ALLOW_TEXT, GRANT_TEXT, ORG_TEXT, ROLE_TEXT, mcpToolName } from './orgText.ts';

export const EXPORT_FILE_NAME = 'agentflagship-org.json';

/** Spread over lines for people, unless only the short form still fits an import. */
export function exportText(document: OrgExportDocument): string {
  const spread = `${JSON.stringify(document, null, 2)}\n`;
  return fitsImport(spread) ? spread : JSON.stringify(document);
}

/** Whether an import would read it: an organization stored right at the limit can come out a little longer. */
export const fitsImport = (text: string): boolean => new TextEncoder().encode(text).length <= ORG_LIMITS.exportBytes;

/** The text of a chosen file, or why it is none. The kernel checks everything else. */
export async function readImportFile(file: Blob): Promise<{ text: string } | { problem: string }> {
  if (file.size > ORG_LIMITS.exportBytes) return { problem: '文件太大了，最大 2 MB。' };
  try {
    return { text: new TextDecoder('utf-8', { fatal: true }).decode(await file.arrayBuffer()) };
  } catch {
    return { problem: '读不出这个文件，或它不是 UTF-8 文本。' };
  }
}

const FIELD_TEXT: Readonly<Record<string, string>> = {
  name: '名字', rank: '职级', badge: '徽章颜色', sortOrder: '排列顺序', payMultiplierPct: PAY_TEXT.title,
  'duties.summary': '一句话职责', 'duties.items': '具体职责', 'duties.focusRoles': '擅长', 'duties.tags': '展示标签',
  positionId: '职位', departmentId: '部门', reportsTo: '汇报给', personalDuty: '个人职责',
  'rules.subtreeDispatch': '主控只能把活派给自己的下属', 'rules.reviewerOutranks': '复核人的职级要高过所有干活的人',
};

export function fieldLabel(field: string): string {
  const [group, key] = field.split('.');
  const grant = GRANT_TEXT[key as OrgGrantKey]?.label;
  if (group === 'grants' && grant) return grant;
  if (group === 'limits' && grant) return `个人限制：${grant}`;
  return FIELD_TEXT[field] ?? field;
}

const LIST_FIELDS = new Set(['duties.items', 'grants.writeScope', 'limits.writeScope']);

/** One side of a field, as lines of plain text. `nameOf` also names the skills of a list. */
export function valueLines(field: string, value: OrgImportValue, nameOf: (agentId: string) => string): string[] {
  const key = field.split('.').at(-1)!;
  if (key === 'positionId') return [value === null ? '没有职位' : String(value)];
  if (key === 'departmentId') return [value === null ? '没有部门' : String(value)];
  if (key === 'reportsTo') return [value === null ? '没有指定' : value === ORG_USER_NODE ? '你' : nameOf(String(value))];
  if (field.startsWith('limits.') && value === null) return ['跟职位走'];
  if (typeof value === 'boolean') return [field.startsWith('rules.') ? (value ? '开' : '关') : value ? '允许' : '不允许'];
  if (Array.isArray(value)) {
    if (key === 'writeScope' && !value.length) return ['不限'];
    if (key === 'roles' && !value.length) return ['一类都不接'];
    if (key === 'skills' || key === 'mcpTools') return value.length ? value.map(key === 'skills' ? nameOf : mcpToolName) : [ALLOW_TEXT.none];
    if (!value.length) return ['没有'];
    if (key === 'roles' || key === 'focusRoles') return [value.map((r) => ROLE_TEXT[r as OrgTaskRole] ?? r).join('、')];
    return LIST_FIELDS.has(field) ? value : [value.join('、')];
  }
  if (value === null) return [key === 'timeLimitSecs' ? '跟随通用设置' : key === 'maxAttempts' ? '6 次' : '不限'];
  if (key === 'payMultiplierPct') return [`${value}%`];
  if (key === 'timeLimitSecs') return [`${value} 秒`];
  if (key === 'maxTasksPerRun') return [`${value} 个`];
  if (key === 'maxAttempts') return [`${value} 次`];
  if (key === 'badge') return [ORG_BADGE_NAME[value as OrgBadge] ?? String(value)];
  return [value === '' ? '没有' : String(value)];
}

export const CHANGE_TEXT: Readonly<Record<OrgImportChange['change'], string>> = { added: '新增', changed: '修改', removed: '删除' };

/** The parts of the preview, in the order they are shown. */
export const SECTIONS: readonly { subject: OrgImportChange['subject']; title: string; unit: string }[] = [
  { subject: 'rules', title: '全公司规则', unit: '' },
  { subject: 'position', title: '职位', unit: '个职位' },
  { subject: 'department', title: '部门', unit: '个部门' },
  { subject: 'member', title: '谁担任什么', unit: '位成员的安排' },
];

/** What the file changes, in one sentence. */
export function introOf(changes: readonly OrgImportChange[], pay: readonly OrgPayChange[]): string {
  if (!changes.length && !pay.length) return '和现在的组织架构一样，没有要改的。';
  const rest = changes.length ? summaryOf(changes) : '没有别的改动';
  return `${rest}${payIntro(pay.length)}。确认之前什么都不会改。`;
}

/** 「新增 1 个职位、修改 2 个职位、删除 1 位成员的安排」 */
export function summaryOf(changes: readonly OrgImportChange[]): string {
  const parts = SECTIONS.flatMap(({ subject, unit }) => {
    if (subject === 'rules') return changes.some((c) => c.subject === 'rules') ? ['修改全公司规则'] : [];
    return (['added', 'changed', 'removed'] as const).flatMap((kind) => {
      const n = changes.filter((c) => c.subject === subject && c.change === kind).length;
      return n ? [`${CHANGE_TEXT[kind]} ${n} ${unit}`] : [];
    });
  });
  return parts.join('、');
}

const isDuty = (field: OrgImportField) => field.field.startsWith('duties.') || field.field === 'personalDuty';
/** An empty text that stays empty says nothing to read. */
const says = (value: OrgImportValue) => value !== null && value !== '' && !(Array.isArray(value) && !value.length);

/**
 * What the user has to say yes to before importing (ruling Q8): the duty texts and the permissions, each on its own. A
 * member in `pay` may get another position. The multipliers there have ticks of their own and wait for none.
 */
export function toConfirm(changes: readonly OrgImportChange[], pay: readonly OrgPayChange[] = []): { duties: boolean; permissions: boolean; wider: number } {
  const fields = changes.flatMap((c) => c.fields);
  return {
    duties: fields.some((f) => isDuty(f) && (says(f.before) || says(f.after))),
    permissions: changes.some((c) => c.subject !== 'department' && c.fields.some((f) => /^(grants|limits|rules)\.|^(positionId|reportsTo|rank|payMultiplierPct)$/.test(f.field))) || pay.some((row) => row.subject === 'member'),
    wider: fields.filter((f) => f.wider).length + pay.filter((row) => row.wider).length,
  };
}

/** Whether everything there is to confirm was ticked. An import that would change nothing is made only to switch the limits off. */
export function mayImport(
  { changes, pay }: { changes: readonly OrgImportChange[]; pay: readonly OrgPayChange[] }, seen: { duties: boolean; permissions: boolean },
  accepted: ReadonlySet<string>, enforced: boolean,
): boolean {
  const ask = toConfirm(changes, pay);
  return (!ask.duties || seen.duties) && (!ask.permissions || seen.permissions) && (changes.length > 0 || payDoes(pay, accepted) || enforced);
}

/** What the import does to the switch, `enforced` being how it is now. */
export const enforcementText = (enforced: boolean): string => (enforced ? ORG_TEXT.importTurnsOff : ORG_TEXT.importStaysOff);

/** What a marked (`wider`) field says beside its name. Where the new value itself looks like less, it says who may do more. */
export function markText(row: OrgImportChange, { field, before, after }: OrgImportField): string {
  if (row.subject === 'position' && row.change === 'added') return '请留意';
  if (field === 'rank' && Number(after) > Number(before)) return '请留意：能复核他们的人可能变多';
  if (field === 'reportsTo') return '请留意：能给他派活的主控可能变多';
  return '比现在放宽';
}

/** The limits of one's own that a member loses, each by name: the file has none, or no row for the member at all. */
export function limitsLost(row: OrgImportChange): string | null {
  if (row.subject !== 'member') return null;
  const lost = row.fields.filter((f) => f.field.startsWith('limits.') && f.after === null && says(f.before));
  const told = lost.map((f) => `${GRANT_TEXT[f.field.split('.')[1] as OrgGrantKey].label.replace('（秒）', '')}：${valueLines(f.field, f.before, String).join('、')}`);
  return told.length ? `他原来的个人限制（${told.join('；')}）会被清掉。` : null;
}

/** The marked fields alone, for a list too long to read through. */
export function markedOnly(changes: readonly OrgImportChange[]): OrgImportChange[] {
  return changes.map((c) => ({ ...c, fields: c.fields.filter((f) => f.wider) })).filter((c) => c.fields.length > 0);
}

const PART: Readonly<Record<string, string>> = { positions: '个职位', departments: '个部门', members: '位成员' };

/** Where in the file a refusal's `path` points, such as 「第 2 个职位的“名字”：」; empty for the file as a whole. */
export function placeText(path: string): string {
  const [, list, index, field, item] = /^(positions|departments|members)\[(\d+)\](?:\.([A-Za-z.]+))?(?:\[(\d+)\])?$/.exec(path) ?? [];
  if (!list) return '';
  const row = `第 ${Number(index) + 1} ${PART[list]}`;
  if (!field || fieldLabel(field) === field) return `${row}：`;
  return `${row}的“${fieldLabel(field)}”${item === undefined ? '' : `第 ${Number(item) + 1} 条`}：`;
}

/** Why an import was refused: a sentence, and every fault when there is more than one. */
export interface Refusal { text: string; items: readonly string[] }

export const plainRefusal = (text: string): Refusal => ({ text, items: [] });

/** One fault in the kernel's words, after its place in the file unless the words begin with it, and who is meant where the page calls a member something else. */
export function faultText({ path, message, members = [] }: OrgProblem, nameOf: (agentId: string) => string): string {
  const place = placeText(path);
  const row = /^第 \d+ (?:个职位|个部门|位成员)/.exec(place)?.[0];
  const others = members.filter(({ id, name }) => nameOf(id) !== name).map(({ id, name }) => `${name} 就是「${nameOf(id)}」`);
  return `${row && message.startsWith(row) ? '' : place}${message}。${others.length ? `（${others.join('，')}）` : ''}`;
}

/** Why a file cannot be imported. The kernel's words are shown as they are, every one of them. */
export function refusalOf(action: 'checkOrgFile' | 'importOrg', error: OrgApiError, nameOf: (agentId: string) => string): Refusal {
  if (error.kind === 'unavailable') return plainRefusal('本地服务现在没有组织架构功能。');
  if (error.code !== 'INVALID_ORG') {
    const copy = describeFailure(action, error.error);
    return plainRefusal(`${copy.headline.replace(/。$/, '')}。${copy.hint}`);
  }
  // About the ticks, not about the file.
  const ticks = error.path?.startsWith('acceptPay') ?? false;
  const problems = error.problems?.length ? error.problems : [{ path: error.path ?? '', message: error.error.serverMessage ?? (ticks ? PAY_TEXT.refused : '内容不符合要求') }];
  const items = problems.map((p) => faultText(p, nameOf));
  if (items.length === 1) return plainRefusal(`${ticks ? '' : '这个文件不能导入。'}${items[0]}`);
  return { text: ticks ? '按现在的勾选不能导入，原因都在下面：' : '这个文件不能导入，要改的都在下面：', items };
}
