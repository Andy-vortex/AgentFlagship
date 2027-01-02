// Shared GLB loader for office3d Node tests (Node has no image decoder, so textures load as empty).
import { readFileSync } from 'node:fs';
import * as THREE from 'three';
import { GLTFLoader, type GLTF } from 'three/examples/jsm/loaders/GLTFLoader.js';

export function loadPublicGlb(publicPath: string): Promise<GLTF> {
  const file = readFileSync(new URL('../../public' + publicPath, import.meta.url));
  const loader = new GLTFLoader().register(() => ({
    name: 'no-images',
    loadTexture: () => Promise.resolve(new THREE.Texture()),
  }));
  return loader.parseAsync(
    file.buffer.slice(file.byteOffset, file.byteOffset + file.byteLength) as ArrayBuffer,
    '',
  );
}
