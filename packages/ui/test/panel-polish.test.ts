// Block P3b: rules behind the main screen's panel fixes (roster card, disconnected state, shortcuts,
// member names, toast placement, the expansion banner, token wording).
import assert from 'node:assert/strict';
import test from 'node:test';
import { readFileSync } from 'node:fs';
import type { AgentInfo, ThreadNode } from '@agent-office/shared';
import { ROSTER_ACTION_BUTTON, ROSTER_ACTION_ROW, ROSTER_UNINSTALLED_MENTION_HINT, rosterMentionProps, rosterTaskLine } from '../src/components/rosterCard.ts';
import { presenceBeforeDisconnect, quotedSegments, workLine, type MemberPresence } from '../src/utils/teamVoice.ts';
import { shortcutLabel } from '../src/utils/shortcutLabel.ts';
import { resolveMemberId } from '../src/utils/memberRef.ts';
import { nextToastPlace, placeToasts, type Box } from '../src/utils/toastPlacement.ts';
import { expansionSentence, MILESTONE_SHOW_MS } from '../src/components/world/payrollFeedback.ts';
import { formatUsedTokensLabel } from '../src/utils/modelQuota.ts';
import { CONNECTION_TEXT } from '../src/components/connectionText.ts';

const src = (path: string) => readFileSync(new URL('../src/' + path, import.meta.url), 'utf8');

// ── 1. Roster card buttons ──────────────────────────────────────────────────────────────────────────
test('roster card: a button never wraps inside its label; the row wraps whole buttons', () => {
  assert.match(ROSTER_ACTION_BUTTON, /\bwhitespace-nowrap\b/);
  assert.match(ROSTER_ACTION_BUTTON, /\bshrink-0\b/);
  assert.match(ROSTER_ACTION_ROW, /\bflex-wrap\b/);
  const view = src('components/OfficeDirectoryView.tsx');
  // Every button in the card footer uses the rule (点名调用, 设为主控, 改资料, 去安装 CLI, 终端).
  const footer = view.slice(view.indexOf('{/* 操作脚部 */}'), view.indexOf('{/* 操作脚部 */}') + 3000);
  const buttons = footer.match(/className=\{`\$\{ROSTER_ACTION_BUTTON\}/g) ?? [];
  assert.ok(buttons.length >= 4, 'footer buttons use ROSTER_ACTION_BUTTON: ' + buttons.length);
  assert.ok(!/className="h-6 px-2 rounded-md[^"]*"/.test(footer), 'no footer button keeps its own wrapping classes');
});

test('roster card: uninstalled member @ mention button is disabled with aria-disabled and hover/focus hint', () => {
  assert.deepEqual(rosterMentionProps(true), { disabled: false, ariaDisabled: undefined, hint: undefined });
  assert.deepEqual(rosterMentionProps(false), {
    disabled: true,
    ariaDisabled: 'true',
    hint: '还没安装，先到设置里安装',
  });
  assert.equal(ROSTER_UNINSTALLED_MENTION_HINT, '还没安装，先到设置里安装');
  const view = src('components/OfficeDirectoryView.tsx');
  assert.match(view, /rosterMentionProps\(agent\.installed\)/);
  assert.match(view, /aria-disabled=\{mention\.ariaDisabled\}/);
  assert.match(view, /aria-describedby=\{mention\.disabled \? ROSTER_UNINSTALLED_MENTION_HINT_ID : undefined\}/);
  assert.match(view, /if \(!mention\.disabled\) handleMentionAndReturn/);
});

test('roster card: uninstalled @ mention button shows a single tooltip on hover/focus with no native title or wrapper duplicate', () => {
  const view = src('components/OfficeDirectoryView.tsx');
  const css = src('index.css');
  // Screen-reader description node referenced by aria-describedby exists once in the view.
  assert.match(view, /<span id=\{ROSTER_UNINSTALLED_MENTION_HINT_ID\} className="sr-only">/);
  // Extract the mention button block inside the card footer.
  const footerStart = view.indexOf('{/* 操作脚部 */}');
  const mentionBlock = view.slice(footerStart, view.indexOf('<span>点名调用</span>', footerStart) + 60);
  // Single tooltip source: one data-disabled-tip and one ao-disabled-tip, no native title, no native disabled.
  assert.equal((mentionBlock.match(/data-disabled-tip=/g) ?? []).length, 1, 'exactly one data-disabled-tip attribute');
  assert.equal((mentionBlock.match(/\bao-disabled-tip\b/g) ?? []).length, 1, 'exactly one ao-disabled-tip class');
  assert.doesNotMatch(mentionBlock, /\btitle=/, 'no native title attribute that would spawn a second browser tooltip');
  assert.doesNotMatch(mentionBlock, /(?<!aria-)disabled=/, 'stays focusable via aria-disabled instead of native disabled');
  // CSS shows the tooltip on both mouse hover and keyboard focus-visible.
  assert.match(css, /\.ao-disabled-tip:hover::before,\s*\.ao-disabled-tip:focus-visible::before\s*\{[^}]*opacity:\s*1;[^}]*visibility:\s*visible;/);
});

// ── 2. Roster card task line agrees with the state chip ─────────────────────────────────────────────
test('roster card: a queued thread is 「排队中」, never 「正在执行」', () => {
  assert.equal(rosterTaskLine({ status: 'PENDING', title: '编写帮助文档' }, true), '排队中：编写帮助文档');
  assert.equal(rosterTaskLine({ status: 'RUNNING', title: '实现预约接口' }, true), '正在执行：实现预约接口');
  assert.equal(rosterTaskLine({ status: 'REVIEWING', title: '检查重复预约' }, true), '验收中：检查重复预约');
  assert.equal(rosterTaskLine({ status: 'REWORKING', title: '同步按钮状态' }, true), '返工中：同步按钮状态');
  assert.equal(rosterTaskLine({ status: 'DONE', title: '整理登录页' }, true), null);
  assert.equal(rosterTaskLine({ status: 'FAILED', title: '复核' }, true), null);
  assert.equal(rosterTaskLine(undefined, true), null);
});

// ── 3. Disconnected: live states say they are from before the disconnect ─────────────────────────────
test('disconnected: the roster line says 断开前', () => {
  assert.equal(rosterTaskLine({ status: 'RUNNING', title: '实现预约接口' }, false), '断开前正在执行：实现预约接口');
  assert.equal(rosterTaskLine({ status: 'PENDING', title: '编写帮助文档' }, false), '断开前排队中：编写帮助文档');
});

test('disconnected: a member sentence in the rail is marked and no longer shown as working', () => {
  const p: MemberPresence = { role: '写代码', roleFull: '写代码', sentence: '我在做「实现预约接口」', brief: '我在做「实现预约接口」', tone: 'working', threadId: 't1' };
  const off = presenceBeforeDisconnect(p);
  assert.equal(off.sentence, '断开前：我在做「实现预约接口」');
  assert.equal(off.brief, '断开前：我在做「实现预约接口」');
  assert.notEqual(off.tone, 'working');
  assert.notEqual(off.tone, 'waiting');
  const absent: MemberPresence = { ...p, tone: 'absent', sentence: '还没装好，暂时叫不到我', brief: '还没装好，暂时叫不到我' };
  assert.deepEqual(presenceBeforeDisconnect(absent), absent);
});

test('disconnected: the notice says what is shown and balances its two lines (no lone last character)', () => {
  assert.match(CONNECTION_TEXT.disconnected, /断开前/);
  const chat = src('components/GroupChat.tsx');
  assert.match(chat, /\[text-wrap:balance\]/);
  assert.ok(!/h-9 px-4 sm:px-6 flex items-center gap-2 text-ao-body border-b/.test(chat), 'the notice may grow to two lines');
});

// ── 4. Expansion banner ─────────────────────────────────────────────────────────────────────────────
test('expansion banner: says it was bought and that the office is bigger now, as the 3D office draws it', () => {
  for (const s of [expansionSentence('大开间'), expansionSentence('')]) {
    assert.ok(!/完成了/.test(s), s);
    assert.match(s, /买下/);
    assert.match(s, /变大了/);
    assert.doesNotMatch(s, /画不出来|看起来不变/);
  }
  assert.match(expansionSentence('大开间'), /大开间/);
  assert.ok(MILESTONE_SHOW_MS >= 5000 && MILESTONE_SHOW_MS <= 15000);
});

// ── 5. Toast placement ──────────────────────────────────────────────────────────────────────────────
const box = (left: number, top: number, right: number, bottom: number): Box => ({ left, top, right, bottom });
const overlaps = (a: Box, b: Box) => a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;
const placed = (r: { right: number; bottom: number }, vw: number, vh: number, w: number, h: number): Box =>
  box(vw - r.right - w, vh - r.bottom - h, vw - r.right, vh - r.bottom);

test('toasts: bottom right by default', () => {
  assert.deepEqual(placeToasts({ viewport: { width: 1440, height: 900 }, size: { width: 400, height: 46 }, avoid: [] }), { right: 16, bottom: 144 });
});

test('toasts: move left of a 3D side panel that reaches down the right edge', () => {
  const panel = box(1060, 150, 1428, 860);
  const r = placeToasts({ viewport: { width: 1440, height: 900 }, size: { width: 400, height: 46 }, avoid: [panel] });
  const t = placed(r, 1440, 900, 400, 46);
  assert.ok(!overlaps(t, panel), JSON.stringify(t));
  assert.ok(t.left >= 16 && t.top >= 0);
});

test('toasts: a narrow short window with a panel and the message box still finds a free place', () => {
  const panel = box(660, 120, 1012, 620);
  const composer = box(60, 520, 440, 630);
  const r = placeToasts({ viewport: { width: 1024, height: 640 }, size: { width: 400, height: 46 }, avoid: [panel, composer] });
  const t = placed(r, 1024, 640, 400, 46);
  assert.ok(!overlaps(t, panel) && !overlaps(t, composer), JSON.stringify(t));
  assert.ok(t.left >= 0 && t.top >= 0 && t.right <= 1024 && t.bottom <= 640);
});

test('toasts: with no free place the default stays (never off screen)', () => {
  const all = box(0, 0, 1024, 640);
  assert.deepEqual(placeToasts({ viewport: { width: 1024, height: 640 }, size: { width: 400, height: 46 }, avoid: [all] }), { right: 16, bottom: 144 });
});

test('toasts: other controls (a 3D toolbar, name tags) are covered as little as possible', () => {
  const vp = { width: 1024, height: 640 };
  const size = { width: 400, height: 46 };
  const toolbar = [box(640, 455, 700, 480), box(710, 455, 770, 480), box(780, 455, 840, 480)];
  const r = placeToasts({ viewport: vp, size, avoid: [], soft: toolbar });
  const t = placed(r, 1024, 640, 400, 46);
  assert.ok(toolbar.every((b) => !overlaps(t, b)), JSON.stringify(t));
});

test('toasts: a stage full of name tags sends the stack to the chat column', () => {
  // 1024 wide, 3D docked right of a 400 px chat column: tags all over the stage, the message box below.
  const vp = { width: 1024, height: 768 };
  const size = { width: 400, height: 46 };
  const tags: Box[] = [];
  for (let x = 460; x < 1010; x += 130) for (let y = 100; y < 760; y += 45) tags.push(box(x, y, x + 120, y + 34));
  const composer = box(76, 640, 428, 750);
  const rail = box(0, 40, 52, 768);
  const r = placeToasts({ viewport: vp, size, avoid: [...tags, composer], soft: [rail] });
  const w = r.width ?? 400;
  const h = r.width ? 46 + 22 : 46;
  const t = box(vp.width - r.right - w, vp.height - r.bottom - h, vp.width - r.right, vp.height - r.bottom);
  assert.ok(t.right <= 460, 'in the chat column, left of the stage: ' + JSON.stringify(t));
  assert.ok(![...tags, composer].some((b) => overlaps(t, b)), JSON.stringify(t));
});

// ── 12. U-P4c2 item 16: settings nav clipping, install URL wrapping, inline rename spacing ──────────
test('settings nav: scroll container reserves right padding so active focus ring is not clipped', () => {
  const modal = src('components/SettingsModal.tsx');
  const navDiv = modal.match(/<nav aria-label="设置分类"[^>]*>\s*<div className="([^"]+)"/)?.[1];
  assert.ok(navDiv, 'settings nav inner scroll container');
  assert.match(navDiv, /\b(sm:pr-|pr-|px-)[1-9]/, 'settings nav scroll container has right padding');
});

test('install command line: scrolls horizontally instead of breaking URLs mid-word with break-all', () => {
  const cmd = src('components/CliCommandLine.tsx');
  const code = cmd.match(/<code className="([^"]+)"/)?.[1];
  assert.ok(code, 'CliCommandLine code element');
  assert.doesNotMatch(code, /\bbreak-all\b/, 'must not hard-break URLs mid-word');
  assert.match(code, /\bwhitespace-nowrap\b/, 'keeps command on one line');
  assert.match(code, /\boverflow-x-auto\b/, 'allows horizontal scrolling for long commands');
});

test('inline rename in header: reserves vertical padding and gap so input does not touch dividers or hint', () => {
  const hdr = src('components/ConversationHeader.tsx');
  assert.match(hdr, /data-testid="conversation-header"[\s\S]{0,200}\bmin-h-12\b/, 'header can grow slightly during inline rename');
  const editorWrap = hdr.match(/session && editing \? \(\s*<div className="([^"]+)"/)?.[1];
  assert.ok(editorWrap, 'header inline rename wrapper');
  assert.match(editorWrap, /\bpy-1\.5\b|\bpy-2\b/, 'vertical padding around inline rename editor');
  assert.match(editorWrap, /\bgap-1\b|\bgap-0\.5\b/, 'vertical gap between input and hint');
});

test('toasts: the stack stays where it is unless a new place covers strictly less', () => {
  const vp = { width: 1440, height: 900 };
  const size = { width: 400, height: 46 };
  const here = { right: 16, bottom: 144 };
  assert.deepEqual(nextToastPlace(here, { viewport: vp, size, avoid: [] }), here);
  const panel = box(1060, 150, 1428, 860);
  const moved = nextToastPlace(here, { viewport: vp, size, avoid: [panel] });
  assert.notDeepEqual(moved, here);
  assert.deepEqual(nextToastPlace(moved, { viewport: vp, size, avoid: [panel] }), moved, 'no hopping once free');
});

// ── 8. Members by display name; tokens; numbers ─────────────────────────────────────────────────────
const agent = (id: string, displayName: string, name = id): AgentInfo => ({ id, name, displayName } as AgentInfo);

test('member names: a plan task that names a member by its lowercase id or name resolves to the member', () => {
  const agents = [agent('codex', 'Codex CLI'), agent('gemini', 'Gemini CLI'), agent('claude', 'Claude Code', 'Claude')];
  assert.equal(resolveMemberId(agents, 'codex'), 'codex');
  assert.equal(resolveMemberId(agents, 'Claude'), 'claude');
  assert.equal(resolveMemberId(agents, 'GEMINI'), 'gemini');
  assert.equal(resolveMemberId(agents, 'Gemini CLI'), 'gemini');
  assert.equal(resolveMemberId(agents, 'someone'), null);
  assert.equal(resolveMemberId(agents, ''), null);
});

test('member names: the running line names people by display name', () => {
  const t = (id: string, agentId: string, status: ThreadNode['status']) => ({ id, agentId, agentName: agentId, title: '任务' + id, status } as ThreadNode);
  const names: Record<string, string> = { codex: '小林', cursor: 'Cursor CLI' };
  const line = workLine([t('1', 'codex', 'RUNNING')], undefined, (id) => names[id] ?? id);
  assert.equal(line?.who, '小林 在做「任务1」');
  const two = workLine([t('1', 'codex', 'RUNNING'), t('2', 'cursor', 'RUNNING')], undefined, (id) => names[id] ?? id);
  assert.equal(two?.who, '小林、Cursor CLI 在同时做 2 件事');
});

test('tokens: written as 「词元」, not 「tok」', () => {
  assert.equal(formatUsedTokensLabel(0), '0 词元');
  assert.equal(formatUsedTokensLabel(12_400), '12.4k 词元');
  assert.equal(formatUsedTokensLabel(undefined), '0 词元');
  assert.ok(!/累计含估算/.test(src('components/Flow2DView.tsx')));
});

test('numbers: counts and amounts next to Chinese use the text font (tabular figures), not monospace', () => {
  const view = src('components/OfficeDirectoryView.tsx');
  // The only monospace left on the roster is the model id.
  assert.equal((view.match(/font-mono-tabular/g) ?? []).length, 1);
});

// ── 9. Shortcuts by platform ────────────────────────────────────────────────────────────────────────
test('shortcuts: ⌘ on macOS, Ctrl+ elsewhere', () => {
  assert.equal(shortcutLabel('Mod+,', true), '⌘,');
  assert.equal(shortcutLabel('Mod+,', false), 'Ctrl+,');
  assert.equal(shortcutLabel('Mod+Shift+N', true), '⇧⌘N');
  assert.equal(shortcutLabel('Mod+Shift+N', false), 'Ctrl+Shift+N');
  assert.equal(shortcutLabel('Mod+Enter', true), '⌘⏎');
  assert.equal(shortcutLabel('Mod+Enter', false), 'Ctrl+Enter');
  assert.equal(shortcutLabel('Mod+K', false), 'Ctrl+K');
  for (const file of ['components/SettingsModal.tsx', 'components/LeftRail.tsx', 'components/Composer.tsx', 'components/TopBar.tsx']) {
    assert.ok(!/⌘/.test(src(file).replace(/^\s*(\/\/|\*|\/\*).*$/gm, '')), file + ' writes no ⌘ itself');
  }
});

// ── 10. A quoted task name moves to the next line as a whole ────────────────────────────────────────
test('rail sentence: 「…」 parts are kept whole', () => {
  assert.deepEqual(quotedSegments('排着队，还没开始「编写帮助文档」'), [{ text: '排着队，还没开始', quoted: false }, { text: '「编写帮助文档」', quoted: true }]);
  assert.deepEqual(quotedSegments('我做完了'), [{ text: '我做完了', quoted: false }]);
  assert.deepEqual(quotedSegments('我在重做「同步按钮状态」，这是第 2 次'), [
    { text: '我在重做', quoted: false }, { text: '「同步按钮状态」，', quoted: true }, { text: '这是第 2 次', quoted: false },
  ]);
});

// ── 11. The process drawer is a real dialog ─────────────────────────────────────────────────────────
test('process drawer: a dialog (focus in, Esc, focus back) instead of a bare backdrop', () => {
  const app = src('App.tsx');
  assert.ok(!/inspector-drawer-backdrop/.test(app) || /<Dialog[\s\S]*testId="docked-telemetry-inspector"/.test(app));
  assert.match(app, /<Dialog[\s\S]*testId="docked-telemetry-inspector"/);
});

test('toasts: when the free strip is narrower than the stack, a narrower stack fits', () => {
  const vp = { width: 1024, height: 768 };
  const size = { width: 400, height: 46 };
  // Only a 360 px wide free column (between a rail at 0–52 and a stage from 420).
  const rail = box(0, 40, 60, 768);
  const stage = box(420, 40, 1024, 768);
  const r = placeToasts({ viewport: vp, size, avoid: [rail, stage] });
  assert.ok(r.width !== undefined && r.width <= 340, JSON.stringify(r));
  const t = box(vp.width - r.right - r.width, vp.height - r.bottom - 68, vp.width - r.right, vp.height - r.bottom);
  assert.ok(!overlaps(t, rail) && !overlaps(t, stage), JSON.stringify(t));
});
