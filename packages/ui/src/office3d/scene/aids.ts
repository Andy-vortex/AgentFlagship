// The shapes of the aids (logic/aids.ts), in the colours of the characters' own palette. Each is made of parts bound
// to one bone (scene/bodyParts.ts): a wheelchair to the root, so it stays level while the person in it leans, looks
// round and waves; what is held to the left arm, upright once the arm is turned to AID_TURN; a hearing aid to the
// head. A wheelchair is as high and as deep as a desk chair, whose place it takes at a desk: its cushions are where
// the chair's are. Shapes only, in model units at bind pose; test/office3d/aids.test.ts.
import * as THREE from 'three';
import { ConvexGeometry } from 'three/examples/jsm/geometries/ConvexGeometry.js';
import type { MemberAid } from '@agent-office/shared';
import type { Detail } from '../logic/detail.ts';
import { SEAT_Y } from '../logic/layout.ts';
import { box, tube } from './accessoryShapes.ts';
import type { BodyPart } from './bodyParts.ts';

/** Where a held aid is: in the hand, leaning on the edge of the desk, upright between the knees of somebody sitting elsewhere, or leaning beside a nap pod. */
export type AidPlace = 'use' | 'desk' | 'knees' | 'pod';

type Cell = readonly [number, number];
const BLUE: Cell = [0, 1];
const CORAL: Cell = [7, 2];
const SLATE: Cell = [1, 3];
const BLACK: Cell = [3, 3];
const SILVER: Cell = [2, 3];
const WHITE: Cell = [7, 3];
const YELLOW: Cell = [5, 2];
const WOOD: Cell = [0, 2];

/** The clips of somebody sitting lower the root by this much; the floor is SEAT_Y below them. */
const SIT_DROP = 0.15;
const FLOOR = SIT_DROP - SEAT_Y;

/** Turn of the left arm that holds an aid: forward and down, the hand beside the hip. */
export const AID_TURN = new THREE.Quaternion().setFromAxisAngle(new THREE.Vector3(0, 0, 1), -0.32)
  .multiply(new THREE.Quaternion().setFromAxisAngle(new THREE.Vector3(0, 1, 0), -0.72));
/** Joint and hand of the left arm at bind pose. */
const SHOULDER = new THREE.Vector3(0.1, 0.2878, -0.0173);
const HAND = new THREE.Vector3(0.36, 0.285, 0.035);

/** Turns something placed around the person as they stand with the arm at AID_TURN back to where it belongs at bind pose. */
const TO_ARM = new THREE.Matrix4().makeTranslation(SHOULDER.x, SHOULDER.y, SHOULDER.z)
  .multiply(new THREE.Matrix4().makeRotationFromQuaternion(AID_TURN.clone().invert()))
  .multiply(new THREE.Matrix4().makeTranslation(-SHOULDER.x, -SHOULDER.y, -SHOULDER.z));
/** Where the hand is then. */
export const AID_HAND = HAND.clone().applyMatrix4(TO_ARM.clone().invert());

type Shape = readonly [geometry: THREE.BufferGeometry, cell: Cell];

/** A box, close by with its edges cut off like everything the characters are made of. */
function pad(x: number, y: number, z: number, detail: Detail): THREE.BufferGeometry {
  if (detail === 'far') return box(x, y, z);
  const [a, b, c, cut] = [x / 2, y / 2, z / 2, Math.min(x, y, z) * 0.28];
  const corners: THREE.Vector3[] = [];
  for (const i of [-1, 1]) for (const j of [-1, 1]) for (const k of [-1, 1]) {
    corners.push(new THREE.Vector3(i * a, j * (b - cut), k * (c - cut)), new THREE.Vector3(i * (a - cut), j * b, k * (c - cut)), new THREE.Vector3(i * (a - cut), j * (b - cut), k * c));
  }
  return new ConvexGeometry(corners);
}
/** A wheel standing in the yz plane. */
const disc = (radius: number, thick: number, sides: number) => new THREE.CylinderGeometry(radius, radius, thick, sides).rotateZ(Math.PI / 2);

function wheelchair(aid: MemberAid, detail: Detail): Shape[] {
  const power = aid === 'wheelchair-power';
  const near = detail === 'near';
  const cloth = aid === 'wheelchair-blue' ? BLUE : aid === 'wheelchair-coral' ? CORAL : SLATE;
  const out: Shape[] = [
    [pad(0.36, 0.07, 0.4, detail).translate(0, 0.205, -0.03), cloth],
    [pad(0.35, 0.35, 0.065, detail).translate(0, 0.385, -0.228), cloth],
  ];
  const [radius, axle] = power ? [0.105, -0.05] : [0.165, -0.08];
  for (const side of [-1, 1]) {
    const x = side * 0.218;
    if (near) {
      out.push([new THREE.TorusGeometry(radius - 0.018, 0.018, 4, 14).rotateY(Math.PI / 2).translate(x, radius, axle), BLACK]);
      out.push([disc(radius - 0.03, 0.02, 10).translate(x, radius, axle), power ? SILVER : WHITE]);
      out.push([disc(0.03, 0.036, 6).translate(x, radius, axle), cloth]);
      out.push([disc(0.045, 0.028, 8).translate(side * 0.17, 0.045, 0.2), BLACK]);
      out.push([box(0.022, 0.13, 0.03).translate(side * 0.17, 0.115, 0.175), SILVER]);
      out.push([box(0.022, 0.03, 0.4).translate(side * 0.178, 0.165, -0.02), SILVER]);
      out.push([box(0.02, 0.12, 0.022).translate(side * 0.2, 0.27, 0.02), SILVER]);
      if (power) out.push([disc(0.045, 0.028, 8).translate(side * 0.17, 0.045, -0.23), BLACK]);
      else out.push([tube(0.013, 0.013, 0.1, 6).rotateX(Math.PI / 2).translate(side * 0.15, 0.525, -0.29), BLACK]);
    } else {
      out.push([disc(radius, 0.034, 8).translate(x, radius, axle), power ? SLATE : SILVER]);
    }
    out.push([pad(0.05, 0.036, 0.22, detail).translate(side * 0.202, 0.335, -0.02), near || power ? BLACK : cloth]);
  }
  // A foot plate, and under the seat a bag or the battery.
  out.push([pad(0.26, 0.024, 0.11, detail).translate(0, 0.05, 0.265), SILVER]);
  if (near) {
    for (const side of [-1, 1]) out.push([box(0.022, 0.15, 0.022).rotateX(-0.5).translate(side * 0.09, 0.118, 0.215), SILVER]);
    out.push([pad(power ? 0.3 : 0.24, 0.11, power ? 0.34 : 0.2, detail).translate(0, 0.105, -0.05), power ? BLACK : SLATE]);
  }
  if (power) {
    out.push([pad(0.2, 0.1, 0.06, detail).translate(0, 0.6, -0.222), SLATE]);
    if (near) {
      out.push([tube(0.008, 0.01, 0.045, 5).translate(-0.202, 0.372, 0.06), SILVER], [new THREE.OctahedronGeometry(0.016).translate(-0.202, 0.4, 0.06), CORAL]);
      for (const side of [-1, 1]) out.push([box(0.052, 0.024, 0.16).translate(side * 0.218, 0.215, axle), CORAL]);
    }
  }
  return out;
}

/** A stick of length `long` standing on the origin, seen from its owner: +z is forward. */
function stick(aid: MemberAid, long: number, detail: Detail): Shape[] {
  const sides = detail === 'far' ? 4 : 7;
  const rod = (from: number, to: number, radius: number, cell: Cell): Shape => [tube(radius, radius, to - from, sides).translate(0, (from + to) / 2, 0), cell];
  if (aid === 'white-cane') {
    return [rod(0.012, 0.075, 0.0125, CORAL), rod(0.075, long - 0.09, 0.0115, WHITE), rod(long - 0.09, long + 0.03, 0.017, BLACK),
      ...(detail === 'near' ? [[new THREE.OctahedronGeometry(0.02).translate(0, 0.016, 0), WHITE] as Shape] : [])];
  }
  if (aid === 'crutch') {
    return [rod(0.02, long + 0.1, 0.0135, BLUE), rod(0, 0.035, 0.022, BLACK),
      [pad(0.026, 0.026, 0.1, detail).translate(0, long, 0.03), BLACK],
      [new THREE.CylinderGeometry(0.05, 0.05, 0.045, detail === 'far' ? 5 : 9, 1, false, -Math.PI * 0.75, Math.PI * 1.5).translate(0, long + 0.1, -0.03), BLUE]];
  }
  const out: Shape[] = [rod(0.02, long, 0.0145, WOOD), rod(0, 0.03, 0.021, BLACK)];
  if (detail === 'far') out.push([box(0.028, 0.026, 0.1).translate(0, long + 0.008, 0.02), WOOD]);
  else out.push([new THREE.TorusGeometry(0.034, 0.0145, 6, 7, Math.PI).rotateY(-Math.PI / 2).translate(0, long, 0.034), WOOD], [tube(0.0175, 0.0175, 0.018, 7).translate(0, long - 0.035, 0), YELLOW]);
  return out;
}

/** Build of the person and how far the model is moved to stand in the middle of its place (scene/Person.tsx). */
export interface AidFit { scale: readonly [number, number, number]; x: number; z: number }
const AS_MADE: AidFit = { scale: [1, 1, 1], x: 0, z: 0 };

/**
 * The parts of an aid; `place` is where a held one is, and means nothing for the others. A wheelchair is the same for
 * everybody, whatever their build (`fit`), and stands exactly where a desk chair would.
 */
export function aidParts(aid: MemberAid, place: AidPlace, detail: Detail, fit: AidFit = AS_MADE): BodyPart[] {
  const on = (bone: string, shapes: readonly Shape[], place4?: THREE.Matrix4): BodyPart[] =>
    shapes.map(([geometry, cell]) => ({ geometry: place4 ? geometry.applyMatrix4(place4) : geometry, bone, region: 0, cell }));
  if (aid === 'hearing-aid') {
    // Behind each ear, a loop over it and a small piece in it.
    return on('head', [-1, 1].flatMap((side): Shape[] => detail === 'far'
      ? [[box(0.026, 0.07, 0.034).translate(side * 0.192, 0.47, -0.008), CORAL]]
      : [[pad(0.03, 0.075, 0.036, detail).translate(side * 0.193, 0.465, -0.016), CORAL],
        [new THREE.TorusGeometry(0.03, 0.007, 5, 7, Math.PI).rotateY(Math.PI / 2).translate(side * 0.196, 0.5, 0.012), SILVER],
        [new THREE.OctahedronGeometry(0.014).translate(side * 0.2, 0.468, 0.036), SILVER]]));
  }
  if (aid === 'cane' || aid === 'white-cane' || aid === 'crutch') {
    const long = aid === 'white-cane' ? 0.4 : AID_HAND.y;
    const at = new THREE.Matrix4();
    if (place === 'use') {
      // A white cane reaches ahead, the others stand straight below the hand.
      const lean = aid === 'white-cane' ? -Math.acos(Math.min(1, AID_HAND.y / long)) : 0;
      at.copy(TO_ARM).multiply(new THREE.Matrix4().makeTranslation(AID_HAND.x, 0, AID_HAND.z + Math.sin(-lean) * long))
        .multiply(new THREE.Matrix4().makeRotationX(lean));
      return on('arm-left', stick(aid, long, detail), at);
    }
    if (place === 'desk') at.makeTranslation(-0.33, FLOOR, 0.07).multiply(new THREE.Matrix4().makeRotationX(0.42));
    else if (place === 'pod') {
      // Park upright in the gap between adjacent pods (world x = +0.44), independent of the wearer's width/depth stature.
      const [sx, , sz] = fit.scale;
      at.makeTranslation((0.44 - fit.x) / sx, FLOOR, (0.04 - fit.z) / sz)
        .multiply(new THREE.Matrix4().makeRotationZ(-0.06));
    }
    else at.makeTranslation(0.25, FLOOR, 0.13).multiply(new THREE.Matrix4().makeRotationZ(-0.1));
    return on('root', stick(aid, 0.33, detail), at);
  }
  const [x, y, z] = fit.scale;
  return on('root', wheelchair(aid, detail), new THREE.Matrix4().makeTranslation(-fit.x / x, FLOOR, -fit.z / z).scale(new THREE.Vector3(1 / x, 1 / y, 1 / z)));
}
