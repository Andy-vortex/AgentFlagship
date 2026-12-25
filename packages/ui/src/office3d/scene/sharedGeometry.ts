// Geometry several people use at once, by name: made for the first user, counted, and disposed when the last one
// lets go, so an unmounted scene keeps nothing behind.
import type * as THREE from 'three';

const geometries = new Map<string, { geometry: THREE.BufferGeometry; users: number }>();
const names = new WeakMap<THREE.BufferGeometry, string>();

/** What tells one geometry from another: made again under the same key it is the same again, though another object. */
export const geometryName = (geometry: THREE.BufferGeometry): string => names.get(geometry) ?? geometry.uuid;

export function acquireGeometry(key: string, build: () => THREE.BufferGeometry): THREE.BufferGeometry {
  let entry = geometries.get(key);
  if (!entry) {
    entry = { geometry: build(), users: 0 };
    names.set(entry.geometry, key);
    geometries.set(key, entry);
  }
  entry.users += 1;
  return entry.geometry;
}

export function releaseGeometry(key: string): void {
  const entry = geometries.get(key);
  if (!entry) return;
  entry.users -= 1;
  if (entry.users <= 0) {
    entry.geometry.dispose();
    geometries.delete(key);
  }
}

/** How many of them are alive right now. */
export const sharedGeometryCount = (): number => geometries.size;
