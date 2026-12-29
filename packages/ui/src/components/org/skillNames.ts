// The skills a position's list can name, with the names people read: the library's and, for the project that is open, its own.
import { useEffect, useMemo, useState } from 'react';
import type { SkillItem } from '@agent-office/shared';
import { orgSkillKey } from '@agent-office/shared/org';
import { apiClient } from '../../api/client';
import { useOfficeStore } from '../../store/useOfficeStore';
import { skillOptions, skillText, type SkillOption } from './allowList.ts';

const libraryOf = (skills: readonly SkillItem[]): SkillOption[] => skills.map((s) => ({ key: orgSkillKey(s), name: s.name }));

export function useSkillName(): (key: string) => string {
  const skills = useOfficeStore((s) => s.skills);
  return useMemo(() => skillText(libraryOf(skills)), [skills]);
}

/** Those of the library, then those of the project of the open conversation; without one, or while it cannot be read, the library alone. */
export function useSkillOptions(): SkillOption[] {
  const skills = useOfficeStore((s) => s.skills);
  const session = useOfficeStore((s) => s.activeSession?.id);
  const [own, setOwn] = useState<{ session: string; list: SkillOption[] }>();
  useEffect(() => {
    if (!session) return;
    let left = false;
    apiClient.plugins(session).then(({ items }) => {
      if (!left) setOwn({ session, list: items.filter((i) => i.kind === 'skill').map((i) => ({ key: i.id, name: i.label })) });
    }).catch(() => {});
    return () => { left = true; };
  }, [session]);
  return useMemo(() => skillOptions(libraryOf(skills), own && own.session === session ? own.list : []), [skills, own, session]);
}
