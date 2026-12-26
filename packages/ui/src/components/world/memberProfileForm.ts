// The member profile form without React: what the draft is, which fields changed, what each field
// says while typing, whether it can be saved or closed, and the save itself on top of the world
// store's updateMemberProfile. MemberProfilePanel.tsx renders it; test/member-profile.test.ts runs it.
//
// The rules are the kernel's (world/model.ts cleanText): text is trimmed and its limit applies to
// the trimmed text. An empty display name is allowed here and means "use the tool's own name" (sent
// as null); the other two texts may be empty.
import type { AgentInfo, TonePreset, UpdateMemberProfileRequest, WorldCatalogItem, WorldMemberProfile } from '@agent-office/shared';
// A runtime constant: imported via the shared subpath export so the unit tests can load this file
// under `node --experimental-strip-types`.
import { TONE_PRESETS } from '@agent-office/shared/world';
import type { WorldApiError } from '../../world/api.ts';
import { selectMemberDisplayName, textProblem, TEXT_LIMITS, type TextField, type WorldData, type WorldStatus } from '../../world/model.ts';
import type { ProfileWriteOutcome } from '../../world/store.ts';
import { habitSource } from './habitSeam.ts';

export { TONE_PRESETS };

/** Chinese name (the same words the kernel puts into the prompt, data draft 5.1) and one line on what it does. */
export const TONE_COPY: Readonly<Record<TonePreset, { name: string; hint: string }>> = {
  default: { name: '默认', hint: '不加要求，按成员平时的样子说话' },
  warm: { name: '温和', hint: '客气体贴，多一点鼓励' },
  concise: { name: '简洁', hint: '少寒暄，直接说结论和要点' },
  humorous: { name: '风趣', hint: '轻松一点，偶尔开个玩笑' },
  formal: { name: '正式', hint: '措辞规范，像写工作邮件' },
  calm: { name: '沉稳', hint: '不急不躁，一条一条说清楚' },
  energetic: { name: '有活力', hint: '积极热情，干劲十足' },
};

/** Fixed under the tone fields (design 6.1, decided): what the tone does and does not change. */
export const TONE_NOTE = '语气只影响成员说话的口吻，不影响分工和派活，也不改变它做事的内容和权限。';
/** Data draft 6.1: the tone goes out with the prompt to the member's model service. */
export const TONE_PRIVACY = '显示名、语气和口头禅会写进发给这位成员的任务说明，随任务一起发给它用的模型服务。';

export interface ProfileDraft {
  /** '' means "no own name": the tool's name shows. */
  displayName: string;
  tonePreset: TonePreset;
  toneText: string;
  catchphrase: string;
  /** The character: a catalog item id of category 'character', or null for the default one. */
  characterKey: string | null;
  /** The little habit's name, '' for none chosen; absent while there is no source of habits (habitSeam.ts). */
  habit?: string;
}

export type DraftTextKey = 'displayName' | 'toneText' | 'catchphrase';
export const DRAFT_TEXT_KEYS: readonly DraftTextKey[] = ['displayName', 'toneText', 'catchphrase'];

const RULE: Readonly<Record<DraftTextKey, TextField>> = {
  displayName: 'memberDisplayName',
  toneText: 'toneText',
  catchphrase: 'catchphrase',
};

export type ProfilePatch = Omit<UpdateMemberProfileRequest, 'revision'>;

const length = (text: string) => [...text.trim()].length;

export function draftFromProfile(profile: WorldMemberProfile | null): ProfileDraft {
  const habits = habitSource();
  return {
    ...(habits && { habit: profile ? habits.textOf(profile) : '' }),
    displayName: profile?.displayName ?? '',
    tonePreset: profile?.tonePreset ?? 'default',
    toneText: profile?.toneText ?? '',
    catchphrase: profile?.catchphrase ?? '',
    characterKey: profile?.characterKey ?? null,
  };
}

export function sameDraft(a: ProfileDraft, b: ProfileDraft): boolean {
  return a.displayName === b.displayName && a.tonePreset === b.tonePreset && a.toneText === b.toneText && a.catchphrase === b.catchphrase
    && a.characterKey === b.characterKey && a.habit === b.habit;
}

/** Most characters a field takes (after trimming). */
export function fieldLimit(key: DraftTextKey): number {
  return TEXT_LIMITS[RULE[key]].max;
}

/** Characters left in a field; negative when over the limit. */
export function remainingChars(key: DraftTextKey, value: string): number {
  return fieldLimit(key) - length(value);
}

/** The reason a field cannot be saved as typed, or null. An empty display name is fine (back to the default). */
export function fieldProblem(key: DraftTextKey, value: string): string | null {
  if (key === 'displayName' && value.trim() === '') return null;
  return textProblem(value, RULE[key]);
}

export function draftProblems(draft: ProfileDraft): Partial<Record<DraftTextKey, string>> {
  const out: Partial<Record<DraftTextKey, string>> = {};
  for (const key of DRAFT_TEXT_KEYS) {
    const problem = fieldProblem(key, draft[key]);
    if (problem) out[key] = problem;
  }
  return out;
}

export function hasProblems(draft: ProfileDraft): boolean {
  return Object.keys(draftProblems(draft)).length > 0;
}

/**
 * Only the fields that differ from `base` (the profile the editing started from), trimmed; a cleared
 * display name is null. Comparing with the starting point, not with the latest copy, keeps a change
 * made elsewhere meanwhile to a field the user did not touch.
 */
export function profilePatch(base: WorldMemberProfile, draft: ProfileDraft): ProfilePatch {
  const patch: ProfilePatch = {};
  const name = draft.displayName.trim() === '' ? null : draft.displayName.trim();
  if (name !== base.displayName) patch.displayName = name;
  if (draft.tonePreset !== base.tonePreset) patch.tonePreset = draft.tonePreset;
  if (draft.toneText.trim() !== base.toneText) patch.toneText = draft.toneText.trim();
  if (draft.catchphrase.trim() !== base.catchphrase) patch.catchphrase = draft.catchphrase.trim();
  if (draft.characterKey !== (base.characterKey ?? null)) patch.characterKey = draft.characterKey;
  const habits = habitSource();
  if (habits && draft.habit !== undefined && draft.habit !== habits.textOf(base)) Object.assign(patch, habits.patchOf(draft.habit));
  return patch;
}

// ---- character -----------------------------------------------------------------------------

/** One choice of the 「人物」 field: a catalog character, or the default (key null). */
export interface CharacterChoice {
  key: string | null;
  name: string;
  /** The catalog item's assetKey (null for the default): the panel's small preview uses it. */
  assetKey: string | null;
}

export const DEFAULT_CHARACTER_NAME = '默认';

/**
 * The choices of the 「人物」 field: 「默认」 first, then the catalog's characters in catalog order.
 * Empty — and the field does not show — while the catalog is not loaded or has no character. Retired
 * characters are left out unless it is the member's current one, which also stays listed when the
 * catalog no longer has it, so opening the panel never changes it by itself.
 */
export function characterChoices(
  catalog: readonly Pick<WorldCatalogItem, 'id' | 'category' | 'name' | 'assetKey' | 'retired'>[] | null | undefined,
  current: string | null,
): CharacterChoice[] {
  const items = (catalog ?? []).filter((i) => i.category === 'character' && (!i.retired || i.id === current));
  if (!items.length) return [];
  const out: CharacterChoice[] = [{ key: null, name: DEFAULT_CHARACTER_NAME, assetKey: null }];
  for (const i of items) out.push({ key: i.id, name: i.name, assetKey: i.assetKey });
  if (current !== null && !items.some((i) => i.id === current)) out.push({ key: current, name: '现在用的人物', assetKey: null });
  return out;
}

export function isDirty(base: WorldMemberProfile, draft: ProfileDraft): boolean {
  return Object.keys(profilePatch(base, draft)).length > 0;
}

export interface FormState {
  base: WorldMemberProfile;
  draft: ProfileDraft;
  saving: boolean;
}

/** Save is on only when something changed, every field passes and no save is on its way. */
export function canSave({ base, draft, saving }: FormState): boolean {
  return !saving && isDirty(base, draft) && !hasProblems(draft);
}

/** Closing asks first when there is something unsaved (or a save still on its way). */
export function closeNeedsConfirm({ base, draft, saving }: FormState): boolean {
  return saving || isDirty(base, draft);
}

/**
 * What this form edits changed somewhere else since editing started (an event, or the reload after a conflict).
 * The worn badge and the equipment raise the revision too, but are chosen on other pages and lose nothing here.
 * Not while this panel's own save is on its way: the stored copy moves on to the saved revision before
 * the panel takes it as its new starting point, and that change is ours, not someone else's.
 */
export function changedElsewhere(base: WorldMemberProfile, current: WorldMemberProfile | null, saving = false): boolean {
  return !saving && !!current && current.revision !== base.revision && !sameDraft(draftFromProfile(base), draftFromProfile(current));
}

// ---- entry points ------------------------------------------------------------------------

/**
 * Whether a member's profile can be edited, i.e. whether any 「改资料」 entry shows for it: only when
 * the world is loaded and the member has a profile in it. Never on a kernel without world routes
 * ('unavailable'), and not before the world has loaded ('idle', 'loading') or when that failed ('error').
 */
export function canEditProfile(status: WorldStatus, profile: WorldMemberProfile | null | undefined): boolean {
  return status === 'ready' && !!profile;
}

export interface ProfileCommand {
  agentId: string;
  /** The name shown everywhere (world name, else tool name, else id). */
  name: string;
  /** The tool's own name. */
  tool: string;
  /** false: uninstalled, kept because it has a profile or a wallet. */
  known: boolean;
}

/** The command palette's 「修改某某的资料」 entries: current members first, then uninstalled ones; none unless the world is loaded. */
export function profileCommands(
  data: Pick<WorldData, 'status' | 'members'>,
  agents: readonly Pick<AgentInfo, 'id' | 'displayName'>[],
): ProfileCommand[] {
  if (data.status !== 'ready') return [];
  const list = Object.values(data.members).map((m) => ({
    agentId: m.agentId,
    name: selectMemberDisplayName(data as WorldData, m.agentId, agents),
    tool: agents.find((a) => a.id === m.agentId)?.displayName || m.agentId,
    known: m.known,
  }));
  return list.sort((a, b) => Number(b.known) - Number(a.known) || a.name.localeCompare(b.name));
}

/**
 * The 3D office's member profiles with the world's display names on them (name tags, card, lists).
 * The tool name stays as it is, so nameWithTool shows both. Returns the same map when nothing changes.
 */
export function withWorldNames<P extends { displayName: string }>(
  profiles: Map<string, P>,
  members: Readonly<Record<string, Pick<WorldMemberProfile, 'displayName'>>> | null,
): Map<string, P> {
  if (!members) return profiles;
  let changed = false;
  const out = new Map<string, P>();
  for (const [id, profile] of profiles) {
    const own = members[id]?.displayName;
    if (own && own !== profile.displayName) {
      out.set(id, { ...profile, displayName: own });
      changed = true;
    } else {
      out.set(id, profile);
    }
  }
  return changed ? out : profiles;
}

// ---- saving -----------------------------------------------------------------------------

export type SubmitResult =
  | { kind: 'unchanged' }
  | { kind: 'invalid'; problems: Partial<Record<DraftTextKey, string>> }
  | { kind: 'saved' }
  /** Changed elsewhere first; the store has loaded the latest copy. The draft is still the user's. */
  | { kind: 'conflict'; error: WorldApiError }
  /** Not saved; the optimistic change has been rolled back. */
  | { kind: 'failed'; error: WorldApiError };

export type UpdateMemberProfile = (agentId: string, patch: ProfilePatch) => Promise<ProfileWriteOutcome<ProfilePatch>>;

/** Checks first (nothing is sent when a field fails or nothing changed), then sends the changed fields only. */
export async function submitProfile(
  update: UpdateMemberProfile,
  agentId: string,
  base: WorldMemberProfile,
  draft: ProfileDraft,
): Promise<SubmitResult> {
  const problems = draftProblems(draft);
  if (Object.keys(problems).length) return { kind: 'invalid', problems };
  const patch = profilePatch(base, draft);
  if (!Object.keys(patch).length) return { kind: 'unchanged' };
  const outcome = await update(agentId, patch);
  if (outcome.ok) return { kind: 'saved' };
  return outcome.conflict ? { kind: 'conflict', error: outcome.error } : { kind: 'failed', error: outcome.error };
}
