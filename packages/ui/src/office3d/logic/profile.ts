// Member identity: display name, real tool name, avatar and the character model of the person.
// Today the name is derived from the tool itself; a later profile editor will feed the same shape. The
// look (character, clothes colours, headwear, glasses, desk ornament) comes from logic/appearance.ts.
import type { Appearance } from './appearance.ts';

/** The 8 character models shipped in public/models/characters (Kenney, CC0). */
export const CHARACTER_MODELS = [
  '/models/characters/character-male-a.glb',
  '/models/characters/character-female-a.glb',
  '/models/characters/character-male-b.glb',
  '/models/characters/character-female-b.glb',
  '/models/characters/character-male-c.glb',
  '/models/characters/character-female-c.glb',
  '/models/characters/character-male-d.glb',
  '/models/characters/character-female-d.glb',
] as const;

export type CharacterModel = (typeof CHARACTER_MODELS)[number];

/**
 * Character models shipped (block WM1, Kenney Mini Characters 2.0, CC0) that no view uses yet. They are
 * allow-listed for the loader but are not offered, not assigned and have no recolour map; block U13 moves
 * them into CHARACTER_MODELS when it draws them. Must be empty by the final block (Z1).
 */
export const STAGED_CHARACTER_MODELS = [
  '/models/characters/character-female-e.glb',
  '/models/characters/character-female-f.glb',
  '/models/characters/character-male-e.glb',
  '/models/characters/character-male-f.glb',
  '/models/characters/character-male-g.glb',
  '/models/characters/character-worker.glb',
  '/models/characters/character-robot.glb',
  '/models/characters/character-alien.glb',
] as const;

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
 * Assigns a character model to each member. Each member prefers the model its id hashes to, so a
 * member keeps the same person across sessions. Members are served in hash order; one whose
 * preferred model is taken gets the next free one, so two people on screen only share a model
 * once all 8 are in use.
 */
export function assignCharacterModels(ids: readonly string[]): Map<string, CharacterModel> {
  const n = CHARACTER_MODELS.length;
  const order = [...new Set(ids)].sort((a, b) => stableHash(a) - stableHash(b) || a.localeCompare(b));
  const taken = new Set<number>();
  const out = new Map<string, CharacterModel>();
  for (const id of order) {
    const preferred = stableHash(id) % n;
    let pick = preferred;
    if (taken.size < n) {
      while (taken.has(pick)) pick = (pick + 1) % n;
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
