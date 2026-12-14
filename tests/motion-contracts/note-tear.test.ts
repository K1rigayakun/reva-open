import { describe, expect, it } from 'vitest';
import { createHarness, expectAt, FRAME_MS, PILL, stageStarts } from './helpers/harness';

const PAPER = { x: 200, y: 300, width: 220, height: 180 };

// Motion contract only. Shared note ID/content between tile and paper is a feature test (ID 236).
describe('MOT-006 note tear-off / fold-back (motion contract)', () => {
  it('tears tear -> lift -> drift in 700 ms, folds back fold -> drift -> merge in 560 ms', async () => {
    const h = createHarness();
    h.attach('notes', PILL);
    const paper = h.attach('note-7', PILL, { kind: 'note' });
    h.rects.set('note-7', PAPER);
    h.controller.dispatch({ type: 'split', sourceId: 'notes', targetId: 'note-7' });
    await h.until(() => paper.liquid.at(-1)?.p === 1);
    let starts = stageStarts(paper.liquid);
    expect(starts.map(([stage]) => stage)).toEqual(['tear', 'lift', 'drift']);
    [FRAME_MS, 180, 420].forEach((ms, index) => expectAt(starts[index]?.[1] ?? NaN, ms));
    expectAt(paper.liquid.length * FRAME_MS, 700);
    await h.settle();
    expect(paper.view.bounds).toEqual(PAPER); // paper placement is Spring-owned

    paper.liquid.length = 0;
    h.rects.set('note-7', PILL);
    h.controller.dispatch({ type: 'merge', sourceId: 'notes', targetId: 'note-7' });
    await h.until(() => paper.liquid.at(-1)?.p === 0);
    starts = stageStarts(paper.liquid);
    expect(starts.map(([stage]) => stage)).toEqual(['fold', 'drift', 'merge']);
    [FRAME_MS, 180, 420].forEach((ms, index) => expectAt(starts[index]?.[1] ?? NaN, ms));
    expectAt(paper.liquid.length * FRAME_MS, 560);
    await h.settle();
    expect(paper.view.bounds).toEqual(PILL);
  });

  it('re-opening during the fold-back reverses from the current visual rect and edge', async () => {
    const h = createHarness();
    h.attach('notes', PILL);
    const paper = h.attach('note-7', PILL, { kind: 'note' });
    h.rects.set('note-7', PAPER);
    h.controller.dispatch({ type: 'split', sourceId: 'notes', targetId: 'note-7' });
    await h.settle();
    h.rects.set('note-7', PILL);
    h.controller.dispatch({ type: 'merge', sourceId: 'notes', targetId: 'note-7' });
    await h.frames(12);
    const mid = { p: paper.liquid.at(-1)?.p ?? 0, x: paper.view.bounds.x };

    h.rects.set('note-7', PAPER);
    h.controller.dispatch({ type: 'split', sourceId: 'notes', targetId: 'note-7' });
    await h.frames();
    expect(paper.liquid.at(-1)?.p).toBeGreaterThan(mid.p);
    expect(Math.abs(paper.view.bounds.x - mid.x)).toBeLessThan(80);
    await h.settle();
    expect(paper.liquid.at(-1)).toMatchObject({ preset: 'note-tear', p: 1 });
    expect(paper.view.bounds).toEqual(PAPER);
  });
});
