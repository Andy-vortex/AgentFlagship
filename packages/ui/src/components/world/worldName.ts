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
      hint: '你填的名字还在，确认后再保存一次。',
      latest,
    };
  }
  return { kind: 'error', ...failureCopy(outcome.error) };
}

function failureCopy(error: WorldApiError) {
  const { headline, hint, raw } = describeWorldFailure('renameWorld', error);
  return { headline, hint, raw };
}
