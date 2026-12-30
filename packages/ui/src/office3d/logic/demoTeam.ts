// Test-only stand-in team for screenshots of rooms of other sizes than the fixture provides. It is used
// only when the test driver sets a whole number on `window.__AO_OFFICE3D_TEAM__` before the view opens
// (the same kind of page global as the light clock). Nothing from the kernel, storage or the URL is read
// into it, and it changes only what the 3D view draws, never stored data. Up to 20 people, the size the
// performance budget is measured at (scripts/verify-office3d-perf.mjs).
import type { Activity, OfficeMember } from './members.ts';

const TOOLS: ReadonlyArray<[string, string]> = [
  ['claude', 'Claude Code'], ['codex', 'Codex CLI'], ['gemini', 'Gemini CLI'], ['qwen', 'Qwen Code'],
  ['cursor', 'Cursor CLI'], ['kimi', 'Kimi Code CLI'], ['copilot', 'GitHub Copilot CLI'], ['opencode', 'OpenCode'],
  ['aider', 'Aider'], ['goose', 'Goose'], ['grok', 'Grok CLI'], ['codebuddy', 'CodeBuddy'],
  ['amp', 'Amp'], ['crush', 'Crush'], ['droid', 'Factory Droid'], ['cline', 'Cline'],
  ['roo', 'Roo Code'], ['continue', 'Continue'], ['iflow', 'iFlow CLI'], ['warp', 'Warp'],
];

/** States in a fixed order, so every room size shows working, waiting and resting people. */
const PATTERN: readonly Activity[] = [
  'working', 'resting', 'waitingUser', 'working', 'resting', 'waitingColleague',
  'working', 'resting', 'working', 'waitingUser', 'resting', 'working',
  'working', 'waitingColleague', 'resting', 'working', 'waitingUser', 'working', 'resting', 'working',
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

/** Largest stand-in team: the 20 people the big office is planned for. */
export const DEMO_TEAM_MAX = TOOLS.length;

/**
 * Test-only benchmark switch, read once when the canvas mounts: only the literal `true` on
 * `window.__AO_OFFICE3D_BENCH__` turns it on. Then the canvas renders every animation frame, keeps the
 * quality level it started with (so slow software rendering cannot switch shadows off halfway) and
 * publishes per-frame numbers in `window.__AO_OFFICE3D_STATS__.frame`. Off, none of that runs.
 */
export function benchOverride(globalObject: unknown): boolean {
  return (globalObject as { __AO_OFFICE3D_BENCH__?: unknown } | undefined)?.__AO_OFFICE3D_BENCH__ === true;
}

/**
 * Test-only, read once when the canvas mounts: with the literal `true` on `window.__AO_OFFICE3D_QUIET__` an office left
 * alone is drawn at the low rate whatever a picture costs, and the quality stays what it was. So
 * scripts/verify-office3d-perf.mjs counts the same pictures on a machine without a graphics card, which would rest.
 */
export function quietOverride(globalObject: unknown): boolean {
  return (globalObject as { __AO_OFFICE3D_QUIET__?: unknown } | undefined)?.__AO_OFFICE3D_QUIET__ === true;
}

/**
 * Benchmark mode only: the driver dispatches this event on `window` after it has changed `__AO_OFFICE3D_LOOKS__`
 * or `__AO_OFFICE3D_DECOR__`, `__AO_OFFICE3D_CLOCK__` or `__AO_OFFICE3D_QUALITY__`, and the open view reads all of them
 * again. That is how scripts/verify-office3d-perf.mjs dresses everybody, redecorates the room and goes from day to night
 * without a new page. Only a view that was opened in benchmark mode, or with a quality set, listens.
 */
export const BENCH_CHANGE_EVENT = 'ao-office3d-bench-change';

export function demoTeam(count: number): OfficeMember[] {
  return TOOLS.slice(0, Math.max(0, Math.min(TOOLS.length, count))).map(([id, toolName], i) => {
    const activity = PATTERN[i];
    return {
      id, mentionName: id, toolName, kind: 'cli', isSupervisor: i === 0, activity,
      line: LINES[activity] ?? null, doing: LINES[activity] ?? '', detail: null,
    };
  });
}
