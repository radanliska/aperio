/**
 * Safe localStorage wrapper. Storage can be missing, blocked (private mode, site data
 * disabled) or throw on quota errors. Every operation is wrapped in try/catch and falls
 * back to an in-memory map, so callers never have to handle exceptions.
 */

export interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

function defaultBackend(): StorageLike | null {
  try {
    // Accessing the property itself can throw (SecurityError).
    return typeof localStorage === 'undefined' ? null : localStorage;
  } catch {
    return null;
  }
}

export class SafeStorage {
  private readonly memory = new Map<string, string>();
  private readonly getBackend: () => StorageLike | null;

  constructor(getBackend: () => StorageLike | null = defaultBackend) {
    this.getBackend = getBackend;
  }

  get(key: string): string | null {
    try {
      const backend = this.getBackend();
      if (backend) {
        const value = backend.getItem(key);
        if (value !== null) return value;
      }
    } catch {
      // fall through to memory
    }
    return this.memory.get(key) ?? null;
  }

  set(key: string, value: string): void {
    // Always mirror to memory so a later read still works if the backend starts failing.
    this.memory.set(key, value);
    try {
      this.getBackend()?.setItem(key, value);
    } catch {
      // quota exceeded or blocked: memory copy is the fallback
    }
  }

  remove(key: string): void {
    this.memory.delete(key);
    try {
      this.getBackend()?.removeItem(key);
    } catch {
      // ignore
    }
  }

  getJson<T>(key: string, fallback: T): T {
    const raw = this.get(key);
    if (raw === null) return fallback;
    try {
      return JSON.parse(raw) as T;
    } catch {
      return fallback;
    }
  }

  setJson(key: string, value: unknown): void {
    this.set(key, JSON.stringify(value));
  }
}

export const storage = new SafeStorage();
