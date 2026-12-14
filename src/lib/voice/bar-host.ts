import { listen } from '@tauri-apps/api/event';
import { computeIslandLayout, hitRect, type IslandLayout, type LayoutInput, type UpdateInteractiveRegionsRequest } from '../layout/compute-island-layout';
import { LAYOUT } from '../layout/layout-tokens';
import { LayoutSync, bootstrapQueue, canActivateLayout, createGestureCapture, deadline, gestureTypes, type GeometryPort } from '../layout/layout-sync.svelte';
import { awaitDocumentToken, invokeCommand, type BootstrapState, type PhysicalRect } from '../services/tauri-client';

export function barInput(workArea: PhysicalRect, client: PhysicalRect, scale: number): LayoutInput {
  if (!Number.isFinite(scale) || scale <= 0 || !Number.isSafeInteger(client.width) || !Number.isSafeInteger(client.height)) throw new Error('layout/invalid-measurement');
  const margin = Math.max(Math.round(LAYOUT.safeMargin * scale), Math.round(LAYOUT.gap * scale / 2));
  const bleed = Math.round(LAYOUT.bleed * scale);
  const height = client.height - margin - bleed;
  if (height < Math.round(18 * scale) || client.width < Math.round(240 * scale) || client.height > workArea.height) throw new Error('layout/no-targets');
  const input: LayoutInput = { workArea, dpiScale: scale, main: { width: 820, height: height / scale }, pills: [], alerts: [], constraints: { windowWidth: client.width / scale } };
  const solved = computeIslandLayout(input);
  const b = solved.windowBounds;
  if (b.x !== client.x || b.y !== client.y || b.width !== client.width || b.height !== client.height || solved.interactiveRegions.length !== 1 || solved.interactiveRegions[0]?.id !== 'main') throw new Error('layout/client-drift');
  return input;
}
export function cssBox(box: { x: number; y: number; width: number; height: number }) {
  const snap = (v: number) => Math.round(v * 64) / 64;
  const x = snap(box.x), y = snap(box.y);
  return { x, y, width: snap(box.x + box.width) - x, height: snap(box.y + box.height) - y };
}
export function inspectBar(node: HTMLElement, layout: IslandLayout, request: UpdateInteractiveRegionsRequest) {
  const r = layout.interactiveRegions[0]; const sent = request.regions[0];
  if (!r || !sent || r.id !== 'main' || sent.id !== 'main' || request.regions.length !== 1 || layout.interactiveRegions.length !== 1 || request.dpiScale !== layout.dpiScale) throw new Error('layout/wire-drift');
  const expected = hitRect(r); const actual = node.getBoundingClientRect(); const wire = hitRect(sent);
  const edges = (p: { x: number; y: number; width: number; height: number }) => [p.x, p.y, p.x + p.width, p.y + p.height];
  const dom = edges(actual); const payload = edges(wire);
  edges(expected).forEach((value, i) => {
    const d = dom[i]; const w = payload[i]; const grid = Math.round(value * layout.dpiScale);
    if (d === undefined || w === undefined || !(Math.abs(value - d) <= 0.02) || !(Math.abs(value * layout.dpiScale - grid) <= 1e-6) || !(Math.abs(w * layout.dpiScale - (grid - 0.5)) <= 1e-6)) throw new Error('layout/dom-drift');
  });
}
export function inspectTargets(node: HTMLElement, layout: IslandLayout) {
  const r = layout.interactiveRegions[0];
  if (!r || !node.isConnected) throw new Error('layout/no-targets');
  const { x, y, width, height } = hitRect(r);
  const d = 0.5 / layout.dpiScale;
  const xs = [x - d, x + d, x + width / 2, x + width - d, x + width + d];
  const ys = [y - d, y + d, y + height / 2, y + height - d, y + height + d];
  for (const a of xs) for (const b of ys) {
    const inside = a >= x && a < x + width && b >= y && b < y + height;
    if (node.contains(node.ownerDocument.elementFromPoint(a, b)) !== inside) throw new Error('layout/hit-drift');
  }
}
type Shutdown = { state: 'ui' | 'confirmed' | 'unknown'; primary: unknown; failure?: unknown };
export async function revokeBar(sync: Pick<LayoutSync, 'abort'>, primary: unknown): Promise<Shutdown> {
  try { await sync.abort(primary); }
  catch (failure) {
    try {
      if (Object.is(primary, failure) && !(failure instanceof AggregateError)
        && (failure as { code?: unknown } | null)?.code !== 'regions/stale-session'
        && !(failure instanceof Error && failure.message === 'layout/stale-authority')) return { state: 'confirmed', primary };
    } catch { /* status tidak terbaca */ }
    return { state: 'unknown', primary, failure };
  }
  return { state: 'unknown', primary };
}
export function attachBar(node: HTMLElement, native: boolean, publish: (ready: boolean, message: string) => void, interrupt: () => void) {
  let disposed = false;
  let paused = document.hidden;
  let folded = false;
  let ready = false;
  let generation = 0;
  let applied = -1;
  let domRevision = 0;
  let readyAt = Infinity;
  let bootstrap: BootstrapState | undefined;
  let issued: BootstrapState | undefined;
  let wire: UpdateInteractiveRegionsRequest | undefined;
  let unlisten: (() => void) | undefined;
  let dprQuery: MediaQueryList | undefined;
  let listening = !native;
  let registering = false, attempts = 0, pendingListeners = 0, cleanupFailed = false;
  let reconnect: ReturnType<typeof setTimeout> | undefined;
  function diagnostic(value: string) {
    if (node.dataset) node.dataset.layout = value;
  }
  let exposed = false;
  let epoch = 0;
  let closing: Promise<Shutdown> | undefined;
  let outcome: Shutdown | undefined;
  const warning = 'Input ditutup. Pencabutan native belum terkonfirmasi.';
  const controller = new AbortController();
  const capture = createGestureCapture();
  const getBootstrap = bootstrapQueue(awaitDocumentToken, async documentToken => {
    const state = await invokeCommand('get_bootstrap_state', { documentToken });
    if (!Number.isSafeInteger(state.webviewSession) || state.webviewSession <= 0 ||
      (issued && (state.hostInstanceId !== issued.hostInstanceId || state.webviewSession <= issued.webviewSession))) throw new Error('layout/invalid-bootstrap');
    issued = state; return state;
  });
  const live = () => ({ activeGeneration: generation, dpr: window.devicePixelRatio, nativeScaleFactor: native ? bootstrap?.nativeScaleFactor ?? null : window.devicePixelRatio });
  function clear() {
    ready = false; readyAt = Infinity; domRevision = 0; applied = -1; wire = undefined;
    capture.reset(); node.inert = true; node.style.pointerEvents = 'none';
    interrupt();
    if (!disposed) publish(false, outcome?.state === 'unknown' ? warning : 'Menyiapkan bilah');
  }
  function stage(layout: IslandLayout) {
    const r = layout.interactiveRegions[0];
    if (!r || r.id !== 'main' || layout.interactiveRegions.length !== 1 || disposed) throw new Error('layout/no-targets');
    const box = cssBox(hitRect(r));
    node.style.left = `${box.x}px`; node.style.top = `${box.y}px`;
    node.style.width = `${box.width}px`; node.style.height = `${box.height}px`;
  }
  const geometry: GeometryPort = {
    clearPublication: clear,
    measure: webviewSession => invokeCommand('measure_interactive_geometry', { webviewSession }),
    write(request) {
      if (request.regions.length) exposed = true;
      return invokeCommand('update_interactive_regions', request);
    },
    async setSize() { throw new Error('layout/client-drift'); },
    stage,
    verify(layout, request) { inspectBar(node, layout, request); wire = request; domRevision = request.revision; },
    async retire(host, session) {
      const current = () => issued?.hostInstanceId === host && issued.webviewSession === session;
      const replacement = await getBootstrap(current);
      if (replacement === undefined && !current()) return;
      if (!replacement || replacement.hostInstanceId !== host || !Number.isSafeInteger(replacement.webviewSession) || replacement.webviewSession <= session) throw new Error('layout/invalid-bootstrap');
    },
  };
  const sync = new LayoutSync({
    live, ...(native ? { geometry } : {}),
    async sendRegions(request, check) { if (native) throw new Error('layout/measurement-required'); check(); wire = request; },
    async setWindowBounds() { if (native) throw new Error('layout/measurement-required'); },
  });
  const can = () => !capture.isQuarantined() && layoutReady();
  function layoutReady() {
    return listening && !disposed && !paused && !document.hidden && !closing && ready && !!wire && wire.revision === domRevision && canActivateLayout(sync, { ...live(), ready, applying: 0, geometryState: native ? bootstrap?.geometryState ?? 'unavailable' : 'available', appliedGeneration: applied, domRevision });
  }
  function input() {
    const scale = window.devicePixelRatio;
    if (native) {
      if (!bootstrap?.workAreaPhysical || !bootstrap.clientBoundsPhysical || bootstrap.geometryState !== 'available') throw new Error('layout/missing-geometry');
      return barInput(bootstrap.workAreaPhysical, bootstrap.clientBoundsPhysical, scale);
    }
    const width = Math.round(window.innerWidth * scale);
    const height = Math.round(Math.max(64, window.innerHeight) * scale);
    const area = { x: 0, y: 0, width, height };
    return barInput(area, { ...area, height: Math.round(64 * scale) }, scale);
  }
  function close(primary: unknown) {
    ++epoch;
    clear();
    if (closing) return closing;
    const previous = outcome;
    const session = bootstrap;
    const work = native ? revokeBar(sync, primary) : Promise.resolve<Shutdown>({ state: 'ui', primary });
    closing = work.then(result => {
      outcome = previous?.state === 'unknown' && result.state === 'confirmed' ? previous : result;
      if (outcome.state === 'confirmed' && exposed && !session) outcome = { state: 'unknown', primary };
      if (outcome.state === 'confirmed' && !exposed) outcome = { state: 'ui', primary };
      if (outcome.state !== 'unknown') exposed = false;
      bootstrap = undefined;
      try { sync.transition(++generation, null); }
      catch (failure) { outcome = { state: 'unknown', primary, failure }; }
      closing = undefined;
      if (!disposed) publish(false, outcome.state === 'unknown' ? warning : outcome.state === 'confirmed'
        ? 'Input ditutup. Pencabutan dikonfirmasi R7.' : 'Input ditutup. Geometri belum tersedia.');
      return outcome;
    });
    return closing;
  }
  async function refresh(retry = true) {
    if (disposed || paused || folded || document.hidden) return;
    if (!listening) { await register(); return; }
    diagnostic('pending');
    const attempt = ++epoch;
    clear();
    if (closing) await closing;
    if (attempt !== epoch || disposed || paused || document.hidden) return;
    bootstrap = undefined;
    let g = ++generation;
    const current = (id: number) => attempt === epoch && !disposed && !paused && !document.hidden && generation === id;
    try {
      sync.transition(g, native ? null : 'browser');
      if (native) {
        await sync.beforeBootstrap();
        if (!current(g)) return;
        const state = await getBootstrap(() => current(g));
        if (!current(g)) return;
        if (!state) throw new Error('layout/missing-bootstrap');
        g = ++generation; sync.transition(g, LayoutSync.fromBootstrap(state)); bootstrap = state;
        if (state.geometryState !== 'available') throw new Error('layout/geometry-unavailable');
      }
      const scale = window.devicePixelRatio;
      if (native) await sync.invalidate(scale, input);
      else { await sync.request(input()); if (!current(g)) return; await sync.settle(); }
      if (!current(g)) return;
      const layout = sync.layout;
      const acknowledged = wire as UpdateInteractiveRegionsRequest | undefined;
      if (!layout || !acknowledged || acknowledged.revision !== sync.revision || window.devicePixelRatio !== scale) throw new Error('layout/missing-ack');
      if (!native) { stage(layout); domRevision = acknowledged.revision; }
      inspectBar(node, layout, acknowledged);
      if (domRevision !== sync.revision) throw new Error('layout/dom-revision-mismatch');
      applied = g; readyAt = performance.now(); ready = true;
      if (!layoutReady()) throw new Error('layout/unconfirmed');
      node.inert = false; node.style.pointerEvents = 'auto';
      inspectTargets(node, layout);
      diagnostic('ready'); outcome = undefined; publish(true, '');
    } catch (error) {
      if (!current(g)) return;
      const reason = error instanceof Error ? error.message : '';
      diagnostic(['layout/hit-drift','layout/dom-drift','layout/wire-drift','layout/missing-ack','layout/dom-revision-mismatch','layout/unconfirmed','layout/client-drift','layout/no-targets'].includes(reason) ? reason : 'layout/failed');
      const pending = close(error);
      const stamp = epoch;
      await pending;
      if (native && retry && stamp === epoch && !disposed && !paused && !document.hidden) await refresh(false);
    }
  }
  function suspend() {
    if (paused && !ready) return;
    paused = true;
    diagnostic('suspended');
    void close(new Error('layout/suspended'));
  }
  function resume() {
    if (disposed || document.hidden || !paused) return;
    paused = false; void refresh();
  }
  function watchDpr() {
    dprQuery?.removeEventListener('change', dprChanged);
    dprQuery = window.matchMedia(`(resolution: ${window.devicePixelRatio}dppx)`);
    dprQuery.addEventListener('change', dprChanged, { once: true });
  }
  function dprChanged() { if (!disposed) { watchDpr(); void refresh(); } }
  const signal = controller.signal;
  let lastDown = -Infinity;
  for (const type of gestureTypes) window.addEventListener(type, event => {
    if (event.type === 'pointercancel') interrupt();
    if (!event.isTrusted) { event.preventDefault(); event.stopImmediatePropagation(); return; }
    const before = capture.isQuarantined();
    capture.handle(event, layoutReady(), readyAt, generation);
    if (!native && node.dataset && ['pointerdown','pointerup','click'].includes(event.type)) {
      if (event.type === 'pointerdown') lastDown = event.timeStamp;
      const timing = event.timeStamp <= readyAt ? 'early' : event.type === 'pointerup' && event.timeStamp === lastDown ? 'tie' : 'other';
      const entry = [event.type, event.cancelBubble ? 'blocked' : 'passed', timing, capture.isQuarantined() ? 'quarantine' : 'normal'].join('/');
      node.dataset.gesture = [...(node.dataset.gesture || '').split(' ').filter(Boolean), entry].slice(-3).join(' ');
    }
    if (!before && capture.isQuarantined()) interrupt();
  }, { capture: true, passive: false, signal });
  window.addEventListener('resize', () => void refresh(), { signal });
  window.addEventListener('blur', () => { capture.reset(); interrupt(); }, { signal });
  window.addEventListener('pagehide', suspend, { signal });
  window.addEventListener('pageshow', resume, { signal });
  document.addEventListener('visibilitychange', () => { if (document.hidden) suspend(); else resume(); }, { signal });
  watchDpr(); clear();
  async function discard(off: () => void) {
    try { await off(); } catch { cleanupFailed = true; }
  }
  function eligible() {
    return native && !cleanupFailed && !listening && !registering && pendingListeners === 0 && !disposed && !paused && !document.hidden && reconnect === undefined && attempts < 3;
  }
  function retryListener() {
    if (!eligible()) return;
    reconnect = setTimeout(() => {
      reconnect = undefined;
      void refresh();
    }, 250 * attempts);
  }
  async function register(): Promise<void> {
    if (!eligible()) return;
    registering = true;
    const id = ++attempts;
    let abandoned = false;
    let remove: (() => void) | undefined;
    diagnostic('listener-pending');
    try {
      await deadline(async () => {
        pendingListeners++;
        try {
          const off = await listen<number>('layout:constraints-changed', event => {
            if (abandoned || id !== attempts || !listening || disposed) return;
            const v = event.payload;
            if (Number.isSafeInteger(v) && v >= 0 && (v === 0 || v === issued?.webviewSession)) void refresh();
          });
          if (abandoned || disposed) await discard(off);
          else remove = off;
        } finally {
          pendingListeners--;
          if (abandoned) retryListener();
        }
      });
      if (!remove || disposed) throw new Error('layout/listener');
      unlisten = remove;
      listening = true;
    } catch {
      abandoned = true;
      if (remove) await discard(remove);
      if (disposed) return;
      diagnostic('listener-failed');
      publish(false, 'Bilah pasif. Listener native tidak tersedia.');
      return;
    } finally {
      registering = false;
      if (abandoned) retryListener();
    }
    await refresh();
  }
  void refresh();
  let teardown: Promise<Shutdown> | undefined;
  async function shutdown(): Promise<Shutdown> {
    clearTimeout(reconnect);
    const registered = listening && pendingListeners === 0 && !cleanupFailed;
    disposed = true; paused = true; listening = false;
    const primary = new Error('layout/disposed');
    const remove = unlisten; unlisten = undefined;
    const [region, ...cleanups] = await Promise.allSettled([
      (async () => close(primary))(),
      (async () => controller.abort())(),
      (async () => dprQuery?.removeEventListener('change', dprChanged))(),
      (async () => remove?.())()
    ] as const);
    const failed = cleanups.find(r => r.status === 'rejected');
    if (region.status === 'rejected') return outcome = { state: 'unknown', primary, failure: region.reason };
    if (!registered || failed) return outcome = { state: 'unknown', primary: region.value, failure: failed?.status === 'rejected' ? failed.reason : 'listener' };
    return region.value;
  }
  return {
    can,
    fold(next: boolean) {
      if (folded === next || disposed || !native) return;
      folded = next;
      // Retire the native hit rectangle as well as the visible rail.
      if (next) void close(new Error('layout/idle'));
      else void refresh();
    },
    get shutdown() { return outcome; },
    dispose() { return teardown ??= shutdown(); },
  };
}
