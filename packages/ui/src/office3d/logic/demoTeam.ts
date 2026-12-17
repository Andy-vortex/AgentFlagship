// Test-only stand-in team for screenshots of rooms of other sizes than the fixture provides. It is used
// only when the test driver sets a whole number on `window.__AO_OFFICE3D_TEAM__` before the view opens
// (the same kind of page global as the light clock). Nothing from the kernel, storage or the URL is read
// into it, and it changes only what the 3D view draws, never stored data.
import type { Activity, OfficeMember } from './members.ts';

const TOOLS: ReadonlyArray<[string, string]> = [
  ['claude', 'Claude Code'], ['codex', 'Codex CLI'], ['gemini', 'Gemini CLI'], ['qwen', 'Qwen Code'],
  ['cursor', 'Cursor CLI'], ['kimi', 'Kimi Code CLI'], ['copilot', 'GitHub Copilot CLI'], ['opencode', 'OpenCode'],
  ['aider', 'Aider'], ['goose', 'Goose'], ['grok', 'Grok CLI'], ['codebuddy', 'CodeBuddy'],
];

/** States in a fixed order, so every room size shows working, waiting and resting people. */
const PATTERN: readonly Activity[] = [
  'working', 'resting', 'waitingUser', 'working', 'resting', 'waitingColleague',
  'working', 'resting', 'working', 'waitingUser', 'resting', 'working',
];

const LINES: Partial<Record<Activity, string>> = {
  working: '整理登录页的表单校验',
  waitingUser: '方案等你确认',
  waitingColleague: '排队中',
  resting: '歇着',
};

export function teamOverride(globalObject: unknown): number | null {
  const v = (globalObject as { __AO_OFFICE3D_TEAM__?: unknown } | undefined)?.__AO_OFFICE3D_TEAM__;
  return typeof v === 'number' && Number.isInteger(v) && v >= 0 && v <= TOOLS.length ? v : null;
}

export function demoTeam(count: number): OfficeMember[] {
  return TOOLS.slice(0, Math.max(0, Math.min(TOOLS.length, count))).map(([id, toolName], i) => {
    const activity = PATTERN[i];
    return {
      id, mentionName: id, toolName, kind: 'cli', isSupervisor: i === 0, activity,
      line: LINES[activity] ?? null, doing: LINES[activity] ?? '', detail: null,
    };
  });
}
