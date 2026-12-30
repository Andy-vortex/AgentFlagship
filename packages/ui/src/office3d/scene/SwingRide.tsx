// The garden's swing goes to and fro while somebody sits on it, and they go with it (scene/swingMotion.ts). Mounted
// after the people, so it turns them after they took their pose. Only the body moves: the name tag stays where it is.
// It hangs still when nobody sits there, with reduced motion, and once the animations rest (logic/framePace.ts).
import { useEffect, useMemo, useRef } from 'react';
import { useFrame } from '@react-three/fiber';
import * as THREE from 'three';
import { facilitySpots, type FacilityPlace } from '../logic/facilities.ts';
import { swingBeam } from './facilityParts.ts';
import { useSceneRuntime } from './sceneContext';
import { SwingMotion, swingBody } from './swingMotion.ts';

export function SwingRide({ places }: { places: readonly FacilityPlace[] }) {
  const runtime = useSceneRuntime();
  const [seats, beam] = useMemo(() => [facilitySpots(places, 'swing'), swingBeam(places)] as const, [places]);
  const motion = useRef(new SwingMotion());
  const riders = useRef(new Set<THREE.Object3D>());
  useEffect(() => () => runtime.setMoving('swing', false), [runtime]);
  useFrame((_, dt) => {
    // Whoever sat here a frame ago may have got up.
    for (const body of riders.current) body.position.set(0, 0, 0);
    riders.current.clear();
    if (!beam) return;
    const sitting = [...runtime.people.values()].filter(({ group: g }) => seats.some(s => Math.hypot(g.position.x - s.x, g.position.z - s.z) < 0.02));
    const swing = motion.current;
    swing.step(sitting.length > 0 && runtime.animate, runtime.reducedMotion, Math.min(dt, 0.1));
    runtime.setMoving('swing', swing.easing);
    runtime.swingTo?.(swing.angle);
    for (const { group } of sitting) {
      const body = group.children.find(c => c.name === 'person-body');
      if (!body) continue;
      swingBody(body, group.position, beam, swing.angle);
      riders.current.add(body);
    }
  });
  return null;
}
