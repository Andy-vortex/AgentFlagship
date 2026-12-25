// Something that stands once in the room, drawn by the program of things that are there many times (scene/materials.ts).
import { useEffect, useMemo } from 'react';
import type { InstancedMeshProps } from '@react-three/fiber';
import type * as THREE from 'three';
import { oneInstance } from './materials.ts';

/** Frees geometries, materials and textures when they are replaced or the component goes. */
export function useDisposed(thing: { dispose(): void } | null | undefined): void {
  useEffect(() => () => thing?.dispose(), [thing]);
}

type Place = Pick<InstancedMeshProps, 'position' | 'rotation' | 'castShadow' | 'receiveShadow' | 'name'>;

/** The geometry and the material stay the caller's. */
export function OneThing({ geometry, material, ...place }: { geometry: THREE.BufferGeometry; material: THREE.Material } & Place) {
  const mesh = useMemo(() => oneInstance(geometry, material), [geometry, material]);
  useDisposed(mesh);
  return <primitive object={mesh} {...place} />;
}
