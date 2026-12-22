// The camera always looks down into the room (ORBIT_LIMITS in logic/cameraControl.ts: at least 25° below the horizon,
// and half the 30° picture on top of that is still 10° down), so a face that points straight down is never in the
// picture, wherever the camera goes. The light looks at the far side of things, though (three draws the back of a
// surface into the shadow map), so there these faces are needed. They stand at the end of the index: the picture
// draws the list without them, the shadow map all of it. Nothing looks different and no shadow changes; a full
// office draws some 2,800 triangles fewer. Pure but for the mesh hooks; test/office3d/unseen.test.ts.
import * as THREE from 'three';

/** A face whose normal is less than this many degrees from straight down cannot turn towards any ray of the picture. */
export const DOWN_DEG = 9;
const DOWN = -Math.cos((DOWN_DEG * Math.PI) / 180);

/** Sorts the index of `geometry` (one it owns, upright in the room) and draws only what can be seen; the count left out. */
export function hideDownFaces(geometry: THREE.BufferGeometry): number {
  const position = geometry.getAttribute('position');
  const from = geometry.index;
  const total = from ? from.count : position.count;
  const [a, b, c] = [new THREE.Vector3(), new THREE.Vector3(), new THREE.Vector3()];
  const seen: number[] = [];
  const down: number[] = [];
  for (let i = 0; i + 2 < total; i += 3) {
    const corners = from ? [from.getX(i), from.getX(i + 1), from.getX(i + 2)] : [i, i + 1, i + 2];
    a.fromBufferAttribute(position, corners[0]);
    b.fromBufferAttribute(position, corners[1]).sub(a);
    c.fromBufferAttribute(position, corners[2]).sub(a);
    (b.cross(c).normalize().y < DOWN ? down : seen).push(...corners);
  }
  if (down.length === 0) return 0;
  geometry.setIndex([...seen, ...down]);
  geometry.setDrawRange(0, seen.length);
  return down.length / 3;
}

/** The shadow of `mesh` is that of its whole geometry (after hideDownFaces). */
export function wholeShadow(mesh: THREE.Mesh): void {
  const { count } = mesh.geometry.drawRange;
  if (count === Infinity) return;
  mesh.onBeforeShadow = (_renderer, _object, _camera, _shadowCamera, geometry) => geometry.setDrawRange(0, Infinity);
  mesh.onAfterShadow = (_renderer, _object, _camera, _shadowCamera, geometry) => geometry.setDrawRange(0, count);
}
