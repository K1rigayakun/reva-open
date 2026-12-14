import { describe, expect, it } from 'vitest';
import { createHarness, expectAt, FRAME_MS, MAIN, PILL } from './helpers/harness';

describe('MOT-002 press ripple', () => {
  it('starts at the pointer, grows 4 px -> 1.25x pill height, fades .32 -> 0 in 760 ms and stops', async () => {
    const h = createHarness();
    const pill = h.attach('pill', PILL);
    h.controller.dispatch({ type: 'ripple', targetId: 'pill', origin: { x: 31, y: 17 } });
    expect(h.controller.activeAnimationCount).toBe(1);
    const frames = await h.settle();

    const drawn = pill.ripple.flatMap(([, frame]) => (frame ? [frame] : []));
    expect(drawn.every((frame) => frame.x === 31 && frame.y === 17)).toBe(true);
    expect(drawn[0]?.r).toBeGreaterThan(4);
    expect(drawn[0]?.opacity).toBeLessThan(0.32);
    expect(drawn.at(-1)).toMatchObject({ r: 1.25 * PILL.height, opacity: 0 });
    expect(drawn.every((frame, index) => index === 0 || frame.r >= (drawn[index - 1]?.r ?? 0))).toBe(true);
    expectAt(frames * FRAME_MS, 760);
    expect(pill.ripple.at(-1)).toEqual([0, null]); // element hidden again
    expect(pill.view.bounds).toEqual(PILL); // never touches layout
  });

  it('main ripple uses 1.1x capsule height, .18 opacity, 620 ms', async () => {
    const h = createHarness();
    const main = h.attach('main', MAIN);
    h.controller.dispatch({ type: 'ripple', targetId: 'main', origin: { x: 5, y: 5 } });
    const frames = await h.settle();
    const drawn = main.ripple.flatMap(([, frame]) => (frame ? [frame] : []));
    expect(drawn[0]?.opacity).toBeLessThan(0.18);
    expect(drawn.at(-1)).toMatchObject({ r: 1.1 * MAIN.height, opacity: 0 });
    expectAt(frames * FRAME_MS, 620);
  });

  it('keeps at most two ripples: a third press reuses the oldest slot', async () => {
    const h = createHarness();
    const pill = h.attach('pill', PILL);
    const press = (x: number) => h.controller.dispatch({ type: 'ripple', targetId: 'pill', origin: { x, y: 0 } });
    press(1);
    await h.frames(6);
    press(2);
    await h.frames(6);
    expect(h.controller.activeAnimationCount).toBe(2);
    press(3);
    expect(h.controller.activeAnimationCount).toBe(2);
    await h.frames();
    const latest = new Map(pill.ripple);
    expect(latest.get(0)?.x).toBe(3); // slot 0 held the oldest ripple
    expect(latest.get(1)?.x).toBe(2);
    await h.settle();
    expect(new Map(pill.ripple)).toEqual(new Map([[0, null], [1, null]]));
  });

  it('reduced motion: opacity only, 120 ms', async () => {
    const h = createHarness({ reducedMotion: true });
    const pill = h.attach('pill', PILL);
    h.controller.dispatch({ type: 'ripple', targetId: 'pill', origin: { x: 0, y: 0 } });
    const frames = await h.settle();
    const drawn = pill.ripple.flatMap(([, frame]) => (frame ? [frame] : []));
    expect(drawn.every((frame) => frame.r === 1.25 * PILL.height)).toBe(true);
    expectAt(frames * FRAME_MS, 120);
  });
});
