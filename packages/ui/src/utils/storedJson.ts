// One small value this browser remembers (localStorage), shared by every reader on the page and by other
// windows of the app. For what belongs to the person looking and not to the data: nothing here is sent.
// Without storage (or with a broken value in it) the value still works for as long as the page is open.

export interface StoredJson<T> {
  get(): T;
  set(next: T): void;
  /** What is stored right now, not what this page holds. */
  read(): T;
  /** Forgets it, here and in the storage. */
  remove(): void;
  subscribe(listener: () => void): () => void;
}

function storage(): Storage | null {
  try {
    return (globalThis as { localStorage?: Storage }).localStorage ?? null;
  } catch {
    return null;
  }
}

/** `normalize` turns whatever was stored (undefined: nothing, or not JSON) into a value. */
export function storedJson<T>(key: string, normalize: (raw: unknown) => T): StoredJson<T> {
  let held: { value: T } | null = null;
  const listeners = new Set<() => void>();
  const read = (): T => {
    try {
      const raw = storage()?.getItem(key);
      return normalize(raw ? JSON.parse(raw) : undefined);
    } catch {
      return normalize(undefined);
    }
  };
  const tell = () => { for (const l of [...listeners]) l(); };
  const onStorage = (e: StorageEvent) => {
    if (e.key !== null && e.key !== key) return;
    held = { value: read() };
    tell();
  };
  return {
    get: () => (held ??= { value: read() }).value,
    set(next) {
      held = { value: next };
      try {
        storage()?.setItem(key, JSON.stringify(next));
      } catch {
        // Full or forbidden: kept for this page only.
      }
      tell();
    },
    read,
    remove() {
      held = null;
      try {
        storage()?.removeItem(key);
      } catch {
        // Forbidden: there was nothing to read either.
      }
      tell();
    },
    subscribe(listener) {
      if (!listeners.size && typeof window !== 'undefined') window.addEventListener('storage', onStorage);
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
        if (!listeners.size && typeof window !== 'undefined') window.removeEventListener('storage', onStorage);
      };
    },
  };
}
