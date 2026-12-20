// The room, built from the plan in logic/layout.ts: a floor slab floating on the page, two low walls
// with windows, the door with the "waiting for you" board, rows of desks facing the windows, the coffee
// bar and the lounge. Furniture comes from the 16 licensed models; what they do not cover (walls,
// chairs, sofa, stools, table, mugs) is simple geometry. Everything but the floor and the soft shadow
// under it is drawn through the batches of scene/instancing.ts (see scene/InstancedFurniture.tsx), so
// the draw calls do not grow with the number of desks.
import { useEffect, useLayoutEffect, useMemo, useRef } from 'react';
import { useThree } from '@react-three/fiber';
import * as THREE from 'three';
import type { DeskPlace, RoomPlan } from '../logic/layout.ts';
import type { LightState } from '../logic/lighting.ts';
import { BoardSigns, InstancedFurniture, RoomShell, WindowGlass } from './InstancedFurniture';
import { DeskOrnaments } from './DeskOrnaments';
import { SLAB_T, screenLook, type PieceView, type ScreenLook, type ScreenState } from './instancing.ts';
import { roomPalette, shellMeshTint, themedScreenLook, type RoomPalette, type RoomTheme } from './palette.ts';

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
  theme?: RoomTheme;
}

/** The colour and glow of each desk's screen, one per desk in order (the instanced screens take these). */
function deskScreens(desks: readonly DeskView[], theme: RoomTheme): ScreenLook[] {
  return desks.map(d => themedScreenLook(screenLook(d.screen, d.color), d.screen, theme));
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
function drawFloor(ctx: CanvasRenderingContext2D, s: number, palette: Readonly<RoomPalette>): void {
  ctx.fillStyle = palette.floor;
  ctx.fillRect(0, 0, s, s);
  const rows = 8;
  const h = s / rows;
  for (let r = 0; r < rows; r++) {
    ctx.fillStyle = r % 3 === 0 ? palette.floorLightTint : r % 3 === 1 ? palette.floorDarkTint : 'rgba(0,0,0,0)';
    ctx.fillRect(0, r * h, s, h);
    ctx.fillStyle = palette.floorSeam;
    ctx.fillRect(0, r * h, s, 1);
    const off = ((r * 37) % 8) / 8;
    for (const x of [off, off + 0.5]) ctx.fillRect(Math.round((x % 1) * s), r * h, 1, h);
  }
}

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

/** Wooden floor: long boards with faint seams, redrawn in place on theme change without rebuilding GPU objects. */
function Floor({ plan, palette }: { plan: RoomPlan; palette: Readonly<RoomPalette> }) {
  const w = plan.halfW * 2;
  const d = plan.halfD * 2;
  const invalidate = useThree(s => s.invalidate);
  const { canvas, texture } = useMemo(() => {
    const c = document.createElement('canvas');
    c.width = c.height = 256;
    const t = new THREE.CanvasTexture(c);
    t.colorSpace = THREE.SRGBColorSpace;
    return { canvas: c, texture: t };
  }, []);
  useEffect(() => () => texture.dispose(), [texture]);
  useLayoutEffect(() => {
    const ctx = canvas.getContext('2d');
    if (ctx) drawFloor(ctx, canvas.width, palette);
    tileTexture(texture, w / 1.6, d / 1.6);
    invalidate();
  }, [canvas, texture, palette, w, d, invalidate]);
  return (
    <mesh rotation={[-Math.PI / 2, 0, 0]} position={[0, 0, 0]} receiveShadow>
      <planeGeometry args={[w, d]} />
      <meshStandardMaterial map={texture} roughness={0.85} />
    </mesh>
  );
}

export function Room({ plan, desks, light, waitingCount, pieces, theme = 'light' }: RoomProps) {
  const screens = useMemo(() => deskScreens(desks, theme), [desks, theme]);
  const palette = roomPalette(theme);
  const shellRef = useRef<THREE.Group>(null);
  const invalidate = useThree(s => s.invalidate);
  useLayoutEffect(() => {
    const group = shellRef.current;
    if (!group) return;
    group.traverse(obj => {
      const mesh = obj as THREE.Mesh;
      if (!mesh.isMesh) return;
      const mats = Array.isArray(mesh.material) ? mesh.material : [mesh.material];
      for (const m of mats) {
        if (m instanceof THREE.MeshStandardMaterial) {
          m.color.set(shellMeshTint(palette, {
            roughness: m.roughness,
            castShadow: mesh.castShadow,
            receiveShadow: mesh.receiveShadow,
          }));
        }
      }
    });
    invalidate();
  }, [palette, plan, invalidate]);
  return (
    <group>
      <FloatShadow plan={plan} />
      <Floor plan={plan} palette={palette} />
      <group ref={shellRef}>
        <RoomShell plan={plan} />
      </group>
      <WindowGlass plan={plan} light={light} />
      <BoardSigns plan={plan} waitingCount={waitingCount} />
      <InstancedFurniture plan={plan} desks={desks} screens={screens} pieces={pieces} lamps={light.lamps} />
      <DeskOrnaments desks={desks} />
    </group>
  );
}
