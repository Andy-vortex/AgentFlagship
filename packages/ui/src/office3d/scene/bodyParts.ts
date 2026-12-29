// Things that become part of a character's own body mesh: the shell of a hoodie (scene/hoodie.ts) and the aid
// somebody uses (scene/aids.ts). They are added to a copy of the body's geometry, bound to one bone each, and
// drawn with the body's own material and texture, so whoever has them costs no draw call, no shader program and
// no texture more. scene/meshCuts.ts keeps one copy per model and combination for everybody who looks like that.
import * as THREE from 'three';
import type { MemberAid } from '@agent-office/shared';
import type { Detail } from '../logic/detail.ts';
import { aidParts, type AidFit, type AidPlace } from './aids.ts';
import { withoutOwnCrutches } from './hiddenPieces.ts';
import { clothUv, hoodieShell, underHoodie } from './hoodie.ts';

export interface BodyPart {
  /** In model units at bind pose. */
  geometry: THREE.BufferGeometry;
  bone: string;
  /** What the outfit paints it as (scene/palette.ts REGION); 0: nothing, it keeps the colour of `cell`. */
  region: number;
  /** Colour from the palette, a cell of the colour map; its shade follows the height within the part. */
  cell?: readonly [col: number, row: number];
}

export interface Additions { hoodie?: boolean; aid?: MemberAid; aidPlace?: AidPlace; aidFit?: AidFit; model?: string }

/** Lightest and darkest line of a palette cell that is used, as shares of its height. */
const SHADE = { light: 0.12, dark: 0.62 };

/** A copy of the body `full` (drawn with `index`, or whole) with everything of `add`. `bones` are its bones' names. */
export function extendBody(full: THREE.BufferGeometry, index: Uint16Array | null, bones: readonly string[], add: Additions, detail: Detail): THREE.BufferGeometry {
  let kept: ArrayLike<number> = index ?? full.index!.array;
  const parts: BodyPart[] = [];
  let cloth: [number, number] = [0, 0];
  if (add.hoodie) {
    kept = underHoodie(full, kept, bones.indexOf('torso'));
    cloth = clothUv(full);
    parts.push(...hoodieShell(detail).map(p => ({ ...p, bone: 'torso' })));
  }
  if (add.aid) {
    if (add.aid !== 'hearing-aid') kept = withoutOwnCrutches({ position: full.attributes.position, uv: full.attributes.uv, index: new THREE.BufferAttribute(Uint16Array.from(kept), 1) }, add.model ?? '') ?? kept;
    parts.push(...aidParts(add.aid, add.aidPlace ?? 'use', detail, add.aidFit));
  }
  return joined(full, kept, bones, parts, cloth);
}

function joined(full: THREE.BufferGeometry, kept: ArrayLike<number>, bones: readonly string[], parts: readonly BodyPart[], cloth: readonly [number, number]): THREE.BufferGeometry {
  const flat = parts.map(part => {
    const geometry = part.geometry.index ? part.geometry.toNonIndexed() : part.geometry;
    if (geometry !== part.geometry) part.geometry.dispose();
    geometry.computeVertexNormals();
    geometry.computeBoundingBox();
    return { ...part, geometry };
  });
  const before = full.attributes.position.count;
  const added = flat.reduce((n, p) => n + p.geometry.getAttribute('position').count, 0);
  const out = new THREE.BufferGeometry();
  const grown: Record<string, THREE.BufferAttribute> = {};
  for (const [name, a] of Object.entries(full.attributes)) {
    const g = new THREE.BufferAttribute(new (a.array.constructor as Float32ArrayConstructor)((before + added) * a.itemSize), a.itemSize, a.normalized);
    for (let i = 0; i < before; i++) for (let k = 0; k < a.itemSize; k++) g.setComponent(i, k, a.getComponent(i, k));
    out.setAttribute(name, (grown[name] = g));
  }
  const index = new Uint16Array(kept.length + added);
  index.set(kept);
  let at = before;
  for (const { geometry, bone, region, cell } of flat) {
    const [p, n, box] = [geometry.getAttribute('position'), geometry.getAttribute('normal'), geometry.boundingBox!];
    const height = Math.max(1e-6, box.max.y - box.min.y);
    for (let i = 0; i < p.count; i++, at++) {
      const [x, y, z] = [p.getX(i), p.getY(i), p.getZ(i)];
      grown.position.setXYZ(at, x, y, z);
      grown.normal?.setXYZ(at, n.getX(i), n.getY(i), n.getZ(i));
      if (cell) grown.uv?.setXY(at, (cell[0] + 0.5) / 8, (cell[1] + SHADE.dark + (SHADE.light - SHADE.dark) * ((y - box.min.y) / height)) / 4);
      else grown.uv?.setXY(at, cloth[0], cloth[1]);
      grown.skinIndex.setX(at, bones.indexOf(bone));
      grown.skinWeight.setX(at, 1);
      grown.aOutfit?.setX(at, region);
      grown.aCloth?.setXYZ(at, x, y, z);
      index[kept.length + at - before] = at;
    }
    geometry.dispose();
  }
  out.setIndex(new THREE.BufferAttribute(index, 1));
  return out;
}
