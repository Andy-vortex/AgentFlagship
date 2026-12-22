// Draws the position badges of everyone on screen who has one (scene/chestBadge.ts does the work).
import { useEffect, useMemo } from 'react';
import { useThree } from '@react-three/fiber';
import type { MemberPosition } from '../logic/positions.ts';
import { BadgeMesh } from './chestBadge';
import { useSceneRuntime } from './sceneContext';

export function ChestBadges({ people, positions }: { people: readonly { id: string }[]; positions: ReadonlyMap<string, MemberPosition> }) {
  const runtime = useSceneRuntime();
  const invalidate = useThree(s => s.invalidate);
  const wearers = useMemo(() => new Map(people.flatMap(p => {
    const color = positions.get(p.id)?.badgeColor;
    return color ? [[p.id, color] as const] : [];
  })), [people, positions]);
  const { size } = wearers;
  const mesh = useMemo(() => (size ? new BadgeMesh(runtime, size) : null), [runtime, size]);
  useEffect(() => () => { mesh?.free(); }, [mesh]);
  useEffect(() => {
    mesh?.setWearers(wearers);
    invalidate();
  }, [mesh, wearers, invalidate]);
  return mesh && <primitive object={mesh} dispose={null} />;
}
