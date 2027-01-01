// Block P3c: one name per view across the app, shortcuts written for the user's keyboard, spaces between
// Chinese and a Latin name, and the command palette in plain Chinese.
import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync, readdirSync, statSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import type { AgentInfo } from '@agent-office/shared';
import { UI_TERMS, VIEW_HINTS, VIEW_NAMES, VIEW_ORDER, flowLeaderLabel, flowThreadStatusLabel, joinWithName, preflightWords, showInspectorLiveDot, teamUsageSummary, workspaceActiveBadge } from '../src/components/uiNames.ts';
import { CONNECTION_TEXT } from '../src/components/connectionText.ts';
import { confirmText, SHOP_TABS } from '../src/components/world/shopModel.ts';
import { formatShortModelName, formatUsedTokensLabel } from '../src/utils/modelQuota.ts';
import { memberNow } from '../src/utils/memberState.ts';
import { memberRoleWords } from '../src/utils/teamVoice.ts';
import { shortcutLabel } from '../src/utils/shortcutLabel.ts';

const src = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../src');
const read = (rel: string) => readFileSync(path.join(src, rel), 'utf8');

function sources(dir: string): string[] {
  const out: string[] = [];
  for (const name of readdirSync(dir)) {
    const full = path.join(dir, name);
    if (statSync(full).isDirectory()) out.push(...sources(full));
    else if (/\.(ts|tsx)$/.test(name)) out.push(full);
  }
  return out;
}

test('delivery board: lists that git did not answer for are not called empty', () => {
  assert.deepEqual(preflightWords({ locks: [], scripts: [] }), { locks: '无锁文件', scripts: '无可用脚本' });
  assert.deepEqual(preflightWords({ locks: [], scripts: [], unread: true }), { locks: '锁文件没能读到', scripts: '没能读到' });
  assert.deepEqual(preflightWords({ locks: ['package-lock.json'], scripts: ['test'], unread: true }), { locks: 'package-lock.json', scripts: 'test' });
  const board = read('components/DeliveryBoard.tsx');
  assert.match(board, /preflightWords\(p\)\.locks/);
  assert.match(board, /preflightWords\(p\)\.scripts/);
});

test('view names: the four views are called 流程 / 办公室 / 名单 / 分屏, in that order', () => {
  assert.deepEqual(VIEW_ORDER, ['2d', '3d', 'list', 'split']);
  assert.deepEqual(VIEW_ORDER.map((v) => VIEW_NAMES[v]), ['流程', '办公室', '名单', '分屏']);
  for (const v of VIEW_ORDER) assert.ok(VIEW_HINTS[v].length > 0);
});

test('view names: the header, the workspace window and the command palette take them from uiNames.ts', () => {
  for (const file of ['components/ConversationHeader.tsx', 'components/FloatingWorkspaceWindow.tsx', 'components/CommandPaletteModal.tsx']) {
    const text = read(file);
    assert.match(text, /from '\.\/uiNames(\.ts)?'/, `${file} imports the shared names`);
    assert.match(text, /VIEW_NAMES/, `${file} uses VIEW_NAMES`);
    // No view name of its own as a label: label: '流程', '办公室' … written inline would drift again.
    assert.doesNotMatch(text, /label: '(流程|办公室|名单|分屏)'/, `${file} spells a view name itself`);
  }
});

test('view names: the old names are gone from everything the UI shows or reads out (comments aside)', () => {
  const old = /2D 编排拓扑|3D 沙盘办公室|完整办公列表|办公室完整列表|分屏协同|编排拓扑|沙盘办公室/;
  for (const file of sources(src)) {
    const text = readFileSync(file, 'utf8').replace(/\/\*[\s\S]*?\*\//g, '').replace(/^\s*\/\/.*$/gm, '');
    assert.doesNotMatch(text, old, path.relative(src, file));
  }
});

test('shortcuts: Ctrl on Windows and Linux, ⌘ on a Mac', () => {
  assert.equal(shortcutLabel('Mod+K', false), 'Ctrl+K');
  assert.equal(shortcutLabel('Mod+K', true), '⌘K');
  assert.equal(shortcutLabel('Mod+Shift+N', false), 'Ctrl+Shift+N');
  assert.equal(shortcutLabel('Mod+Shift+N', true), '⇧⌘N');
  assert.equal(shortcutLabel('Mod+,', false), 'Ctrl+,');
  assert.equal(shortcutLabel('Mod+J', true), '⌘J');
});

test('workspace active badge: live green when connected, muted before-disconnect wording when not, hidden at 0', () => {
  assert.deepEqual(workspaceActiveBadge(3, 'connected'), { text: '3 件在做', live: true });
  assert.equal(workspaceActiveBadge(0, 'connected'), null);
  assert.deepEqual(workspaceActiveBadge(3, 'disconnected'), { text: '断开前 3 个在跑', live: false });
  assert.deepEqual(workspaceActiveBadge(2, 'connecting'), { text: '断开前 2 个在跑', live: false });
  assert.equal(workspaceActiveBadge(0, 'disconnected'), null);
  assert.equal(workspaceActiveBadge(0, 'connecting'), null);
  const win = read('components/FloatingWorkspaceWindow.tsx');
  assert.match(win, /workspaceActiveBadge\(/);
  assert.match(win, /s\.wsStatus/);
});

test('team usage summary and inspector live dot: connected, disconnected, and 0 busy', () => {
  assert.deepEqual(teamUsageSummary(3, 7, 'connected'), { text: '3 人在忙 · 7 人可用', live: true });
  assert.deepEqual(teamUsageSummary(0, 7, 'connected'), { text: '7 人可用', live: true });
  assert.deepEqual(teamUsageSummary(3, 7, 'disconnected'), { text: '断开前：3 人在忙', live: false });
  assert.deepEqual(teamUsageSummary(2, 5, 'connecting'), { text: '断开前：2 人在忙', live: false });
  assert.deepEqual(teamUsageSummary(0, 7, 'disconnected'), { text: '断开前：7 人可用', live: false });
  assert.deepEqual(teamUsageSummary(0, 0, 'disconnected'), { text: '断开前：0 人可用', live: false });

  assert.equal(showInspectorLiveDot(true, 'connected'), true);
  assert.equal(showInspectorLiveDot(false, 'connected'), false);
  assert.equal(showInspectorLiveDot(true, 'disconnected'), false);
  assert.equal(showInspectorLiveDot(true, 'connecting'), false);

  const usage = read('components/TeamUsage.tsx');
  assert.match(usage, /teamUsageSummary\(/);
  assert.match(usage, /s\.wsStatus/);
  const header = read('components/ConversationHeader.tsx');
  assert.match(header, /showInspectorLiveDot\(/);
  assert.match(header, /s\.wsStatus/);
});

test('pending count labels distinguish receipt batch vs whole session inbox, and left rail shares deriveMembers', () => {
  const board = read('components/DeliveryBoard.tsx');
  assert.match(board, /这一轮待你处理 · \{waiting\.length\}/);
  const inbox = read('office3d/ui/DeskInbox.tsx');
  assert.match(inbox, /等你处理 · \$\{actions\.length\}/);
  const team = read('components/useTeam.ts');
  assert.match(team, /deriveMembers\(/);
});

test('names in sentences: a space where Chinese meets a Latin letter or a digit, nowhere else', () => {
  assert.equal(joinWithName(['修改', 'Claude Code', '的资料']), '修改 Claude Code 的资料');
  assert.equal(joinWithName(['修改', '小林', '的资料']), '修改小林的资料');
  assert.equal(joinWithName(['Claude Code', '的钱包']), 'Claude Code 的钱包');
  assert.equal(joinWithName(['小林（已卸载）', '的钱包']), '小林（已卸载）的钱包');
  assert.equal(joinWithName(['给', 'R2-D2', '改资料']), '给 R2-D2 改资料');
  assert.equal(joinWithName(['第', '3', '档']), '第 3 档');
  assert.equal(joinWithName(['修改', '', '的资料']), '修改的资料');
  // A name that starts or ends with a symbol: no space needed at that seam.
  assert.equal(joinWithName(['修改', '「x」', '的资料']), '修改「x」的资料');
  // The name itself is left as written.
  assert.equal(joinWithName(['修改', 'Qwen代码', '的资料']), '修改 Qwen代码的资料');
});

test('Esc: the 3D view\'s shortcut list states the rule (the top layer first, the workspace last)', () => {
  const help = read('office3d/ui/ShortcutHelp.tsx');
  assert.match(help, /Esc 每次只关最上面的一层/);
  assert.match(help, /第一下 Esc 关商店，第二下才收起工作台/);
});

test('Esc: the card and the arrange panel (useEscape) are on the stack only while they are shown', () => {
  // useEscape puts its caller on the page's stack of layers when it mounts. Both callers mount only while open,
  // so with nothing open the stack is empty and the app's own Esc (closing the workspace) works.
  const view = read('office3d/Office3DView.tsx');
  assert.match(view, /const card = selected && profiles\.get\(selected\.id\) \? \(\s*<MemberCard/);
  assert.match(view, /\{arranging && !card && \(\s*<ArrangePanel/);
  const users = sources(src).filter((f) => /useEscape\(/.test(readFileSync(f, 'utf8')) && !f.endsWith('useEscape.ts'));
  assert.deepEqual(users.map((f) => path.basename(f)).sort(), ['ArrangePanel.tsx', 'MemberCard.tsx']);
});

test('command palette: Chinese labels, no all-caps English tags, a footer that says what to do', () => {
  const text = read('components/CommandPaletteModal.tsx');
  for (const tag of ['ACTIVE', 'MCP ↵', '2D FLOAT', '3D FLOAT', 'LIST FLOAT', "'SPLIT'", "'PANEL'", "'THEME'", "'RENAME'", "'NEW'", "'SOP'", "'ESC'"]) {
    assert.ok(!text.includes(tag), `still shows ${tag}`);
  }
  assert.ok(!text.includes('全局指挥棒控制中心'));
  assert.match(text, /shortcutLabel\(/, 'shortcuts follow the platform');
});

function stripComments(source: string): string {
  return source
    .replace(/\/\*[\s\S]*?\*\//g, '')
    .replace(/\{\/\*[\s\S]*?\*\/\}/g, '')
    .replace(/^\s*\/\/.*$/gm, '');
}

test('copy (U-P4c1 #8): user-facing UI strings never mention 内核 or kernel', () => {
  for (const file of sources(src)) {
    const clean = stripComments(readFileSync(file, 'utf8'));
    assert.doesNotMatch(clean, /内核/, path.relative(src, file));
    assert.doesNotMatch(clean, /重启\s*kernel/i, path.relative(src, file));
  }
  assert.match(CONNECTION_TEXT.disconnected, /^和本地服务断开了/);
  assert.match(
    confirmText({ name: '小盆栽', price: 120 }, { kind: 'treasury' }, '公司金库', 2520, '金币'),
    /（以实际结算为准）。$/,
  );
});

test('copy (U-P4c1 #9): jargon, internal placeholders and token labels are plain Chinese', () => {
  assert.equal(formatShortModelName('default-model'), UI_TERMS.defaultModel);
  assert.equal(formatShortModelName('default'), UI_TERMS.defaultModel);
  assert.equal(formatShortModelName(''), UI_TERMS.defaultModel);
  assert.equal(formatShortModelName('claude-sonnet-4-20250514'), 'claude-sonnet-4');
  assert.equal(formatUsedTokensLabel(0), `0 ${UI_TERMS.usageUnit}`);
  assert.equal(formatUsedTokensLabel(12_400), `12.4k ${UI_TERMS.usageUnit}`);
  assert.equal(formatUsedTokensLabel(undefined), `0 ${UI_TERMS.usageUnit}`);

  const banned = /办公室全量智能体花名册|去安装 CLI|实时终端与代码工作树|执行终端流|外观还在做，先用占位图|先用占位图|仅执行子Agent/;
  for (const file of sources(src)) {
    const clean = stripComments(readFileSync(file, 'utf8'));
    assert.doesNotMatch(clean, banned, path.relative(src, file));
  }
});

test('copy (U-P4c1 #20): unified terms across left rail, roster, settings, inspector and wallet', () => {
  assert.deepEqual(
    memberRoleWords({ id: 'a', name: 'Claude', displayName: 'Claude', kind: 'cli', installed: true, status: 'IDLE' } as never, true),
    [UI_TERMS.leaderRole],
  );
  const roster = stripComments(read('components/OfficeDirectoryView.tsx'));
  assert.doesNotMatch(roster, /在岗/);
  const settings = stripComments(read('components/SettingsModal.tsx'));
  assert.doesNotMatch(settings, /已就绪/);
  assert.match(settings, /UI_TERMS\.settingsCli/);
  const inspector = stripComments(read('components/InspectorPane.tsx'));
  assert.doesNotMatch(inspector, /主聊天窗/);
  assert.match(inspector, /UI_TERMS\.processDrawerTitle/);
  const wallet = stripComments(read('components/world/WalletChip.tsx'));
  assert.match(wallet, /全部流水/);
  assert.match(wallet, /金库收支/);
  assert.doesNotMatch(wallet, /金库的进出/);
});

test('copy (U-P4c1 #21): unified 「」 quotes, full-width Chinese colons, and spaced number-units', () => {
  for (const file of sources(src)) {
    const clean = stripComments(readFileSync(file, 'utf8'));
    assert.doesNotMatch(clean, /[『』]/, path.relative(src, file));
  }
  for (const file of ['components/AgentTaskNode.tsx', 'components/Flow2DView.tsx', 'components/InspectorPane.tsx', 'components/LocalRelaysTab.tsx', 'components/SettingsModal.tsx', 'components/ThinkingLevelBadge.tsx', 'store/useOfficeStore.ts']) {
    const clean = stripComments(read(file));
    assert.doesNotMatch(clean, /(模型|网关|大厂一键接入|链路|错误):/, file);
  }
  assert.match(read('components/Flow2DView.tsx'), /\{b\.threads\.length\} 项/);
  assert.match(read('components/world/WalletChip.tsx'), /formatCoinAmount\(row\.balance,\s*currency\)/);
});

test('copy (U-P4c1 #19 & #22): tightened copy without awkward phrasing or single-char orphan endings', () => {
  const settings = stripComments(read('components/SettingsModal.tsx'));
  const worldSettings = stripComments(read('components/world/WorldSettingsTab.tsx'));
  assert.doesNotMatch(settings, /空对话的欢迎语/);
  assert.doesNotMatch(worldSettings, /空对话的欢迎语/);
  assert.match(worldSettings, /新对话的欢迎语/);

  const arrange = stripComments(read('office3d/ui/ArrangePanel.tsx'));
  assert.doesNotMatch(arrange, /聚焦格子图/);
  assert.match(arrange, /点一下格子图/);
  assert.doesNotMatch(arrange, /买来就能摆。/);

  const furnitureTab = SHOP_TABS.find((t) => t.id === 'furniture');
  assert.ok(furnitureTab);
  assert.doesNotMatch(furnitureTab.note, /按格子摆。$/);

  const delivery = stripComments(read('components/DeliveryBoard.tsx'));
  assert.doesNotMatch(delivery, /重新规划并验收。/);
  // A review a position stopped says so in words, and where to change it.
  for (const [reason, title] of [['REVIEW_NOT_PERMITTED', '主控的职位不允许复核'], ['REVIEW_RANK', '主控的职级不够复核']]) {
    const copy = delivery.split('\n').find((line) => line.trim().startsWith(reason + ':'));
    assert.ok(copy?.includes(`'${title}'`) && copy.includes('“设置 → 团队 → 组织架构”') && copy.includes('没有合入'), reason);
  }
  assert.match(delivery, /organize && <button.*openSettings\('org'\)/);
});

test('flowchart nodes (U-P5c #3): member display name from shared source, model demoted, and 2-char Chinese status from UI_TERMS', () => {
  const leader = { id: 'claude', installed: true, status: 'IDLE' } as AgentInfo;
  for (const [status, expected] of [
    ['IDLE', UI_TERMS.flowStatusIdle],
    ['PLANNING', UI_TERMS.flowStatusPlanning],
    ['AWAITING_PLAN_APPROVAL', UI_TERMS.flowStatusWaiting],
    ['AWAITING_TURN_START', UI_TERMS.flowStatusWaiting],
    // The plan runs, but nobody has anything in hand: it does not say that the leader is at work.
    ['EXECUTING', UI_TERMS.flowStatusIdle],
    ['COMPLETED', UI_TERMS.flowStatusDone],
  ] as const) {
    const label = flowLeaderLabel(memberNow({ agent: leader, isLeader: true, threads: [], planStatus: status, signals: null }), status);
    assert.equal(label, expected);
    assert.equal([...label].length, 2, `plan status ${status} label "${label}" must be 2 Chinese chars`);
  }
  assert.equal(flowLeaderLabel(memberNow({ agent: { ...leader, installed: false }, isLeader: true, threads: [], planStatus: 'COMPLETED', signals: null }), 'COMPLETED'), '不在');
  for (const [status, expected] of [
    ['PENDING', UI_TERMS.flowStatusPending],
    ['DISPATCHING', UI_TERMS.flowStatusDispatching],
    ['RUNNING', UI_TERMS.flowStatusWorking],
    ['REVIEWING', UI_TERMS.flowStatusReviewing],
    ['REWORKING', UI_TERMS.flowStatusReworking],
    ['DONE', UI_TERMS.flowStatusDone],
    ['FAILED', UI_TERMS.flowStatusFailed],
  ] as const) {
    const label = flowThreadStatusLabel(status);
    assert.equal(label, expected);
    assert.equal([...label].length, 2, `thread status ${status} label "${label}" must be 2 Chinese chars`);
  }

  const flow = stripComments(read('components/Flow2DView.tsx'));
  assert.match(flow, /useMemberNames\(\)/, 'Flow2DView uses shared world member display name hook');
  assert.match(flow, /data-testid="supervisor-node-title"[\s\S]{0,120}\{data\.displayName\}/, 'SupervisorNode main title shows member displayName, not modelName');
  assert.match(flow, /data-testid="supervisor-node-status"[\s\S]{0,360}<ToneSign tone=\{data\.tone\} \/>\s*<span>\{data\.statusShort\}/, 'SupervisorNode shows the sign and the word');
  assert.match(flow, /flowLeaderLabel\(now, /, 'Flow2DView says of the leader what memberNow says');

  const taskNode = stripComments(read('components/AgentTaskNode.tsx'));
  assert.match(taskNode, /useMemberDisplayName\(/, 'AgentTaskNode uses shared world member display name hook');
  assert.match(taskNode, /data-testid=\{`node-member-name-\$\{thread\.id\}`\}[\s\S]{0,160}\{memberDisplayName\}/, 'AgentTaskNode main title shows member display name');
  assert.match(taskNode, /data-testid=\{`node-status-\$\{thread\.id\}`\}[\s\S]{0,360}\{statusShortLabel\}/, 'AgentTaskNode shows 2-char Chinese status next to dot');
  assert.match(taskNode, /const shown = shownStatus\(thread\);[\s\S]*flowThreadStatusLabel\(shown\)/, 'AgentTaskNode derives status label from flowThreadStatusLabel');
});

test('the kernel\'s hint about a missing CLI names the settings tab as the interface does', () => {
  const worker = readFileSync(path.join(src, '../../../crates/kernel/src/orchestrator/worker.rs'), 'utf8');
  const hint = worker.split('\n').find((line) => line.includes('[CLI 未安装]'));
  assert.ok(hint, 'the hint is in worker.rs');
  assert.ok(hint.includes(`设置 -> ${UI_TERMS.settingsCli}」`), hint);
});

// System Prompt, Supervisor Prompt and Dispatch Preface count only where no Latin letter stands right before them: the fields
// supervisorSystemPrompt and workerDispatchPreface of the API are names in the code, not words the user reads.
const S5B_BANNED =
  /监视栏|群聊|子\s*Agent|查看\s*Diff|变更\s*Diff|Unified\s*Diff|>Diff<|(?<![A-Za-z])System\s*Prompt|(?<![A-Za-z])Supervisor\s*Prompt|(?<![A-Za-z])Dispatch\s*Preface|完整\s*Prompt|复制\s*Prompt|Prompt\s*内容|(?<![A-Za-z0-9_])Checkpoint(?![A-Za-z0-9_])|(?:历史|删除|全部|当前|跨)会话|[\u4e00-\u9fff]\.\.\./;

const S5B_CLEANED_FILES = [
  'App.tsx',
  'components/AgentTaskNode.tsx',
  'components/DispatchLogsTab.tsx',
  'components/AttachmentPreviewModal.tsx',
  'components/InspectorPane.tsx',
  'components/LocalRelaysTab.tsx',
  'components/HistoryDrawer.tsx',
  'components/OfficeDirectoryView.tsx',
  'components/RoutingPolicyTab.tsx',
  'components/SettingsModal.tsx',
  'components/LeftRail.tsx',
  'store/useOfficeStore.ts',
] as const;

// 还没清的文件（现在没有）。
const S5B_PENDING_CLEANUP: ReadonlyArray<{ file: string; waitingFor: string }> = [];

test('copy (S5-B #9/#10/#21): cleaned files drop legacy terms and Chinese ASCII ellipses, and pending list shrinks when cleaned', () => {
  const cleanedSet = new Set<string>(S5B_CLEANED_FILES);
  for (const file of S5B_CLEANED_FILES) {
    const clean = stripComments(read(file));
    assert.doesNotMatch(clean, S5B_BANNED, `${file} 仍残留旧叫法或中文后的 ASCII ...`);
  }
  for (const { file, waitingFor } of S5B_PENDING_CLEANUP) {
    assert.ok(!cleanedSet.has(file), `${file} 不能同时出现在已清和未清名单里`);
    const clean = stripComments(read(file));
    assert.match(
      clean,
      S5B_BANNED,
      `${file}（原等 ${waitingFor}）已清干净，请从“还没清的文件”名单移出并纳入守门扫描`,
    );
  }
});

test('copy (S5-B #2): local panels and stores format failures through describeFailure with unsure handling, never raw err.message', () => {
  const files = [
    'components/PluginPanel.tsx',
    'components/TeamTemplates.tsx',
    'components/BenchmarkTab.tsx',
    'store/composerDraft.ts',
    'store/workbench.ts',
  ] as const;
  for (const file of files) {
    const clean = stripComments(read(file));
    assert.match(clean, /describeFailure\(/, `${file} 必须通过 describeFailure 组织失败文案`);
    assert.match(clean, /\.unsure\b/, `${file} 必须处理 explainAny().unsure 未等到回答的情况`);
    assert.doesNotMatch(
      clean,
      /\b(?:err|e)\s+instanceof\s+Error\s*\?\s*(?:err|e)\.message\b/,
      `${file} 不能直接向用户显示原始 err.message`,
    );
  }
});

test('copy (S5-C): the settings, the left rail and the store say 对话, 指令, 代码改动 and 技能, also where the S5-B words do not reach', () => {
  for (const file of ['components/RoutingPolicyTab.tsx', 'components/SettingsModal.tsx', 'components/LeftRail.tsx', 'store/useOfficeStore.ts']) {
    assert.doesNotMatch(stripComments(read(file)), /会话|提示词|监视栏|群聊|子\s*Agent|候选\s*Diff|>Diff<|(?<![A-Za-z])(?:System|Supervisor)\s*Prompt|(?<![A-Za-z])Dispatch\s*Preface|Skill\s*技能|Skill \/ MCP|[\u4e00-\u9fff]\.\.\./, file);
  }
});

test('copy (S5-C): 「没有等到结果」 in place of 「失败」 is written once, in unansweredHeadline', () => {
  const own = sources(src).filter((f) => /replace\(\s*['"`/]失败/.test(stripComments(readFileSync(f, 'utf8'))));
  assert.deepEqual(own.map((f) => path.relative(src, f).replaceAll('\\', '/')), ['api/errors.ts']);
  for (const file of ['components/BenchmarkTab.tsx', 'components/PluginPanel.tsx', 'components/TeamTemplates.tsx', 'components/useRefusal.tsx', 'components/schedule/ScheduleForm.tsx', 'store/composerDraft.ts', 'store/workbench.ts']) {
    const calls = stripComments(read(file)).match(/unansweredHeadline\(/g) ?? [];
    assert.equal(calls.length, file === 'components/PluginPanel.tsx' ? 2 : 1, file);
  }
});
