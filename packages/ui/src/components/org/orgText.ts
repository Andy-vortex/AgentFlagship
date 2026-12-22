// Every sentence of the organization page, in one place, so the honesty tests can read them
// (test/org-settings.test.ts): what is not in effect says so, no position approves for the user, and
// nobody but the supervisor splits work.
import type { OrgGrantKey, OrgTaskRole } from '@agent-office/shared';

export const ORG_TEXT = {
  unavailableTitle: '组织架构暂不可用',
  unavailableBody: '这一版的本地服务还没有组织架构功能，所以这里不能新建或保存职位。所有成员照旧干活，不受影响。',
  unavailableLater: '等它上线后，你可以在这里做这些事：',
  unavailableList: ['给每位成员安排职位：董事长、总经理、总监、部门经理、员工，或你自己起的名字', '写清每个职位负责什么', '指定每个职位能做什么、不能做什么'],
  inactive: '职位限制：未生效',
  active: '职位限制：已生效',
  inactiveBody: '现在职位只是头衔。下面的权限可以先设好，但派工和复核都和没有职位时一样。',
  activeBody: '下面的权限由程序强制执行，做不到就拒绝。没有职位的成员不受限制。',
  notEnforceable: '这一版还不能让职位限制生效，先当头衔和分工说明用。',
  inactiveTag: '未生效',
  onlyYou: '任何职位都不能替你点头。批准方案、授权命令和插件、合并、花钱、写回你的文件夹，始终只有你本人能做，包括头衔是「董事长」的成员。',
  oneLeader: '拆任务、出方案的始终只有主控一位。总监、部门经理是头衔、分工说明和派工范围，不会自己再往下拆活。',
  hardTitle: '权限（由程序强制执行）',
  softTitle: '职责（仅作为提示）',
  softBody: '写给成员看的分工说明，模型可能不照做；要拦住的事请用下面的权限。',
  chartNote: '拖动卡片改上级，下属会跟着一起走。上级不会替你审批，也不会自己往下拆活；连线表示分工，只有下面那条“主控只能把活派给自己的下属”会用到它。',
  exportNote: '文件里有职位、职责、权限、部门和全公司规则，可以带上谁担任什么（成员编号、个人职责和个人限制，限制里有项目内的文件夹名）；没有成员的资料、密钥，也没有这台电脑的路径。',
  exportTooLarge: '已导出，但这个文件超过 2 MB，导不回来。减少限制里的文件夹，再导出一次。',
  importStaysOff: '导入后，职位限制还是关着的（未生效）。',
  importTurnsOff: '职位限制现在是已生效；导入后会关掉（未生效），要再打开得你自己来。',
  imported: '已导入。职位限制：未生效。',
  cannotTitle: '职位管不住的事',
  cannotBody: '成员在自己的工作副本里读哪些文件、写哪些文件、能不能联网，目前没有办法拦。文件夹范围只管哪些改动会被收下。',
} as const;

/** Asked before a template that takes something away replaces the draft. */
export function presetWarning(template: string, losing: readonly string[], departments: number, enforced: boolean): string {
  const parts = [losing.length ? `${losing.join('、')} 会变成没有职位` : '', departments ? `${departments} 个部门会去掉` : ''].filter(Boolean);
  return `换成「${template}」后，${parts.join('，')}。${enforced && losing.length ? '没有职位的成员不受限制。' : ''}`;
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
  timeLimitSecs: { label: '每个任务最多做多久（秒）', note: '留空就跟总设置走；两个都有时取短的' },
  maxTasksPerRun: { label: '每一轮最多接几个任务', note: '留空就是不限；同一时间本来就只做一个' },
  maxAttempts: { label: '每个任务最多做几次', note: '留空就是 6 次，含返工' },
};
