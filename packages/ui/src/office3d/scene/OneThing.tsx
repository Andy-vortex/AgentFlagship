// Something that stands once in the room, drawn by the program of things that are there many times (scene/materials.ts).
import { useEffect, useLayoutEffect, useMemo, useState } from 'react';
import type { InstancedMeshProps } from '@react-three/fiber';
import type * as THREE from 'three';
import { makePicture, oneInstance, pictureMaterial } from './materials.ts';

/** Frees geometries, materials and textures when they are replaced or the component goes. */
export function useDisposed(thing: { dispose(): void } | null | undefined): void {
  useEffect(() => () => thing?.dispose(), [thing]);
}

/**
 * A material that shows `picture`, the same one when the picture changes: things that touch (a desk on the floor) are drawn
 * in the order their materials were made, and that shows in the corner pixels between them.
 */
export function usePictureMaterial(picture: THREE.Texture, roughness: number): THREE.MeshStandardMaterial {
  const [material] = useState(() => pictureMaterial(picture, roughness));
  useLayoutEffect(() => makePicture([material], picture), [material, picture]);
  useDisposed(material);
  return material;
}

type Place = Pick<InstancedMeshProps, 'position' | 'rotation' | 'castShadow' | 'receiveShadow' | 'name'>;

/** The geometry and the material stay the caller's. */
export function OneThing({ geometry, material, ...place }: { geometry: THREE.BufferGeometry; material: THREE.Material } & Place) {
  const mesh = useMemo(() => oneInstance(geometry, material), [geometry, material]);
  useDisposed(mesh);
  return <primitive object={mesh} {...place} />;
}
