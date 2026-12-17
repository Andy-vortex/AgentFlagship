// Loads the built-in GLB models. Only allow-listed same-origin paths are accepted, and every URL a model
// references goes through the same check. One cache per mounted scene; dispose() frees every geometry,
// material and texture it loaded.
import * as THREE from 'three';
import { GLTFLoader, type GLTF } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { isAllowedModelPath, isAllowedResourceUrl } from '../logic/furniture.ts';

/** A URL the loader is never allowed to fetch is rewritten to this, which fails without a request. */
const BLOCKED = 'data:,blocked';

export interface LoadedModel {
  gltf: GLTF;
  /** Offset that puts the model's footprint centre at x = z = 0 and its bottom at y = 0. */
  offset: THREE.Vector3;
  size: THREE.Vector3;
}

export class ModelCache {
  private readonly loader: GLTFLoader;
  private readonly entries = new Map<string, Promise<LoadedModel>>();
  private readonly loaded: LoadedModel[] = [];
  private disposed = false;

  constructor(origin: string) {
    const manager = new THREE.LoadingManager();
    manager.setURLModifier(url => (isAllowedResourceUrl(url, origin) ? url : BLOCKED));
    this.loader = new GLTFLoader(manager);
  }

  load(path: string): Promise<LoadedModel> {
    if (!isAllowedModelPath(path)) return Promise.reject(new Error('不在内置模型列表里'));
    const hit = this.entries.get(path);
    if (hit) return hit;
    const p = this.loader.loadAsync(path).then(gltf => {
      const box = new THREE.Box3().setFromObject(gltf.scene);
      const size = box.getSize(new THREE.Vector3());
      const center = box.getCenter(new THREE.Vector3());
      const entry: LoadedModel = { gltf, offset: new THREE.Vector3(-center.x, -box.min.y, -center.z), size };
      gltf.scene.traverse(o => {
        const mesh = o as THREE.Mesh;
        if (mesh.isMesh) {
          mesh.castShadow = true;
          mesh.receiveShadow = true;
        }
      });
      if (this.disposed) disposeObject(gltf.scene);
      else this.loaded.push(entry);
      return entry;
    });
    this.entries.set(path, p);
    return p;
  }

  dispose(): void {
    this.disposed = true;
    for (const entry of this.loaded) disposeObject(entry.gltf.scene);
    this.loaded.length = 0;
    this.entries.clear();
  }
}

/** Disposes geometries, materials and their textures under `root` (shared ones only once). */
export function disposeObject(root: THREE.Object3D): void {
  const seen = new Set<object>();
  root.traverse(o => {
    const mesh = o as THREE.Mesh;
    if (mesh.geometry && !seen.has(mesh.geometry)) {
      seen.add(mesh.geometry);
      mesh.geometry.dispose();
    }
    const mats = mesh.material ? (Array.isArray(mesh.material) ? mesh.material : [mesh.material]) : [];
    for (const m of mats) {
      if (seen.has(m)) continue;
      seen.add(m);
      for (const value of Object.values(m)) {
        if (value instanceof THREE.Texture && !seen.has(value)) {
          seen.add(value);
          value.dispose();
        }
      }
      m.dispose();
    }
  });
}
