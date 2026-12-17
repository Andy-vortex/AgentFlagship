// The room: a floor slab floating on the page, two low walls, windows, a door with the "waiting for you"
// board, the desks, the lounge and the coffee bar. Shapes without a licensed model (chairs, bench, walls)
// are simple geometry drawn here.
import { useEffect, useMemo } from 'react';
import * as THREE from 'three';
import { FURNITURE_MODELS, type Placement } from '../logic/furniture.ts';
import type { LightState } from '../logic/lighting.ts';
import { ROOM, type DeskPlace } from '../logic/layout.ts';
import { mixHex } from '../logic/lighting.ts';
import { Model } from './Model';
import { SEAT_Y } from './Person';

const WALL_H = 1.25;
const WALL_T = 0.08;
const SLAB_T = 0.14;
const DESK_TOP = 0.38;

const C = {
  floor: '#eee4d6',
  slabEdge: '#f7f3ee',
  wall: '#f5f2ed',
  wallCap: '#ffffff',
  frame: '#ffffff',
  wood: '#d8c3a5',
  fabric: '#c9d3cf',
  chair: '#4b5563',
  chairSeat: '#e5e7eb',
  board: '#fffdf8',
  boardEdge: '#e8d9bf',
};

export type ScreenState = 'on' | 'dim' | 'off';

export interface DeskView extends DeskPlace {
  screen: ScreenState;
  /** Brand colour of the member, used for the lit screen. */
  color: string;
}

interface RoomProps {
  desks: readonly DeskView[];
  light: LightState;
  /** Someone is waiting for the user: the board gets a soft accent. */
  boardActive: boolean;
  pieces: ReadonlyArray<{ id: string; model: string; at: Placement }>;
}

function Box({ size, position, color, rough = 0.9, cast = false, receive = true }: {
  size: [number, number, number]; position: [number, number, number]; color: string; rough?: number; cast?: boolean; receive?: boolean;
}) {
  return (
    <mesh position={position} castShadow={cast} receiveShadow={receive}>
      <boxGeometry args={size} />
      <meshStandardMaterial color={color} roughness={rough} metalness={0} />
    </mesh>
  );
}

/** Soft shadow under the floating slab, from a radial gradient drawn on a canvas (no downloaded texture). */
function FloatShadow() {
  const texture = useMemo(() => {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 128;
    const ctx = canvas.getContext('2d');
    if (ctx) {
      const g = ctx.createRadialGradient(64, 64, 8, 64, 64, 64);
      g.addColorStop(0, 'rgba(40,32,24,0.28)');
      g.addColorStop(0.6, 'rgba(40,32,24,0.1)');
      g.addColorStop(1, 'rgba(40,32,24,0)');
      ctx.fillStyle = g;
      ctx.fillRect(0, 0, 128, 128);
    }
    const t = new THREE.CanvasTexture(canvas);
    t.colorSpace = THREE.SRGBColorSpace;
    return t;
  }, []);
  useEffect(() => () => texture.dispose(), [texture]);
  return (
    <mesh rotation={[-Math.PI / 2, 0, 0]} position={[0.2, -SLAB_T - 0.35, 0.3]} renderOrder={-1}>
      <planeGeometry args={[ROOM.halfW * 2 + 3, ROOM.halfD * 2 + 3]} />
      <meshBasicMaterial map={texture} transparent depthWrite={false} />
    </mesh>
  );
}

function Window({ x, light }: { x: number; light: LightState }) {
  const glass = mixHex('#43506b', '#e3eef8', light.windows);
  return (
    <group position={[x, 0.72, -ROOM.halfD + WALL_T / 2 + 0.006]}>
      <mesh>
        <planeGeometry args={[0.86, 0.5]} />
        <meshStandardMaterial color={C.frame} roughness={0.8} />
      </mesh>
      <mesh position={[0, 0, 0.002]}>
        <planeGeometry args={[0.78, 0.42]} />
        <meshStandardMaterial color={glass} emissive={glass} emissiveIntensity={0.35 + 0.35 * light.windows} roughness={0.3} />
      </mesh>
      <mesh position={[0, 0, 0.004]}>
        <planeGeometry args={[0.02, 0.42]} />
        <meshStandardMaterial color={C.frame} />
      </mesh>
    </group>
  );
}

function Chair({ x, z }: { x: number; z: number }) {
  const seat = SEAT_Y + 0.09;
  return (
    <group position={[x, 0, z]}>
      <Box size={[0.34, 0.04, 0.3]} position={[0, seat, 0]} color={C.chairSeat} cast />
      <Box size={[0.34, 0.3, 0.04]} position={[0, seat + 0.17, -0.15]} color={C.chairSeat} cast />
      <mesh position={[0, seat / 2, 0]} castShadow>
        <cylinderGeometry args={[0.025, 0.025, seat, 8]} />
        <meshStandardMaterial color={C.chair} roughness={0.6} />
      </mesh>
      <mesh position={[0, 0.015, 0]} receiveShadow>
        <cylinderGeometry args={[0.15, 0.15, 0.03, 16]} />
        <meshStandardMaterial color={C.chair} roughness={0.6} />
      </mesh>
    </group>
  );
}

function Desk({ desk }: { desk: DeskView }) {
  const glow = desk.screen === 'on' ? mixHex('#ffffff', desk.color, 0.45) : desk.screen === 'dim' ? '#9fb3c8' : '#2a2f38';
  const glowIntensity = desk.screen === 'on' ? 0.9 : desk.screen === 'dim' ? 0.35 : 0.05;
  return (
    <group position={[desk.x, 0, desk.z]}>
      <Model path={FURNITURE_MODELS.desk} />
      <group position={[0, DESK_TOP, 0.06]} rotation={[0, Math.PI, 0]}>
        <Model path={FURNITURE_MODELS.computerScreen} />
        <mesh position={[0, 0.17, -0.035]}>
          <planeGeometry args={[0.32, 0.18]} />
          <meshStandardMaterial color={glow} emissive={glow} emissiveIntensity={glowIntensity} roughness={0.4} />
        </mesh>
      </group>
      <Model path={FURNITURE_MODELS.computerKeyboard} position={[0, DESK_TOP, -0.12]} rotationY={Math.PI} />
      <Model path={FURNITURE_MODELS.computerMouse} position={[0.24, DESK_TOP, -0.12]} rotationY={Math.PI} />
      <Chair x={0} z={-0.5} />
    </group>
  );
}

export function Room({ desks, light, boardActive, pieces }: RoomProps) {
  const w = ROOM.halfW * 2;
  const d = ROOM.halfD * 2;
  return (
    <group>
      <FloatShadow />
      {/* Floor slab */}
      <Box size={[w + 0.12, SLAB_T, d + 0.12]} position={[0, -SLAB_T / 2 - 0.001, 0]} color={C.slabEdge} />
      <mesh rotation={[-Math.PI / 2, 0, 0]} position={[0, 0, 0]} receiveShadow>
        <planeGeometry args={[w, d]} />
        <meshStandardMaterial color={C.floor} roughness={0.95} />
      </mesh>
      {/* Back and left walls, low enough to look over */}
      <Box size={[w + WALL_T, WALL_H, WALL_T]} position={[0, WALL_H / 2, -ROOM.halfD]} color={C.wall} cast />
      <Box size={[WALL_T, WALL_H, d]} position={[-ROOM.halfW, WALL_H / 2, 0]} color={C.wall} cast />
      <Box size={[w + WALL_T + 0.02, 0.03, WALL_T + 0.02]} position={[0, WALL_H, -ROOM.halfD]} color={C.wallCap} />
      <Box size={[WALL_T + 0.02, 0.03, d]} position={[-ROOM.halfW, WALL_H, 0]} color={C.wallCap} />
      {[0.35, 1.45, 2.55].map(x => <Window key={x} x={x} light={light} />)}
      {/* Door and the board for people who wait for the user */}
      <group position={[-2.75, 0, -ROOM.halfD + WALL_T / 2 + 0.006]}>
        <mesh position={[0, 0.48, 0]}>
          <planeGeometry args={[0.52, 0.96]} />
          <meshStandardMaterial color={C.frame} roughness={0.8} />
        </mesh>
        <mesh position={[0, 0.46, 0.003]}>
          <planeGeometry args={[0.44, 0.9]} />
          <meshStandardMaterial color={C.wood} roughness={0.8} />
        </mesh>
        <mesh position={[0.14, 0.46, 0.012]}>
          <sphereGeometry args={[0.018, 12, 8]} />
          <meshStandardMaterial color="#b9a58e" />
        </mesh>
      </group>
      <group position={[-1.68, 0.7, -ROOM.halfD + WALL_T / 2 + 0.006]}>
        <mesh>
          <planeGeometry args={[0.92, 0.52]} />
          <meshStandardMaterial color={boardActive ? '#f2b45a' : C.boardEdge} roughness={0.7} />
        </mesh>
        <mesh position={[0, 0, 0.003]}>
          <planeGeometry args={[0.86, 0.46]} />
          <meshStandardMaterial color={C.board} roughness={0.9} />
        </mesh>
        {[-0.12, 0, 0.12].map(y => (
          <mesh key={y} position={[-0.08, y, 0.006]}>
            <planeGeometry args={[0.5, 0.025]} />
            <meshStandardMaterial color="#e6ddd0" />
          </mesh>
        ))}
      </group>
      {/* Desks */}
      {desks.map(desk => <Desk key={desk.memberId} desk={desk} />)}
      {/* Lounge: rug, bench along the left wall, floor lamp */}
      <Model path={FURNITURE_MODELS.rugRounded} position={[-2.25, 0.002, 1.3]} scale={1.1} />
      <group position={[-3.06, 0, 1.28]}>
        <Box size={[0.36, 0.06, 1.2]} position={[0, SEAT_Y + 0.08, 0]} color={C.fabric} cast />
        <Box size={[0.1, 0.32, 1.2]} position={[-0.15, SEAT_Y + 0.26, 0]} color={C.fabric} cast />
        <Box size={[0.32, SEAT_Y + 0.05, 1.12]} position={[0.01, (SEAT_Y + 0.05) / 2, 0]} color={C.wood} cast />
      </group>
      <Model path={FURNITURE_MODELS.lampRoundFloor} position={[-3.08, 0, 2.25]} />
      {/* Coffee bar against the left wall */}
      <Model path={FURNITURE_MODELS.kitchenBar} position={[-3.14, 0, -0.62]} rotationY={Math.PI / 2} />
      {pieces.map(p => (
        <Model key={p.id} path={p.model} position={[p.at.x, p.at.y, p.at.z]} rotationY={(p.at.rotationY * Math.PI) / 180} />
      ))}
    </group>
  );
}
