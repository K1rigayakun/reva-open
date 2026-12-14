import { engine } from 'animejs';
import { onTestFinished, vi } from 'vitest';
import {
  MotionController,
  type LiquidFrame,
  type MotionSinks,
  type Rect,
} from '../../../src/lib/motion/motion-controller.svelte';
import type { RippleFrame } from '../../../src/lib/motion/ripple';
import type { MotionTestEnv } from './setup';

export const FRAME_MS = 1000 / 60;

/** Fake clock and media query installed by `setup.ts`. */
export const env = (globalThis as unknown as { motionTestEnv: MotionTestEnv }).motionTestEnv;
const clock = env.clock;

/** Deterministic 60 Hz clock driving both Svelte's raf loop and the Anime.js engine, no DOM needed. */
export function createHarness(options: { reducedMotion?: boolean; page?: { hidden: boolean } } = {}) {
  let queue: FrameRequestCallback[] = [];
  engine.useDefaultMainLoop = false;
  vi.spyOn(performance, 'now').mockImplementation(() => clock.now);
  env.reducedMotionQuery.matches = false;
  vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => queue.push(callback));

  // minimal `document`: visibility state plus a listener set the tests can count
  const pageListeners = new Set<() => void>();
  const page = {
    hidden: options.page?.hidden ?? false,
    listeners: pageListeners,
    addEventListener: (_type: string, listener: () => void) => void pageListeners.add(listener),
    removeEventListener: (_type: string, listener: () => void) => void pageListeners.delete(listener),
    setHidden(hidden: boolean) {
      page.hidden = hidden;
      for (const listener of [...pageListeners]) listener();
    },
  };
  if (options.page) vi.stubGlobal('document', page);

  const rects = new Map<string, Rect>();
  const controller = new MotionController({ rectOf: (id) => rects.get(id), reducedMotion: options.reducedMotion });
  onTestFinished(() => controller.dispose());

  return {
    controller,
    rects,
    /** The `document` stub; only installed when the harness was created with `page`. */
    page,
    /** Flips the OS "reduce motion" setting and notifies subscribers like the browser would. */
    setReducedMotion(matches: boolean) {
      env.reducedMotionQuery.matches = matches;
      for (const listener of [...env.reducedMotionQuery.listeners]) listener();
    },
    /** True when the Anime.js engine holds no animation or timer at all. */
    get engineEmpty() {
      return (engine as unknown as { _head: unknown })._head === null;
    },
    /** Frame callbacks Svelte still has queued; 0 means its ticker is asleep. */
    get rafQueued() {
      return queue.length;
    },
    async frames(count = 1) {
      for (let i = 0; i < count; i++) {
        clock.now += FRAME_MS;
        const due = queue;
        queue = [];
        for (const callback of due) callback(clock.now);
        engine.update();
        for (let turn = 0; turn < 4; turn++) await Promise.resolve();
      }
    },
    /** Runs frames until `done()` and returns how many it took; fails instead of spinning forever. */
    async until(done: () => boolean, max = 300) {
      let count = 0;
      while (!done()) {
        if (count++ >= max) throw new Error(`condition not reached within ${max} frames`);
        await this.frames();
      }
      return count;
    },
    /** Runs frames until the controller is idle and returns how many it took. */
    settle() {
      return this.until(() => controller.idle);
    },
    /** Attaches a target whose sinks record everything Anime.js writes. */
    attach(id: string, rect: Rect, sinks: Pick<MotionSinks, 'kind' | 'contentGroups'> = {}) {
      rects.set(id, rect);
      const seen = {
        liquid: [] as LiquidFrame[],
        content: Array.from({ length: sinks.contentGroups ?? 0 }, () => 0),
        pin: [] as number[],
        ripple: [] as [slot: number, frame: RippleFrame | null][],
      };
      const view = controller.attach(id, {
        ...sinks,
        liquid: (frame) => seen.liquid.push({ ...frame }),
        content: (group, opacity) => (seen.content[group] = opacity),
        pin: (cue) => seen.pin.push(cue),
        ripple: (slot, frame) => seen.ripple.push([slot, frame && { ...frame }]),
      });
      return { view, ...seen };
    },
  };
}

/** First time (ms after the animation started) each stage showed up, in order. One sink call = one frame. */
export function stageStarts(frames: LiquidFrame[]): [stage: string, ms: number][] {
  const starts: [string, number][] = [];
  frames.forEach((frame, index) => {
    if (starts.at(-1)?.[0] !== frame.stage) starts.push([frame.stage, (index + 1) * FRAME_MS]);
  });
  return starts;
}

/** Anime.js starts every animation 12 ms ahead (Timer.resume), then lands on the next 60 Hz frame. */
export function expectAt(actualMs: number, tableMs: number): void {
  if (!(actualMs >= tableMs - 12 - 0.01 && actualMs <= tableMs + FRAME_MS)) {
    throw new Error(`expected about ${tableMs} ms, got ${actualMs.toFixed(1)} ms`);
  }
}

export const MAIN: Rect = { x: 300, y: 8, width: 280, height: 48 };
export const PILL: Rect = { x: 600, y: 12, width: 120, height: 40 };
