// One picture for every model that names the same file. Each character model refers to the same
// Textures/colormap.png; loaded one by one, eight characters would keep eight copies of it on the GPU (1.4 MB
// each). Here the copies are one texture, counted by the models that use it and freed when the last one goes.
// No React here; test/office3d/modelCache.test.ts.
import type * as THREE from 'three';
import type { GLTFLoaderPlugin, GLTFParser } from 'three/examples/jsm/loaders/GLTFLoader.js';

/** One shared texture in use; whoever took it gives it back with releaseTexture. */
export interface SharedTexture { readonly key: string; readonly texture: Promise<THREE.Texture | null>; users: number }

const entries = new Map<string, SharedTexture>();
const shared = new WeakSet<THREE.Texture>();

/** True for a texture that belongs to several models: only its last user frees it (releaseTexture). */
export function isSharedTexture(texture: THREE.Texture): boolean {
  return shared.has(texture);
}

/** Leak checks: how many shared textures are alive, and how many models use them. */
export function sharedTextureCount(): { textures: number; users: number } {
  return { textures: entries.size, users: [...entries.values()].reduce((n, e) => n + e.users, 0) };
}

function forget(entry: SharedTexture): void {
  if (entries.get(entry.key) === entry) entries.delete(entry.key);
}

function acquireTexture(key: string, load: () => Promise<THREE.Texture | null>): SharedTexture {
  let entry = entries.get(key);
  if (!entry) {
    const made: SharedTexture = { key, users: 0, texture: load().then(t => {
      // A picture that did not arrive is not kept: the next model asks for it again.
      if (t) shared.add(t);
      else forget(made);
      return t;
    }, (error: unknown) => {
      forget(made);
      throw error;
    }) };
    entry = made;
    entries.set(key, entry);
  }
  entry.users += 1;
  return entry;
}

/** One user less. The last one frees the texture, also when it is still on its way. */
export function releaseTexture(entry: SharedTexture): void {
  entry.users -= 1;
  if (entry.users !== 0) return;
  forget(entry);
  entry.texture.then(t => t?.dispose(), () => { /* it never loaded: nothing to free */ });
}

interface TextureJson {
  textures?: Array<{ source?: number; sampler?: number }>;
  images?: Array<{ uri?: string }>;
  samplers?: unknown[];
}

/**
 * Loader plugin: textures that are a file of their own come from the shared ones. Every texture the
 * model took is put into `held`; whoever loaded the model gives them back with releaseTexture. Pictures inside
 * a model file stay the model's own.
 */
export function shareTextures(parser: GLTFParser, held: SharedTexture[]): GLTFLoaderPlugin {
  const json = parser.json as TextureJson;
  const { path } = (parser as unknown as { options: { path: string } }).options;
  return {
    name: 'AO_shared_textures',
    loadTexture(index) {
      const texture = json.textures?.[index];
      const uri = texture?.source === undefined ? undefined : json.images?.[texture.source]?.uri;
      if (!texture || !uri || uri.startsWith('data:')) return null;
      // The same file with another way of repeating or filtering is another texture.
      const sampler = texture.sampler === undefined ? null : json.samplers?.[texture.sampler] ?? null;
      const key = `${path}${uri} ${JSON.stringify(sampler)}`;
      const entry = acquireTexture(key, () => parser.loadTexture(index) as Promise<THREE.Texture | null>);
      held.push(entry);
      // The loader's types leave out the null it really gives for a picture that did not arrive.
      return entry.texture as Promise<THREE.Texture>;
    },
  };
}
