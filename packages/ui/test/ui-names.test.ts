// Block P3c: one name per view across the app, shortcuts written for the user's keyboard, spaces between
// Chinese and a Latin name, and the command palette in plain Chinese.
import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync, readdirSync, statSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { VIEW_HINTS, VIEW_NAMES, VIEW_ORDER, joinWithName, showInspectorLiveDot, teamUsageSummary, workspaceActiveBadge } from '../src/components/uiNames.ts';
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
