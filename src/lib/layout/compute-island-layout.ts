import type { Rect } from '../motion/motion-controller.svelte';
import { LAYOUT } from './layout-tokens';

export interface Size {
  width: number;
  height: number;
}

export interface PillInput {
  id: string;
  /** Higher wins a slot first and is condensed last. */
  priority: number;
  /** Compact size, logical px. */
  size: Size;
  /** Present while the pill is expanded (hovered or pinned). */
  expanded?: Size;
}

export interface AlertInput {
  id: string;
  priority: number;
  size: Size;
}

/** docs/05 §11. Sizes are logical (CSS) px; only `workArea` is physical. */
export interface LayoutInput {
  /** Monitor work area in physical px, screen coordinates. */
  workArea: Rect;
  /** The scale WebView2 renders with (`devicePixelRatio`), see D-021. */
  dpiScale: number;
  /** Target size of the Main Island in its current state. Its position is always top-centre. */
  main: Size;
  /** Present while the Calendar Dock is open. */
  calendar?: Size;
  /** Present while the Arc Menu is open. */
  arc?: { entryCount: number; focusedIndex: number; placement?: 'side' | 'corner' };
  pills: readonly PillInput[];
  alerts: readonly AlertInput[];
  constraints?: {
    /** Default `LAYOUT.safeMargin`. */
    safeMargin?: number;
    /** Width of the overlay window, logical px. Default: the whole work-area width. */
    windowWidth?: number;
  };
}

/** Wire shape of one region, docs/05 §7.3. */
export interface InteractiveRegion {
  id: string;
  x: number;
  y: number;
  w: number;
  h: number;
  margin: number;
}

/** Payload of the `update_interactive_regions` command, docs/05 §7.3. */
export interface UpdateInteractiveRegionsRequest {
  revision: number;
  dpiScale: number;
  regions: InteractiveRegion[];
}

export interface PlacedItem {
  id: string;
  rect: Rect;
}

export interface PlacedPill extends PlacedItem {
  expanded: boolean;
  /** The expanded rect had to be cut below the requested size. */
  constrained: boolean;
}

export interface ArcGeometry {
  /** Reserved zone: every available slot plus the focus label. Not interactive as a whole. */
  rect: Rect;
  center: { x: number; y: number };
  radius: number;
  /** Focus first. A side wheel alternates previous and next entries around the focus. */
  slots: Rect[];
  /** Label of the focused entry, between the island and slot 0. Absent when there is no room. */
  labelRect?: Rect;
  /** SVG arc through the centres of the available slots; empty with a single slot. */
  path: string;
}

/**
 * docs/05 §11. `windowBounds` is physical px in screen coordinates; every other rect is logical
 * px relative to the window client area, which is what the DOM draws and what the native
 * hit-test snapshot expects.
 */
export interface IslandLayout {
  dpiScale: number;
  windowBounds: Rect;
  mainRect: Rect;
  calendarRect?: Rect;
  arcMenu?: ArcGeometry;
  pillRects: PlacedPill[];
  alertRects: PlacedItem[];
  /** Present whenever `condensedItems` is not empty and a slot was left for it. */
  moreRect?: Rect;
  interactiveRegions: InteractiveRegion[];
  /** Pills and alerts that got no slot, in the order they were dropped. */
  condensedItems: string[];
}

const RESERVED = /^(main|calendar|arc|more|arc-slot-\d+)$/;
const right = (r: Rect) => r.x + r.width;
const bottom = (r: Rect) => r.y + r.height;
const clamp = (v: number, lo: number, hi: number) => Math.max(lo, Math.min(v, hi));
const byPriority = <T extends { priority: number }>(items: readonly T[]) => [...items].sort((a, b) => b.priority - a.priority);

/**
 * Pure layout solver: geometry only, no DOM.
 *
 * It works on the physical pixel grid. Logical sizes are converted once on the way in and rects
 * once on the way out, so every edge lands on a whole device pixel at any scale and the native
 * side (`physical / dpiScale`) sees the same boundaries the DOM draws.
 *
 * Order of precedence: Main Island, Calendar Dock, Arc Menu, alerts, pills by priority, More.
 * A surface placed later never moves one placed earlier, so expanding a pill cannot move that
 * pill's own slot or anything above it in the order.
 */
export function computeIslandLayout(input: LayoutInput): IslandLayout {
  const s = input.dpiScale;
  if (!Number.isFinite(s) || s <= 0) throw new RangeError(`invalid dpiScale ${s}`);
  const ids = [...input.pills, ...input.alerts].map((item) => item.id);
  const clash = ids.find((id, index) => RESERVED.test(id) || ids.indexOf(id) !== index);
  if (clash !== undefined) throw new Error(`layout id "${clash}" is reserved or duplicated`);

  const px = (v: number) => Math.round(v * s);
  // The hit margin is half the gap, and the gap is twice a whole number of device pixels: the hit
  // boxes of two neighbours then meet exactly, with no pixel between them and none shared.
  // At 125% and 150% that makes the gap 12 and 16 device px instead of 12.5 and 15.
  const hit = Math.round((LAYOUT.gap * s) / 2);
  const gap = 2 * hit;
  const rowH = px(LAYOUT.rowHeight);
  const area = input.workArea;
  const winW = Math.min(area.width, px(input.constraints?.windowWidth ?? Infinity));
  const m = Math.max(px(input.constraints?.safeMargin ?? LAYOUT.safeMargin), hit);
  const safe: Rect = { x: m, y: m, width: winW - 2 * m, height: area.height - 2 * m };
  if (safe.width < 1 || safe.height < 1) throw new RangeError('work area is smaller than the safe margins');

  const size = (v: Size): Size => ({
    width: clamp(px(v.width), 1, safe.width),
    height: clamp(px(v.height), 1, safe.height),
  });
  const apart = (a: Rect, b: Rect) =>
    right(a) + gap <= b.x || right(b) + gap <= a.x || bottom(a) + gap <= b.y || bottom(b) + gap <= a.y;
  /** Everything placed so far. A new surface keeps `gap` to all of it. */
  const obstacles: Rect[] = [];
  const free = (r: Rect) =>
    r.x >= safe.x && r.y >= safe.y && right(r) <= right(safe) && bottom(r) <= bottom(safe) && obstacles.every((o) => apart(r, o));

  const mainSize = size(input.main);
  const main: Rect = { x: safe.x + Math.floor((safe.width - mainSize.width) / 2), y: safe.y, ...mainSize };
  // In side mode the focus is level with the island. Reserve equal room above
  // and below it only while open, so the upper half never leaves the monitor.
  const entries = input.arc?.entryCount ?? 0;
  const side = entries > 0 && input.arc?.placement === 'side';
  const radius = px(LAYOUT.arc.radius);
  const d = px(LAYOUT.arc.item);
  const step = side ? 27 : LAYOUT.arc.stepDeg;
  const span = side ? Math.min(2, Math.floor((entries - 1) / 2)) * step : 0;
  if (side) {
    const extent = Math.ceil(radius * Math.sin(span * Math.PI / 180) + d / 2);
    main.y += Math.min(Math.floor((safe.height - main.height) / 2), Math.max(0, extent - Math.floor(main.height / 2)));
  }
  const mainCx = main.x + main.width / 2;
  obstacles.push(main);

  let calendar: Rect | undefined;
  if (input.calendar) {
    const want = size(input.calendar);
    const y = bottom(main) + gap;
    const room = bottom(safe) - y;
    // alerts drip out below the dock: its content scrolls, so it gives up height for them
    const reserved = input.alerts.reduce((sum, alert) => sum + size(alert.size).height + gap, 0);
    const height = Math.min(want.height, Math.max(room - reserved, Math.min(px(LAYOUT.calendarMinHeight), room)));
    if (height > 0) {
      const x = clamp(main.x + Math.floor((main.width - want.width) / 2), safe.x, right(safe) - want.width);
      calendar = { x, y, width: want.width, height };
      obstacles.push(calendar);
    }
  }

  let arc: { zone: Rect; cx: number; cy: number; radius: number; available: Rect[]; label?: Rect } | undefined;
  if (input.arc && entries > 0) {
    const edge = side && calendar ? Math.max(right(main), right(calendar)) : right(main);
    // Only the outermost pair must clear the calendar. Keep the focused
    // slot close to the island so the far-right satellite still fits.
    const anchor = (side ? edge - Math.floor(radius * Math.cos(span * Math.PI / 180)) : edge)
      + gap + Math.ceil(d / 2);
    const cx = side ? Math.min(anchor, right(safe) - Math.ceil(d / 2) - radius) : anchor;
    const cy = main.y + (side ? main.height : Math.min(main.height, rowH)) / 2;
    const slotAt = (deg: number): Rect => {
      const a = (deg * Math.PI) / 180;
      return { x: Math.round(cx + radius * Math.cos(a) - d / 2), y: Math.round(cy + radius * Math.sin(a) - d / 2), width: d, height: d };
    };
    const available: Rect[] = [];
    if (side) {
      if (free(slotAt(0))) available.push(slotAt(0));
      // Keep focus at index zero. Fit whole pairs or show fewer entries,
      // never bend the remaining items down into a second column.
      for (let deg = step; available.length && deg <= span; deg += step) {
        const upper = slotAt(-deg);
        const lower = slotAt(deg);
        if (upper.x < edge + gap || !free(upper) || !free(lower) || !apart(upper, lower) ||
            available.some(other => !apart(upper, other) || !apart(lower, other))) break;
        available.push(upper, lower);
      }
    } else {
      let deg = 0;
      while (deg <= 90 && !free(slotAt(deg))) deg += 1;
      for (; deg <= 90; deg += step) {
        const slot = slotAt(deg);
        if (!free(slot) || !available.every((other) => apart(slot, other))) break;
        available.push(slot);
      }
    }
    const first = available[0];
    if (first) {
      const labelRight = first.x - px(LAYOUT.arc.labelGap);
      const labelLeft = Math.max(right(main) + gap, labelRight - px(LAYOUT.arc.labelMax));
      const labelH = px(LAYOUT.arc.labelHeight);
      const candidate: Rect = { x: labelLeft, y: Math.round(first.y + (d - labelH) / 2), width: labelRight - labelLeft, height: labelH };
      const label = candidate.width >= px(LAYOUT.arc.labelMin) && free(candidate) ? candidate : undefined;
      const parts = label ? [...available, label] : available;
      const x = Math.min(...parts.map((r) => r.x));
      const y = Math.min(...parts.map((r) => r.y));
      const zone: Rect = { x, y, width: Math.max(...parts.map(right)) - x, height: Math.max(...parts.map(bottom)) - y };
      arc = { zone, cx, cy, radius, available, label };
      obstacles.push(zone);
    }
  }

  /** First free spot: `preferred`, else row by row, nearest to the island first (left wins a tie). */
  const findSlot = ({ width, height }: Size, preferred?: Rect, extraYs: readonly number[] = []): Rect | undefined => {
    if (preferred && free(preferred)) return preferred;
    const ys = [...extraYs];
    if (side && arc) ys.push(bottom(arc.zone) + gap);
    for (let row = 0; row < LAYOUT.pillRows; row++) {
      // row 0 is the island's row; the others start below the island, however tall it is
      const top = row === 0 ? main.y : bottom(main) + gap + (row - 1) * (rowH + gap);
      ys.push(top + Math.max(0, Math.floor((rowH - height) / 2)));
    }
    for (const y of ys.sort((a, b) => a - b)) {
      const xs = [main.x + Math.floor((main.width - width) / 2)];
      for (const o of obstacles) xs.push(right(o) + gap, o.x - gap - width);
      xs.sort((a, b) => Math.abs(a + width / 2 - mainCx) - Math.abs(b + width / 2 - mainCx) || a - b);
      for (const x of xs) {
        const rect: Rect = { x, y, width, height };
        if (free(rect)) return rect;
      }
    }
    return undefined;
  };

  /**
   * Expanded rect anchored on the compact `slot`: it grows away from the island and downward,
   * and is cut (never moved) where it would come within `gap` of an obstacle. The result always
   * contains `slot`, so the pointer that started a hover stays inside.
   */
  const grow = (slot: Rect, want: Size): Rect => {
    const width = Math.max(slot.width, want.width);
    const slotCx = slot.x + slot.width / 2;
    const x = slotCx < mainCx ? right(slot) - width : slotCx > mainCx ? slot.x : slot.x - Math.floor((width - slot.width) / 2);
    let rect: Rect = {
      x: clamp(x, safe.x, right(safe) - width),
      y: slot.y,
      width,
      height: Math.min(Math.max(slot.height, want.height), bottom(safe) - slot.y),
    };
    for (const o of obstacles) {
      if (apart(rect, o)) continue;
      // `slot` keeps `gap` to `o`, so `o` lies fully beyond at least one of its sides
      const cuts: Rect[] = [];
      if (o.x >= right(slot) + gap) cuts.push({ ...rect, width: o.x - gap - rect.x });
      if (right(o) + gap <= slot.x) cuts.push({ ...rect, x: right(o) + gap, width: right(rect) - right(o) - gap });
      if (o.y >= bottom(slot) + gap) cuts.push({ ...rect, height: o.y - gap - rect.y });
      if (bottom(o) + gap <= slot.y) cuts.push({ ...rect, y: bottom(o) + gap, height: bottom(rect) - bottom(o) - gap });
      rect = cuts.reduce((best, cut) => (cut.width * cut.height > best.width * best.height ? cut : best), slot);
    }
    return rect;
  };

  const condensed: string[] = [];

  // Alerts drip out below the island (below the dock while it is open), most urgent first.
  const alerts: PlacedItem[] = [];
  let dockY = bottom(calendar ?? main) + gap;
  for (const alert of byPriority(input.alerts)) {
    const want = size(alert.size);
    const preferred: Rect = { x: clamp(Math.floor(mainCx - want.width / 2), safe.x, right(safe) - want.width), y: dockY, ...want };
    const rect = findSlot(want, preferred);
    if (!rect) {
      condensed.push(alert.id);
      continue;
    }
    if (rect === preferred) dockY = bottom(rect) + gap;
    obstacles.push(rect);
    alerts.push({ id: alert.id, rect });
  }

  const pills: (PlacedPill & { slot: Rect })[] = [];
  for (const pill of byPriority(input.pills)) {
    const slot = pills.length < LAYOUT.maxVisiblePills ? findSlot(size(pill.size)) : undefined;
    if (!slot) {
      condensed.push(pill.id);
      continue;
    }
    const want = pill.expanded && size(pill.expanded);
    const rect = want ? grow(slot, want) : slot;
    obstacles.push(rect);
    pills.push({
      id: pill.id,
      slot,
      rect,
      expanded: Boolean(want),
      constrained: Boolean(want) && (rect.width < (want as Size).width || rect.height < (want as Size).height),
    });
  }

  // More is placed last so that it can never move a pill the pointer may be on. If it finds no
  // room, the lowest-priority compact pill gives up its slot; once only expanded pills are left,
  // the lowest of them is cut back to its slot (it still contains the pointer).
  let more: Rect | undefined;
  if (condensed.length > 0) {
    const want = size(LAYOUT.more);
    // unlike a pill, More may also sit right below any surface: it must stay reachable
    while (!(more = findSlot(want, undefined, obstacles.map((o) => bottom(o) + gap)))) {
      const index = pills.map((pill) => pill.expanded).lastIndexOf(false);
      const evicted = pills[index];
      if (evicted) {
        pills.splice(index, 1);
        obstacles.splice(obstacles.indexOf(evicted.rect), 1);
        condensed.push(evicted.id);
        continue;
      }
      const cut = [...pills].reverse().find((pill) => pill.rect !== pill.slot);
      if (!cut) break;
      obstacles[obstacles.indexOf(cut.rect)] = cut.slot;
      cut.rect = cut.slot;
      cut.constrained = true;
    }
    if (more) obstacles.push(more);
  }

  const winH = Math.min(area.height, Math.max(...obstacles.map(bottom)) + px(LAYOUT.bleed));
  const out = (r: Rect): Rect => ({ x: r.x / s, y: r.y / s, width: r.width / s, height: r.height / s });
  const region = (id: string, r: Rect): InteractiveRegion => ({ id, x: r.x / s, y: r.y / s, w: r.width / s, h: r.height / s, margin: hit / s });

  const occupied = side ? arc?.available ?? [] :
    arc ? arc.available.slice(0, Math.max(1, entries - clamp(input.arc?.focusedIndex ?? 0, 0, entries - 1))) : [];
  const firstSlot = side && arc && arc.available.length > 1 ? arc.available.at(-2) : arc?.available[0];
  const lastSlot = arc?.available.at(-1);
  const centre = (r: Rect) => `${(r.x + r.width / 2) / s} ${(r.y + r.height / 2) / s}`;

  return {
    dpiScale: s,
    // same centring as the native host (F-01 `poc::setup`): truncating integer division
    windowBounds: { x: area.x + Math.floor((area.width - winW) / 2), y: area.y, width: winW, height: winH },
    mainRect: out(main),
    calendarRect: calendar && out(calendar),
    arcMenu: arc && {
      rect: out(arc.zone),
      center: { x: arc.cx / s, y: arc.cy / s },
      radius: arc.radius / s,
      slots: occupied.map(out),
      labelRect: arc.label && out(arc.label),
      path:
        firstSlot && lastSlot && firstSlot !== lastSlot
          ? `M ${centre(firstSlot)} A ${arc.radius / s} ${arc.radius / s} 0 0 1 ${centre(lastSlot)}`
          : '',
    },
    pillRects: pills.map(({ id, rect, expanded, constrained }) => ({ id, rect: out(rect), expanded, constrained })),
    alertRects: alerts.map((alert) => ({ id: alert.id, rect: out(alert.rect) })),
    moreRect: more && out(more),
    interactiveRegions: [
      region('main', main),
      ...(calendar ? [region('calendar', calendar)] : []),
      ...occupied.map((slot, index) => region(`arc-slot-${index}`, slot)),
      ...alerts.map((alert) => region(alert.id, alert.rect)),
      ...pills.map((pill) => region(pill.id, pill.rect)),
      ...(more ? [region('more', more)] : []),
    ],
    condensedItems: condensed,
  };
}

/** Layout rect of a motion target: `main`, `calendar`, `arc`, `more`, or a pill / alert id. */
export function layoutRect(layout: IslandLayout, id: string): Rect | undefined {
  if (id === 'main') return layout.mainRect;
  if (id === 'calendar') return layout.calendarRect;
  if (id === 'arc') return layout.arcMenu?.rect;
  if (id === 'more') return layout.moreRect;
  return (layout.pillRects.find((pill) => pill.id === id) ?? layout.alertRects.find((alert) => alert.id === id))?.rect;
}

/**
 * The rectangle native hit-testing treats as interactive for `region`. The DOM pointer target of
 * that region must cover exactly this rect, otherwise the margin ring is a dead zone (F-01 O-1).
 */
export function hitRect(region: InteractiveRegion): Rect {
  return {
    x: region.x - region.margin,
    y: region.y - region.margin,
    width: region.w + 2 * region.margin,
    height: region.h + 2 * region.margin,
  };
}

/**
 * The wire snapshot of `layout`. Native counts a cursor at device pixel `p` as inside when
 * `x - margin <= p / dpiScale <= x + w + margin` (regions.rs). With integer physical
 * edges L and R, the half-pixel offset makes inclusive wire bounds select the same integer
 * samples as the half-open interval [L, R). WebView2 hit-testing still needs host validation.
 */
export function toRegionRequest(layout: IslandLayout, revision: number): UpdateInteractiveRegionsRequest {
  const half = 0.5 / layout.dpiScale;
  return {
    revision,
    dpiScale: layout.dpiScale,
    regions: layout.interactiveRegions.map((region) => ({ ...region, x: region.x - half, y: region.y - half })),
  };
}
