// Host harness for slice 1D (SYS-1D-LAYOUT). It runs the real solver and LayoutSync inside the
// overlay window, draws layout hit boxes, and logs pointer events through the F-01 POC log.
// Controls: right click on the island = next scenario, middle click = reset counters,
// hover a pill = expand it, wheel over an arc item = turn the arc.
import { isTauri } from '@tauri-apps/api/core';
import { emit, listen as listenEvent } from '@tauri-apps/api/event';
import { computeIslandLayout, hitRect, type IslandLayout, type LayoutInput, type PillInput, type UpdateInteractiveRegionsRequest } from '../../../src/lib/layout/compute-island-layout';
import { canActivateLayout, createGestureCapture, bootstrapQueue, deadline, emitLayoutEvent, gestureTypes, layoutAttempt, LayoutSync, updateStatus, type GeometryPort } from '../../../src/lib/layout/layout-sync.svelte';
import type { Rect } from '../../../src/lib/motion/motion-controller.svelte';
import { awaitDocumentToken, invokeCommand, type BootstrapState, type GeometryState } from '../../../src/lib/services/tauri-client';

const ARC_ENTRIES = 32;
const CALENDAR = { width: 430, height: 260 };
const ALERTS = [
  { id: 'alert-critical', priority: 3, size: { width: 320, height: 64 } },
  { id: 'alert-attention', priority: 2, size: { width: 260, height: 44 } },
];
const PILL_WIDTHS = [120, 96, 168, 140, 104, 132, 150, 110];

type State = Partial<Pick<LayoutInput, 'calendar' | 'alerts'>> & { pills?: number; arc?: boolean };
const SCENARIOS: { name: string; state: State }[] = [
  { name: 'island', state: {} },
  { name: '1-pill', state: { pills: 1 } },
  { name: '3-pills', state: { pills: 3 } },
  { name: '6-pills', state: { pills: 6 } },
  { name: '8-pills', state: { pills: 8 } },
  { name: 'calendar', state: { calendar: CALENDAR } },
  { name: 'arc', state: { arc: true } },
  { name: 'alerts', state: { alerts: ALERTS } },
  { name: 'everything', state: { calendar: CALENDAR, arc: true, alerts: ALERTS, pills: 6 } },
];

const tauri = isTauri();
const stage = document.getElementById('stage') as HTMLElement;
const notice = document.createElement('div');
notice.setAttribute('role', 'status');
notice.style.cssText = 'position:fixed;top:0;left:0;z-index:10;background:#301018;color:white;pointer-events:none';
notice.hidden = true;
stage.append(notice);
const nodes = new Map<string, HTMLElement>();
const counts = new Map<string, { clicks: number; hovers: number }>();
let scenario = 0;
let hovered: string | undefined;
let focus = 0;
let domError = 0;
let wireError = Infinity;
let acknowledgedWire: UpdateInteractiveRegionsRequest | undefined;
let domRevision = 0;
let applying = 0;
let ready = false;
let status = '';
let bootstrap: BootstrapState | undefined;
let geometryState: GeometryState = 'unavailable';
let activeGeneration = 0;
let appliedGeneration = -1;
let readyAt = Infinity;
const capture = createGestureCapture();
let changeReason = 'startup';
let attempt = layoutAttempt();
// The only issuer in this document. Track even superseded replies inside the
// queue so a delayed cleanup can never retire a replacement session.
let issued: BootstrapState | undefined;
const getBootstrap = bootstrapQueue(awaitDocumentToken, async documentToken => {
  const state = await invokeCommand('get_bootstrap_state', { documentToken });
  if (state) issued = state;
  return state;
});

const countsFor = (id: string) => counts.get(id) ?? (counts.set(id, { clicks: 0, hovers: 0 }).get(id) as { clicks: number; hovers: number });
function live() {
  const dpr = window.devicePixelRatio;
  return { activeGeneration, dpr, nativeScaleFactor: tauri ? bootstrap?.nativeScaleFactor ?? null : dpr };
}

const canActivate = (): boolean => canActivateLayout(sync, {
  ...live(), ready, applying, geometryState, appliedGeneration, domRevision,
}) && acknowledgedWire?.revision === domRevision;

for (const type of gestureTypes) {
  window.addEventListener(type, event => {
    const menu = capture.handle(event, canActivate(), readyAt, activeGeneration);
    if (menu && event.target instanceof Element && event.target.closest('[data-region-id]') === nodes.get('main')) advance();
  },
    { capture: true, passive: false });
}

function clearPublication(): void {
  ready = false;
  readyAt = Infinity;
  capture.reset();
  acknowledgedWire = undefined;
  domRevision = 0;
  appliedGeneration = -1;
  wireError = domError = Infinity;
  status = '';
  updateStatus(nodes, notice, status, !tauri);
  if (tauri) {
    for (const node of nodes.values()) {
      if (node.firstElementChild) node.firstElementChild.textContent = '';
      else node.textContent = '';
    }
  }
}

function report(type: string, id: string | null, event?: MouseEvent): void {
  if (!tauri) return;
  void emitLayoutEvent(emit, bootstrap, {
    activeGeneration, appliedGeneration, changeReason,
    ...attempt,
    type,
    id,
    scenario: SCENARIOS[scenario]?.name,
    revision: acknowledgedWire ? sync.revision : 0,
    wireRevision: acknowledgedWire?.revision ?? null,
    domRevision,
    clientX: event?.clientX,
    clientY: event?.clientY,
    screenX: event?.screenX,
    screenY: event?.screenY,
    dpr: window.devicePixelRatio > 0 ? window.devicePixelRatio : null,
    domError,
    wireError,
    status,
  });
}

function currentInput(): LayoutInput {
  const dpr = window.devicePixelRatio;
  const state = SCENARIOS[scenario]?.state ?? {};
  const pills: PillInput[] = Array.from({ length: state.pills ?? 0 }, (_, index) => {
    const id = `pill-${index + 1}`;
    return {
      id,
      priority: 100 - index,
      size: { width: PILL_WIDTHS[index % PILL_WIDTHS.length] ?? 120, height: 36 },
      ...(hovered === id ? { expanded: { width: 420, height: 260 } } : {}),
    };
  });
  if (tauri && (!bootstrap?.workAreaPhysical || !bootstrap.clientBoundsPhysical)) {
    throw new Error('layout/missing-geometry');
  }
  const workArea = bootstrap?.workAreaPhysical ?? {
    x: 0, y: 0, width: Math.round(window.innerWidth * dpr), height: Math.round(window.innerHeight * dpr),
  };
  // F-01 fixes the physical width. WebView2 renders logical units at its own scale.
  const width = bootstrap?.clientBoundsPhysical?.width;
  const preferred = bootstrap?.preferredWidthLogical;
  const windowWidth = width === undefined ? undefined
    : preferred && Math.round(preferred * dpr) === width ? preferred : width / dpr;
  return {
    workArea,
    dpiScale: dpr,
    main: { width: 280, height: 48 },
    calendar: state.calendar,
    arc: state.arc ? { entryCount: ARC_ENTRIES, focusedIndex: focus } : undefined,
    alerts: state.alerts ?? [],
    pills,
    constraints: { windowWidth },
  };
}

function place(node: HTMLElement, rect: Rect): void {
  node.style.left = `${rect.x}px`;
  node.style.top = `${rect.y}px`;
  node.style.width = `${rect.width}px`;
  node.style.height = `${rect.height}px`;
}

function node(key: string, className: string, seen: Set<string>): { element: HTMLElement; created: boolean } {
  seen.add(key);
  let element = nodes.get(key);
  const created = !element;
  if (!element) {
    element = document.createElement('div');
    element.className = className;
    nodes.set(key, element);
    stage.append(element);
  }
  return { element, created };
}

function advance() {
  if (!canActivate() || capture.isQuarantined()) return;
  void apply('scenario', () => {
    scenario = (scenario + 1) % SCENARIOS.length;
    hovered = undefined;
    focus = 0;
  });
}

// On Windows the view can receive its next move in the transparent
// area without a leave for the pre-resize DOM node. Only collapse the
// current preview, never activate anything from a movement.
function collapseOutside(event: PointerEvent) {
  if (!hovered || !event.isTrusted || event.pointerType !== 'mouse' || event.buttons !== 0
    || !(event.timeStamp > readyAt) || !canActivate() || capture.isQuarantined()) return;
  if (event.type === 'pointermove' && event.target instanceof Element
    && event.target.closest('[data-region-id]')) return;
  void apply('leave', () => { hovered = undefined; });
}
window.addEventListener('pointermove', collapseOutside, { passive: true });
window.addEventListener('pointerleave', collapseOutside, { passive: true });

function listen(element: HTMLElement, id: string): void {
  element.dataset.regionId = id;
  element.append(Object.assign(document.createElement('div'), { className: 'surface' }));
  element.addEventListener('pointerenter', (event) => {
    if (!canActivate() || capture.isQuarantined()) return;
    countsFor(id).hovers += 1;
    report('enter', id, event);
    // WebView2 can skip pointerleave when the previous target was passive
    // during resize. A fresh, validated enter identifies the current target.
    const next = id.startsWith('pill-') ? id : undefined;
    if (hovered !== next) void apply(next ? 'hover' : 'leave', () => { hovered = next; });
    else relabel();
  });
  element.addEventListener('pointerleave', (event) => {
    if (!canActivate() || capture.isQuarantined()) return;
    report('leave', id, event);
    if (hovered === id) void apply('leave', () => { hovered = undefined; });
  });
  element.addEventListener('click', (event) => {
    if (!canActivate()) return;
    countsFor(id).clicks += 1;
    report('click', id, event);
    relabel();
  });
  element.addEventListener('wheel', (event) => {
    if (!canActivate() || capture.isQuarantined() || !id.startsWith('arc-slot-')) return;
    const delta = Math.sign(event.deltaY);
    const next = Math.max(0, Math.min(ARC_ENTRIES - 1, focus + delta));
    if (next === focus) return;
    // A change of labels alone must not replace a live set of targets.
    const input = currentInput();
    const layout = sync.layout;
    if (input.arc && layout) {
      const preview = computeIslandLayout({ ...input, arc: { ...input.arc, focusedIndex: next } });
      if (JSON.stringify(layout.interactiveRegions) === JSON.stringify(preview.interactiveRegions)) {
        focus = next;
        const label = nodes.get('arc-label');
        if (label) label.textContent = 'entry ' + focus;
        relabel();
        return;
      }
    }
    void apply('wheel', () => { focus = next; });
  });
  if (id !== 'main') return;
  element.addEventListener('contextmenu', (event) => {
    event.preventDefault();
    advance();
  });
  element.addEventListener('auxclick', (event) => {
    if (!canActivate() || event.button !== 1) return;
    counts.clear();
    report('reset', id, event);
    relabel();
  });
}

function relabel(): void {
  const layout = sync.layout;
  updateStatus(nodes, notice, status, !tauri && (!layout || !domRevision));
  if (!layout || !domRevision) return;
  for (const region of layout.interactiveRegions) {
    const surface = nodes.get(region.id)?.firstElementChild;
    if (!surface) continue;
    const count = countsFor(region.id);
    const slot = /^arc-slot-(\d+)$/.exec(region.id);
    surface.textContent =
      region.id === 'main'
        ? `${SCENARIOS[scenario]?.name} r${sync.revision % 100000} n${layout.interactiveRegions.length} c${count.clicks} h${count.hovers} d${domError.toFixed(2)} w${wireError.toFixed(2)} ${status}`
        : slot
          ? `${focus + Number(slot[1])}`
          : `${region.id} c${count.clicks} h${count.hovers}`;
  }
}

/** Checks the actual wire payload against the integer grid and D-029's edge offset. */
function wireEdgeError(layout: IslandLayout, revision: number): number {
  const wire = acknowledgedWire;
  if (!wire || wire.revision !== revision || wire.dpiScale !== layout.dpiScale || wire.regions.length !== layout.interactiveRegions.length) return Infinity;
  const edges = ({ x, y, width, height }: Rect) => [x, y, x + width, y + height].map((edge) => edge * layout.dpiScale);
  return Math.max(0, ...layout.interactiveRegions.map((region, index) => {
    const sent = wire.regions[index];
    if (sent.id !== region.id) return Infinity;
    const sentEdges = edges(hitRect(sent));
    return Math.max(...edges(hitRect(region)).map((edge, i) => {
      const grid = Math.round(edge);
      return Math.max(Math.abs(edge - grid), Math.abs(sentEdges[i] - (grid - 0.5)));
    }));
  }));
}

/** Draws one pointer target per region of the published layout. */
function render(layout: IslandLayout, revision: number): void {
  const seen = new Set<string>();
  for (const region of layout.interactiveRegions) {
    const { element, created } = node(region.id, 'hit', seen);
    if (created) listen(element, region.id);
    place(element, hitRect(region));
    place(element.firstElementChild as HTMLElement, { x: region.margin, y: region.margin, width: region.w, height: region.h });
  }
  if (layout.arcMenu) place(node('arc-zone', 'zone', seen).element, layout.arcMenu.rect);
  if (layout.arcMenu?.labelRect) {
    const label = node('arc-label', 'label', seen).element;
    place(label, layout.arcMenu.labelRect);
    label.textContent = `entry ${focus}`;
  }
  for (const [key, element] of nodes) {
    if (seen.has(key)) continue;
    element.remove();
    nodes.delete(key);
  }
  inspectDom(layout);
  if (!tauri) {
    wireError = wireEdgeError(layout, revision);
    domRevision = revision;
  }
}

function inspectDom(layout: IslandLayout) {
  // DOM placement error relative to the solver layout, in logical pixels.
  domError = Math.max(
    0,
    ...layout.interactiveRegions.map((region) => {
      const want = hitRect(region);
      const got = nodes.get(region.id)?.getBoundingClientRect();
      return got ? Math.max(Math.abs(got.x - want.x), Math.abs(got.y - want.y), Math.abs(got.width - want.width), Math.abs(got.height - want.height)) : Infinity;
    }),
  );
  if (!(domError <= 0.02)) throw new Error('layout/dom-drift');
}

const geometry: GeometryPort = {
  // Revoking the previous hit map is an ordinary part of a size change.
  // fail() handles a terminal rejection after the transaction has settled.
  clearPublication,
  async retire(host, session) {
    const current = () => issued?.hostInstanceId === host && issued.webviewSession === session;
    // begin_session revokes every earlier write under the native store lock,
    // then wakes the watcher. Never publish using this replacement session.
    const next = await getBootstrap(current);
    if (next === undefined && !current()) return;
    if (!next || next.hostInstanceId !== host || !Number.isSafeInteger(next.webviewSession)
      || next.webviewSession <= session) throw new Error('layout/invalid-bootstrap');
  },
  measure: webviewSession => invokeCommand('measure_interactive_geometry', { webviewSession }),
  write: request => invokeCommand('update_interactive_regions', request),
  async setSize(bounds, { webviewSession, geometryProof }) {
    await invokeCommand('resize_interactive_geometry', { webviewSession, geometryProof, height: bounds.height });
  },
  stage: render,
  verify(layout, request) {
    inspectDom(layout);
    acknowledgedWire = request;
    wireError = wireEdgeError(layout, request.revision);
    if (!(wireError <= 1e-6)) throw new Error('layout/wire-drift');
    domRevision = request.revision;
  },
};

const sync = new LayoutSync(
  {
    live,
    ...(tauri ? { geometry } : {}),
    async sendRegions(request, check) {
      if (tauri) throw new Error('layout/measurement-required');
      check();
      acknowledgedWire = request;
    },
    async setWindowBounds() {
      if (tauri) throw new Error('layout/measurement-required');
    },
  },
);

// Keep only known codes. An arbitrary slug or a message suffix may contain private data.
const failureCodes = new Set([
  'layout/client-bounds-mismatch', 'layout/origin-mismatch', 'layout/restore-drift',
  'layout/client-drift', 'layout/constraints-drift', 'layout/dom-drift', 'layout/dom-revision-mismatch',
  'layout/dpr-changed', 'layout/geometry-unavailable', 'layout/invalid-authority',
  'layout/invalid-bootstrap', 'layout/invalid-invalidation-scale', 'layout/invalid-measurement',
  'layout/invalid-reply', 'layout/measurement-required', 'layout/missing-ack',
  'layout/missing-bootstrap', 'layout/missing-geometry', 'layout/missing-revocation-error',
  'layout/native-authority-required', 'layout/no-targets', 'layout/reconcile-required',
  'layout/scale-or-generation-mismatch', 'layout/settled-in-transaction', 'layout/stale-authority',
  'layout/stale-geometry', 'layout/stale-transition', 'layout/unconfirmed', 'layout/wire-drift',
  'regions/stale-revision', 'regions/unsafe-revision', 'regions/revision-exhausted',
  'regions/invalid-dpi-scale', 'regions/too-many', 'regions/invalid-id', 'regions/duplicate-id',
  'regions/invalid-geometry', 'regions/stale-geometry', 'regions/stale-session',
  'regions/stale-document', 'regions/invalid-document', 'regions/session-exhausted',
  'ipc/rejected', 'layout/cleanup-failed', 'layout/failed',
]);

function failureStatus(error: unknown): string {
  if (error instanceof AggregateError) return 'ERR layout/cleanup-failed';
  let detail = error;
  if (typeof error === 'object' && error !== null) {
    if ('code' in error) detail = error.code;
    else if ('message' in error) detail = error.message;
  }
  if (typeof detail === 'string') {
    const [code] = detail.split(':', 1);
    if (code && failureCodes.has(code)) return `ERR ${code}`;
  }
  return 'ERR layout/failed';
}

async function fail(error: unknown): Promise<void> {
  const generation = activeGeneration;
  let outcome = failureStatus(error);
  clearPublication();
  if (tauri) {
    try { await sync.abort(error); } catch (failure) {
      if (!Object.is(failure, error)) outcome = failureStatus(failure);
    }
    if (generation !== activeGeneration) return;
  }
  status = outcome;
  updateStatus(nodes, notice, status, true);
  relabel();
  report('layout-error', null);
  sync.transition(++activeGeneration, null);
  bootstrap = undefined;
  geometryState = 'unavailable';
}

async function refreshConstraints(reason: string, afterLoss = false): Promise<void> {
  clearPublication();
  changeReason = reason;
  attempt = layoutAttempt();
  let generation = ++activeGeneration;
  bootstrap = undefined;
  geometryState = tauri ? 'unavailable' : 'available';
  try {
    sync.transition(generation, tauri ? null : 'browser');
    if (tauri) {
      // On native loss stop accepting input above, then give transient work-area
      // reads a moment to recover. A later transition supersedes this one.
      if (afterLoss) {
        await new Promise<void>(resolve => setTimeout(resolve, 100));
        if (generation !== activeGeneration) return;
      }
      // Only a DOM resize can be the echo of our in-flight size setter.
      // Native constraints and DPI changes must suspend the old session immediately.
      if (reason === 'resize') await sync.beforeBootstrap();
      if (generation !== activeGeneration) return;
      // Serialize session issuance, including calls whose replies will be discarded.
      const state = await getBootstrap(() => generation === activeGeneration);
      if (generation !== activeGeneration) return;
      if (!state || typeof state !== 'object') throw new Error('layout/invalid-bootstrap');
      generation = ++activeGeneration;
      sync.transition(generation, LayoutSync.fromBootstrap(state));
      bootstrap = state;
      geometryState = state.geometryState;
    }
    await apply(reason);
  } catch (error) {
    if (generation === activeGeneration) await fail(error);
  }
}

async function apply(reason = 'interaction', move = () => {}): Promise<void> {
  const generation = activeGeneration;
  if (tauri) clearPublication();
  ready = false;
  capture.reset();
  changeReason = reason;
  const current = layoutAttempt();
  let diagnostic: unknown;
  attempt = current;
  applying += 1;
  try {
    if (geometryState !== 'available') throw new Error('layout/geometry-unavailable');
    const scale = window.devicePixelRatio;
    const prepare = () => {
      const input = currentInput();
      const preview = computeIslandLayout(input).windowBounds;
      Object.assign(current, layoutAttempt(input), { requestedClientPx: { ...preview },
        clientBeforePx: current.clientBeforePx, clientAfterPx: current.clientAfterPx });
      return input;
    };
    if (tauri) {
      prepare(); // Record intent even on failure of the first measurement.
      await sync.invalidate(scale, () => { if (!capture.isQuarantined()) move(); return prepare(); },
        current, snapshot => { diagnostic = snapshot; });
    } else {
      move();
      await sync.request(prepare());
      if (generation !== activeGeneration) return;
      await sync.settle();
    }
    if (generation !== activeGeneration || current !== attempt) return;
    if (scale !== window.devicePixelRatio) throw new Error('layout/dpr-changed');
    const layout = sync.layout;
    if (!layout || acknowledgedWire?.revision !== sync.revision) throw new Error('layout/missing-ack');
    if (tauri) inspectDom(layout);
    else render(layout, sync.revision);
    if (domRevision !== sync.revision) throw new Error('layout/dom-revision-mismatch');
    appliedGeneration = generation;
    readyAt = performance.now();
    ready = true;
    status = '';
    relabel();
    report('layout-applied', null);
  } catch (error) {
    if (generation === activeGeneration && current === attempt) await fail(diagnostic ?? error);
  } finally {
    applying -= 1;
  }
}

function watchDpr(): void {
  const query = window.matchMedia(`(resolution: ${window.devicePixelRatio}dppx)`);
  query.addEventListener('change', () => { watchDpr(); void refreshConstraints('dpr'); }, { once: true });
}

async function start(): Promise<void> {
  if (tauri) {
    let listening = false;
    await deadline(() => listenEvent<number>('layout:constraints-changed', event => {
      if (!listening) return;
      const lost = event?.payload;
      if (!Number.isSafeInteger(lost) || lost < 0 || (lost !== 0 && lost !== bootstrap?.webviewSession)) return;
      void refreshConstraints('constraints', lost !== 0);
    }), performance.now() + 5000);
    listening = true;
  }
  window.addEventListener('resize', () => void refreshConstraints('resize'));
  watchDpr();
  await refreshConstraints('startup');
}

void start().catch(fail);
