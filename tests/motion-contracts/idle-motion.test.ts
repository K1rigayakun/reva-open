import { engine } from 'animejs';
import { describe, expect, it } from 'vitest';
import { createHarness, env, MAIN, PILL } from './helpers/harness';

const MAIN_OPEN = { ...MAIN, width: 420, height: 160 };
const PILL_MOVED = { ...PILL, x: PILL.x + 40 };

/** Every semantic command at once, some of them interrupting each other. */
function storm(h: ReturnType<typeof createHarness>) {
  const send = h.controller.dispatch.bind(h.controller);
  h.rects.set('main', MAIN_OPEN);
  send({ type: 'expand', target: 'main' });
  send({ type: 'split', sourceId: 'main', targetId: 'pill' });
  send({ type: 'ripple', targetId: 'main', origin: { x: 10, y: 10 } });
  send({ type: 'ripple', targetId: 'pill', origin: { x: 4, y: 4 } });
  send({ type: 'impact', targetId: 'main', impulse: { x: 8, y: -5 } });
  send({ type: 'pin', targetId: 'main', pinned: true });
  h.rects.set('pill', PILL_MOVED);
  send({ type: 'layout-shift', layoutRevision: 1 });
}

const engineIsEmpty = () => (engine as unknown as { _head: unknown })._head === null;

describe('MOT-008 idle animation shutdown', () => {
  it('after every transition settles: 0 animations, 0 spring tickers, no frame requested, empty Anime.js engine', async () => {
    const h = createHarness();
    const main = h.attach('main', MAIN, { contentGroups: 3 });
    const pill = h.attach('pill', PILL, { contentGroups: 1 });
    expect(h.controller.idle).toBe(true);

    storm(h);
    expect(h.controller.activeAnimationCount).toBeGreaterThan(0);
    expect(h.controller.pendingSpringCount).toBeGreaterThan(0);
    await h.frames(5);
    h.controller.dispatch({ type: 'collapse', target: 'main' }); // interrupt
    h.controller.dispatch({ type: 'merge', sourceId: 'main', targetId: 'pill' }); // reverse
    await h.frames(3);
    storm(h); // and interrupt the interruption
    h.controller.dispatch({ type: 'merge', sourceId: 'main', targetId: 'pill' });
    h.controller.dispatch({ type: 'split', sourceId: 'main', targetId: 'pill' }); // close/open before a frame passed

    const frames = await h.settle();
    await h.frames(2); // one more engine pass drops finished tickables
    expect({ active: h.controller.activeAnimationCount, springs: h.controller.pendingSpringCount }).toEqual({ active: 0, springs: 0 });
    expect(h.rafQueued).toBe(0);
    expect(engineIsEmpty()).toBe(true);
    expect(frames).toBeLessThan(90); // 1.5 s upper bound for the longest chain

    // state is correct, not just quiet
    expect(main.view.bounds).toEqual(MAIN_OPEN);
    expect(pill.view.bounds).toEqual(PILL_MOVED);
    expect(main.view.offset).toEqual({ x: 0, y: 0, strain: 0 });
    expect(main.content).toEqual([1, 1, 1]);
    expect(main.pin.at(-1)).toBe(1);
    expect(pill.liquid.at(-1)).toMatchObject({ p: 1, elastic: 1 });

    // and it stays idle: nothing wakes up on its own
    await h.frames(120);
    expect(h.controller.idle).toBe(true);
    expect(h.rafQueued).toBe(0);
  });

  it('an unchanged layout does not wake a single ticker', () => {
    const h = createHarness();
    h.attach('main', MAIN);
    h.controller.dispatch({ type: 'layout-shift', layoutRevision: 1 });
    h.controller.dispatch({ type: 'layout-shift', layoutRevision: 2 });
    expect(h.controller.idle).toBe(true);
    expect(h.rafQueued).toBe(0);
  });

  it('hidden: settleNow() jumps everything to its end state within the same call', async () => {
    const h = createHarness();
    const main = h.attach('main', MAIN, { contentGroups: 2 });
    const pill = h.attach('pill', PILL, { contentGroups: 1 });
    storm(h);
    await h.frames(40); // pill content is fully visible by now
    h.controller.dispatch({ type: 'merge', sourceId: 'main', targetId: 'pill' }); // content exit -> liquid close chain
    expect(pill.content).toEqual([1]);
    h.controller.settleNow();

    expect(h.controller.idle).toBe(true);
    expect(main.view.bounds).toEqual(MAIN_OPEN);
    expect(main.view.offset).toEqual({ x: 0, y: 0, strain: 0 });
    expect(main.content).toEqual([1, 1]);
    expect(pill.liquid.at(-1)).toMatchObject({ p: 0, elastic: 0, opening: false });
    expect(pill.content).toEqual([0]);
    expect(new Map(main.ripple).get(0)).toBeNull();
  });

  it('visibilitychange to hidden settles through the same path', () => {
    const page = Object.assign(new EventTarget(), { hidden: false });
    Object.assign(globalThis, { document: page });
    try {
      const h = createHarness();
      h.attach('main', MAIN);
      h.attach('pill', PILL);
      storm(h);
      page.hidden = true;
      page.dispatchEvent(new Event('visibilitychange'));
      expect(h.controller.idle).toBe(true);
      h.controller.dispose();
    } finally {
      delete (globalThis as { document?: unknown }).document;
    }
  });

  it('unmount mid-flight: detach() leaves nothing running for that target, dispose() nothing at all', async () => {
    const h = createHarness();
    h.attach('main', MAIN, { contentGroups: 2 });
    const pill = h.attach('pill', PILL);
    storm(h);
    await h.frames(4);
    const written = pill.liquid.length;
    pill.view.detach();
    await h.frames(10);
    expect(pill.liquid.length).toBe(written); // no write after unmount
    expect(h.controller.activeAnimationCount).toBeGreaterThan(0); // main is still animating

    h.controller.dispose();
    expect(h.controller.idle).toBe(true);
    await h.frames(3);
    expect(h.rafQueued).toBe(0);
    expect(engineIsEmpty()).toBe(true);
  });

  it('reduced motion keeps the end state correct; the OS setting is followed unless the app overrides it', async () => {
    const h = createHarness();
    const main = h.attach('main', MAIN, { contentGroups: 2 });
    const pill = h.attach('pill', PILL, { contentGroups: 1 });
    expect(h.controller.reducedMotion).toBe(false);
    env.reducedMotionQuery.matches = true; // OS: prefers-reduced-motion
    expect(h.controller.reducedMotion).toBe(true);

    storm(h);
    expect(h.controller.pendingSpringCount).toBe(1); // only the dent; bounds were set at once
    expect(main.view.bounds).toEqual(MAIN_OPEN);
    expect(main.pin).toEqual([1]); // immediate cue
    const frames = await h.settle();
    expect(frames).toBeLessThanOrEqual(22); // the dent without oscillation is the longest part
    expect(main.content).toEqual([1, 1]);
    expect(pill.liquid.at(-1)).toMatchObject({ p: 1, elastic: 1, reduced: true });
    expect(main.view.offset).toEqual({ x: 0, y: 0, strain: 0 });

    h.controller.reducedMotion = false; // the app override wins over the OS
    expect(h.controller.reducedMotion).toBe(false);

    // switching it on while things move finishes them on the spot
    h.controller.dispatch({ type: 'merge', sourceId: 'main', targetId: 'pill' });
    await h.frames(8);
    h.controller.reducedMotion = true;
    expect(h.controller.idle).toBe(true);
    expect(pill.liquid.at(-1)).toMatchObject({ p: 0, elastic: 0 });
  });
});
