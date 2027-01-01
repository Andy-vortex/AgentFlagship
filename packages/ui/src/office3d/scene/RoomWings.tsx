// Mounts the merged geometry batches of scene/wingParts.ts and the lobby nameplate canvas texture.
// Solid and glass batches live inside Room's shellRef group so dark-theme tinting applies automatically;
// glow bulbs sit outside shellRef and follow light.lamps. No new lights are added here.
import { useEffect, useLayoutEffect, useMemo } from 'react';
import { useThree } from '@react-three/fiber';
import * as THREE from 'three';
import { mergeGeometries } from 'three/examples/jsm/utils/BufferGeometryUtils.js';
import { WORLD_NAME_FALLBACK } from '../../components/world/worldName.ts';
import { useWorldDisplayName } from '../../world/hooks.ts';
import { fitNameplate, type RoomDressing } from '../logic/roomDressing.ts';
import { useBatch } from './InstancedFurniture';
import { C, IDENTITY, bulbIntensity, partsBatch } from './instancing.ts';
import { makeGlass, pictureMaterial, whiteCorners } from './materials.ts';
import { OneThing } from './OneThing';
import { WING, wingGlassParts, wingGlowParts, wingSolidParts } from './wingParts.ts';

function drawNameplate(ctx: CanvasRenderingContext2D, w: number, h: number, name: string, texture: THREE.CanvasTexture): void {
  const { text, px } = fitNameplate(name);
  ctx.clearRect(0, 0, w, h);
  ctx.fillStyle = C.board;
  ctx.fillRect(0, 0, w, h);
  ctx.strokeStyle = WING.umbrella;
  ctx.lineWidth = 4;
  const r = 10;
  const pad = 6;
  ctx.beginPath();
  ctx.moveTo(pad + r, pad);
  ctx.lineTo(w - pad - r, pad);
  ctx.quadraticCurveTo(w - pad, pad, w - pad, pad + r);
  ctx.lineTo(w - pad, h - pad - r);
  ctx.quadraticCurveTo(w - pad, h - pad, w - pad - r, h - pad);
  ctx.lineTo(pad + r, h - pad);
  ctx.quadraticCurveTo(pad, h - pad, pad, h - pad - r);
  ctx.lineTo(pad, pad + r);
  ctx.quadraticCurveTo(pad, pad, pad + r, pad);
  ctx.closePath();
  ctx.stroke();
  ctx.fillStyle = C.machine;
  ctx.font = `600 ${px}px system-ui, "PingFang SC", "Microsoft YaHei", sans-serif`;
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.fillText(text, w / 2, h / 2, w - 28);
  texture.needsUpdate = true;
}

/** Front face to back face of the standing nameplate: 0.028 in front of it plus 0.028 behind it. */
const NAMEPLATE_BACK = 0.056;

function Nameplate({ spec }: { spec: NonNullable<RoomDressing['nameplate']> }) {
  const name = useWorldDisplayName(WORLD_NAME_FALLBACK);
  const invalidate = useThree(s => s.invalidate);
  const { canvas, texture, material } = useMemo(() => {
    const c = document.createElement('canvas');
    c.width = 256;
    c.height = 128;
    const t = new THREE.CanvasTexture(c);
    t.colorSpace = THREE.SRGBColorSpace;
    return { canvas: c, texture: t, material: pictureMaterial(t, 0.9) };
  }, []);
  // Front and back faces of the standing nameplate share one merged geometry and one draw call (PQ1).
  const geometry = useMemo(() => {
    const front = whiteCorners(new THREE.PlaneGeometry(spec.width, spec.height));
    const back = whiteCorners(new THREE.PlaneGeometry(spec.width, spec.height));
    back.rotateY(Math.PI);
    back.translate(0, 0, -NAMEPLATE_BACK);
    const merged = mergeGeometries([front, back], false);
    front.dispose();
    back.dispose();
    if (!merged) throw new Error('nameplate planes do not merge');
    return merged;
  }, [spec.width, spec.height]);
  useEffect(() => () => {
    texture.dispose();
    material.dispose();
  }, [texture, material]);
  useEffect(() => () => geometry.dispose(), [geometry]);
  useLayoutEffect(() => {
    const ctx = canvas.getContext('2d');
    if (ctx) drawNameplate(ctx, canvas.width, canvas.height, name, texture);
    invalidate();
  }, [canvas, texture, name, invalidate]);
  return (
    <OneThing
      position={[spec.x, spec.y, spec.z]}
      rotation={[0, spec.rotationY, 0]}
      geometry={geometry}
      material={material}
    />
  );
}

/** Opaque wing furniture/surfaces (unless merged into RoomShell), translucent partition glass, and lobby nameplate (inside shellRef). */
export function RoomWingsShell({ dressing, skipSolid = false }: { dressing: RoomDressing; skipSolid?: boolean }) {
  const solid = useMemo(() => {
    if (skipSolid) return null;
    const parts = wingSolidParts(dressing);
    return parts.length > 0 ? partsBatch(parts, 1) : null;
  }, [dressing, skipSolid]);
  const glass = useMemo(() => {
    const parts = wingGlassParts(dressing);
    if (parts.length === 0) return null;
    const batch = partsBatch(parts, 1);
    makeGlass(batch.owned.materials, 0.35);
    return batch;
  }, [dressing]);
  useBatch(solid, IDENTITY);
  useBatch(glass, IDENTITY);
  return (
    <>
      {solid ? <primitive object={solid.object} /> : null}
      {glass ? <primitive object={glass.object} /> : null}
      {dressing.nameplate ? <Nameplate spec={dressing.nameplate} /> : null}
    </>
  );
}

/** Emissive terrace string lights and wing desk-lamp bulbs (outside shellRef; tracks light.lamps). */
export function RoomWingsGlow({ dressing, lamps }: { dressing: RoomDressing; lamps: number }) {
  const glow = useMemo(() => {
    const parts = wingGlowParts(dressing);
    return parts.length > 0 ? partsBatch(parts, 1) : null;
  }, [dressing]);
  useBatch(glow, IDENTITY);
  const invalidate = useThree(s => s.invalidate);
  useLayoutEffect(() => {
    if (!glow) return;
    glow.setLook({ emissiveIntensity: bulbIntensity(lamps) });
    invalidate();
  }, [glow, lamps, invalidate]);
  return glow ? <primitive object={glow.object} /> : null;
}
