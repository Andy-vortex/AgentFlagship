// Every sentence of the organization page, in one place, so the honesty tests can read them
// (test/org-settings.test.ts): what is not in effect says so, no position approves for the user, and
// nobody but the supervisor splits work.
import type { OrgDiagnostic, OrgGrantKey, OrgMcpTool, OrgTaskRole } from '@agent-office/shared';

/** An import always leaves the restrictions off, so what its preview says of them is about later. */
const IMPORT_LATER = '下面写的权限、限制和放宽，都要等以后生效了才起作用。';

export const ORG_TEXT = {
  unavailableTitle: '组织架构暂不可用',
  unavailableBody: '这一版的本地服务还没有组织架构功能，所以这里不能新建或保存职位。所有成员照旧干活，不受影响。',
  unavailableLater: '等它上线后，你可以在这里做这些事：',
  unavailableList: ['给每位成员安排职位：董事长、总经理、总监、部门经理、员工，或你自己起的名字', '写清每个职位负责什么', '指定每个职位能做什么、不能做什么'],
  inactive: '职位限制：未生效',
  active: '职位限制：已生效',
  unreadable: '组织架构的数据坏了，读不出来',
  unreadableOn: '限制正开着，读不出来就一律不放行：现在不能新建对话，主控不能规划也不能复核。你可以先关掉限制。',
  unreadableUnsure: '总开关也读不出来，不知道限制原来是开是关，一律按开着算：现在不能新建对话，主控不能规划也不能复核。你可以先关掉限制。',
  unreadableOff: '限制没有生效，成员照常干活。只是这一页打不开，也不能保存、导入或导出。',
  unreadableKept: '坏掉的数据不会自己改动；限制也只会由你来关，不会自己关掉。数据修好以后，这一页才能用。',
  needsUnread: '有别的数据读不出来，组织架构这一页打不开',
  needsOn: '限制正开着，仍在生效。你可以单独关掉它：关总开关用不着上面读不出的那些数据。',
  needsOff: '限制没有生效，不会因为职位拦住谁。只是这一页打不开，也不能保存、导入或导出。',
  notEnforceable: '这一版还不能让职位限制生效，权限和分工说明可以先写好。',
  inactiveTag: '未生效',
  onlyYou: '任何职位都不能替你点头，头衔是「董事长」也一样：等你确认的方案、命令和插件的授权，都只认你自己的操作。',
  yourSwitches: '要不要先给你看方案，由输入框菜单里的「先给我看方案」决定，关着就会直接分派。做完的改动会不会自动合并，由「设置 → 模型调度」里当前工作区的自动验证决定：一项检查都没勾，就不会自动合并；勾了，主控复核和检查都通过后就可以自动合并，不再问你。这两样哪个职位都改不了。',
  oneLeader: '拆任务、出方案的始终只有主控一位。总监、部门经理也不会自己再往下拆活。',
  cannotTitle: '职位管不住的事',
  exportNote: '文件里有职位、职责、权限、部门和全公司规则，可以带上谁担任什么（成员编号、个人职责和个人限制，限制里有项目内的文件夹名）；没有成员的资料、密钥，也没有这台电脑的路径。',
  exportTooLarge: '已导出，但这个文件超过 2 MB，导不回来。减少限制里的文件夹，再导出一次。',
  importStaysOff: `导入后，职位限制还是关着的（未生效）。${IMPORT_LATER}`,
  importTurnsOff: `职位限制现在是已生效；导入后会关掉（未生效），要再打开得你自己来。${IMPORT_LATER}`,
  importDuties: '职责文字我都看过了（导入后只作记录；以后限制生效了，会写进成员收到的说明里）',
  importRenamed: (ids: readonly string[]) => `文件里的成员编号${ids.join('、')}写法和这里的不一样（大小写或空格），会按括号里的成员存。`,
  importFindings: '假如以后让限制生效，会是下面这样；现在不会拦住任何事。',
  positionLost: '原来的职位（已找不到）',
  positionLostShort: '职位已找不到',
  positionLostMember: '原来的职位已经找不到了。限制生效时他什么都不能做；到组织架构里重新选一个职位（或选“没有职位”）。',
  positionLostNote: '原来的职位已经找不到了。限制生效时他什么都不能做；重新选好职位（或选“没有职位”），这一页才能保存。',
  limitsUnknown: '职位限制：现在不知道是开是关',
  limitsUnknownBody: '刚才要改这个开关，但之后没能重新读到它。',
  importedStillOn: '已导入，但职位限制没有跟着关掉，现在仍然已生效。要关掉，请用页面上方的“关掉限制…”。',
  imported: '已导入。职位限制：未生效。',
  importedNothing: '没有变化：按你的勾选，导入的结果和现在的组织架构一样，所以什么都没有保存。',
} as const;

/** The two rules of the company, as the page calls them. */
export const RULE_NAME = { subtreeDispatch: '主控只能把活派给自己的下属', reviewerOutranks: '复核人的职级要高过所有干活的人' } as const;

/** What depends on whether the restrictions are in effect (OrgSnapshot.enforced). Each page shows what is true now. */
export interface OrgStateText {
  state: string;
  body: string;
  hardTitle: string;
  hardNote: string;
  softTitle: string;
  softBody: string;
  /** Under the name of a member without a position; starts right after the name. */
  noPosition: string;
  /** Over the list that gives everybody a position. */
  withoutPosition: string;
  /** After 「某某 正担任这个职位，删掉后会变成没有职位」. */
  afterRemoval: string;
  chartNote: string;
  cannotBody: string;
  /** Over the member roster. */
  roster: string;
  /** Over the choice of who leads; one more sentence follows there. */
  leading: string;
}

const UNSTOPPABLE = '成员在自己的工作副本里读哪些文件、写哪些文件、能不能联网，目前没有办法拦。';
const CHART = '拖动卡片改上级，下属会跟着一起走。上级不会替你审批，也不会自己往下拆活；';

const NOT_IN_EFFECT: OrgStateText = {
  state: ORG_TEXT.inactive,
  body: '现在职位还不会拦住任何事，也不会影响成员怎么干活；只有小世界里的工资会按职位的工资系数算。权限可以先设好，等以后生效。',
  hardTitle: '权限（现在还不生效）',
  hardNote: '可以先设好，现在还不会拦住任何事：派工和复核都和没有职位时一样。',
  softTitle: '职责（现在只作记录）',
  softBody: '现在只是记录和展示：还不会告诉成员，也不会影响他怎么干活。',
  noPosition: '还没有职位，也就不受职位限制，照常干活。有没有职位，干活都一样；没有职位时，小世界里的工资按 100% 算。',
  withoutPosition: '没有职位的成员不受职位限制。现在有职位的也一样还没有受限制：有没有职位，干活都一样。只有小世界里的工资会按职位的工资系数算，没有职位就按 100% 算。',
  afterRemoval: '。现在有没有职位，干活都一样；小世界里的工资会改成按 100% 算。',
  chartNote: `${CHART}连线现在只表示分工，不影响派工。`,
  cannotBody: `${UNSTOPPABLE}以后权限生效了，文件夹范围也只管哪些改动会被收下。`,
  roster: `${ORG_TEXT.inactive}。派工照旧，只有小世界里的工资会按职位的工资系数算。`,
  leading: `${ORG_TEXT.inactive}，谁都可以带队`,
};

const IN_EFFECT: OrgStateText = {
  state: ORG_TEXT.active,
  body: '职位的权限由程序强制执行，做不到就拒绝。没有职位的成员不受职位权限限制。',
  hardTitle: '权限（由程序强制执行）',
  hardNote: '只会比原来的规则更严，不会放宽。',
  softTitle: '职责（仅作为提示）',
  softBody: '写给成员看的分工说明，模型可能不照做；要拦住的事请用下面的权限。',
  noPosition: '还没有职位，也就不受职位权限限制；单独给他设的上限和全公司规则照样有效。',
  withoutPosition: '没有职位的成员不受职位权限限制；单独给他们设的上限和下面的全公司规则照样有效。',
  afterRemoval: '，也就不受职位权限限制。',
  chartNote: `${CHART}连线表示分工，只有下面那条“主控只能把活派给自己的下属”会用到它。`,
  cannotBody: `${UNSTOPPABLE}文件夹范围只管哪些改动会被收下。`,
  roster: ORG_TEXT.active,
  leading: ORG_TEXT.active,
};

/** A finding as it is told on the page: the kernel knows the members by id only, so who it is about is added here. */
export function findingText(finding: Pick<OrgDiagnostic, 'code' | 'message' | 'agentIds'>, nameOf: (agentId: string) => string): string {
  const who = finding.code === 'POSITION_LOST' || finding.code === 'MEMBER_ID_CLASH' ? finding.agentIds ?? [] : [];
  // Two ids that look alike: which of them is who.
  if (who.length && finding.code === 'MEMBER_ID_CLASH') return `${finding.message}${who.map((id) => `“${id}”是 ${nameOf(id)}`).join('，')}。`;
  return who.length ? `${finding.message}找不到职位的是：${who.map(nameOf).join('、')}。` : finding.message;
}

export function orgText(enforced: boolean): OrgStateText {
  return enforced ? IN_EFFECT : NOT_IN_EFFECT;
}

/** Asked before a template replaces the draft, also when it takes nothing away. */
export function presetWarning(template: string, losing: readonly string[], departments: number, enforced: boolean): string {
  const parts = [losing.length ? `${losing.join('、')} 会变成没有职位` : '', departments ? `${departments} 个部门会去掉` : ''].filter(Boolean);
  if (!parts.length) return `换成「${template}」后，职位、职责、权限和全公司规则都按模板来，没有人失去职位。`;
  return `换成「${template}」后，${parts.join('，')}。${enforced && losing.length ? '没有职位的成员不受职位权限限制。' : ''}`;
}

export const ROLE_TEXT: Record<OrgTaskRole, string> = { design: '设计', implement: '实现', verify: '验证', docs: '文档' };

export const GRANT_TEXT: Record<OrgGrantKey, { label: string; note: string }> = {
  canSupervise: { label: '可以当主控', note: '只是有资格；主控还是由你在对话里选' },
  canReview: { label: '可以复核', note: '当主控时才用得上；自己做的活永远不能自己复核' },
  canWrite: { label: '可以接改文件的任务', note: '关掉后只接看和想的任务' },
  roles: { label: '能接哪几类任务', note: '一类都不选，就什么任务都不接' },
  autoDispatch: { label: '可以被自动派工', note: '关掉后只接点名给他的任务' },
  advisable: { label: '可以出现在派工建议里', note: '' },
  mentionable: { label: '可以用 @ 直接派活', note: '@ 直接派活不经过方案确认' },
  mcpDispatchable: { label: '主控可以临时加派任务给他', note: '主控干活途中用工具派出的任务' },
  recoveryPickable: { label: '可以在出错时接手', note: '' },
  writeScope: { label: '只收这些文件夹里的改动', note: '每行一个，例如 src/ui/；留空就是不限' },
  timeLimitSecs: { label: '每个任务最多做多久（秒）', note: '留空就跟随通用设置（设置 → 模型调度）；两个都有时取短的' },
  maxTasksPerRun: { label: '每一轮最多接几个任务', note: '留空就是不限；同一时间本来就只做一个' },
  maxAttempts: { label: '每个任务最多做几次', note: '留空就是 6 次，含返工' },
  skills: { label: '能用哪些技能', note: '只在当前项目已启用的技能里再收窄；项目里没启用的，这里勾了也用不上' },
  mcpTools: { label: '当主控时能用哪些 MCP 工具', note: '只在当前项目已启用的工具里再收窄；项目里没启用的，这里勾了也用不上' },
};

/** What a list that narrows says, in the editor, on the member's page and in an import's preview. */
export const ALLOW_TEXT = {
  any: '不限',
  listed: '只能用勾选的',
  none: '一个都不能用',
  some: (n: number) => `只能用勾选的 ${n} 个`,
} as const;

/** The names people read for the MCP tools; the tool's own name stands beside them. */
export const MCP_TOOL_TEXT: Record<OrgMcpTool, string> = {
  match_and_load_skill: '查找并读取技能',
  propose_execution_plan: '提出执行方案',
  dispatch_worker: '派任务给成员',
  inspect_and_verify: '查看任务的验收结果',
  search_conversation_history: '搜索对话历史',
  read_history_message: '读取历史消息原文',
  get_repo_map: '读取项目目录和代码签名',
  find_symbol: '查找代码符号',
  read_symbol_body: '读取代码片段',
  find_references: '查找代码引用',
  get_project_blueprint: '读取项目架构概览',
};

export const mcpToolName = (tool: string): string => (Object.hasOwn(MCP_TOOL_TEXT, tool) ? `${MCP_TOOL_TEXT[tool as OrgMcpTool]}（${tool}）` : `${tool}（这一版没有这个工具）`);

