// The desk ornament of each member (look slot `desk`, block B7's procedural ornaments), standing on the
// front corner of their desk away from the mouse. Nothing is drawn for a member without one, and a key
// this build does not know draws nothing (the desk keeps its usual things). One small mesh each, no shadow.
import { useEffect } from 'react';
import type { DeskPlace } from '../logic/layout.ts';
import { useMemberLook } from '../hooks/useMemberProfile';
import { DeskOrnament } from './Accessories';
import { useDetail } from './DetailDriver';
import { DESK_TOP } from './instancing.ts';
import { useSceneRuntime } from './sceneContext';

/**
 * Where the ornament stands in the desk's own frame (the person sits on its -z side): the front corner
 * away from the mouse, which faces the default camera, clear of every thing deskProps puts there
 * (laptop, mug, plant, books, lamp).
 */
const SPOT = { x: -0.33, z: -0.2 };

function MemberOrnament({ desk }: { desk: DeskPlace }) {
  const { desk: key } = useMemberLook(desk.memberId);
  const runtime = useSceneRuntime();
  const id = 'desk:' + desk.memberId;
  const detail = useDetail(id);
  // The desk is turned half way round (scene/instancing.ts roomInstances), so its local x and z flip.
  const [x, z] = [desk.x - SPOT.x, desk.z - SPOT.z];
  useEffect(() => {
    if (!key) return;
    runtime.ornaments.set(id, { x, y: DESK_TOP, z });
    return () => {
      runtime.ornaments.delete(id);
    };
  }, [runtime, id, key, x, z]);
  if (!key) return null;
  return <DeskOrnament assetKey={key} position={[x, DESK_TOP, z]} rotationY={-0.35} detail={detail} />;
}

export function DeskOrnaments({ desks }: { desks: readonly DeskPlace[] }) {
  return (
    <>
      {desks.map(d => <MemberOrnament key={d.memberId} desk={d} />)}
    </>
  );
}
