<script lang="ts">
  import type { Rect } from '../../motion/motion-controller.svelte';
  import LiquidSurface from './LiquidSurface.svelte';
  import RippleLayer from './RippleLayer.svelte';
  import type { ConnectLiquid, LiquidLink } from './liquid-renderer';

  /** Rectangles and ripple origins are CSS pixels relative to this overlay's containing block. */
  let { sourceId = 'main', sourceRect, links = [], connect, gooey = true }: {
    sourceId?: string;
    sourceRect: Rect;
    links?: readonly LiquidLink[];
    connect: ConnectLiquid;
    /** Set false when the host detects unsupported or clipped SVG filters. */
    gooey?: boolean;
  } = $props();
  const uid = $props.id();
  const ripples = $state<Record<string, RippleLayer>>({});
  const clipId = (id: string) => `${uid}-clip-${Array.from(id, char => char.codePointAt(0)?.toString(16)).join('-')}`;
  const connectSurface: ConnectLiquid = (id, sinks) => connect(id, {
    ...sinks,
    ripple: (slot, frame) => ripples[id]?.ripple(slot, frame),
  });
</script>

<!-- No viewBox: a resize never scales the SVG coordinate system. Content is a sibling of this SVG. -->
{#key connect}
<svg class="liquid-canvas" aria-hidden="true" focusable="false" xmlns="http://www.w3.org/2000/svg">
  <!-- Apply material opacity once, after the opaque shapes have been composited. Shared sources never darken. -->
  <g fill="var(--liquid-fill, #0E0F13)" opacity="var(--liquid-opacity, 0.78)">
    {#key sourceId}
      <LiquidSurface id={sourceId} kind="pill" {sourceRect} targetRect={sourceRect} connect={connectSurface} clipId={clipId(sourceId)} gooey={false} />
    {/key}
    {#each links as link (link.id)}
      {#key link.kind}
        <LiquidSurface id={link.id} kind={link.kind} {sourceRect} targetRect={link.targetRect} connect={connectSurface} clipId={clipId(link.id)} {gooey} />
      {/key}
    {/each}
  </g>
  {#key sourceId}
    <RippleLayer bind:this={ripples[sourceId]} clipId={clipId(sourceId)} />
  {/key}
  {#each links as link (link.id)}
    {#key link.kind}
      <RippleLayer bind:this={ripples[link.id]} clipId={clipId(link.id)} />
    {/key}
  {/each}
</svg>
{/key}

<style>
  .liquid-canvas {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    overflow: visible;
    pointer-events: none;
  }
</style>
