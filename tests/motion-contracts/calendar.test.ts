import { describe, expect, it } from 'vitest';
import { createHarness, expectAt, FRAME_MS, MAIN, stageStarts } from './helpers/harness';

const DOCK = { x: 300, y: 56, width: 280, height: 0 };
const DOCK_OPEN = { ...DOCK, height: 240 };

// Motion contract only. Marker alignment, text fit and overlap are layout/component tests (F-03, slice 1E).
describe('MOT-005 calendar emergence (motion contract)', () => {
  it('grows from the island edge: bulge -> stretch -> content -> settle in 620 ms; bounds follow the layout rect', async () => {
    const h = createHarness();
    h.attach('main', MAIN);
    const dock = h.attach('calendar', DOCK, { kind: 'calendar', contentGroups: 2 });
    h.rects.set('calendar', DOCK_OPEN);
    h.controller.dispatch({ type: 'split', sourceId: 'main', targetId: 'calendar' });
    await h.until(() => dock.liquid.at(-1)?.p === 1);
    const starts = stageStarts(dock.liquid);
    expect(starts.map(([stage]) => stage)).toEqual(['bulge', 'stretch', 'content', 'settle']);
    [FRAME_MS, 140, 360, 520].forEach((ms, index) => expectAt(starts[index]?.[1] ?? NaN, ms));
    expectAt(dock.liquid.length * FRAME_MS, 620);
    await h.settle();
    expect(dock.view.bounds).toEqual(DOCK_OPEN);
    expect(dock.content).toEqual([1, 1]);
  });

  it('closing mid-grow reverses path and bounds from where they are', async () => {
    const h = createHarness();
    h.attach('main', MAIN);
    const dock = h.attach('calendar', DOCK, { kind: 'calendar' });
    h.rects.set('calendar', DOCK_OPEN);
    h.controller.dispatch({ type: 'split', sourceId: 'main', targetId: 'calendar' });
    await h.frames(15);
    const mid = { p: dock.liquid.at(-1)?.p ?? 0, height: dock.view.bounds.height };
    expect(mid.height).toBeGreaterThan(0);

    h.rects.set('calendar', DOCK);
    h.controller.dispatch({ type: 'merge', sourceId: 'main', targetId: 'calendar' });
    await h.frames();
    expect(dock.liquid.at(-1)?.p).toBeLessThan(mid.p);
    expect(Math.abs(dock.view.bounds.height - mid.height)).toBeLessThan(60);
    await h.settle();
    expect(dock.liquid.at(-1)?.p).toBe(0);
    expect(dock.view.bounds).toEqual(DOCK);
  });

  it('date navigation is one Spring-owned value that retargets mid-flight', async () => {
    const h = createHarness();
    h.attach('calendar', DOCK_OPEN, { kind: 'calendar' });
    const month = h.controller.scalar('calendar', 'month-offset', 'calendar-layout-settle');
    month.retarget(1);
    await h.frames(5);
    month.retarget(2);
    expect(h.controller.pendingSpringCount).toBe(1);
    await h.settle();
    expect(month.current).toBe(2);
  });
});
