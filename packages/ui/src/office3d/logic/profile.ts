// Member identity: display name, real tool name, avatar and the character model of the person.
// Today the name is derived from the tool itself; a later profile editor will feed the same shape. The
// look (character, clothes colours, headwear, glasses, desk ornament) comes from logic/appearance.ts.
import type { Appearance } from './appearance.ts';

/**
 * The 16 character models in public/models/characters (Kenney Mini Characters 2.0, CC0). The first
 * FIRST_CHARACTERS are who members are by default; the others join in when a team has more members than that
 * (assignCharacterModels), and anybody can be given any of them.
 */
export const CHARACTER_MODELS = [
  '/models/characters/character-male-a.glb',
  '/models/characters/character-female-a.glb',
  '/models/characters/character-male-b.glb',
  '/models/characters/character-female-b.glb',
  '/models/characters/character-male-c.glb',
  '/models/characters/character-female-c.glb',
  '/models/characters/character-male-d.glb',
  '/models/characters/character-female-d.glb',
  '/models/characters/character-female-e.glb',
  '/models/characters/character-male-e.glb',
  '/models/characters/character-female-f.glb',
  '/models/characters/character-male-f.glb',
  '/models/characters/character-worker.glb',
  '/models/characters/character-male-g.glb',
  '/models/characters/character-robot.glb',
  '/models/characters/character-alien.glb',
] as const;

/** Members prefer one of these many; it stays 8, so nobody becomes somebody else because there are more characters. */
export const FIRST_CHARACTERS = 8;

export type CharacterModel = (typeof CHARACTER_MODELS)[number];

/**
 * Character models shipped but not offered yet: allow-listed for the loader, not assigned, without a recolour
 * map. Empty since block U13 put the last eight of block WM1 into CHARACTER_MODELS.
 */
export const STAGED_CHARACTER_MODELS: readonly string[] = [];

/**
 * Build of a character: width, height, depth against the models' own, which all share one body. Small steps,
 * so that chairs, desks, doors and hats fit everybody. Whoever is not listed is as the model came.
 */
const STATURE: Partial<Record<CharacterModel, readonly [number, number, number]>> = {
  '/models/characters/character-female-e.glb': [0.95, 1.05, 0.88],
  '/models/characters/character-male-e.glb': [1, 1.06, 1],
  '/models/characters/character-female-f.glb': [0.95, 0.93, 0.95],
  '/models/characters/character-male-f.glb': [0.94, 1, 0.94],
  '/models/characters/character-worker.glb': [1.08, 1.03, 1.06],
  '/models/characters/character-male-g.glb': [1.1, 0.98, 1.08],
  '/models/characters/character-robot.glb': [1.04, 0.96, 1.04],
  '/models/characters/character-alien.glb': [0.9, 0.88, 0.9],
};
const AS_MADE = [1, 1, 1] as const;

/** Build of the character drawn from `model`: scale of the whole person, feet on the floor. */
export function statureOf(model: string): readonly [number, number, number] {
  return STATURE[model as CharacterModel] ?? AS_MADE;
}

export interface MemberAvatar {
  /** Agent id or name handed to the brand icon. */
  brand: string;
  kind?: 'cli' | 'api';
  /** Tile background and border colour of the brand. */
  tileBg: string;
  tileBorder: string;
}

export interface MemberProfile {
  displayName: string;
  toolName: string;
  avatar: MemberAvatar;
  characterModel: CharacterModel;
  /** The resolved look; characterModel is its character's model file. Absent only where no look was resolved. */
  appearance?: Appearance;
  /** A line the member says about themselves; set by the future profile editor, never invented here. */
  voiceLine?: string;
}

/** FNV-1a, 32 bit: stable across sessions and platforms. */
export function stableHash(text: string): number {
  let h = 0x811c9dc5;
  for (let i = 0; i < text.length; i++) {
    h ^= text.charCodeAt(i);
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  return h >>> 0;
}

/**
 * Assigns a character model to each member. Each member prefers the one of the first FIRST_CHARACTERS its
 * id hashes to, so a member keeps the same person across sessions. Members are served in hash order; one whose
 * preferred model is taken gets the next free one of the first, then one of the others, so two people on
 * screen only share a model once all are in use.
 */
export function assignCharacterModels(ids: readonly string[]): Map<string, CharacterModel> {
  const [first, all] = [FIRST_CHARACTERS, CHARACTER_MODELS.length];
  const order = [...new Set(ids)].sort((a, b) => stableHash(a) - stableHash(b) || a.localeCompare(b));
  const taken = new Set<number>();
  const out = new Map<string, CharacterModel>();
  for (const id of order) {
    const preferred = stableHash(id) % first;
    let pick = preferred;
    if (taken.size < first) while (taken.has(pick)) pick = (pick + 1) % first;
    else if (taken.size < all) {
      pick = first + (stableHash(id) >>> 3) % (all - first);
      while (taken.has(pick)) pick = first + ((pick - first + 1) % (all - first));
    }
    taken.add(pick);
    out.set(id, CHARACTER_MODELS[pick]);
  }
  return out;
}

export interface ThemeLike {
  tileBg: string;
  tileBorder: string;
}

export interface ProfileSource {
  id: string;
  /** The tool's own name (agent.displayName). */
  toolName: string;
  kind?: 'cli' | 'api';
}

/** Profile of one member. Until profiles exist the display name is the tool's own name. */
export function buildProfile(source: ProfileSource, model: CharacterModel, theme: ThemeLike, appearance?: Appearance): MemberProfile {
  return {
    displayName: source.toolName,
    toolName: source.toolName,
    avatar: { brand: `${source.id} ${source.toolName}`, kind: source.kind, tileBg: theme.tileBg, tileBorder: theme.tileBorder },
    characterModel: model,
    ...(appearance ? { appearance } : {}),
  };
}

/** "小林 · Claude Code", or just the tool name when the display name is the tool name. */
export function nameWithTool(profile: Pick<MemberProfile, 'displayName' | 'toolName'>): { name: string; tool: string | null } {
  return profile.displayName === profile.toolName
    ? { name: profile.displayName, tool: null }
    : { name: profile.displayName, tool: profile.toolName };
}
