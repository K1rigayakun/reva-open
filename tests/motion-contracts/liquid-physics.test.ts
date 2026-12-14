import { describe, expect, it } from 'vitest';
import { path } from '../../src/lib/motion/liquid-physics';
import { linkKeyframes, liquidKinds, stageAt, type LinkKind } from '../../src/lib/motion/liquid-timeline';
import type { LiquidFrame, Rect } from '../../src/lib/motion/motion-controller.svelte';

const SOURCE = Object.freeze({ x: 12, y: -30, width: 160, height: 48 });
const TARGET = Object.freeze({ x: 300, y: 92, width: 84, height: 32 });
const KINDS: LinkKind[] = ['pill', 'arc-menu', 'calendar', 'alert', 'note'];
const NUMBER = /^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?$/i;
const ARITY: Record<string, number> = { M: 2, L: 2, H: 1, V: 1, C: 6, Z: 0 };

function frame(kind: LinkKind, p: number, opening = true): LiquidFrame {
  const presets = liquidKinds[kind];
  return Object.freeze({
    p, opening, elastic: opening ? 1.02 : -0.02, reduced: false,
    preset: (opening ? presets.open : presets.close).id,
    ...stageAt(presets, opening, p),
  });
}

function coordinates(d: string): number[][] {
  const tokens = d.split(' ');
  const contours = ['MHCVCHCVCZ', 'MHCVCHCVCZ', 'MCLCZ'];
  let cursor = 0;
  const parsed = contours.map((commands) => {
    const values: number[] = [];
    for (const command of commands) {
      expect(tokens[cursor++]).toBe(command);
      for (let i = 0; i < ARITY[command]; i++) {
        const token = tokens[cursor++];
        expect(token).toMatch(NUMBER);
        const value = Number(token);
        expect(Number.isFinite(value)).toBe(true);
        values.push(value);
      }
    }
    return values;
  });
  expect(cursor).toBe(tokens.length);
  return parsed;
}

function rectBounds(coords: number[]): Rect {
  // Each corner's cubic includes the extrema of the rounded rectangle.
  const corners = [3, 10, 17, 24].flatMap((start) => coords.slice(start, start + 6));
  const xs = corners.filter((_, i) => i % 2 === 0);
  const ys = corners.filter((_, i) => i % 2 === 1);
  const x = Math.min(...xs);
  const y = Math.min(...ys);
  return { x, y, width: Math.max(...xs) - x, height: Math.max(...ys) - y };
}

function bridgeEnds(bridge: number[]): [number, number] {
  return [Math.hypot(bridge[14] - bridge[0], bridge[15] - bridge[1]),
    Math.hypot(bridge[8] - bridge[6], bridge[9] - bridge[7])];
}

function expectFlatBridge(bridge: number[]): void {
  const points = [0, 2, 4, 6].map((i) => bridge.slice(i, i + 2));
  const returning = [14, 12, 10, 8].map((i) => bridge.slice(i, i + 2));
  expect(points).toEqual(returning);
}

describe('T-1C-01 liquid geometry', () => {
  it.each(KINDS)('%s has stable closed/open bounds and a changing intermediate shape', (kind) => {
    const [closedSource, closedLobe, closedBridge] = coordinates(path(kind, SOURCE, TARGET, frame(kind, 0)));
    const [openSource, openLobe, openBridge] = coordinates(path(kind, SOURCE, TARGET, frame(kind, 1)));
    const [midSource, midLobe] = coordinates(path(kind, SOURCE, TARGET, frame(kind, 0.4)));

    expect(rectBounds(closedSource)).toEqual(SOURCE);
    expect(rectBounds(closedLobe)).toEqual({ x: 92, y: -6, width: 0, height: 0 });
    expect(rectBounds(openLobe)).toEqual(TARGET);
    expect(rectBounds(midLobe).width).toBeGreaterThan(0);
    expect(rectBounds(midLobe).width).toBeLessThan(TARGET.width);
    expect(rectBounds(midLobe).height).toBeLessThan(TARGET.height);
    expect(openSource).toEqual(closedSource);
    expect(midSource).toEqual(closedSource);
    expectFlatBridge(closedBridge);
    expectFlatBridge(openBridge);
  });

  it.each(KINDS)('%s retraces the same geometry on merge and on repeated reversals', (kind) => {
    const samples = [0, 0.09, 0.38, 0.57, 0.75, 0.9, 1];
    const opened = samples.map((p) => path(kind, SOURCE, TARGET, frame(kind, p)));
    const merged = [...samples].reverse().map((p) => path(kind, SOURCE, TARGET, frame(kind, p, false)));
    expect(merged).toEqual([...opened].reverse());
    for (const index of [1, 3, 5]) {
      const p = samples[index];
      const forward = frame(kind, p);
      expect(path(kind, SOURCE, TARGET, frame(kind, p, false))).toBe(opened[index]);
      expect(path(kind, SOURCE, TARGET, { ...forward, reduced: true })).toBe(opened[index]);
      expect(path(kind, SOURCE, TARGET, forward)).toBe(opened[index]);
    }
  });

  it.each(KINDS)('%s has continuous path coordinates at every split and merge boundary', (kind) => {
    for (const opening of [true, false]) {
      const keyframes = linkKeyframes(liquidKinds[kind], opening, opening ? 0 : 1);
      for (const p of [opening ? 0 : 1, ...keyframes.map(({ to }) => to)]) {
        const at = coordinates(path(kind, SOURCE, TARGET, frame(kind, p, opening))).flat();
        for (const near of [Math.max(0, p - 1e-7), Math.min(1, p + 1e-7)]) {
          const adjacent = coordinates(path(kind, SOURCE, TARGET, frame(kind, near, opening))).flat();
          const delta = Math.max(...at.map((value, i) => Math.abs(value - adjacent[i])));
          expect(delta).toBeLessThan(0.001);
        }
      }
    }
  });

  it('pill bulges, stretches, narrows to zero at the 44 px pull, travels, then swells', () => {
    const target = { x: 320, y: -22, width: 84, height: 32 };
    const [bulgeEnd, stretchEnd, neckEnd, travelEnd] = linkKeyframes(liquidKinds.pill, true, 0).map(({ to }) => to);
    const geometry = (p: number, opening = true) => coordinates(path('pill', SOURCE, target, frame('pill', p, opening)));
    const [, bulgeLobe, bulgeBridge] = geometry(bulgeEnd);
    const [, stretchedLobe, stretchedBridge] = geometry(stretchEnd);
    const [, , thinningBridge] = geometry((stretchEnd + neckEnd) / 2);
    const [, snappedLobe, snappedBridge] = geometry(neckEnd);
    const [, traveledLobe, traveledBridge] = geometry(travelEnd);
    const [, swelledLobe] = geometry(1);

    expect(rectBounds(stretchedLobe).x).toBeGreaterThan(rectBounds(bulgeLobe).x);
    expect(bridgeEnds(bulgeBridge)[0]).toBeGreaterThan(0);
    expect(bridgeEnds(thinningBridge)[1]).toBeGreaterThan(0);
    expect(bridgeEnds(thinningBridge)[1]).toBeLessThan(bridgeEnds(stretchedBridge)[1]);
    expectFlatBridge(snappedBridge);
    expectFlatBridge(traveledBridge);
    const snapped = rectBounds(snappedLobe);
    const traveled = rectBounds(traveledLobe);
    expect(snapped.x + snapped.width / 2 - (SOURCE.x + SOURCE.width)).toBeCloseTo(44);
    expect(traveled.x + traveled.width / 2).toBeCloseTo(target.x + target.width / 2);
    expect(traveled.width).toBeCloseTo(traveled.height);
    expect(rectBounds(swelledLobe).width).toBeGreaterThan(traveled.width);
    expect(geometry(neckEnd, false)).toEqual(geometry(neckEnd));
    expect(geometry(stretchEnd, false)).toEqual(geometry(stretchEnd));
  });

  it('calendar reaches its open bounds when the content stage begins', () => {
    const [, stretch] = linkKeyframes(liquidKinds.calendar, true, 0);
    expect(path('calendar', SOURCE, TARGET, frame('calendar', stretch.to)))
      .toBe(path('calendar', SOURCE, TARGET, frame('calendar', 1)));
  });

  it.each([
    { x: -200, y: -100, width: 60, height: 90 },
    { x: 65, y: 150, width: 54, height: 56 },
    { x: 120, y: -4, width: 24, height: 30 },
    { x: 72, y: -26, width: 40, height: 40 }, // coincident centers
    { x: 300, y: 92, width: 84, height: 0 }, // collapsed calendar-like bounds
    { x: 12, y: -30, width: 0, height: 0 },
  ])('handles offset, overlapping, or degenerate target $x,$y ($width by $height)', (target) => {
    for (const p of [0, 0.2, 0.5, 0.6, 0.7, 1]) {
      const d = path('pill', SOURCE, target, frame('pill', p));
      const [source, lobe] = coordinates(d);
      expect(rectBounds(source)).toEqual(SOURCE);
      if (p === 1) expect(rectBounds(lobe)).toEqual(target);
      expect(d).toBe(path('pill', SOURCE, target, frame('pill', p)));
    }
    coordinates(path('calendar', { ...SOURCE, width: 0 }, target, frame('calendar', 0.4)));
  });

  it('clamps finite progress outside the timeline', () => {
    for (const [outOfRange, endpoint] of [[-2, 0], [2, 1]]) {
      expect(path('pill', SOURCE, TARGET, frame('pill', outOfRange)))
        .toBe(path('pill', SOURCE, TARGET, frame('pill', endpoint)));
    }
  });

  it('rejects non-finite or overflowing geometry and negative dimensions', () => {
    const mid = frame('pill', 0.5);
    for (const p of [NaN, Infinity, -Infinity]) {
      expect(() => path('pill', SOURCE, TARGET, { ...mid, p })).toThrow(RangeError);
    }
    for (const invalid of [
      { ...SOURCE, x: NaN }, { ...SOURCE, y: -Infinity }, { ...SOURCE, height: Infinity },
      { ...SOURCE, width: -1 }, { ...SOURCE, height: -1 },
      { ...SOURCE, x: Number.MAX_VALUE, width: Number.MAX_VALUE },
    ]) {
      expect(() => path('pill', invalid, TARGET, mid)).toThrow(RangeError);
      expect(() => path('pill', SOURCE, invalid, mid)).toThrow(RangeError);
    }
    expect(() => path('pill', { ...SOURCE, x: -Number.MAX_VALUE }, { ...TARGET, x: Number.MAX_VALUE }, mid))
      .toThrow(RangeError);
  });
});
