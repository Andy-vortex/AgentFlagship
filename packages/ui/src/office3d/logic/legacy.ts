// Clean-up of settings left by the removed 3D engine. Imported by the store, so it stays tiny and has no 3D code.

/** localStorage keys of the removed scene and quality switches. */
export const LEGACY_SCENE_KEYS = ['ao.scene3d.theme', 'ao.scene3d.quality'] as const;

/** Removes the old keys; safe to call on every start, never throws. */
export function cleanLegacySceneKeys(storage: Pick<Storage, 'removeItem'> | null | undefined): void {
  for (const key of LEGACY_SCENE_KEYS) {
    try {
      storage?.removeItem(key);
    } catch {
      // storage unavailable (private mode, blocked): nothing to clean
    }
  }
}
