// Loads the built-in GLB models. Only allow-listed same-origin paths are accepted, and every URL a model
// references goes through the same check. One cache per mounted scene; dispose() frees every geometry,
// material and texture it loaded. A picture several models name is one texture (sharedTextures.ts).
import * as THREE from 'three';
import { GLTFLoader, type GLTF } from 'three/examples/jsm/loaders/GLTFLoader.js';
import { isAllowedModelPath, isAllowedResourceUrl, isMadeModel } from '../logic/furniture.ts';
import { friendlyFace } from './friendlyFaces.ts';
import { madeScene } from './madeFurniture.ts';
import { isSharedTexture, releaseTexture, shareTextures, type SharedTexture } from './sharedTextures.ts';

/** A URL the loader is never allowed to fetch is rewritten to this, which fails without a request. */
const BLOCKED = 'data:,blocked';

export interface LoadedModel {
  gltf: GLTF;
  /** Offset that puts the model's footprint centre at x = z = 0 and its bottom at y = 0. */
  offset: THREE.Vector3;
  size: THREE.Vector3;
}

export class ModelCache {
  private readonly manager: THREE.LoadingManager;
  private readonly entries = new Map<string, Promise<LoadedModel>>();
  private readonly loaded: LoadedModel[] = [];
  /** The shared textures of the models loaded here, one entry per use. */
  private readonly held: SharedTexture[] = [];
  private disposed = false;

  constructor(origin: string) {
    this.manager = new THREE.LoadingManager();
    this.manager.setURLModifier(url => (isAllowedResourceUrl(url, origin) ? url : BLOCKED));
  }

  load(path: string): Promise<LoadedModel> {
    if (!isAllowedModelPath(path) && !isMadeModel(path)) return Promise.reject(new Error('不在内置模型列表里'));
    const hit = this.entries.get(path);
    if (hit) return hit;
    const held: SharedTexture[] = [];
    const letGo = () => held.splice(0).forEach(releaseTexture);
    const loader = new GLTFLoader(this.manager).register(parser => shareTextures(parser, held));
    // What is drawn by code (scene/madeFurniture.ts) comes the same way, without a request.
    const file: Promise<Pick<GLTF, 'scene'>> = isMadeModel(path) ? Promise.resolve({ scene: madeScene(path) }) : loader.loadAsync(path);
    const p = file.then(read => {
      const gltf = read as GLTF;
      friendlyFace(path, gltf.scene);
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
      if (this.disposed) {
        disposeObject(gltf.scene);
        letGo();
      } else {
        this.loaded.push(entry);
        this.held.push(...held);
      }
      return entry;
    }, (error: unknown) => {
      letGo();
      throw error;
    });
    this.entries.set(path, p);
    return p;
  }

  dispose(): void {
    this.disposed = true;
    for (const entry of this.loaded) disposeObject(entry.gltf.scene);
    this.loaded.length = 0;
    this.held.splice(0).forEach(releaseTexture);
    this.entries.clear();
  }
}

/** Disposes geometries, materials and their own textures under `root`, each once; shared textures stay. */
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
        if (value instanceof THREE.Texture && !seen.has(value) && !isSharedTexture(value)) {
          seen.add(value);
          value.dispose();
        }
      }
      m.dispose();
    }
  });
}
