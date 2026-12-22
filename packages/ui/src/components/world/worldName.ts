// The world's display name where the app shows it (top bar, welcome line) and the rename form's
// rules, as pure functions so the tests can cover them without a renderer. Data comes from the
// world store (world/model.ts selectors); nothing here fetches or keeps its own copy.
//
// Ruling 28 (design/world-rulings.md): the world name is shown inside the app only. The window
// title (document.title), the product name and the about page keep "AgentFlagship".
import type { ProfileWriteOutcome } from '../../world/store.ts';
import type { WorldApiError } from '../../world/api.ts';
import { describeWorldFailure } from '../../world/api.ts';
import { TEXT_LIMITS, cleanText, selectWorldDisplayName, textProblem, type WorldData } from '../../world/model.ts';

/** What the top bar said before the world existed: the product name (also the img alt). */
export const WORLD_NAME_FALLBACK = 'AgentFlagship';
export const WORLD_NAME_MAX = TEXT_LIMITS.worldDisplayName.max;

/** 设置 → 小世界: records an upgrade found damaged and set aside (WorldSnapshot.quarantined); nothing was deleted. */
export function quarantinedText(count: number): string {
  return `升级存档时，有 ${count} 条对不上账的物品或装备记录被单独收了起来：没有删除，也不影响钱包和别的东西。`;
}

/** The welcome line without a world name (the original copy). */
export const WELCOME_FALLBACK = '想让团队做什么？';

export interface ShownWorldName {
  text: string;
  /**
   * The first snapshot is still on its way: draw the fallback's space but keep it invisible, so a
   * renamed world does not flash "AgentFlagship" first. A refetch after a failure is not pending
   * (the fallback is already on screen), nor is a refresh of a loaded world (its name stays).
   */
  pending: boolean;
  /** True when `text` is the world's own name, not the fallback. */
  fromWorld: boolean;
}

export function shownWorldName(data: Pick<WorldData, 'status' | 'world' | 'error'>, fallback: string): ShownWorldName {
  const pending = (data.status === 'idle' || data.status === 'loading') && data.error === null;
  const name = selectWorldDisplayName(data as WorldData, '');
  return name ? { text: name, pending: false, fromWorld: true } : { text: fallback, pending, fromWorld: false };
}

/** The empty conversation's heading; reads the world name when there is one. */
export function welcomeHeading(shown: ShownWorldName): string {
  return shown.fromWorld ? `想让「${shown.text}」的团队做什么？` : WELCOME_FALLBACK;
}

// ---- rename form -----------------------------------------------------------------------------

export interface NameDraft {
  /** The name that would be sent (trimmed), or null when the kernel would refuse it. */
  clean: string | null;
  /** Why it would be refused, in the words the form shows; null when it is fine. */
  problem: string | null;
  /** Same as the current name after trimming: nothing to save. */
  unchanged: boolean;
  /** Characters after trimming, counted as the kernel counts (code points). */
  length: number;
}

export function nameDraft(draft: string, current: string | null): NameDraft {
  const clean = cleanText(draft, 'worldDisplayName');
  const trimmed = draft.trim();
  return {
    clean,
    problem: clean === null ? textProblem(draft, 'worldDisplayName') : null,
    unchanged: current !== null && trimmed === current,
    length: [...trimmed].length,
  };
}

/** The save button: off while unchanged or saving; an invalid name is caught on submit, not sent. */
export function canSave(draft: NameDraft, saving: boolean): boolean {
  return !saving && !draft.unchanged;
}

// ---- draft and base ---------------------------------------------------------------------------
//
// `base` is the name the draft was started from. The draft follows the store only while the user
// has not typed (`edited` false) and no save is on its way: the store's optimistic write, its
// rollback and the reload after a conflict must never overwrite what the user typed.

export interface NameForm {
  draft: string;
  base: string;
  /** The user typed since the draft was last set from the store (or saved). */
  edited: boolean;
  saving: boolean;
}

export function initialNameForm(current: string): NameForm {
  return { draft: current, base: current, edited: false, saving: false };
}

/** The user typed. */
export function typed(form: NameForm, draft: string): NameForm {
  return { ...form, draft, edited: true };
}

/** The current name in the store changed (an event, the optimistic write, a rollback, a reload). */
export function followStore(form: NameForm, current: string): NameForm {
  if (form.saving || form.edited || (form.draft === current && form.base === current)) return form;
  return { ...form, draft: current, base: current };
}

export function saveStarted(form: NameForm): NameForm {
  return { ...form, saving: true };
}

/**
 * The save settled. Saved: the form starts again from the saved name. Failed for any reason
 * (refused, network, conflict): the draft stays exactly as typed and stays "edited".
 */
export function saveSettled(form: NameForm, saved: string | null): NameForm {
  if (saved !== null) return { draft: saved, base: saved, edited: false, saving: false };
  return { ...form, saving: false, edited: true };
}

/** 「用最新的重新编辑」: drop the draft, start again from the store's current name. */
export function reloadLatest(current: string): NameForm {
  return initialNameForm(current);
}

/** The name changed elsewhere while the user was editing: offer to start again from it. */
export function changedElsewhere(form: NameForm, current: string | null): boolean {
  return !form.saving && form.edited && current !== null && current !== form.base;
}

/**
 * One save, as the form runs it: `update` applies a step to the form state, `rename` is the
 * store's renameWorld, `latest` reads the store's current name afterwards. The form also keeps
 * calling followStore on every store change meanwhile (an effect); saving makes that a no-op.
 */
export async function saveName(
  draft: string,
  update: (step: (form: NameForm) => NameForm) => void,
  rename: (name: string) => Promise<ProfileWriteOutcome<string>>,
  latest: () => string | null,
): Promise<RenameFeedback> {
  const sent = cleanText(draft, 'worldDisplayName') ?? draft;
  update(saveStarted);
  const outcome = await rename(draft);
  update((form) => saveSettled(form, outcome.ok ? sent : null));
  return renameFeedback(outcome, sent, latest());
}

export type RenameFeedback =
  | { kind: 'saved'; text: string }
  | { kind: 'conflict'; headline: string; hint: string; latest: string | null }
  | { kind: 'error'; headline: string; hint: string; raw: string };

/**
 * What the form says after renameWorld() settled. `latest` is the name in the store afterwards
 * (on a conflict the store has fetched the newest snapshot by then).
 */
export function renameFeedback(outcome: ProfileWriteOutcome<string>, sent: string, latest: string | null): RenameFeedback {
  if (outcome.ok) return { kind: 'saved', text: `已把办公室名字改为「${sent}」` };
  if (outcome.conflict) {
    return {
      kind: 'conflict',
      headline: latest === null ? '别处已经改过办公室名字' : `别处已经改过办公室名字，现在是「${latest}」`,
      hint: '你填的名字还在，可以直接再保存一次；也可以用最新的重新编辑。',
      latest,
    };
  }
  return { kind: 'error', ...failureCopy(outcome.error) };
}

function failureCopy(error: WorldApiError) {
  const { headline, hint, raw } = describeWorldFailure('renameWorld', error);
  return { headline, hint: `${hint} 刚才填的名字还在，可以再点一次保存。`, raw };
}
