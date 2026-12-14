<script lang="ts">
  import { onMount } from 'svelte';
  import { RIPPLE_POOL } from '../../motion/ripple';
  import type { MotionSinks } from '../../motion/motion-controller.svelte';
  import { createRippleRenderer } from './liquid-renderer';

  let { clipId }: { clipId: string } = $props();
  const circles = $state<SVGCircleElement[]>([]);
  let renderer: ReturnType<typeof createRippleRenderer> | undefined;
  export const ripple: NonNullable<MotionSinks['ripple']> = (slot, frame) => renderer?.ripple(slot, frame);

  onMount(() => {
    renderer = createRippleRenderer(circles);
    return () => renderer?.dispose();
  });
</script>

<g data-ripple-layer clip-path={`url(#${clipId})`} fill="none" stroke="var(--liquid-ripple, #F5F7FA)" stroke-width="1" pointer-events="none">
  {#each Array(RIPPLE_POOL) as _, slot}
    <circle bind:this={circles[slot]} />
  {/each}
</g>
