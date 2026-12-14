<script lang="ts">
  import { untrack } from 'svelte';
  import type { Rect } from '../../motion/motion-controller.svelte';
  import type { LinkKind } from '../../motion/liquid-timeline';
  import LiquidDefs from './LiquidDefs.svelte';
  import { createLiquidRenderer, type ConnectLiquid } from './liquid-renderer';

  let { id, kind, sourceRect, targetRect, gooey, connect, clipId }: {
    id: string; kind: LinkKind; sourceRect: Rect; targetRect: Rect; gooey: boolean; connect: ConnectLiquid; clipId: string;
  } = $props();
  const uid = $props.id();
  const filterId = `${uid}-goo`;
  let shape: SVGPathElement;
  let base: SVGPathElement;
  let clip: SVGPathElement;
  let filter = $state<SVGFilterElement>();
  let renderer: ReturnType<typeof createLiquidRenderer> | undefined;
  // A new link descriptor with the same identity must not detach/restart the controller.
  const attachmentId = $derived(id);
  const attachmentKind = $derived(kind);
  const connector = $derived(connect);

  $effect(() => {
    const attach = connector;
    const targetId = attachmentId;
    const linkKind = attachmentKind;
    return untrack(() => {
      if (!filter) return;
      const sink = createLiquidRenderer({ shape, base, clip, filter }, filterId,
        () => ({ kind: linkKind, sourceRect, targetRect, gooey: gooey && typeof SVGFEGaussianBlurElement !== 'undefined' }));
      renderer = sink;
      sink.refresh();
      const detach = attach(targetId, { kind: linkKind, liquid: sink.liquid });
      return () => {
        detach();
        sink.dispose();
        renderer = undefined;
      };
    });
  });

  // Projection of Spring-owned rectangles through the same sink; no second animation writer.
  $effect(() => {
    sourceRect.x; sourceRect.y; sourceRect.width; sourceRect.height;
    targetRect.x; targetRect.y; targetRect.width; targetRect.height; gooey;
    untrack(() => renderer?.refresh());
  });
</script>

<g data-liquid-target={id}>
  <LiquidDefs id={filterId} bind:element={filter} />
  <defs><clipPath id={clipId} clipPathUnits="userSpaceOnUse"><path bind:this={clip} fill-rule="nonzero" /></clipPath></defs>
  <path data-liquid-base bind:this={base} fill-rule="nonzero" stroke="none" />
  <path data-liquid-shape bind:this={shape} fill-rule="nonzero" stroke="none" />
</g>
