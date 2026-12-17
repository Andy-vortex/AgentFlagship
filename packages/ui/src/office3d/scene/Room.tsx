// The room, built from the plan in logic/layout.ts: a floor slab floating on the page, two low walls
// with windows, the door with the "waiting for you" board, rows of desks facing the windows, the coffee
// bar and the lounge. Furniture comes from the 16 licensed models; what they do not cover (walls,
// chairs, sofa, stools, table, mugs) is simple geometry drawn here.
import { useEffect, useMemo } from 'react';
import * as THREE from 'three';
import { FURNITURE_MODELS, type Placement } from '../logic/furniture.ts';
import { deskProps, SEAT_Y, type DeskPlace, type RoomPlan } from '../logic/layout.ts';
import { mixHex, type LightState } from '../logic/lighting.ts';
import { Model } from './Model';

const WALL_H = 1.25;
const WALL_T = 0.08;
const SLAB_T = 0.14;
const DESK_TOP = 0.384;

/** Albedo colours (sRGB). Measured against the rendered pixels in the screenshot report. */
const C = {
  floor: '#ead8bd',
  floorSeam: '#dcc6a6',
  slabEdge: '#f4efe8',
  wall: '#f5f2ed',
  skirting: '#e9e2d8',
  wallCap: '#ffffff',
  frame: '#ffffff',
  door: '#d9c4a6',
  fabric: '#cdd6cf',
  fabricDark: '#b9c4bc',
  wood: '#d8c3a5',
  chair: '#5b6472',
  chairSeat: '#eceef1',
  board: '#fffdf8',
  boardEdge: '#e4d6c0',
  boardWait: '#f0a94a',
  note: ['#fde68a', '#bfdbfe', '#fecdd3', '#bbf7d0'],
  mug: '#f8fafc',
  bulb: '#ffe2b0',
};

export type ScreenState = 'on' | 'dim' | 'off';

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
  pieces: ReadonlyArray<{ id: string; model: string; at: Placement; scale: number }>;
}

function Box({ size, position, color, rough = 0.9, cast = false, receive = true, emissive, emissiveIntensity }: {
  size: [number, number, number]; position: [number, number, number]; color: string; rough?: number; cast?: boolean; receive?: boolean;
  emissive?: string; emissiveIntensity?: number;
}) {
  return (
    <mesh position={position} castShadow={cast} receiveShadow={receive}>
      <boxGeometry args={size} />
      <meshStandardMaterial color={color} roughness={rough} metalness={0} emissive={emissive ?? '#000000'} emissiveIntensity={emissiveIntensity ?? 0} />
    </mesh>
  );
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

function Window({ x, z, light }: { x: number; z: number; light: LightState }) {
  const glass = mixHex('#4a5672', '#e6f0f9', light.windows);
  return (
    <group position={[x, 0.9, z + WALL_T / 2 + 0.006]}>
      <mesh>
        <planeGeometry args={[0.66, 0.46]} />
        <meshStandardMaterial color={C.frame} roughness={0.8} />
      </mesh>
      <mesh position={[0, 0, 0.002]}>
        <planeGeometry args={[0.58, 0.38]} />
        <meshStandardMaterial color={glass} emissive={glass} emissiveIntensity={0.25 + 0.45 * light.windows} roughness={0.3} />
      </mesh>
      <mesh position={[0, 0, 0.004]}>
        <planeGeometry args={[0.018, 0.38]} />
        <meshStandardMaterial color={C.frame} />
      </mesh>
      {/* Sill */}
      <Box size={[0.7, 0.02, 0.05]} position={[0, -0.235, 0.02]} color={C.frame} />
    </group>
  );
}

function Chair({ z, pushedIn }: { z: number; pushedIn: boolean }) {
  const seat = SEAT_Y + 0.09;
  return (
    <group position={[0, 0, pushedIn ? z + 0.16 : z]}>
      <Box size={[0.32, 0.04, 0.3]} position={[0, seat, 0]} color={C.chairSeat} cast />
      <Box size={[0.32, 0.28, 0.035]} position={[0, seat + 0.16, -0.15]} color={C.chairSeat} cast />
      <mesh position={[0, seat / 2, 0]} castShadow>
        <cylinderGeometry args={[0.022, 0.022, seat, 8]} />
        <meshStandardMaterial color={C.chair} roughness={0.6} />
      </mesh>
      <mesh position={[0, 0.012, 0]} receiveShadow>
        <cylinderGeometry args={[0.14, 0.14, 0.024, 20]} />
        <meshStandardMaterial color={C.chair} roughness={0.6} />
      </mesh>
    </group>
  );
}

function Mug({ position }: { position: [number, number, number] }) {
  return (
    <group position={position}>
      <mesh position={[0, 0.03, 0]} castShadow>
        <cylinderGeometry args={[0.022, 0.02, 0.06, 14]} />
        <meshStandardMaterial color={C.mug} roughness={0.5} />
      </mesh>
      <mesh position={[0.026, 0.032, 0]} rotation={[Math.PI / 2, 0, 0]}>
        <torusGeometry args={[0.012, 0.004, 6, 12]} />
        <meshStandardMaterial color={C.mug} roughness={0.5} />
      </mesh>
    </group>
  );
}

/** A small warm glow for a lamp shade: lit by the lamp level, so lamps visibly turn on at dusk. */
function Bulb({ position, radius, level }: { position: [number, number, number]; radius: number; level: number }) {
  return (
    <mesh position={position}>
      <sphereGeometry args={[radius, 14, 10]} />
      <meshStandardMaterial color={C.bulb} emissive={C.bulb} emissiveIntensity={0.15 + 2.2 * level} roughness={0.4} />
    </mesh>
  );
}

const SCREEN_LOOK: Record<ScreenState, { tint: number; intensity: number; base: string }> = {
  on: { tint: 0.32, intensity: 1.6, base: '#ffffff' },
  dim: { tint: 0, intensity: 0.28, base: '#9aa9ba' },
  off: { tint: 0, intensity: 0, base: '#2b313b' },
};

/**
 * One desk. The group is turned so the person sits on the +z side (towards the viewer) facing the
 * screen and the windows; inside it the person's side is local -z.
 */
function Desk({ desk, lamps }: { desk: DeskView; lamps: number }) {
  const look = SCREEN_LOOK[desk.screen];
  const glow = desk.screen === 'on' ? mixHex(look.base, desk.color, look.tint) : look.base;
  const props = deskProps(desk.memberId);
  return (
    <group position={[desk.x, 0, desk.z]} rotation={[0, Math.PI, 0]}>
      <Model path={FURNITURE_MODELS.desk} />
      <group position={[0, DESK_TOP, 0.07]} rotation={[0, Math.PI, 0]}>
        <Model path={FURNITURE_MODELS.computerScreen} />
        {/* Just in front of the display face of the model (its +z side), facing the person and the viewer. */}
        <mesh position={[0, 0.185, 0.054]}>
          <planeGeometry args={[0.34, 0.19]} />
          <meshStandardMaterial color={glow} emissive={glow} emissiveIntensity={look.intensity} roughness={0.35} />
        </mesh>
      </group>
      <Model path={FURNITURE_MODELS.computerKeyboard} position={[0, DESK_TOP, -0.12]} rotationY={Math.PI} />
      <Model path={FURNITURE_MODELS.computerMouse} position={[0.22, DESK_TOP, -0.12]} rotationY={Math.PI} />
      {props.includes('laptop') && <Model path={FURNITURE_MODELS.laptop} position={[-0.25, DESK_TOP, 0.0]} rotationY={Math.PI + 0.35} />}
      {props.includes('books') && <Model path={FURNITURE_MODELS.books} position={[0.27, DESK_TOP, 0.12]} rotationY={0.3} />}
      {props.includes('plant') && <Model path={FURNITURE_MODELS.plantSmall2} position={[-0.28, DESK_TOP, 0.13]} scale={1.1} />}
      {props.includes('mug') && <Mug position={[-0.24, DESK_TOP, -0.08]} />}
      {props.includes('tableLamp') && (
        <group position={[0.28, DESK_TOP, 0.13]}>
          <Model path={FURNITURE_MODELS.lampRoundTable} scale={0.8} />
          <Bulb position={[0, 0.2, 0]} radius={0.03} level={lamps} />
        </group>
      )}
      <Chair z={-0.5} pushedIn={!desk.occupied} />
    </group>
  );
}

/** The board by the door: pinned notes on a white board; an amber frame and one amber pin per waiting person. */
function Board({ plan, waitingCount }: { plan: RoomPlan; waitingCount: number }) {
  const w = plan.board.width;
  const active = waitingCount > 0;
  const notes: Array<[number, number, number]> = [[-0.28, 0.06, 0], [-0.1, 0.09, 1], [0.08, 0.04, 2], [-0.2, -0.1, 3], [0.0, -0.11, 0]];
  return (
    <group position={[plan.board.x, 0.74, plan.board.z + WALL_T / 2 + 0.006]}>
      <mesh>
        <planeGeometry args={[w + 0.06, 0.56]} />
        <meshStandardMaterial color={active ? C.boardWait : C.boardEdge} roughness={0.7}
          emissive={active ? C.boardWait : '#000000'} emissiveIntensity={active ? 0.25 : 0} />
      </mesh>
      <mesh position={[0, 0, 0.003]}>
        <planeGeometry args={[w, 0.5]} />
        <meshStandardMaterial color={C.board} roughness={0.9} />
      </mesh>
      {notes.map(([x, y, c], i) => (
        <mesh key={i} position={[x, y, 0.006]} rotation={[0, 0, (i % 2 ? 1 : -1) * 0.06]}>
          <planeGeometry args={[0.13, 0.13]} />
          <meshStandardMaterial color={C.note[c]} roughness={0.9} />
        </mesh>
      ))}
      {Array.from({ length: Math.min(4, waitingCount) }, (_, i) => (
        <mesh key={i} position={[w / 2 - 0.1 - i * 0.075, 0.17, 0.012]}>
          <circleGeometry args={[0.026, 18]} />
          <meshStandardMaterial color={C.boardWait} emissive={C.boardWait} emissiveIntensity={0.6} />
        </mesh>
      ))}
      {/* Tray */}
      <Box size={[w * 0.8, 0.02, 0.05]} position={[0, -0.27, 0.02]} color={C.boardEdge} />
    </group>
  );
}

function Door({ plan }: { plan: RoomPlan }) {
  return (
    <group position={[plan.door.x, 0, plan.door.z + WALL_T / 2 + 0.006]}>
      <mesh position={[0, 0.5, 0]}>
        <planeGeometry args={[0.54, 1.0]} />
        <meshStandardMaterial color={C.frame} roughness={0.8} />
      </mesh>
      <mesh position={[0, 0.47, 0.003]}>
        <planeGeometry args={[0.46, 0.94]} />
        <meshStandardMaterial color={C.door} roughness={0.8} />
      </mesh>
      <mesh position={[0.15, 0.46, 0.014]}>
        <sphereGeometry args={[0.018, 12, 8]} />
        <meshStandardMaterial color="#b9a58e" />
      </mesh>
    </group>
  );
}

/** Sofa facing the viewer: base, seat cushion, back and two arms in soft fabric; it runs along x. */
function Sofa({ plan }: { plan: RoomPlan }) {
  const len = plan.sofa.length;
  const seatTop = SEAT_Y + 0.08;
  return (
    <group position={[plan.sofa.x, 0, plan.sofa.z]}>
      <Box size={[len, seatTop - 0.04, 0.36]} position={[0, (seatTop - 0.04) / 2, -0.02]} color={C.fabricDark} cast />
      <Box size={[len - 0.12, 0.06, 0.32]} position={[0, seatTop - 0.01, -0.01]} color={C.fabric} cast />
      <Box size={[len, 0.24, 0.1]} position={[0, seatTop + 0.08, -0.16]} color={C.fabric} cast />
      {[-1, 1].map(s => (
        <Box key={s} size={[0.07, 0.12, 0.36]} position={[s * (len / 2 - 0.035), seatTop + 0.02, -0.02]} color={C.fabricDark} cast />
      ))}
    </group>
  );
}

function Stool({ x, z }: { x: number; z: number }) {
  const top = SEAT_Y + 0.07;
  return (
    <group position={[x, 0, z]}>
      <mesh position={[0, top, 0]} castShadow receiveShadow>
        <cylinderGeometry args={[0.11, 0.1, 0.05, 20]} />
        <meshStandardMaterial color={C.fabric} roughness={0.9} />
      </mesh>
      <mesh position={[0, top / 2, 0]} castShadow>
        <cylinderGeometry args={[0.025, 0.03, top, 8]} />
        <meshStandardMaterial color={C.wood} roughness={0.8} />
      </mesh>
    </group>
  );
}

function LowTable({ x, z }: { x: number; z: number }) {
  return (
    <group position={[x, 0, z]}>
      <Box size={[0.62, 0.03, 0.34]} position={[0, 0.155, 0]} color={C.wood} cast />
      {[[-0.27, -0.13], [0.27, -0.13], [-0.27, 0.13], [0.27, 0.13]].map(([lx, lz], i) => (
        <Box key={i} size={[0.03, 0.14, 0.03]} position={[lx, 0.07, lz]} color={C.wood} cast />
      ))}
      <Mug position={[0.14, 0.17, 0.04]} />
    </group>
  );
}

function CoffeeBar({ plan }: { plan: RoomPlan }) {
  return (
    <group position={[plan.bar.x, 0, plan.bar.z]} rotation={[0, Math.PI / 2, 0]}>
      <Model path={FURNITURE_MODELS.kitchenBar} />
      {/* Coffee machine and two cups on the counter */}
      <group position={[-0.1, 0.42, 0]}>
        <Box size={[0.1, 0.13, 0.1]} position={[0, 0.065, 0]} color="#3f4652" rough={0.5} cast />
        <Box size={[0.07, 0.015, 0.03]} position={[0, 0.1, 0.06]} color="#2b3038" rough={0.5} />
      </group>
      <Mug position={[0.06, 0.42, 0.03]} />
      <Mug position={[0.13, 0.42, -0.02]} />
    </group>
  );
}

export function Room({ plan, desks, light, waitingCount, pieces }: RoomProps) {
  const w = plan.halfW * 2;
  const d = plan.halfD * 2;
  const backZ = -plan.halfD;
  const leftX = -plan.halfW;
  return (
    <group>
      <FloatShadow plan={plan} />
      {/* Floor slab */}
      <Box size={[w + 0.12, SLAB_T, d + 0.12]} position={[0, -SLAB_T / 2 - 0.001, 0]} color={C.slabEdge} />
      <Floor plan={plan} />
      {/* Back and left walls, low enough to look over, with a skirting board and a white cap */}
      <Box size={[w + WALL_T, WALL_H, WALL_T]} position={[0, WALL_H / 2, backZ]} color={C.wall} cast />
      <Box size={[WALL_T, WALL_H, d]} position={[leftX, WALL_H / 2, 0]} color={C.wall} cast />
      <Box size={[w, 0.05, 0.012]} position={[0, 0.025, backZ + WALL_T / 2 + 0.006]} color={C.skirting} />
      <Box size={[0.012, 0.05, d]} position={[leftX + WALL_T / 2 + 0.006, 0.025, 0]} color={C.skirting} />
      <Box size={[w + WALL_T + 0.02, 0.03, WALL_T + 0.02]} position={[0, WALL_H, backZ]} color={C.wallCap} />
      <Box size={[WALL_T + 0.02, 0.03, d]} position={[leftX, WALL_H, 0]} color={C.wallCap} />
      {plan.windows.map(x => <Window key={x} x={x} z={backZ} light={light} />)}
      <Door plan={plan} />
      <Board plan={plan} waitingCount={waitingCount} />
      {desks.map(desk => <Desk key={desk.memberId} desk={desk} lamps={light.lamps} />)}
      {/* Coffee corner and lounge */}
      <CoffeeBar plan={plan} />
      <Model path={FURNITURE_MODELS.rugRounded} position={[plan.rug.x, 0.002, plan.rug.z]} />
      <Sofa plan={plan} />
      <LowTable x={plan.table.x} z={plan.table.z} />
      {plan.stools.map((s, i) => <Stool key={i} x={s.x} z={s.z} />)}
      <group position={[plan.floorLamp.x, 0, plan.floorLamp.z]}>
        <Model path={FURNITURE_MODELS.lampRoundFloor} />
        <Bulb position={[0, 0.79, 0]} radius={0.045} level={light.lamps} />
      </group>
      {plan.plants.map((p, i) => <Model key={i} path={FURNITURE_MODELS.plantSmall2} position={[p.x, 0, p.z]} scale={3.2} rotationY={i * 1.3} />)}
      {pieces.map(p => (
        <Model key={p.id} path={p.model} position={[p.at.x, p.at.y, p.at.z]} rotationY={(p.at.rotationY * Math.PI) / 180} scale={p.scale} />
      ))}
    </group>
  );
}
