import { describe, expect, it } from 'vitest';
import { compile } from 'svelte/compiler';
import { createLiquidRenderer, createRippleRenderer, CLOSED_FRAME, filterRegion } from '../../src/lib/components/liquid/liquid-renderer';
import { path } from '../../src/lib/motion/liquid-physics';
import type { LiquidFrame } from '../../src/lib/motion/motion-controller.svelte';
import { liquidKinds, type LinkKind } from '../../src/lib/motion/liquid-timeline';
import { createHarness, env, MAIN, PILL } from './helpers/harness';

const sources = import.meta.glob<string>('../../src/lib/components/liquid/*.svelte', { query: '?raw', import: 'default', eager: true });

class Attributes {
  values = new Map<string, string>();
  setAttribute(key: string, value: string) { this.values.set(key, value); }
  removeAttribute(key: string) { this.values.delete(key); }
  get(key: string) { return this.values.get(key); }
}

function scene(kind: LinkKind = 'pill') {
  const nodes = { shape: new Attributes(), base: new Attributes(), clip: new Attributes(), filter: new Attributes() };
  const current = { kind, sourceRect: { ...MAIN }, targetRect: { ...PILL }, gooey: true };
  const sink = createLiquidRenderer(nodes, 'test-goo', () => current);
  sink.refresh();
  return { nodes, current, sink };
}
const frame = (p: number, reduced = false, opening = true): LiquidFrame => ({ ...CLOSED_FRAME, p, reduced, opening });
const split = { type: 'split', sourceId: 'main', targetId: 'pill' } as const;
const merge = { type: 'merge', sourceId: 'main', targetId: 'pill' } as const;

describe('T-1C-02 liquid renderer contracts', () => {
  it.each(Object.keys(liquidKinds) as LinkKind[])('%s projects the existing generator for split, merge and reversal', (kind) => {
    const { nodes, current, sink } = scene(kind);
    for (const p of [0, .2, .55, .9, 1, .6, .3, .7, 0]) {
      sink.liquid(frame(p));
      expect(nodes.shape.get('d')).toBe(path(current.kind, MAIN, PILL, frame(p)));
      const forward = nodes.shape.get('d');
      sink.liquid(frame(p, false, false));
      expect(nodes.shape.get('d')).toBe(forward);
    }
  });

  it('updates both rectangles at idle without resetting progress or creating a timer', () => {
    const { nodes, current, sink } = scene();
    sink.liquid(frame(1));
    current.sourceRect = { x: -400, y: 90, width: 320, height: 80 };
    current.targetRect = { x: -100, y: -200, width: 80, height: 40 };
    sink.refresh();
    expect(nodes.shape.get('d')).toBe(path('pill', current.sourceRect, current.targetRect, frame(1)));
    sink.liquid(frame(.45));
    current.targetRect.x += 60;
    sink.refresh();
    expect(nodes.shape.get('d')).toBe(path('pill', current.sourceRect, current.targetRect, frame(.45)));
  });

  it('activates goo only between endpoints and removes it for fallback and reduced motion', () => {
    const { nodes, current, sink } = scene();
    expect(nodes.shape.get('filter')).toBeUndefined();
    sink.liquid(frame(.4));
    expect(nodes.shape.get('filter')).toBe('url(#test-goo)');
    current.gooey = false;
    sink.refresh();
    expect(nodes.shape.get('filter')).toBeUndefined();
    current.gooey = true;
    sink.liquid(frame(.4, true));
    expect(nodes.shape.get('filter')).toBeUndefined();
    for (const p of [1, 0]) {
      sink.liquid(frame(p));
      expect(nodes.shape.get('filter')).toBeUndefined();
    }
  });

  it.each([true, false])('reduced motion uses stable geometry and opacity p, opening=%s', (opening) => {
    const { nodes, sink } = scene();
    for (const p of [.1, .5, .9]) {
      sink.liquid(frame(p, true, opening));
      expect(nodes.shape.get('d')).toBe(path('pill', MAIN, PILL, frame(1)));
      expect(nodes.shape.get('opacity')).toBe(String(p));
      expect(nodes.base.get('d')).toBe(path('pill', MAIN, PILL, frame(0)));
    }
  });

  it('filter region contains every cubic control point in all directions and all kinds', () => {
    const arity: Record<string, number> = { M: 2, L: 2, C: 6, H: 1, V: 1, Z: 0 };
    for (const kind of Object.keys(liquidKinds) as LinkKind[]) {
      for (const [dx, dy] of [[400, 0], [-400, 0], [0, 400], [0, -400], [400, 400], [-400, 400], [400, -400], [-400, -400], [0, 0]]) {
        const target = { ...PILL, x: MAIN.x + dx, y: MAIN.y + dy };
        const region = filterRegion(MAIN, target);
        for (let p = 0; p <= 1; p += .025) {
          const tokens = path(kind, MAIN, target, frame(p)).split(' ');
          for (let i = 0; i < tokens.length;) {
            const command = tokens[i++];
            for (let j = 0; j < arity[command]; j++) {
              const value = Number(tokens[i++]);
              const isX = command === 'H' || (command !== 'V' && j % 2 === 0);
              expect(value).toBeGreaterThanOrEqual(isX ? region.x : region.y);
              expect(value).toBeLessThanOrEqual(isX ? region.x + region.width : region.y + region.height);
            }
          }
        }
      }
    }
  });

  it('runs actual controller split/merge/interruption sinks and releases the filter before the elastic tail', async () => {
    const h = createHarness();
    const { nodes, sink } = scene();
    h.rects.set('pill', PILL);
    h.controller.attach('pill', { liquid: sink.liquid });
    h.controller.dispatch(split);
    await h.frames(12);
    expect(nodes.shape.get('filter')).toBeDefined();
    const before = nodes.shape.get('d');
    h.controller.dispatch(merge);
    expect(nodes.shape.get('d')).toBe(before);
    await h.frames(3);
    h.controller.dispatch(split);
    await h.until(() => nodes.shape.get('d') === path('pill', MAIN, PILL, frame(1)));
    expect(nodes.shape.get('filter')).toBeUndefined();
    expect(h.controller.activeAnimationCount).toBeGreaterThan(0);
    await h.settle();
    h.controller.dispatch(merge);
    await h.settle();
    expect(nodes.shape.get('d')).toBe(path('pill', MAIN, PILL, frame(0)));
    await h.frames(2); // Anime removes completed tickables on its next engine pass.
    expect(h.engineEmpty).toBe(true);
  });

  it('hidden transitions and reduced-motion changes land correctly with no engine left running', async () => {
    const h = createHarness({ page: { hidden: false } });
    const { nodes, sink } = scene();
    h.rects.set('pill', PILL);
    h.controller.attach('pill', { liquid: sink.liquid });
    h.controller.dispatch(split);
    await h.frames(4);
    h.setReducedMotion(true);
    expect(nodes.shape.get('filter')).toBeUndefined();
    expect(nodes.shape.get('d')).toBe(path('pill', MAIN, PILL, frame(1)));
    h.page.setHidden(true);
    h.controller.dispatch(merge);
    expect(nodes.shape.get('opacity')).toBe('0');
    expect(nodes.base.get('d')).toBe(path('pill', MAIN, PILL, frame(0)));
    h.controller.dispatch(split);
    expect(nodes.shape.get('opacity')).toBe('1');
    expect(h.controller.idle).toBe(true);
    await h.frames(2);
    expect(h.engineEmpty).toBe(true);
  });

  it('renders independent ripple slots at pointer origins; controller replaces oldest on overflow', async () => {
    const h = createHarness();
    const circles = [new Attributes(), new Attributes()];
    const sink = createRippleRenderer(circles);
    h.rects.set('pill', PILL);
    h.controller.attach('pill', { ripple: sink.ripple });
    for (const x of [610, 630, 650]) {
      h.controller.dispatch({ type: 'ripple', targetId: 'pill', origin: { x, y: 30 } });
      await h.frames(2);
    }
    expect(h.controller.activeAnimationCount).toBe(2);
    expect(circles.map(c => c.get('cx'))).toEqual(['650', '630']);
    expect(circles.map(c => c.get('cy'))).toEqual(['30', '30']);
    await h.settle();
    expect(circles.map(c => c.get('visibility'))).toEqual(['hidden', 'hidden']);
    await h.frames(2);
    expect(h.engineEmpty).toBe(true);
  });

  it('reduced ripple keeps radius fixed and clears after fade; hidden ripple clears immediately', async () => {
    const h = createHarness({ reducedMotion: true, page: { hidden: false } });
    const circles = [new Attributes(), new Attributes()];
    const sink = createRippleRenderer(circles);
    h.rects.set('pill', PILL);
    h.controller.attach('pill', { ripple: sink.ripple });
    const command = { type: 'ripple', targetId: 'pill', origin: { x: 650, y: 30 } } as const;
    h.controller.dispatch(command);
    await h.frames(2);
    expect(circles[0].get('r')).toBe(String(PILL.height * 1.25));
    await h.frames(2);
    expect(circles[0].get('r')).toBe(String(PILL.height * 1.25));
    await h.settle();
    h.page.setHidden(true);
    h.controller.dispatch(command);
    expect(circles.every(c => c.get('visibility') === 'hidden')).toBe(true);
    expect(h.controller.idle).toBe(true);
  });

  it('teardown cancels liquid/ripple/layout resources and makes retained sinks inert', async () => {
    const h = createHarness({ page: { hidden: false } });
    const { nodes, sink } = scene();
    const circles = [new Attributes(), new Attributes()];
    const ripple = createRippleRenderer(circles);
    h.rects.set('pill', PILL);
    const view = h.controller.attach('pill', { liquid: sink.liquid, ripple: ripple.ripple });
    h.rects.set('pill', { ...PILL, x: 800 });
    h.controller.dispatch(split);
    h.controller.dispatch({ type: 'ripple', targetId: 'pill', origin: { x: 650, y: 30 } });
    await h.frames(3);
    view.detach(); sink.dispose(); ripple.dispose();
    sink.liquid(frame(.5)); ripple.ripple(0, { x: 1, y: 2, r: 5, opacity: 1 });
    await h.frames(3);
    expect(nodes.shape.get('d')).toBe('');
    expect(nodes.shape.get('filter')).toBeUndefined();
    expect(circles.every(c => c.get('visibility') === 'hidden')).toBe(true);
    expect(h.controller.idle).toBe(true);
    expect(h.rafQueued).toBe(0);
    expect(h.engineEmpty).toBe(true);
    h.controller.dispose();
    expect(h.page.listeners.size).toBe(0);
    expect(env.reducedMotionQuery.listeners.size).toBe(0);
  });

  it.each(['LiquidCanvas', 'LiquidSurface', 'LiquidDefs', 'RippleLayer'])('%s compiles without animations or competing animated template attributes', (name) => {
    const filename = `src/lib/components/liquid/${name}.svelte`;
    const source = sources[`../../${filename}`];
    const result = compile(source, { filename, generate: 'client' });
    expect(result.warnings).toEqual([]);
    expect(source).not.toMatch(/from ['"](?:animejs|svelte\/motion)['"]|requestAnimationFrame|setInterval|setTimeout/);
    expect(source).not.toMatch(/\s(?:d|r|filter|opacity)=\{/);
    if (name === 'LiquidCanvas') {
      expect(source).not.toMatch(/<foreignObject|<text|<slot|@render/);
      expect(source).toContain('pointer-events: none');
      expect(source).not.toMatch(/viewBox=/);
    }
  });
});
