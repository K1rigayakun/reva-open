import { describe, expect, it } from 'vitest';
import { createHarness, expectAt, FRAME_MS, MAIN, PILL, stageStarts } from './helpers/harness';

const split = { type: 'split', sourceId: 'main', targetId: 'pill' } as const;
const merge = { type: 'merge', sourceId: 'main', targetId: 'pill' } as const;

describe('MOT-001 droplet split/merge', () => {
  it('split runs bulge -> stretch -> neck -> travel -> swell on the table windows, 560 ms total', async () => {
    const h = createHarness();
    h.attach('main', MAIN);
    const pill = h.attach('pill', PILL);
    h.controller.dispatch(split);
    await h.until(() => !(pill.liquid.at(-1)?.p !== 1));

    const starts = stageStarts(pill.liquid);
    expect(starts.map(([stage]) => stage)).toEqual(['bulge', 'stretch', 'neck', 'travel', 'swell']);
    [0, 140, 300, 360, 460].forEach((tableMs, index) => expectAt(starts[index]?.[1] ?? NaN, Math.max(tableMs, FRAME_MS)));
    expectAt(pill.liquid.length * FRAME_MS, 560);
    expect(pill.liquid.every((frame) => frame.preset === 'droplet-split' && frame.opening)).toBe(true);

    // the preset spring keeps easing the elastic channel after the shape arrived, then everything stops
    const settleFrames = pill.liquid.length + (await h.settle());
    const peak = Math.max(...pill.liquid.map((frame) => frame.elastic));
    expect(peak).toBeGreaterThan(1);
    expect(peak).toBeLessThan(1.03);
    expect(pill.liquid.at(-1)).toMatchObject({ p: 1, elastic: 1, stage: 'swell', local: 1 });
    expect(settleFrames * FRAME_MS).toBeLessThan(1000); // Anime.js settlingDuration for bounce .22 / 560 is 980 ms
    expect(h.controller.activeAnimationCount).toBe(0);
  });

  it('merge runs the inverse: shrink -> travel -> neck -> merge, 480 ms total', async () => {
    const h = createHarness();
    h.attach('main', MAIN);
    const pill = h.attach('pill', PILL);
    h.controller.dispatch(split);
    await h.settle();
    pill.liquid.length = 0;

    h.controller.dispatch(merge);
    await h.until(() => !(pill.liquid.at(-1)?.p !== 0));
    const starts = stageStarts(pill.liquid);
    expect(starts.map(([stage]) => stage)).toEqual(['shrink', 'travel', 'neck', 'merge']);
    [0, 160, 300, 390].forEach((tableMs, index) => expectAt(starts[index]?.[1] ?? NaN, Math.max(tableMs, FRAME_MS)));
    expectAt(pill.liquid.length * FRAME_MS, 480);

    await h.settle();
    expect(pill.liquid.at(-1)).toMatchObject({ preset: 'droplet-merge', p: 0, elastic: 0 });
    expect(h.controller.idle).toBe(true);
  });

  it('reversing mid-split continues from the current shape and builds the inverse from the current progress', async () => {
    const h = createHarness();
    h.attach('main', MAIN);
    const pill = h.attach('pill', PILL);
    h.controller.dispatch(split);
    await h.frames(12); // 200 ms: inside "stretch"
    const before = pill.liquid.at(-1);
    expect(before?.stage).toBe('stretch');
    pill.liquid.length = 0;

    h.controller.dispatch(merge);
    expect(h.controller.activeAnimationCount).toBe(1); // the split timeline was replaced, not stacked
    await h.frames();
    const first = pill.liquid[0];
    expect(first?.opening).toBe(false);
    expect(first?.p).toBeLessThan(before?.p ?? 0);
    expect((before?.p ?? 0) - (first?.p ?? 0)).toBeLessThan(0.2); // no jump back to a start value

    await h.until(() => !(pill.liquid.at(-1)?.p !== 0));
    // only the part of the closing "merge" stage (90 ms over p .536 -> 0) that is still ahead is played
    expectAt(pill.liquid.length * FRAME_MS, (90 * (before?.p ?? 0)) / (300 / 560));
    expect(pill.liquid.every((frame, index) => index === 0 || frame.p <= (pill.liquid[index - 1]?.p ?? 1))).toBe(true);

    // and reversing the reversal opens again from where it is
    h.controller.dispatch(split);
    h.controller.dispatch(merge);
    h.controller.dispatch(split);
    await h.settle();
    expect(pill.liquid.at(-1)).toMatchObject({ p: 1, elastic: 1, opening: true });
    expect(h.controller.idle).toBe(true);
  });

  it('content enters when the last stage starts and leaves before the shape shrinks', async () => {
    const h = createHarness();
    h.attach('main', MAIN);
    const pill = h.attach('pill', PILL, { contentGroups: 2 });
    h.controller.dispatch(split);
    await h.frames(26); // 433 ms: still "travel"
    expect(pill.content).toEqual([0, 0]);
    await h.settle();
    expect(pill.content).toEqual([1, 1]);

    pill.liquid.length = 0;
    h.controller.dispatch(merge);
    await h.frames(4); // 67 ms: content is fading, the shape has not moved
    expect(pill.liquid).toEqual([]);
    expect(pill.content[0]).toBeLessThan(1);
    await h.settle();
    expect(pill.content).toEqual([0, 0]);
    expect(pill.liquid.at(-1)?.p).toBe(0);
  });

  it('the pill rect is Spring-owned: it recoils to the layout rect and lands on it exactly', async () => {
    const h = createHarness();
    h.attach('main', MAIN);
    const pill = h.attach('pill', { ...PILL, x: MAIN.x });
    h.rects.set('pill', PILL);
    h.controller.dispatch(split);
    expect(h.controller.pendingSpringCount).toBe(1);
    let peak = 0;
    await h.until(() => {
      peak = Math.max(peak, pill.view.bounds.x);
      return h.controller.idle;
    });
    expect(peak).toBeGreaterThan(PILL.x); // .27/.63 recoil overshoots
    expect(pill.view.bounds).toEqual(PILL);
  });

  it('reduced motion: 100 ms crossfade to the stable target, no neck, no spring, rect set at once', async () => {
    const h = createHarness({ reducedMotion: true });
    h.attach('main', MAIN);
    const pill = h.attach('pill', { ...PILL, x: MAIN.x });
    h.rects.set('pill', PILL);
    h.controller.dispatch(split);
    expect(pill.view.bounds).toEqual(PILL);
    expect(h.controller.pendingSpringCount).toBe(0);
    const frames = await h.settle();
    expectAt(frames * FRAME_MS, 100);
    expect(pill.liquid.every((frame) => frame.reduced && frame.elastic <= 1)).toBe(true);
    expect(pill.liquid.at(-1)).toMatchObject({ p: 1, elastic: 1 });
  });
});
