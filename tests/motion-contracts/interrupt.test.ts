import { describe, expect, it } from 'vitest';
import { createHarness, expectAt, FRAME_MS, MAIN } from './helpers/harness';

const EXPANDED = { ...MAIN, width: 520, height: 180 };

describe('MC-INT interruptible expand / collapse / pin', () => {
  it('MC-INT-001 expand retargets the bounds at once; content waits 90 ms and staggers 35 ms per group', async () => {
    const h = createHarness();
    const main = h.attach('main', MAIN, { contentGroups: 3 });
    h.rects.set('main', EXPANDED);
    h.controller.dispatch({ type: 'expand', target: 'main' });

    const firstVisible = [NaN, NaN, NaN];
    let frame = 0;
    let widest = 0;
    await h.until(() => {
      main.content.forEach((opacity, group) => {
        if (opacity > 0 && Number.isNaN(firstVisible[group])) firstVisible[group] = frame * FRAME_MS;
      });
      widest = Math.max(widest, main.view.bounds.width);
      frame++;
      return h.controller.idle;
    });
    firstVisible.forEach((ms, group) => expectAt(ms, 90 + 35 * group));
    expect(widest).toBeGreaterThan(EXPANDED.width); // main-hover-bounds overshoot (~3 %)
    expect(widest).toBeLessThan(EXPANDED.width + 0.04 * (EXPANDED.width - MAIN.width));
    expect(main.view.bounds).toEqual(EXPANDED);
    expect(main.content).toEqual([1, 1, 1]);
  });

  it('MC-INT-002 collapse lets the content leave (80 ms) before the bounds move', async () => {
    const h = createHarness();
    const main = h.attach('main', MAIN, { contentGroups: 2 });
    h.rects.set('main', EXPANDED);
    h.controller.dispatch({ type: 'expand', target: 'main' });
    await h.settle();

    h.rects.set('main', MAIN);
    h.controller.dispatch({ type: 'collapse', target: 'main' });
    h.controller.dispatch({ type: 'layout-shift', layoutRevision: 1 }); // the layout reacting must not jump the queue
    await h.frames(3);
    expect(main.view.bounds).toEqual(EXPANDED);
    expect(main.content[0]).toBeLessThan(1);
    const frames = await h.until(() => main.view.bounds.width < EXPANDED.width);
    expectAt((frames + 3) * FRAME_MS, 80 + FRAME_MS);
    expect(main.content).toEqual([0, 0]);
    await h.settle();
    expect(main.view.bounds).toEqual(MAIN);
  });

  it('MC-INT-003 hover in/out/in mid-flight: bounds continue from the current value, one ticker, exact end', async () => {
    const h = createHarness();
    const main = h.attach('main', MAIN, { contentGroups: 2 });
    const go = (expanded: boolean) => {
      h.rects.set('main', expanded ? EXPANDED : MAIN);
      h.controller.dispatch({ type: expanded ? 'expand' : 'collapse', target: 'main' });
    };

    go(true);
    await h.frames(6);
    const mid = main.view.bounds.width;
    expect(mid).toBeGreaterThan(MAIN.width);
    expect(mid).toBeLessThan(EXPANDED.width);

    go(false); // content had not appeared yet, so the bounds reverse immediately
    await h.frames();
    expect(Math.abs(main.view.bounds.width - mid)).toBeLessThan(40); // continues, no reset to either end
    expect(h.controller.pendingSpringCount).toBe(1);

    go(true);
    go(false);
    go(true);
    expect(h.controller.pendingSpringCount).toBe(1);
    expect(h.controller.activeAnimationCount).toBe(1); // a single content timeline
    await h.settle();
    expect(main.view.bounds).toEqual(EXPANDED);
    expect(main.content).toEqual([1, 1]);

    go(false);
    await h.frames(2); // content is leaving, bounds are held
    go(true); // the cancelled exit must not leave the bounds stuck
    await h.settle();
    expect(main.view.bounds).toEqual(EXPANDED);
    expect(main.content).toEqual([1, 1]);
  });

  it('MC-INT-004 pin cue takes 180 ms and an unpin mid-way reverses from the current cue', async () => {
    const h = createHarness();
    const main = h.attach('main', MAIN);
    h.controller.dispatch({ type: 'pin', targetId: 'main', pinned: true });
    const frames = await h.settle();
    expectAt(frames * FRAME_MS, 180);
    expect(main.pin.at(-1)).toBe(1);

    h.controller.dispatch({ type: 'pin', targetId: 'main', pinned: false });
    await h.frames(3);
    const mid = main.pin.at(-1) ?? 0;
    expect(mid).toBeGreaterThan(0);
    expect(mid).toBeLessThan(1);
    h.controller.dispatch({ type: 'pin', targetId: 'main', pinned: true });
    expect(h.controller.activeAnimationCount).toBe(1);
    await h.frames();
    expect(main.pin.at(-1)).toBeGreaterThan(mid); // from the current cue, not from 0
    await h.settle();
    expect(main.pin.at(-1)).toBe(1);
    expect(main.view.bounds).toEqual(MAIN); // the cue never moves layout
  });

  it('MC-INT-005 commands for targets that are not mounted are ignored', () => {
    const h = createHarness();
    h.controller.dispatch({ type: 'expand', target: 'ghost' });
    h.controller.dispatch({ type: 'split', sourceId: 'main', targetId: 'ghost' });
    h.controller.dispatch({ type: 'impact', targetId: 'ghost', impulse: { x: 9, y: 9 } });
    h.controller.dispatch({ type: 'ripple', targetId: 'ghost', origin: { x: 0, y: 0 } });
    expect(h.controller.idle).toBe(true);
  });
});
