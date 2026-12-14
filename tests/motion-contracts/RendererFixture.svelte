<script lang="ts">
  import { onDestroy, tick } from 'svelte';
  import LiquidCanvas from '../../src/lib/components/liquid/LiquidCanvas.svelte';
  import { MotionController, type MotionSinks, type MotionView, type LiquidFrame } from '../../src/lib/motion/motion-controller.svelte';
  import type { ConnectLiquid } from '../../src/lib/components/liquid/liquid-renderer';
  import { path } from '../../src/lib/motion/liquid-physics';

  const initialMain = { x: 280, y: 100, width: 280, height: 48 };
  const initialPill = { x: 650, y: 240, width: 120, height: 40 };
  const rects = new Map([['main', initialMain], ['pill', initialPill]]);
  const motion = new MotionController({ rectOf: id => rects.get(id), reducedMotion: false });
  let views = $state.raw<Record<string, MotionView>>({});
  let mounted = $state(true);
  let gooey = $state(true);
  let reduced = $state(false);
  let result = $state('Ready');
  let busy = $state(false);
  let last: LiquidFrame | undefined;
  const sinks = new Map<string, MotionSinks>();
  let stage: HTMLDivElement;
  let revision = 0;
  const sourceRect = $derived(views.main?.bounds ?? initialMain);
  const targetRect = $derived(views.pill?.bounds ?? initialPill);
  const links = $derived([{ id: 'pill', kind: 'pill' as const, targetRect }]);
  const connect: ConnectLiquid = (id, sink) => {
    sinks.set(id, sink);
    const view = motion.attach(id, {
      ...sink,
      liquid(frame) { if (id === 'pill') last = { ...frame }; sink.liquid?.(frame); },
    });
    views = { ...views, [id]: view };
    return () => { view.detach(); sinks.delete(id); };
  };
  onDestroy(() => motion.dispose());
  const split = () => motion.dispatch({ type: 'split', sourceId: 'main', targetId: 'pill' });
  const merge = () => motion.dispatch({ type: 'merge', sourceId: 'main', targetId: 'pill' });
  const shape = () => stage.querySelector<SVGPathElement>('[data-liquid-target="pill"] [data-liquid-shape]')!;
  const assert = (condition: unknown, message: string) => { if (!condition) throw new Error(message); };
  const wait = async (condition: () => boolean, description: string, limit = 4000) => {
    const deadline = performance.now() + limit;
    while (!condition()) {
      if (performance.now() > deadline) throw new Error(`Timeout: ${description}`);
      await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
    }
    await tick();
  };
  async function act(action: () => void) {
    action();
    await wait(() => motion.idle, 'controller idle');
    result = `Idle: ${motion.activeAnimationCount} animations, ${motion.pendingSpringCount} springs`;
  }
  function preview() {
    motion.settleNow();
    sinks.get('pill')?.liquid?.({ preset: 'droplet-split', p: .58, opening: true, reduced: false, elastic: .58, stage: 'neck', local: .4 });
    result = 'Static neck sample at p = 0.58 (sink preview; controller paused at endpoint)';
  }

  async function runChecks() {
    busy = true;
    const passed: string[] = [];
    try {
      mounted = false;
      await tick();
      views = {};
      rects.set('main', initialMain); rects.set('pill', initialPill);
      motion.reducedMotion = false; reduced = false; gooey = true;
      mounted = true;
      await tick();
      assert(stage.querySelectorAll('svg.liquid-canvas').length === 1, 'one SVG overlay');
      assert(shape().getAttribute('d')?.includes('M 304 100'), 'initial source geometry');
      passed.push('mount, initial geometry');
      split();
      await wait(() => shape().hasAttribute('filter'), 'active gooey filter');
      assert(shape().getAttribute('d') === path('pill', sourceRect, targetRect, last!), 'path() integration');
      assert(!stage.querySelector('[data-island-content]')?.closest('svg, [filter]'), 'content outside filter');
      const box = shape().getBBox();
      const filter = stage.querySelector<SVGFilterElement>('[data-liquid-target="pill"] filter')!;
      assert(box.x >= filter.x.baseVal.value && box.y >= filter.y.baseVal.value &&
        box.x + box.width <= filter.x.baseVal.value + filter.width.baseVal.value &&
        box.y + box.height <= filter.y.baseVal.value + filter.height.baseVal.value, 'filter contains actual SVG bbox');
      passed.push('live geometry, filter bounds, sharp content');
      const before = shape().getAttribute('d');
      merge();
      assert(shape().getAttribute('d') === before, 'reversal does not reset');
      await wait(() => motion.idle, 'merge');
      assert(!shape().hasAttribute('filter'), 'filter released');
      split(); await wait(() => motion.idle, 'split');
      assert(shape().getAttribute('d') === path('pill', sourceRect, targetRect, { ...last!, p: 1 }), 'split endpoint');
      passed.push('merge, reversal, split, filter release');
      rects.set('main', { ...initialMain, x: 140, y: 180 });
      rects.set('pill', { ...initialPill, x: 570, y: 60, width: 160 });
      motion.dispatch({ type: 'layout-shift', layoutRevision: ++revision });
      await wait(() => motion.idle, 'layout retarget');
      assert(shape().getAttribute('d') === path('pill', sourceRect, targetRect, { ...last!, p: 1 }), 'idle geometry follows spring bounds');
      assert(!stage.querySelector('svg')?.hasAttribute('viewBox'), 'unscaled CSS pixel coordinates');
      passed.push('source and target retarget at idle');
      for (const x of [600, 620, 640]) motion.dispatch({ type: 'ripple', targetId: 'pill', origin: { x, y: 80 } });
      await wait(() => stage.querySelectorAll('circle[visibility="visible"]').length === 2, 'ripple pool');
      const visible = [...stage.querySelectorAll('circle[visibility="visible"]')];
      assert(visible.some(c => c.getAttribute('cx') === '640') && visible.some(c => c.getAttribute('cx') === '620'), 'oldest ripple replaced');
      await wait(() => motion.idle, 'ripple cleanup');
      assert(stage.querySelectorAll('circle[visibility="visible"]').length === 0, 'ripple hidden at idle');
      passed.push('ripple origins, overflow, cleanup');
      gooey = false; await tick();
      merge(); await wait(() => motion.idle, 'fallback merge');
      split(); await wait(() => !!last && last.p > 0 && last.p < 1, 'fallback split frame');
      assert(!shape().hasAttribute('filter'), 'forced filter fallback');
      await wait(() => motion.idle, 'fallback split');
      reduced = true; motion.reducedMotion = true;
      merge(); await wait(() => !!last?.reduced && last.p < 1 && last.p > 0, 'reduced merge frame');
      assert(shape().getAttribute('d') === path('pill', sourceRect, targetRect, { ...last!, p: 1 }), 'reduced stable target');
      assert(!shape().hasAttribute('filter') && Number(shape().getAttribute('opacity')) < 1, 'reduced fade');
      await wait(() => motion.idle, 'reduced merge');
      passed.push('fallback, reduced stable geometry and crossfade');
      reduced = false; motion.reducedMotion = false;
      split();
      motion.dispatch({ type: 'ripple', targetId: 'main', origin: { x: 200, y: 200 } });
      await wait(() => motion.activeAnimationCount > 0, 'in-flight unmount');
      mounted = false; await tick();
      assert(motion.idle && !stage.querySelector('svg'), 'unmount releases resources');
      passed.push('unmount during liquid and ripple');
      result = `PASS: ${passed.length} browser checks\n${passed.join('\n')}`;
    } catch (error) {
      result = `FAIL after ${passed.length} checks: ${String(error)}\n${passed.join('\n')}`;
    } finally { busy = false; }
  }
</script>

<h1>T-1C-02 · Liquid renderer</h1>
<p>Browser evidence fixture. Native WebView2 profiling remains separate.</p>
<nav aria-label="Renderer controls">
  <button onclick={() => act(split)} disabled={busy}>Split</button>
  <button onclick={() => act(merge)} disabled={busy}>Merge</button>
  <button onclick={preview} disabled={busy}>Preview neck</button>
  <button onclick={() => { gooey = !gooey; }} disabled={busy}>Filter: {gooey ? 'on' : 'off'}</button>
  <button onclick={() => { reduced = !reduced; motion.reducedMotion = reduced; }} disabled={busy}>Reduced: {reduced ? 'on' : 'off'}</button>
  <button onclick={() => { mounted = !mounted; }} disabled={busy}>{mounted ? 'Unmount' : 'Mount'}</button>
  <button onclick={runChecks} disabled={busy}>Run browser checks</button>
</nav>
<pre role="status">{result}</pre>
<div class="stage" bind:this={stage}>
  {#if mounted}
    <LiquidCanvas {sourceRect} {links} {connect} {gooey} />
    <div data-island-content style:left={`${sourceRect.x + 24}px`} style:top={`${sourceRect.y + 14}px`}>REVA · content outside filter</div>
  {/if}
</div>

<style>
  :global(body) { margin: 28px; background: #e8ebef; color: #252a34; font: 14px 'Segoe UI', sans-serif; }
  h1 { font-size: 24px; margin-bottom: 8px; }
  nav { display: flex; gap: 8px; flex-wrap: wrap; }
  button { padding: 8px 14px; cursor: pointer; }
  pre { min-height: 44px; white-space: pre-wrap; }
  .stage { position: relative; width: 900px; height: 440px; border: 1px solid #b8c0ce; }
  [data-island-content] { position: absolute; color: #f5f7fa; pointer-events: none; }
</style>
