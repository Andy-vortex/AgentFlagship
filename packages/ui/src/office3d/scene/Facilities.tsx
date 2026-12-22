// The facilities the company bought (block U10), one batch for all of them (scene/facilityParts.ts) and one for the bench
// of the swing, which moves. Mounted inside Room's shell group, so the dark theme tints them like the wings. Nothing is
// mounted while there are none.
import { useEffect, useMemo } from 'react';
import type { FacilityPlace } from '../logic/facilities.ts';
import { facilityParts, swingBeam, swingBenchParts } from './facilityParts.ts';
import { useBatch } from './InstancedFurniture';
import { IDENTITY, partsBatch } from './instancing.ts';
import { useSceneRuntime } from './sceneContext';
import { swungBench } from './swingMotion.ts';

export function Facilities({ places }: { places: readonly FacilityPlace[] }) {
  // The plan is made anew whenever somebody's state changes; the furniture only when what is owned or the room does.
  const key = places.map(p => `${p.id}@${p.things[0].minX},${p.things[0].minZ}`).join('|');
  const made = useMemo(() => {
    const beam = swingBeam(places);
    return {
      batch: places.length > 0 ? partsBatch(facilityParts(places), 1) : null,
      bench: beam && partsBatch(swingBenchParts(places), 1), beam, atRest: beam ? [swungBench(beam, 0)] : IDENTITY,
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key]);
  useBatch(made.batch, IDENTITY);
  useBatch(made.bench, made.atRest);
  const runtime = useSceneRuntime();
  useEffect(() => {
    const { bench, beam } = made;
    if (!bench || !beam) return;
    let last = 0;
    runtime.swingTo = angle => {
      if (angle === last) return;
      last = angle;
      bench.setMatrices([swungBench(beam, angle)]);
    };
    return () => { runtime.swingTo = null; };
  }, [made, runtime]);
  return (
    <>
      {made.batch && <primitive object={made.batch.object} />}
      {made.bench && <primitive object={made.bench.object} />}
    </>
  );
}
