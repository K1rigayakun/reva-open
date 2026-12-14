import { describe, expect, it } from 'vitest';
import { createHarness, env, expectAt, FRAME_MS, MAIN, PILL } from './helpers/harness';

// One test group per defect from the T2 review of F-02. Each reproduces the original failure.

const split = { type: 'split', sourceId: 'main', targetId: 'pill' } as const;
const merge = { type: 'merge', sourceId: 'main', targetId: 'pill' } as const;
const MAIN_OPEN = { ...MAIN, width: 420, height: 160 };
const PILL_MOVED = { ...PILL, x: PILL.x + 40 };

describe('MC-REG-001 attachment cleanup is identity-safe', () => {
  it('a stale view cannot detach the attachment that replaced it', async () => {
    const h = createHarness();
    h.attach('main', MAIN);
    const stale = h.attach('pill', PILL); // component A
    const live = h.attach('pill', PILL); // component B mounts under the same id before A is torn down
    h.rects.set('pill', PILL_MOVED);
    h.controller.dispatch(split);
    await h.frames(5);
    const written = live.liquid.length;
    const x = live.view.bounds.x;
    expect(written).toBe(5);

    stale.view.detach(); // A's teardown arrives late
    expect(h.controller.activeAnimationCount).toBe(1);
    expect(h.controller.pendingSpringCount).toBe(1);
    await h.frames(5);
    expect(live.liquid.length).toBe(written + 5); // B's timeline kept running
    expect(live.view.bounds.x).not.toBe(x); // and so did its spring
    expect(stale.liquid).toEqual([]);

    await h.settle();
    expect(live.liquid.at(-1)).toMatchObject({ p: 1, elastic: 1 });
    expect(live.view.bounds).toEqual(PILL_MOVED);

    // the live view still cleans up after itself, any number of times
    h.controller.dispatch(merge);
    await h.frames(3);
    live.view.detach();
    live.view.detach();
    expect(h.controller.idle).toBe(true);
    const after = live.liquid.length;
    await h.frames(3);
    expect(live.liquid.length).toBe(after);
    expect(h.rafQueued).toBe(0);
    expect(h.engineEmpty).toBe(true);
  });
});

describe('MC-REG-002 scalar bindings die with their attachment', () => {
  it('a binding kept after detach can never start a ticker again', async () => {
    const h = createHarness();
    const arc = h.attach('arc', MAIN);
    const angle = h.controller.scalar('arc', 'angle', 'arc-wheel-fling-settle');
    angle.retarget(2);
    await h.frames(3);
    arc.view.detach();
    await h.frames(); // lets Svelte's already queued frame callback run out
    expect(h.controller.idle).toBe(true);
    expect(h.rafQueued).toBe(0);
    const frozen = angle.current;

    angle.retarget(5); // the unmounted component still holds the binding
    angle.retarget(7, { preserveMomentum: 100 });
    expect(h.rafQueued).toBe(0); // no frame was requested
    expect(h.controller.pendingSpringCount).toBe(0);
    expect(angle.pending).toBe(false);
    await h.frames(10);
    expect(angle.current).toBe(frozen);
    expect(angle.target).toBe(frozen);

    // a new attachment gets a new binding; the old one stays dead
    h.attach('arc', MAIN);
    const fresh = h.controller.scalar('arc', 'angle', 'arc-wheel-fling-settle');
    expect(fresh).not.toBe(angle);
    angle.retarget(9);
    expect(h.rafQueued).toBe(0);
    fresh.retarget(1);
    expect(h.controller.pendingSpringCount).toBe(1);

    h.controller.dispose();
    fresh.retarget(3); // also dead after dispose()
    await h.frames(2);
    expect(h.controller.idle).toBe(true);
    expect(h.rafQueued).toBe(0);
  });
});

describe('MC-REG-003 repeated identical commands are idempotent', () => {
  it('expand on every frame (hover events) still reveals the content on schedule', async () => {
    const h = createHarness();
    const main = h.attach('main', MAIN, { contentGroups: 2 });
    h.rects.set('main', MAIN_OPEN);
    let firstVisibleMs = NaN;
    for (let frame = 1; frame <= 24; frame++) {
      h.controller.dispatch({ type: 'expand', target: 'main' });
      expect(h.controller.activeAnimationCount).toBe(main.content[1] === 1 ? 0 : 1);
      await h.frames();
      if (Number.isNaN(firstVisibleMs) && (main.content[0] ?? 0) > 0) firstVisibleMs = frame * FRAME_MS;
    }
    expectAt(firstVisibleMs, 90);
    expect(main.content).toEqual([1, 1]);
    await h.settle();
    expect(main.view.bounds).toEqual(MAIN_OPEN);
  });

  it('split on every frame does not restart the timeline: the shape still takes 560 ms', async () => {
    const h = createHarness();
    h.attach('main', MAIN);
    const pill = h.attach('pill', PILL);
    let frames = 0;
    while (pill.liquid.at(-1)?.p !== 1 && frames < 60) {
      h.controller.dispatch(split);
      await h.frames();
      frames++;
    }
    expectAt(frames * FRAME_MS, 560);
    expect(pill.liquid.length).toBe(frames); // one write per frame, none skipped or doubled
    const rest = await h.settle();
    expect((frames + rest) * FRAME_MS).toBeGreaterThan(900); // the elastic spring ran its full course once
    expect((frames + rest) * FRAME_MS).toBeLessThan(1000);
  });

  it('collapse and merge on every frame still let the content leave and the transition finish', async () => {
    const h = createHarness();
    const main = h.attach('main', MAIN, { contentGroups: 2 });
    const pill = h.attach('pill', PILL, { contentGroups: 1 });
    h.rects.set('main', MAIN_OPEN);
    h.controller.dispatch({ type: 'expand', target: 'main' });
    h.controller.dispatch(split);
    await h.settle();

    h.rects.set('main', MAIN);
    let boundsMovedMs = NaN;
    let shapeMovedMs = NaN;
    for (let frame = 1; frame <= 60; frame++) {
      h.controller.dispatch({ type: 'collapse', target: 'main' });
      h.controller.dispatch(merge);
      await h.frames();
      if (Number.isNaN(boundsMovedMs) && main.view.bounds.width < MAIN_OPEN.width) boundsMovedMs = frame * FRAME_MS;
      if (Number.isNaN(shapeMovedMs) && (pill.liquid.at(-1)?.p ?? 1) < 1) shapeMovedMs = frame * FRAME_MS;
    }
    expectAt(boundsMovedMs, 80 + FRAME_MS);
    expectAt(shapeMovedMs, 80 + FRAME_MS);
    expect(main.content).toEqual([0, 0]);
    expect(pill.liquid.at(-1)?.p).toBe(0); // 80 ms exit + 480 ms merge fit in the 60 frames
    await h.settle();
    expect(main.view.bounds).toEqual(MAIN);
  });

  it('pin with the same value on every frame completes in 180 ms and then goes quiet', async () => {
    const h = createHarness();
    const main = h.attach('main', MAIN);
    let doneMs = NaN;
    for (let frame = 1; frame <= 20; frame++) {
      h.controller.dispatch({ type: 'pin', targetId: 'main', pinned: true });
      await h.frames();
      if (Number.isNaN(doneMs) && main.pin.at(-1) === 1) doneMs = frame * FRAME_MS;
    }
    expectAt(doneMs, 180);
    expect(h.controller.idle).toBe(true);
    const writes = main.pin.length;
    h.controller.dispatch({ type: 'pin', targetId: 'main', pinned: true });
    await h.frames(3);
    expect(main.pin.length).toBe(writes);
    expect(h.engineEmpty).toBe(true);
  });
});

describe('MC-REG-004 nothing animates while the page is hidden', () => {
  /** Semantic commands, a scalar binding and a generic tween, all at once. */
  function everything(h: ReturnType<typeof createHarness>, tweened: number[]) {
    const send = h.controller.dispatch.bind(h.controller);
    h.rects.set('main', MAIN_OPEN);
    h.rects.set('pill', PILL_MOVED);
    send({ type: 'expand', target: 'main' });
    send(split);
    send({ type: 'ripple', targetId: 'main', origin: { x: 3, y: 3 } });
    send({ type: 'impact', targetId: 'main', impulse: { x: 8, y: 0 } });
    send({ type: 'pin', targetId: 'main', pinned: true });
    send({ type: 'layout-shift', layoutRevision: 1 });
    h.controller.scalar('main', 'angle', 'arc-wheel-fling-settle').retarget(4);
    h.controller.tween('main', 'karaoke-clip', 0.6, { durationMs: 900, reducedMs: 900 }, (value) => tweened.push(value));
  }

  it('commands, tweens and scalars issued while hidden land on their end state without a single ticker', async () => {
    const h = createHarness({ page: { hidden: false } });
    const main = h.attach('main', MAIN, { contentGroups: 2 });
    const pill = h.attach('pill', PILL, { contentGroups: 1 });
    const tweened: number[] = [];
    h.page.setHidden(true);

    everything(h, tweened);
    expect({ active: h.controller.activeAnimationCount, springs: h.controller.pendingSpringCount }).toEqual({ active: 0, springs: 0 });
    expect(h.rafQueued).toBe(0);
    expect(main.view.bounds).toEqual(MAIN_OPEN);
    expect(pill.view.bounds).toEqual(PILL_MOVED);
    expect(main.view.offset).toEqual({ x: 0, y: 0, strain: 0 });
    expect(main.content).toEqual([1, 1]);
    expect(pill.content).toEqual([1]);
    expect(pill.liquid.at(-1)).toMatchObject({ p: 1, elastic: 1 });
    expect(main.pin.at(-1)).toBe(1);
    expect(main.ripple.at(-1)?.[1] ?? null).toBeNull();
    expect(h.controller.scalar('main', 'angle', 'arc-wheel-fling-settle').current).toBe(4);
    expect(tweened.at(-1)).toBe(0.6);

    // closing while hidden is just as immediate
    h.rects.set('main', MAIN);
    h.controller.dispatch({ type: 'collapse', target: 'main' });
    h.controller.dispatch(merge);
    expect(h.controller.idle).toBe(true);
    expect(main.view.bounds).toEqual(MAIN);
    expect(main.content).toEqual([0, 0]);
    expect(pill.liquid.at(-1)).toMatchObject({ p: 0, elastic: 0 });

    // real shutdown, not just counters: frames pass, nothing is written, nothing is scheduled
    const writes = [pill.liquid.length, main.pin.length, main.ripple.length, tweened.length];
    await h.frames(3);
    expect([pill.liquid.length, main.pin.length, main.ripple.length, tweened.length]).toEqual(writes);
    expect(h.rafQueued).toBe(0);
    expect(h.engineEmpty).toBe(true);

    // visible again: motion is back
    h.page.setHidden(false);
    h.controller.dispatch(split);
    expect(h.controller.activeAnimationCount).toBe(2); // liquid timeline + the pill's delayed content reveal
    await h.frames(2);
    expect(pill.liquid.at(-1)?.p).toBeGreaterThan(0);
    expect(pill.liquid.at(-1)?.p).toBeLessThan(1);
    await h.settle();
  });

  it('a controller created while the page is already hidden behaves the same; dispose removes its listener', async () => {
    const h = createHarness({ page: { hidden: true } });
    expect(h.page.listeners.size).toBe(1);
    const main = h.attach('main', MAIN, { contentGroups: 2 });
    h.attach('pill', PILL);
    everything(h, []);
    expect(h.controller.idle).toBe(true);
    expect(main.view.bounds).toEqual(MAIN_OPEN);
    expect(main.content).toEqual([1, 1]);
    await h.frames(2);
    expect(h.rafQueued).toBe(0);
    expect(h.engineEmpty).toBe(true);

    h.controller.dispose();
    expect(h.page.listeners.size).toBe(0);
  });
});

describe('MC-REG-005 OS reduced-motion changes are observed', () => {
  it('switching it on settles what is in flight; the app override still wins; dispose unsubscribes', async () => {
    const h = createHarness();
    expect(env.reducedMotionQuery.listeners.size).toBe(1);
    const main = h.attach('main', MAIN, { contentGroups: 2 });
    const pill = h.attach('pill', PILL);
    h.rects.set('main', MAIN_OPEN);
    h.controller.dispatch({ type: 'expand', target: 'main' });
    h.controller.dispatch(split);
    h.controller.dispatch({ type: 'impact', targetId: 'main', impulse: { x: 8, y: 0 } });
    await h.frames(5);
    expect(h.controller.idle).toBe(false);

    h.setReducedMotion(true); // the user flips the Windows setting mid-transition
    expect(h.controller.reducedMotion).toBe(true);
    expect({ active: h.controller.activeAnimationCount, springs: h.controller.pendingSpringCount }).toEqual({ active: 0, springs: 0 });
    expect(main.view.bounds).toEqual(MAIN_OPEN);
    expect(main.view.offset).toEqual({ x: 0, y: 0, strain: 0 });
    expect(main.content).toEqual([1, 1]);
    expect(pill.liquid.at(-1)).toMatchObject({ p: 1, elastic: 1 });
    const writes = pill.liquid.length;
    await h.frames(3);
    expect(pill.liquid.length).toBe(writes);
    expect(h.rafQueued).toBe(0);
    expect(h.engineEmpty).toBe(true);

    // switching it off settles nothing and full motion returns
    h.setReducedMotion(false);
    h.controller.dispatch(merge);
    await h.frames(4);
    expect(h.controller.activeAnimationCount).toBe(1);

    // app override "full motion": an OS change must not cut the running transition short
    h.controller.reducedMotion = false;
    h.setReducedMotion(true);
    expect(h.controller.reducedMotion).toBe(false);
    expect(h.controller.activeAnimationCount).toBe(1);
    const p = pill.liquid.at(-1)?.p ?? 0;
    await h.frames(2);
    expect(pill.liquid.at(-1)?.p).toBeLessThan(p);
    expect(pill.liquid.at(-1)?.reduced).toBe(false);

    // handing control back to the OS applies its current setting at once
    h.controller.reducedMotion = undefined;
    expect(h.controller.reducedMotion).toBe(true);
    expect(h.controller.idle).toBe(true);
    expect(pill.liquid.at(-1)?.p).toBe(0);

    h.controller.dispose();
    expect(env.reducedMotionQuery.listeners.size).toBe(0);
  });
});

describe('MC-REG-006 calendar content enters inside its 360-520 ms stage', () => {
  it.each([2, 5])('%i content groups are all visible between 360 and 520 ms', async (groups) => {
    const h = createHarness();
    h.attach('main', MAIN);
    const dock = h.attach('calendar', { ...MAIN, y: 56, height: 240 }, { kind: 'calendar', contentGroups: groups });
    h.controller.dispatch({ type: 'split', sourceId: 'main', targetId: 'calendar' });

    let firstVisibleMs = NaN;
    let allVisibleMs = NaN;
    let stageAtFirst = '';
    for (let frame = 1; frame <= 40; frame++) {
      await h.frames();
      if (Number.isNaN(firstVisibleMs) && dock.content.some((opacity) => opacity > 0)) {
        firstVisibleMs = frame * FRAME_MS;
        stageAtFirst = dock.liquid.at(-1)?.stage ?? '';
      }
      if (Number.isNaN(allVisibleMs) && dock.content.every((opacity) => opacity === 1)) allVisibleMs = frame * FRAME_MS;
    }
    expectAt(firstVisibleMs, 360);
    expect(stageAtFirst).toBe('content');
    expect(allVisibleMs).toBeLessThanOrEqual(520 + FRAME_MS);
    expect(dock.content.length).toBe(groups);
  });
});
