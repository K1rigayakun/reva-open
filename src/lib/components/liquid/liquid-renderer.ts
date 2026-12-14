import { path } from '../../motion/liquid-physics';
import type { LinkKind } from '../../motion/liquid-timeline';
import type { LiquidFrame, MotionSinks, Rect } from '../../motion/motion-controller.svelte';
import { RIPPLE_POOL, type RippleFrame } from '../../motion/ripple';

/** The shell composes content/pin sinks here and returns its identity-safe view.detach. */
export type ConnectLiquid = (id: string, sinks: MotionSinks) => () => void;
export interface LiquidLink {
  id: string;
  kind: LinkKind;
  targetRect: Rect;
}

export const GOO_BLUR = 3;
export const CLOSED_FRAME: LiquidFrame = {
  preset: '', opening: false, reduced: false, p: 0, elastic: 0, stage: '', local: 0,
};

/** Covers the center-to-center travel, lobe and cubic control hull, plus four blur sigmas. */
export function filterRegion(source: Rect, target: Rect): Rect {
  const pad = Math.max(source.width, source.height, target.width, target.height) / 2 + 4 * GOO_BLUR;
  const x = Math.min(source.x, target.x) - pad;
  const y = Math.min(source.y, target.y) - pad;
  return {
    x, y,
    width: Math.max(source.x + source.width, target.x + target.width) + pad - x,
    height: Math.max(source.y + source.height, target.y + target.height) + pad - y,
  };
}

type AttributeNode = Pick<Element, 'setAttribute' | 'removeAttribute'>;
interface Scene {
  kind: LinkKind;
  sourceRect: Rect;
  targetRect: Rect;
  gooey: boolean;
}

/** One DOM writer. Layout changes replay its last frame; they never advance p or start a clock. */
export function createLiquidRenderer(
  nodes: { shape: AttributeNode; base: AttributeNode; clip: AttributeNode; filter: AttributeNode },
  filterId: string,
  scene: () => Scene,
) {
  let frame = CLOSED_FRAME;
  let disposed = false;
  function draw() {
    if (disposed) return;
    const { kind, sourceRect, targetRect, gooey } = scene();
    const p = Math.min(1, Math.max(0, frame.p));
    const d = path(kind, sourceRect, targetRect, frame.reduced ? { ...frame, p: 1 } : frame);
    nodes.shape.setAttribute('d', d);
    nodes.shape.setAttribute('opacity', String(frame.reduced ? p : 1));
    nodes.base.setAttribute('d', frame.reduced ? path(kind, sourceRect, targetRect, CLOSED_FRAME) : '');
    nodes.clip.setAttribute('d', p === 0 ? path(kind, sourceRect, targetRect, CLOSED_FRAME) : d);
    const bounds = filterRegion(sourceRect, targetRect);
    for (const [name, value] of Object.entries(bounds)) nodes.filter.setAttribute(name, String(value));
    if (gooey && !frame.reduced && p > 0 && p < 1) {
      nodes.shape.setAttribute('filter', `url(#${filterId})`);
    } else nodes.shape.removeAttribute('filter');
  }
  return {
    liquid(next: LiquidFrame) {
      if (disposed) return;
      frame = { ...next };
      draw();
    },
    refresh: draw,
    dispose() {
      disposed = true;
      nodes.shape.removeAttribute('filter');
      nodes.shape.setAttribute('d', '');
      nodes.base.setAttribute('d', '');
      nodes.clip.setAttribute('d', '');
    },
  };
}

/** Fixed node pool; replacement order, radius, opacity and timing all come from MotionController. */
export function createRippleRenderer(nodes: readonly AttributeNode[]) {
  if (nodes.length !== RIPPLE_POOL) throw new RangeError('Ripple pool must match F-02');
  let disposed = false;
  const hide = (node: AttributeNode) => node.setAttribute('visibility', 'hidden');
  nodes.forEach(hide);
  return {
    ripple(slot: number, frame: RippleFrame | null) {
      if (disposed) return;
      const node = nodes[slot];
      if (!node) throw new RangeError('Invalid ripple slot');
      if (!frame) return hide(node);
      for (const [name, value] of Object.entries({ cx: frame.x, cy: frame.y, r: frame.r, opacity: frame.opacity })) {
        node.setAttribute(name, String(value));
      }
      node.setAttribute('visibility', frame.opacity > 0 ? 'visible' : 'hidden');
    },
    dispose() {
      disposed = true;
      nodes.forEach(hide);
    },
  };
}
