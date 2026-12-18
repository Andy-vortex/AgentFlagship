// The desk ornament of each member (look slot `desk`, block B7's procedural ornaments), standing on the
// front corner of their desk away from the mouse. Nothing is drawn for a member without one, and a key
// this build does not know draws nothing (the desk keeps its usual things). One small mesh each, no shadow.
import type { DeskPlace } from '../logic/layout.ts';
import { useMemberLook } from '../hooks/useMemberProfile';
import { DeskOrnament } from './Accessories';
import { DESK_TOP } from './instancing.ts';

/**
 * Where the ornament stands in the desk's own frame (the person sits on its -z side): the front corner
 * away from the mouse, which faces the default camera, clear of every thing deskProps puts there
 * (laptop, mug, plant, books, lamp).
 */
const SPOT = { x: -0.33, z: -0.2 };

function MemberOrnament({ desk }: { desk: DeskPlace }) {
  const { desk: key } = useMemberLook(desk.memberId);
  if (!key) return null;
  // The desk is turned half way round (scene/instancing.ts roomInstances), so its local x and z flip.
  return <DeskOrnament assetKey={key} position={[desk.x - SPOT.x, DESK_TOP, desk.z - SPOT.z]} rotationY={-0.35} />;
}

export function DeskOrnaments({ desks }: { desks: readonly DeskPlace[] }) {
  return (
    <>
      {desks.map(d => <MemberOrnament key={d.memberId} desk={d} />)}
    </>
  );
}
