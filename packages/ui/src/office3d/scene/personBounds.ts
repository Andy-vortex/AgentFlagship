// Shared vertex source for both the browser check's `personBox` (`pictureBox`) and 3D person picking's
// tight body box (`measurePersonLocalBounds` / `projectBodyScreenRect`), so picking never estimates body
// dimensions separately from the actual rendered character group.
import * as THREE from 'three';
import type { OrientedBox } from '../logic/arrangePick.ts';
import type { LocalBounds, PersonBodyBounds } from '../logic/personPick.ts';
import type { Rect } from '../logic/tags.ts';

const scratchVertex = new THREE.Vector3();
const scratchInvGroup = new THREE.Matrix4();
const scratchToGroup = new THREE.Matrix4();
const scratchMvp = new THREE.Matrix4();
const scratchVp = new THREE.Matrix4();

/**
 * Visits every drawn vertex of a person's visible meshes (body in its current skinned pose, clothes,
 * headwear, held item, aid — excluding the selection RingGeometry on the floor), yielding each vertex
 * in world space.
 */
function forEachPersonVertex(group: THREE.Object3D, visit: (worldPos: THREE.Vector3) => void): void {
  group.updateWorldMatrix(true, true);
  group.traverseVisible(o => {
    const mesh = o as THREE.Mesh;
    if (!mesh.isMesh || mesh.geometry.type === 'RingGeometry') return;
    const posAttr = mesh.geometry.getAttribute('position');
    if (!posAttr) return;
    const drawn = mesh.geometry.index;
    const count = drawn?.count ?? posAttr.count;
    for (let k = 0; k < count; k++) {
      mesh.getVertexPosition(drawn ? drawn.getX(k) : k, scratchVertex).applyMatrix4(mesh.matrixWorld);
      visit(scratchVertex);
    }
  });
}

/** The box in view pixels around everything drawn of a person: body in its pose, clothes, aid (not the ring on the floor). */
export function pictureBox(group: THREE.Object3D, camera: THREE.Camera, size: { width: number; height: number }): Rect {
  const box = { left: Infinity, top: Infinity, right: -Infinity, bottom: -Infinity };
  camera.updateMatrixWorld();
  forEachPersonVertex(group, v => {
    v.project(camera);
    const x = ((v.x + 1) / 2) * size.width;
    const y = ((1 - v.y) / 2) * size.height;
    if (x < box.left) box.left = x;
    if (x > box.right) box.right = x;
    if (y < box.top) box.top = y;
    if (y > box.bottom) box.bottom = y;
  });
  return box;
}

/**
 * Measures a person's tight body bounds and local-space vertex cloud in their own group's coordinate frame
 * from the exact same visible skinned vertices that `pictureBox` projects. Returns null if no visible
 * mesh vertices exist. Called lazily on pointer interaction (never per-frame).
 */
export function measurePersonLocalBounds(group: THREE.Object3D): PersonBodyBounds | null {
  const bounds: LocalBounds = {
    minX: Infinity, maxX: -Infinity,
    minY: Infinity, maxY: -Infinity,
    minZ: Infinity, maxZ: -Infinity,
  };
  const coords: number[] = [];
  group.updateWorldMatrix(true, true);
  scratchInvGroup.copy(group.matrixWorld).invert();

  group.traverseVisible(o => {
    const mesh = o as THREE.Mesh;
    if (!mesh.isMesh || mesh.geometry.type === 'RingGeometry') return;
    const posAttr = mesh.geometry.getAttribute('position');
    if (!posAttr) return;
    scratchToGroup.multiplyMatrices(scratchInvGroup, mesh.matrixWorld);
    const drawn = mesh.geometry.index;
    // Measure each unique vertex once (same point set as indexed triangles, avoids repeating shared vertices).
    const count = drawn ? posAttr.count : posAttr.count;
    for (let k = 0; k < count; k++) {
      mesh.getVertexPosition(k, scratchVertex).applyMatrix4(scratchToGroup);
      const { x, y, z } = scratchVertex;
      if (x < bounds.minX) bounds.minX = x;
      if (x > bounds.maxX) bounds.maxX = x;
      if (y < bounds.minY) bounds.minY = y;
      if (y > bounds.maxY) bounds.maxY = y;
      if (z < bounds.minZ) bounds.minZ = z;
      if (z > bounds.maxZ) bounds.maxZ = z;
      coords.push(x, y, z);
    }
  });
  if (coords.length === 0 || !Number.isFinite(bounds.minX)) return null;
  return { bounds, vertices: new Float32Array(coords) };
}

/**
 * Projects a person's cached local vertices into view pixels using the current camera and group world
 * matrix (matching `pictureBox` to sub-pixel precision without re-running skinning). If the oriented
 * body box top extends above the measured model top, that top point is projected as well so any
 * over-tall body box is faithfully reflected on screen.
 */
export function projectBodyScreenRect(
  group: THREE.Object3D,
  body: PersonBodyBounds,
  box: OrientedBox,
  camera: THREE.Camera,
  size: { width: number; height: number },
): Rect {
  const rect = { left: Infinity, top: Infinity, right: -Infinity, bottom: -Infinity };
  const verts = body.vertices;
  if (!verts || verts.length === 0) return rect;
  group.updateWorldMatrix(true, false);
  camera.updateMatrixWorld();
  scratchVp.multiplyMatrices(camera.projectionMatrix, camera.matrixWorldInverse);
  scratchMvp.multiplyMatrices(scratchVp, group.matrixWorld);

  const hw = size.width / 2;
  const hh = size.height / 2;
  for (let i = 0; i < verts.length; i += 3) {
    scratchVertex.set(verts[i], verts[i + 1], verts[i + 2]).applyMatrix4(scratchMvp);
    const x = (scratchVertex.x + 1) * hw;
    const y = (1 - scratchVertex.y) * hh;
    if (x < rect.left) rect.left = x;
    if (x > rect.right) rect.right = x;
    if (y < rect.top) rect.top = y;
    if (y > rect.bottom) rect.bottom = y;
  }

  // If the body box top exceeds the measured model top, reflect that extension in screen space too.
  if (box.top > group.position.y + body.bounds.maxY + 1e-6) {
    scratchVertex.set(box.x, box.top, box.z).applyMatrix4(scratchVp);
    const x = (scratchVertex.x + 1) * hw;
    const y = (1 - scratchVertex.y) * hh;
    if (x < rect.left) rect.left = x;
    if (x > rect.right) rect.right = x;
    if (y < rect.top) rect.top = y;
    if (y > rect.bottom) rect.bottom = y;
  }

  return rect;
}
