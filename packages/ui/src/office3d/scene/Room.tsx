// The room, built from the plan in logic/layout.ts: a floor slab floating on the page, two low walls
// with windows, the door with the "waiting for you" board, rows of desks facing the windows, the coffee
// bar and the lounge. Furniture comes from the 16 licensed models; what they do not cover (walls,
// chairs, sofa, stools, table, mugs) is simple geometry. Everything but the floor and the soft shadow
// under it is drawn through the batches of scene/instancing.ts (see scene/InstancedFurniture.tsx), so
// the draw calls do not grow with the number of desks.
import { useEffect, useMemo } from 'react';
import * as THREE from 'three';
import type { DeskPlace, RoomPlan } from '../logic/layout.ts';
import type { LightState } from '../logic/lighting.ts';
import { BoardSigns, InstancedFurniture, RoomShell, WindowGlass } from './InstancedFurniture';
import { DeskOrnaments } from './DeskOrnaments';
import { C, SLAB_T, screenLook, type PieceView, type ScreenLook, type ScreenState } from './instancing.ts';

export type { ScreenState } from './instancing.ts';

export interface DeskView extends DeskPlace {
  screen: ScreenState;
  /** Brand colour of the member, used for the lit screen. */
  color: string;
}

interface RoomProps {
  plan: RoomPlan;
  desks: readonly DeskView[];
  light: LightState;
  /** How many people wait for the user: the board gets a soft accent and one pin each. */
  waitingCount: number;
  pieces: readonly PieceView[];
}

/** The colour and glow of each desk's screen, one per desk in order (the instanced screens take these). */
function deskScreens(desks: readonly DeskView[]): ScreenLook[] {
  return desks.map(d => screenLook(d.screen, d.color));
}

type Draw = (ctx: CanvasRenderingContext2D, size: number) => void;

/** A canvas texture made here (nothing downloaded), disposed with the component. */
function useCanvasTexture(draw: Draw, size: number): THREE.CanvasTexture {
  const texture = useMemo(() => {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = size;
    const ctx = canvas.getContext('2d');
    if (ctx) draw(ctx, size);
    const t = new THREE.CanvasTexture(canvas);
    t.colorSpace = THREE.SRGBColorSpace;
    return t;
  }, [draw, size]);
  useEffect(() => () => texture.dispose(), [texture]);
  return texture;
}

const drawFloatShadow: Draw = (ctx, s) => {
  const g = ctx.createRadialGradient(s / 2, s / 2, s / 16, s / 2, s / 2, s / 2);
  g.addColorStop(0, 'rgba(40,32,24,0.26)');
  g.addColorStop(0.6, 'rgba(40,32,24,0.09)');
  g.addColorStop(1, 'rgba(40,32,24,0)');
  ctx.fillStyle = g;
  ctx.fillRect(0, 0, s, s);
};

/** Boards about 0.2 room units wide with faint seams and a slight change of tone from board to board. */
const drawFloor: Draw = (ctx, s) => {
  ctx.fillStyle = C.floor;
  ctx.fillRect(0, 0, s, s);
  const rows = 8;
  const h = s / rows;
  for (let r = 0; r < rows; r++) {
    ctx.fillStyle = r % 3 === 0 ? 'rgba(255,255,255,0.10)' : r % 3 === 1 ? 'rgba(120,90,50,0.035)' : 'rgba(0,0,0,0)';
    ctx.fillRect(0, r * h, s, h);
    ctx.fillStyle = C.floorSeam;
    ctx.fillRect(0, r * h, s, 1);
    const off = ((r * 37) % 8) / 8;
    for (const x of [off, off + 0.5]) ctx.fillRect(Math.round((x % 1) * s), r * h, 1, h);
  }
};

/** Soft shadow under the floating slab, from a radial gradient. */
function FloatShadow({ plan }: { plan: RoomPlan }) {
  const texture = useCanvasTexture(drawFloatShadow, 128);
  return (
    <mesh rotation={[-Math.PI / 2, 0, 0]} position={[0.15, -SLAB_T - 0.3, 0.25]} renderOrder={-1}>
      <planeGeometry args={[plan.halfW * 2 + 2.4, plan.halfD * 2 + 2.4]} />
      <meshBasicMaterial map={texture} transparent depthWrite={false} />
    </mesh>
  );
}

/** Repeat a texture over a surface (one tile is 1.6 x 1.6 room units on the floor). */
function tileTexture(texture: THREE.Texture, x: number, y: number) {
  texture.wrapS = texture.wrapT = THREE.RepeatWrapping;
  texture.repeat.set(x, y);
  texture.anisotropy = 4;
  texture.needsUpdate = true;
}

/** Light wooden floor: long boards with faint seams, drawn once on a canvas and repeated. */
function Floor({ plan }: { plan: RoomPlan }) {
  const w = plan.halfW * 2;
  const d = plan.halfD * 2;
  const texture = useCanvasTexture(drawFloor, 256);
  useEffect(() => tileTexture(texture, w / 1.6, d / 1.6), [texture, w, d]);
  return (
    <mesh rotation={[-Math.PI / 2, 0, 0]} position={[0, 0, 0]} receiveShadow>
      <planeGeometry args={[w, d]} />
      <meshStandardMaterial map={texture} roughness={0.85} />
    </mesh>
  );
}

export function Room({ plan, desks, light, waitingCount, pieces }: RoomProps) {
  const screens = useMemo(() => deskScreens(desks), [desks]);
  return (
    <group>
      <FloatShadow plan={plan} />
      <Floor plan={plan} />
      <RoomShell plan={plan} />
      <WindowGlass plan={plan} light={light} />
      <BoardSigns plan={plan} waitingCount={waitingCount} />
      <InstancedFurniture plan={plan} desks={desks} screens={screens} pieces={pieces} lamps={light.lamps} />
      <DeskOrnaments desks={desks} />
    </group>
  );
}
