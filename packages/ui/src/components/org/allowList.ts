// A list that narrows (P14 skills, P15 MCP tools) as the position editor shows it. Pure, so node can test it.
import { ALLOW_TEXT } from './orgText.ts';

export interface SkillOption { key: string; name: string }

const unknown = (key: string) => `${key}（这里找不到这个技能）`;

/** A skill by its key. One that is not here keeps its key: it may belong to another project. */
export function skillText(options: readonly SkillOption[]): (key: string) => string {
  const names = new Map(options.map((o) => [o.key, o.name]));
  return (key) => names.get(key) ?? (key.startsWith('skill:') ? unknown(key) : key);
}

/** Each key once; the project's skills say that they are its own. */
export function skillOptions(library: readonly SkillOption[], project: readonly SkillOption[]): SkillOption[] {
  const known = new Set(library.map((o) => o.key));
  return [...library, ...project.filter((o) => !known.has(o.key)).map((o) => ({ ...o, name: o.key.startsWith('skill:workspace:') ? `${o.name}（当前项目的）` : o.name }))];
}

/** What can be ticked: everything there is, then what the list has besides, so nothing of it is kept out of sight. */
export function choices(options: readonly SkillOption[], list: readonly string[], nameOf: (key: string) => string): SkillOption[] {
  const known = new Set(options.map((o) => o.key));
  return [...options, ...list.filter((key) => !known.has(key)).map((key) => ({ key, name: nameOf(key) }))];
}

export type AllowState = 'any' | 'some' | 'none';
export const allowState = (list: readonly string[] | null | undefined): AllowState => (!list ? 'any' : list.length ? 'some' : 'none');

/** Said in words; the icon beside it differs too, no state is told by colour. */
export function allowWords(list: readonly string[] | null | undefined): string {
  return !list ? ALLOW_TEXT.any : list.length ? ALLOW_TEXT.some(list.length) : ALLOW_TEXT.none;
}

export const toggled = (list: readonly string[], key: string): string[] => (list.includes(key) ? list.filter((k) => k !== key) : [...list, key]);
