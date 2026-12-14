// Runs before every test file, i.e. before Anime.js and Svelte are imported.

/** Shared with the harness through `globalThis` so both see the same objects. */
export interface MotionTestEnv {
  /** Fake wall clock in ms. Anime.js captures `Date.now` at import, so it has to be replaced here. */
  clock: { now: number };
  /** Stand-in for `matchMedia('(prefers-reduced-motion: reduce)')` that records its listeners. */
  reducedMotionQuery: {
    matches: boolean;
    listeners: Set<() => void>;
    addEventListener(type: string, listener: () => void): void;
    removeEventListener(type: string, listener: () => void): void;
  };
}

const listeners = new Set<() => void>();
const env: MotionTestEnv = {
  clock: { now: Date.now() },
  reducedMotionQuery: {
    matches: false,
    listeners,
    addEventListener: (_type, listener) => void listeners.add(listener),
    removeEventListener: (_type, listener) => void listeners.delete(listener),
  },
};
const scope = globalThis as { window?: unknown; matchMedia?: unknown; motionTestEnv?: MotionTestEnv };
scope.motionTestEnv = env;
scope.matchMedia = () => env.reducedMotionQuery;
Date.now = () => env.clock.now;

// Svelte's client build reads window.matchMedia once, while 'svelte/motion' loads (prefersReducedMotion).
// The window stub is removed again so Anime.js keeps running in its DOM-free mode.
scope.window = { matchMedia: scope.matchMedia };
await import('svelte/motion');
delete scope.window;
