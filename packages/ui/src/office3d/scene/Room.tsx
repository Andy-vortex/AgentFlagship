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
import type { LightState, SkyState } from '../logic/lighting.ts';
import { floorShades, type FloorDecor, type OfficeDecor } from '../logic/decor.ts';
import { FURNITURE_MODELS, drawnModel } from '../logic/furniture.ts';
import type { Bounds, OfficePlan } from '../logic/officePlan.ts';
import type { DeskGear } from '../logic/gear.ts';
import { dressRoomShared, type RoomDressing } from '../logic/roomDressing.ts';
import { BoardSigns, DoorLeaf, InstancedFurniture, PlacedFurniture, RoomShell, WindowGlass } from './InstancedFurniture';
import { DeskOrnaments } from './DeskOrnaments';
import { RoomWingsGlow, RoomWingsShell } from './RoomWings';
import { SLAB_T, placeMatrix, screenLook, type OfficeGear, type PieceView, type ScreenLook, type ScreenState } from './instancing.ts';
import { DecorLayer } from './DecorLayer';
import { FLOOR_PX, paintFloor } from './decorPaint.ts';
import { roomPalette, shellMeshTint, themedScreenLook, type RoomPalette, type RoomTheme } from './palette.ts';

export type { ScreenState } from './instancing.ts';

export interface DeskView extends DeskPlace {
  screen: ScreenState;
  /** Brand colour of the member, used for the lit screen. */
  color: string;
}

/** The chair and the screens the members in the executive offices have bought, in the frame of the office's desk. */
export function gearInOffices(plan: OfficePlan, dressing: RoomDressing, offices?: ReadonlyMap<string, number>, gear?: ReadonlyMap<string, DeskGear>): Array<OfficeGear & { office: number; screenId: string }> {
  return [...(offices ?? [])].flatMap(([member, office]) => {
    const own = gear?.get(member);
    const at = plan.executive?.offices[office];
    if (!at || !(own?.chair || own?.monitor)) return [];
    const chair = dressing.items.find(it => it.kind === 'chair' && it.office === office);
    const desks = dressing.items.filter(it => it.kind === 'execDesk');
    return [{
      office, gear: own, screenId: `wing:execDesk:${desks.findIndex(it => it.office === office)}`,
      chair: chair ? placeMatrix(chair.x, 0, chair.z, chair.rotationY) : placeMatrix(at.seat.x, 0, at.seat.z, at.seat.rotationY),
      desk: placeMatrix(at.desk.x, 0, at.desk.z + 0.05, at.seat.rotationY),
    }];
  });
}

interface RoomProps {
  plan: OfficePlan;
  /** What is put up in the room (block U3) and the sky outside. */
  decor: OfficeDecor;
  sky: SkyState;
  /** Rain and snow outside the windows; off on the lowest quality step. */
  particles: boolean;
  desks: readonly DeskView[];
  light: LightState;
  /** How many people wait for the user: the board gets a soft accent and one pin each. */
  waitingCount: number;
  pieces: readonly PieceView[];
  /** The members' own desk equipment (block U12c). */
  gear?: ReadonlyMap<string, DeskGear>;
  /** Who has which executive office (L6). */
  offices?: ReadonlyMap<string, number>;
  theme?: RoomTheme;
  /** The door leaf stands open (block WU6b: somebody comes in or goes out). */
  doorOpen?: boolean;
  /** Reduced motion: the door leaf jumps instead of swinging. */
  doorStill?: boolean;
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
function Floor({ plan, footprint, palette, decor, theme }: { plan: OfficePlan; footprint: readonly Bounds[]; palette: Readonly<RoomPalette>; decor: FloorDecor | null; theme: RoomTheme }) {
  const w = plan.halfW * 2;
  const d = plan.halfD * 2;
  const multi = footprint.length > 1;
  const invalidate = useThree(s => s.invalidate);
  // The floor as built keeps its small picture; chosen floors have finer patterns.
  const size = decor ? FLOOR_PX : 256;
  const roughness = decor?.roughness ?? 0.85;
  const { canvas, texture } = useMemo(() => {
    const c = document.createElement('canvas');
    c.width = c.height = size;
    const t = new THREE.CanvasTexture(c);
    t.colorSpace = THREE.SRGBColorSpace;
    return { canvas: c, texture: t };
  }, [size]);
  useEffect(() => () => texture.dispose(), [texture]);
  const multiGeometry = useMemo(() => {
    if (!multi) return null;
    const positions: number[] = [];
    const normals: number[] = [];
    const uvs: number[] = [];
    const indices: number[] = [];
    let base = 0;
    for (const r of footprint) {
      const u0 = (r.minX - plan.origin.x) / 1.6;
      const u1 = (r.maxX - plan.origin.x) / 1.6;
      const v0 = (r.minZ - plan.origin.z) / 1.6;
      const v1 = (r.maxZ - plan.origin.z) / 1.6;
      positions.push(
        r.minX, 0, r.minZ,
        r.maxX, 0, r.minZ,
        r.maxX, 0, r.maxZ,
        r.minX, 0, r.maxZ,
      );
      normals.push(0, 1, 0, 0, 1, 0, 0, 1, 0, 0, 1, 0);
      uvs.push(u0, v0, u1, v0, u1, v1, u0, v1);
      indices.push(base, base + 3, base + 2, base, base + 2, base + 1);
      base += 4;
    }
    const g = new THREE.BufferGeometry();
    g.setAttribute('position', new THREE.Float32BufferAttribute(positions, 3));
    g.setAttribute('normal', new THREE.Float32BufferAttribute(normals, 3));
    g.setAttribute('uv', new THREE.Float32BufferAttribute(uvs, 2));
    g.setIndex(indices);
    return g;
  }, [multi, footprint, plan.origin.x, plan.origin.z]);
  useEffect(() => () => multiGeometry?.dispose(), [multiGeometry]);
  useLayoutEffect(() => {
    const ctx = canvas.getContext('2d');
    if (ctx && decor) paintFloor(ctx, canvas.width, decor, floorShades(decor, theme));
    else if (ctx) drawFloor(ctx, canvas.width, palette);
    tileTexture(texture, multi ? 1 : w / 1.6, multi ? 1 : d / 1.6);
    invalidate();
  }, [canvas, texture, palette, decor, theme, multi, w, d, invalidate]);
  if (multiGeometry) {
    return (
      <mesh geometry={multiGeometry} receiveShadow>
        <meshStandardMaterial map={texture} roughness={roughness} />
      </mesh>
    );
  }
  return (
    <mesh rotation={[-Math.PI / 2, 0, 0]} position={[0, 0, 0]} receiveShadow>
      <planeGeometry args={[w, d]} />
      <meshStandardMaterial map={texture} roughness={roughness} />
    </mesh>
  );
}

export function Room({ plan, decor, sky, particles, desks, light, waitingCount, pieces, gear, offices, theme = 'light', doorOpen = false, doorStill = false }: RoomProps) {
  const dressing = useMemo(() => dressRoomShared(plan), [plan]);
  const officeGear = useMemo(() => gearInOffices(plan, dressing, offices, gear), [plan, dressing, offices, gear]);
  const screens = useMemo(() => {
    const active = deskScreens(desks, theme);
    if (plan.emptyDesks.length === 0 && officeGear.length === 0) return active;
    const offLook = themedScreenLook(screenLook('off', '#000000'), 'off', theme);
    const dimLook = themedScreenLook(screenLook('dim', '#000000'), 'dim', theme);
    return [...active, ...plan.emptyDesks.map(() => offLook), ...officeGear.map(() => dimLook)];
  }, [desks, plan.emptyDesks, officeGear, theme]);
  // What an office comes with goes away where its member has something of their own.
  const extraChairs = useMemo(
    () => dressing.items.filter(it => it.kind === 'chair' && !officeGear.some(o => o.gear.chair && o.office === it.office)).map(it => placeMatrix(it.x, 0, it.z, it.rotationY)),
    [dressing, officeGear],
  );
  const ownPieces = useMemo<PieceView[]>(
    () => dressing.pieces.filter(p => !officeGear.some(o => o.gear.monitor && p.id === o.screenId)).map(p => ({ id: p.id, model: drawnModel(FURNITURE_MODELS[p.model]), at: p.at, scale: p.scale })),
    [dressing, officeGear],
  );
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
      <Floor plan={plan} footprint={dressing.footprint} palette={palette} decor={decor.floor} theme={theme} />
      <DecorLayer plan={plan} footprint={dressing.footprint} dressing={dressing} decor={decor} lamps={light.lamps} theme={theme} particles={particles} />
      <group ref={shellRef}>
        <RoomShell plan={plan} footprint={dressing.footprint} />
        <DoorLeaf plan={plan} open={doorOpen} still={doorStill} />
        <RoomWingsShell dressing={dressing} />
      </group>
      <RoomWingsGlow dressing={dressing} lamps={light.lamps} />
      <WindowGlass plan={plan} light={light} sky={sky} scene={decor.window?.scene ?? 'sky'} />
      <BoardSigns plan={plan} waitingCount={waitingCount} />
      <InstancedFurniture
        plan={plan}
        desks={desks}
        screens={screens}
        pieces={ownPieces}
        lamps={light.lamps}
        emptyDesks={plan.emptyDesks}
        extraChairs={extraChairs}
        gear={gear}
        offices={officeGear}
        sway={particles}
      />
      <PlacedFurniture pieces={pieces} sway={particles} />
      <DeskOrnaments desks={desks} />
    </group>
  );
}
