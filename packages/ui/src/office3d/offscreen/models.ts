// Shipped models and pieces drawn by code for offscreen/itemModel.ts, read through functions the caller hands in (a
// script reads files, a browser could fetch). Pictures inside the models are not decoded by three: the characters'
// shared colour picture comes from `decode`.
import * as THREE from 'three';
import { GLTFLoader } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { isMadeModel } from '../logic/furniture.ts';
import { madeScene } from '../scene/madeFurniture.ts';
import type { Models } from './itemModel.ts';

const COLOR_MAP = '/models/characters/Textures/colormap.png';

export function readModels(
  read: (path: string) => Uint8Array, decode: (png: Uint8Array) => { width: number; height: number; rgba: Uint8Array },
): Models {
  const { width, height, rgba } = decode(read(COLOR_MAP));
  const linear = new THREE.Color();
  const scenes = new Map<string, Promise<THREE.Object3D>>();
  const loader = new GLTFLoader().register(() => ({ name: 'no-images', loadTexture: () => Promise.resolve(new THREE.Texture()) }));
  return {
    load(model) {
      let scene = scenes.get(model);
      if (!scene) {
        scene = isMadeModel(model) ? Promise.resolve(madeScene(model)) : loader.parseAsync(Uint8Array.from(read(model)).buffer, '').then(gltf => gltf.scene);
        scenes.set(model, scene);
      }
      return scene;
    },
    colors(u, v) {
      const [x, y] = [Math.min(width - 1, Math.max(0, Math.floor(u * width))), Math.min(height - 1, Math.max(0, Math.floor(v * height)))];
      const i = (y * width + x) * 4;
      linear.setRGB(rgba[i] / 255, rgba[i + 1] / 255, rgba[i + 2] / 255, THREE.SRGBColorSpace);
      return [linear.r, linear.g, linear.b];
    },
  };
}
