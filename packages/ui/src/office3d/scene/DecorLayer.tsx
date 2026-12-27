// Mounts the room's decor (block U3): the wall picture, the lamps of the light decor and what falls outside the
// windows. A room as built mounts nothing here: no draw call, no triangle. Floors are painted by Floor in Room.tsx
// and the view by WindowGlass in InstancedFurniture.tsx, on the meshes they already have. Everything made here is
// freed when it is replaced or unmounted.
import { useEffect, useLayoutEffect, useMemo } from 'react';
import { useFrame, useThree } from '@react-three/fiber';
import * as THREE from 'three';
import { fixtureGlow, wallFaces, wallTint, type LightDecor, type OfficeDecor, type WallDecor, type WallFace, type WindowScene } from '../logic/decor.ts';
import type { SkyState } from '../logic/lighting.ts';
import type { Bounds, OfficePlan } from '../logic/officePlan.ts';
import type { RoomDressing } from '../logic/roomDressing.ts';
import { WALL_H, WALL_T, type PieceView } from './instancing.ts';
import { PANE_PX, WALL_PX, paintView, paintWall, type Paint } from './decorPaint.ts';
import { fallBatch, fixtureGeometry, wallGeometry } from './decorParts.ts';
import { lampGlow } from './lampGlow.ts';
import { lightMaterial, litBothSides, setLight, setSurface, whiteCorners } from './materials.ts';
import { OneThing, useDisposed, usePictureMaterial } from './OneThing';
import type { RoomTheme } from './palette.ts';
import { useSceneRuntime } from './sceneContext';

function repaint(texture: THREE.Texture, ctx: Paint, paint: (c: Paint) => void): void {
  paint(ctx);
  texture.needsUpdate = true;
}

/** A canvas picture painted here, painted again when `paint` changes and freed with the component. */
function usePainted(width: number, height: number, mipmaps: boolean, paint: (c: Paint) => void): THREE.CanvasTexture {
  const invalidate = useThree(s => s.invalidate);
  const { canvas, texture } = useMemo(() => {
    const c = document.createElement('canvas');
    c.width = width;
    c.height = height;
    const t = new THREE.CanvasTexture(c);
    t.colorSpace = THREE.SRGBColorSpace;
    t.generateMipmaps = mipmaps;
    t.minFilter = mipmaps ? THREE.LinearMipmapLinearFilter : THREE.LinearFilter;
    t.anisotropy = mipmaps ? 4 : 1;
    t.wrapS = THREE.RepeatWrapping;
    return { canvas: c, texture: t };
  }, [width, height, mipmaps]);
  useEffect(() => () => texture.dispose(), [texture]);
  useLayoutEffect(() => {
    const ctx = canvas.getContext('2d');
    if (ctx) repaint(texture, ctx, paint);
    invalidate();
  }, [canvas, texture, paint, invalidate]);
  return texture;
}

/** The view of all windows as one picture, for WindowGlass. */
export function useWindowView(windows: number, scene: WindowScene, sky: SkyState): THREE.CanvasTexture {
  const { top, bottom, stars } = sky;
  const n = Math.max(1, windows);
  const paint = useMemo(
    () => (c: Paint) => paintView(c, n * PANE_PX.width, PANE_PX.height, n, scene, { top, bottom, stars }),
    [n, scene, top, bottom, stars],
  );
  return usePainted(n * PANE_PX.width, PANE_PX.height, false, paint);
}

function WallPicture({ decor, faces, theme }: { decor: WallDecor; faces: readonly WallFace[]; theme: RoomTheme }) {
  const paint = useMemo(() => (c: Paint) => paintWall(c, WALL_PX.width, WALL_PX.height, decor), [decor]);
  const texture = usePainted(WALL_PX.width, WALL_PX.height, true, paint);
  const geometry = useMemo(() => whiteCorners(wallGeometry(faces, WALL_H)), [faces]);
  const material = usePictureMaterial(texture, 0.95);
  useDisposed(geometry);
  const invalidate = useThree(s => s.invalidate);
  const color = wallTint(decor, theme);
  useLayoutEffect(() => {
    setSurface(material, { color });
    invalidate();
  }, [material, color, invalidate]);
  return <OneThing geometry={geometry} material={material} receiveShadow name="decor-wall" />;
}

const paintHalo = (c: Paint) => {
  const g = c.createRadialGradient(32, 32, 0, 32, 32, 32);
  g.addColorStop(0, 'rgba(255,255,255,1)');
  g.addColorStop(0.35, 'rgba(255,255,255,0.38)');
  g.addColorStop(1, 'rgba(255,255,255,0)');
  c.clearRect(0, 0, 64, 64);
  c.fillStyle = g;
  c.fillRect(0, 0, 64, 64);
};

function Fixture({ decor, faces, windows, lamps, theme }: { decor: LightDecor; faces: readonly WallFace[]; windows: readonly number[]; lamps: number; theme: RoomTheme }) {
  const parts = useMemo(() => fixtureGeometry(decor, faces, windows, WALL_H), [decor, faces, windows]);
  useEffect(() => () => {
    parts?.solid?.dispose();
    parts?.glow?.dispose();
    parts?.halo?.dispose();
  }, [parts]);
  const halo = usePainted(64, 64, false, paintHalo);
  const hasSolid = !!parts?.solid;
  const solid = useMemo(() => (hasSolid ? litBothSides(0.7) : null), [hasSolid]);
  useDisposed(solid);
  if (!parts) return null;
  return (
    <group name="decor-light">
      {parts.solid && solid && <mesh geometry={parts.solid} material={solid} />}
      {parts.glow && <Bulbs geometry={parts.glow} lamps={lamps} theme={theme} />}
      {parts.halo && lamps > 0 && <Halos geometry={parts.halo} picture={halo} lamps={lamps} theme={theme} />}
    </group>
  );
}

/** What shines of a lamp. `over`: it lies on the same faces of the furniture itself, so it is a little nearer in depth. */
function Bulbs({ geometry, lamps, theme, over = false }: { geometry: THREE.BufferGeometry; lamps: number; theme: RoomTheme; over?: boolean }) {
  const invalidate = useThree(s => s.invalidate);
  const material = useMemo(() => Object.assign(lightMaterial('solid'), over ? { polygonOffset: true, polygonOffsetFactor: -2, polygonOffsetUnits: -4 } : null), [over]);
  useDisposed(material);
  const glow = fixtureGlow(lamps, theme);
  useLayoutEffect(() => {
    setLight(material, { color: [glow, glow, glow] });
    invalidate();
  }, [material, glow, invalidate]);
  return <mesh geometry={geometry} material={material} />;
}

/** Light is only added, and the canvas stays as see-through as it was: over the page a halo never turns into a pale disc. */
function Halos({ geometry, picture, lamps, theme }: { geometry: THREE.BufferGeometry; picture: THREE.Texture; lamps: number; theme: RoomTheme }) {
  const invalidate = useThree(s => s.invalidate);
  const material = useMemo(() => lightMaterial('added', picture), [picture]);
  useDisposed(material);
  const opacity = (theme === 'dark' ? 0.5 : 0.62) * lamps;
  useLayoutEffect(() => {
    setLight(material, { opacity });
    invalidate();
  }, [material, opacity, invalidate]);
  return <mesh geometry={geometry} material={material} renderOrder={2} />;
}

/** The lamps the user put out, shining while the office's lamps are on (scene/lampGlow.ts). */
export function LampGlow({ pieces, lamps, theme }: { pieces: readonly PieceView[]; lamps: number; theme: RoomTheme }) {
  const parts = useMemo(() => lampGlow(pieces), [pieces]);
  return parts && lamps > 0 ? <LitLamps parts={parts} lamps={lamps} theme={theme} /> : null;
}

function LitLamps({ parts, lamps, theme }: { parts: { glow: THREE.BufferGeometry; halo: THREE.BufferGeometry }; lamps: number; theme: RoomTheme }) {
  useEffect(() => () => {
    parts.glow.dispose();
    parts.halo.dispose();
  }, [parts]);
  const halo = usePainted(64, 64, false, paintHalo);
  return (
    <group name="lamp-glow">
      <Bulbs geometry={parts.glow} lamps={lamps} theme={theme} over />
      <Halos geometry={parts.halo} picture={halo} lamps={lamps} theme={theme} />
    </group>
  );
}

/** Rain or snow in front of the panes; moves only while the scene's looping animations run (never with reduced motion). */
function Falling({ kind, plan }: { kind: 'rain' | 'snow'; plan: OfficePlan }) {
  const runtime = useSceneRuntime();
  const fall = useMemo(() => fallBatch(kind, plan.windows, -plan.halfD + WALL_T / 2 + 0.0095), [kind, plan]);
  useEffect(() => () => fall.dispose(), [fall]);
  useEffect(() => {
    runtime.setLiving('falling', true);
    return () => runtime.setLiving('falling', false);
  }, [runtime]);
  useFrame(({ gl }, dt) => fall.step(runtime.animate && !runtime.reducedMotion ? Math.min(dt, 0.1) : 0, gl.domElement.height));
  return <primitive object={fall.object} dispose={null} />;
}

export interface DecorLayerProps {
  plan: OfficePlan;
  footprint: readonly Bounds[];
  dressing: RoomDressing;
  decor: OfficeDecor;
  lamps: number;
  theme: RoomTheme;
  /** Off on the lowest quality step: nothing falls outside the windows. */
  particles: boolean;
}

export function DecorLayer({ plan, footprint, dressing, decor, lamps, theme, particles }: DecorLayerProps) {
  const faces = useMemo(() => wallFaces(plan, footprint, dressing.items, WALL_T), [plan, footprint, dressing]);
  const falling = particles ? decor.window?.falling : null;
  return (
    <>
      {decor.wall && <WallPicture decor={decor.wall} faces={faces} theme={theme} />}
      {decor.light && decor.light.fixture !== 'none' && <Fixture decor={decor.light} faces={faces} windows={plan.windows} lamps={lamps} theme={theme} />}
      {falling && <Falling key={falling} kind={falling} plan={plan} />}
    </>
  );
}
