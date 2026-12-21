// Persistence and subscription for optional 3D office sound settings.
import { useSyncExternalStore } from 'react';

export const SOUND_SETTINGS_KEY = 'ao.world.sound';

export interface SoundSettings {
  on: boolean;
  volume: number;
}

export interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

export const DEFAULT_SOUND_SETTINGS: SoundSettings = { on: false, volume: 50 };

export function normalizeSoundSettings(raw: unknown): SoundSettings {
  if (!raw || typeof raw !== 'object') {
    return { ...DEFAULT_SOUND_SETTINGS };
  }
  const obj = raw as Record<string, unknown>;
  const on = obj.on === true;
  const rawVolume = obj.volume;
  const volume =
    typeof rawVolume === 'number' && Number.isFinite(rawVolume)
      ? Math.round(Math.min(100, Math.max(0, rawVolume)) / 10) * 10
      : DEFAULT_SOUND_SETTINGS.volume;
  return { on, volume };
}

export function readSoundSettings(storage: StorageLike | null | undefined): SoundSettings {
  try {
    if (!storage) return { ...DEFAULT_SOUND_SETTINGS };
    const saved = storage.getItem(SOUND_SETTINGS_KEY);
    if (saved === null) return { ...DEFAULT_SOUND_SETTINGS };
    return normalizeSoundSettings(JSON.parse(saved));
  } catch {
    return { ...DEFAULT_SOUND_SETTINGS };
  }
}

export function writeSoundSettings(storage: StorageLike | null | undefined, value: SoundSettings): void {
  try {
    if (!storage) return;
    storage.setItem(SOUND_SETTINGS_KEY, JSON.stringify(normalizeSoundSettings(value)));
  } catch {
    // ignore
  }
}

function browserStorage(): StorageLike | null {
  try {
    return typeof window !== 'undefined' ? window.localStorage : null;
  } catch {
    return null;
  }
}

let current: SoundSettings | null = null;
const listeners = new Set<() => void>();
let listeningStorage = false;

function sameSettings(a: SoundSettings, b: SoundSettings): boolean {
  return a.on === b.on && a.volume === b.volume;
}

function notify(): void {
  for (const listener of listeners) listener();
}

function handleStorageEvent(event: StorageEvent): void {
  if (event.key !== null && event.key !== SOUND_SETTINGS_KEY) return;
  const next = readSoundSettings(browserStorage());
  if (!current || !sameSettings(current, next)) {
    current = next;
    notify();
  }
}

export function getSoundSettings(): SoundSettings {
  if (!current) {
    current = readSoundSettings(browserStorage());
  }
  return current;
}

export function setSoundSettings(next: SoundSettings): void {
  const normalized = normalizeSoundSettings(next);
  writeSoundSettings(browserStorage(), normalized);
  if (!current || !sameSettings(current, normalized)) {
    current = normalized;
    notify();
  }
}

export function subscribeSoundSettings(listener: () => void): () => void {
  listeners.add(listener);
  if (!listeningStorage && typeof window !== 'undefined') {
    window.addEventListener('storage', handleStorageEvent);
    listeningStorage = true;
  }
  return () => {
    listeners.delete(listener);
    if (listeners.size === 0 && listeningStorage && typeof window !== 'undefined') {
      window.removeEventListener('storage', handleStorageEvent);
      listeningStorage = false;
    }
  };
}

export function useSoundSettings(): SoundSettings {
  return useSyncExternalStore(subscribeSoundSettings, getSoundSettings, () => DEFAULT_SOUND_SETTINGS);
}
