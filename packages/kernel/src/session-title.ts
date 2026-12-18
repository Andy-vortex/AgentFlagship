/**
 * The session title rule, the same in both kernels and in the UI's `checkSessionTitle`: trim the
 * ends, then 1 to 100 Unicode code points with no control character (category Cc).
 * `crates/kernel/src/repo/session_title_cases.json` pins it for both kernels.
 */

/** Upper bound in Unicode code points (not bytes, not UTF-16 units). */
export const SESSION_TITLE_MAX = 100;

/**
 * What is trimmed from both ends, spelled out so it does not depend on the engine's Unicode
 * version: `String.prototype.trim`'s set. Rust's `str::trim` also trims U+0085 and keeps U+FEFF;
 * the Rust kernel uses this set too.
 */
const TRIMMED = '\\u0009-\\u000D\\u0020\\u00A0\\u1680\\u2000-\\u200A\\u2028\\u2029\\u202F\\u205F\\u3000\\uFEFF';
const ENDS = new RegExp(`^[${TRIMMED}]+|[${TRIMMED}]+$`, 'gu');
const CONTROL = /\p{Cc}/u;

export function trimSessionTitle(raw: string): string {
  return raw.replace(ENDS, '');
}

export type SessionTitleCheck = { ok: true; title: string } | { ok: false; error: string };

/** The trimmed title, or the message of the `400 INVALID_SESSION` that refuses it. */
export function checkSessionTitle(raw: string): SessionTitleCheck {
  const title = trimSessionTitle(raw);
  if (!title) return { ok: false, error: '会话标题不能为空' };
  if (CONTROL.test(title)) return { ok: false, error: '会话标题不能包含换行、制表符等控制字符' };
  const length = [...title].length;
  if (length > SESSION_TITLE_MAX) return { ok: false, error: `会话标题最多 ${SESSION_TITLE_MAX} 个字符，现在是 ${length} 个` };
  return { ok: true, title };
}

/**
 * `title` of a create or update body. Absent or null: no title (`undefined`). On create, a string
 * that trims to nothing also means the default title, as before.
 */
export function sessionTitleOf(raw: unknown, onCreate: boolean): SessionTitleCheck | { ok: true; title: undefined } {
  if (raw === undefined || raw === null) return { ok: true, title: undefined };
  if (typeof raw !== 'string') return { ok: false, error: '会话参数无效' };
  if (onCreate && !trimSessionTitle(raw)) return { ok: true, title: undefined };
  return checkSessionTitle(raw);
}
