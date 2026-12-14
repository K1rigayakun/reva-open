import type { Rect } from '../motion/motion-controller.svelte';
import type { BootstrapState, FencedRegionsRequest, GeometryReading } from '../services/tauri-client';
import { computeIslandLayout, layoutRect, toRegionRequest, type IslandLayout, type LayoutInput, type UpdateInteractiveRegionsRequest } from './compute-island-layout';

type LiveScale = { activeGeneration: number; dpr: number; nativeScaleFactor: number | null };
const aligned = (dpiScale: number, nativeScaleFactor: number | null) =>
  nativeScaleFactor !== null && nativeScaleFactor > 0 && dpiScale > 0
  && Math.abs(dpiScale - nativeScaleFactor) <= 1e-6;

type ResizeGuard = (() => void) & { refused?: boolean; target?: Rect };

export function markPreMutationError<T>(guard: ResizeGuard, error: T): T {
  guard.refused = true;
  return error;
}

export interface GeometryPort {
  measure(session: number): Promise<GeometryReading>;
  write(request: FencedRegionsRequest): Promise<null>;
  setSize(bounds: Rect, measurement: GeometryReading): Promise<void>;
  stage(layout: IslandLayout, revision: number): void;
  verify(layout: IslandLayout, request: UpdateInteractiveRegionsRequest): void;
  /** Fence the failed session without depending on a working geometry read. */
  retire(host: string, session: number): Promise<void>;
  clearPublication(): void;
}

class LayoutTimeout extends Error {
  constructor() { super('layout/unconfirmed'); }
}

export async function deadline<T>(start: () => Promise<T>, end = performance.now() + 5000): Promise<T> {
  const left = end - performance.now();
  if (left <= 0) throw new LayoutTimeout();
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    const result = await Promise.race([start(), new Promise<never>((_, reject) => {
      timer = setTimeout(() => reject(new LayoutTimeout()), Math.ceil(left));
    })]);
    if (performance.now() >= end) throw new LayoutTimeout();
    return result;
  } finally {
    clearTimeout(timer);
  }
}

export function bootstrapQueue(token: () => Promise<string>, issue: (value: string) => Promise<BootstrapState>) {
  let bootstrapTail = Promise.resolve();
  let issuing = false;
  return (current: () => boolean) => {
    const pending = bootstrapTail.then(async () => {
      if (!current()) return;
      if (issuing) throw new Error('layout/reconcile-required');
      const end = performance.now() + 5000;
      const value = await deadline(token, end);
      if (!current()) return;
      return deadline(() => {
        issuing = true;
        return (async () => {
          try { return await issue(value); }
          finally { issuing = false; }
        })();
      }, end);
    });
    bootstrapTail = pending.then(() => {}, () => {});
    return pending;
  };
}

const u64 = (s: unknown): s is string => typeof s === 'string' && /^(0|[1-9]\d{0,19})$/.test(s)
  && BigInt(s) <= BigInt('18446744073709551615');
// Each observation owns a decision, even when the port reuses a cause.
class Failure {
  readonly #original: unknown;
  readonly hasCode: boolean;
  readonly code: string | undefined;
  readonly internal: string | undefined;
  readonly diagnostic: unknown;

  private constructor(error: unknown) {
    this.#original = error;
    const object = error !== null && (typeof error === 'object' || typeof error === 'function');
    let coded = false;
    try {
      coded = object && 'code' in error;
      const value = coded ? (error as { code: unknown }).code
        : object && 'message' in error ? error.message : error;
      const text = typeof value === 'string' ? value : undefined;
      this.code = coded ? text : undefined;
      this.internal = !coded && error instanceof Error ? text : undefined;
      this.diagnostic = Object.freeze(error instanceof AggregateError ? new AggregateError([])
        : coded ? { code: text } : this.internal !== undefined ? new Error(text) : { message: text });
    } catch {
      // Inaccessible fields cannot prove drift or loss of authority.
      this.diagnostic = Object.freeze({});
    }
    this.hasCode = coded;
    Object.freeze(this);
  }

  get original() { return this.#original; }

  static capture(error: unknown): Failure {
    if (typeof error === 'object' && error !== null && #original in error) return error;
    return new Failure(error);
  }
}

type Risk = {
  active: boolean; uncertain: boolean; started: boolean;
  lastAttempt?: bigint;
  revocationError?: unknown;
  staleSession?: Failure;
  foreignAuthority?: Failure;
  pendingEmpty?: { reading: GeometryReading; revision: number } | undefined;
};

const isExposed = (risk: Risk) => risk.active || risk.started || risk.uncertain || !!risk.pendingEmpty;

function observeFailure(error: unknown, risk?: Risk): Failure {
  const failure = Failure.capture(error);
  if (risk && failure.code === 'regions/stale-session') risk.staleSession ??= failure;
  if (risk && isExposed(risk) && failure.internal === 'layout/stale-authority')
    risk.foreignAuthority ??= failure;
  return failure;
}

function guarded<T>(risk: Risk, action: () => T): T {
  try { return action(); } catch (error) { throw observeFailure(error, risk); }
}

function assertRiskAuthority(risk: Risk): void {
  if (risk.staleSession) throw risk.staleSession;
  if (risk.foreignAuthority) throw risk.foreignAuthority;
}

function assertFreshAttempt(reading: GeometryReading, risk: Risk, message = 'layout/invalid-measurement'): void {
  if (BigInt(reading.measurementAttempt) !== risk.lastAttempt) throw new Error(message);
}

function observePromise<T>(start: () => Promise<T>, onResolve: (v: T) => T,
  risk?: Risk): Promise<T> {
  const reject = (error: unknown): never => { throw observeFailure(error, risk); };
  let observed: Promise<T>;
  try {
    observed = start().then(value => {
      try { return onResolve(value); } catch (error) { return reject(error); }
    }, reject);
  } catch (error) { return reject(error); }
  // Keep observing the original Risk even when the timer wins.
  observed.catch(() => {});
  return observed;
}

type MeasurementIdentity = Pick<GeometryReading, 'hostInstanceId' | 'webviewSession'>;

function validIdentity(v: unknown): v is MeasurementIdentity {
  return v !== null && typeof v === 'object' && !Array.isArray(v)
    && 'hostInstanceId' in v && typeof v.hostInstanceId === 'string' && v.hostInstanceId.length > 0
    && 'webviewSession' in v && typeof v.webviewSession === 'number'
    && Number.isSafeInteger(v.webviewSession) && v.webviewSession >= 1;
}

const sameAuthority = (m: MeasurementIdentity, authority: Authority) =>
  m.hostInstanceId === authority.hostInstanceId && m.webviewSession === authority.webviewSession;

function validPayload(m: MeasurementIdentity & Partial<GeometryReading>): m is GeometryReading {
  const e = m.effective;
  return typeof m.nativeScaleFactor === 'number' && Number.isFinite(m.nativeScaleFactor) && m.nativeScaleFactor > 0
    && validRect(m.clientBoundsPhysical ?? null)
    && (m.workAreaPhysical === null || validRect(m.workAreaPhysical ?? null))
    && typeof m.geometryProof === 'string' && m.geometryProof.length > 0 && m.geometryProof.length <= 95
    && u64(m.geometryGeneration) && u64(m.measurementAttempt)
    && (e === null || (typeof e === 'object' && !Array.isArray(e)
      && u64(e.committedAttempt) && Number.isSafeInteger(e.revision) && e.revision >= 0
      && typeof e.empty === 'boolean' && typeof e.passive === 'boolean'));
}

function observeValidSameAuthority(v: unknown, authority: Authority, risk: Risk): { prev: bigint; attempt: bigint } | undefined {
  if (!validIdentity(v) || !sameAuthority(v, authority) || !validPayload(v)) return;
  const prev = risk.lastAttempt ?? BigInt(0);
  const attempt = BigInt(v.measurementAttempt);
  if (attempt > prev) risk.lastAttempt = attempt;
  return { prev, attempt };
}

function confirm(before: GeometryReading, after: GeometryReading, revision: number, empty: boolean) {
  const ack = after.effective;
  if (before.geometryGeneration !== after.geometryGeneration
    || before.nativeScaleFactor !== after.nativeScaleFactor
    || !same(before.clientBoundsPhysical, after.clientBoundsPhysical)
    || (before.workAreaPhysical === null ? after.workAreaPhysical !== null
      : !after.workAreaPhysical || !same(before.workAreaPhysical, after.workAreaPhysical)))
    throw new Error('layout/stale-geometry');
  if (ack === null) return false;
  if (!ack || ack.revision !== revision || ack.committedAttempt !== before.measurementAttempt
    || ack.empty !== empty || typeof ack.passive !== 'boolean' || (empty && !ack.passive))
    throw new Error('layout/unconfirmed');
  return true;
}

type Samples = Pick<ReturnType<typeof layoutAttempt>, 'clientBeforePx' | 'clientAfterPx'>;

// Cleanup uses the old session with fresh geometry, independent of a stale UI scale.
async function measured(port: GeometryPort, authority: Authority, dpiScale: number,
  check: () => void, next: (active?: boolean) => number, end: number, risk: Risk,
  plan?: { input: (() => LayoutInput) | undefined; resize(target: Rect, measurement: GeometryReading): Promise<void>; samples: Samples | undefined }) {
  const pending = !plan && !risk.uncertain ? risk.pendingEmpty : undefined;
  async function read(limit = end) {
    assertRiskAuthority(risk);
    check();
    if (plan?.samples) plan.samples.clientAfterPx = null;
    let accepted: ReturnType<typeof observeValidSameAuthority>;
    const m = await deadline(() => observePromise(() => port.measure(authority.webviewSession), v => {
      // Reject before the post-race clock check, even with an invalid proof.
      if (validIdentity(v) && !sameAuthority(v, authority)) {
        throw new Error('layout/stale-authority');
      }
      accepted = observeValidSameAuthority(v, authority, risk);
      return v;
    }, risk), limit);
    // Give queued observers of timed-out reads one turn before cleanup validates its evidence.
    if (!plan) await Promise.resolve();
    assertRiskAuthority(risk);
    if (!plan && performance.now() >= limit) throw new LayoutTimeout();
    if (!validIdentity(m)) throw new Error('layout/invalid-measurement');
    if (!sameAuthority(m, authority)) throw new Error('layout/stale-authority');
    if (!validPayload(m)) throw new Error('layout/invalid-measurement');
    check();
    if (!accepted || accepted.attempt <= accepted.prev || accepted.attempt !== risk.lastAttempt)
      throw new Error('layout/invalid-measurement');
    if (plan && (!aligned(dpiScale, m.nativeScaleFactor) || !m.workAreaPhysical
      || !authority.workAreaPhysical || !same(m.workAreaPhysical, authority.workAreaPhysical)))
      throw new Error('layout/stale-geometry');
    // Only the live transaction owns samples. Revocation never receives a plan.
    if (plan?.samples) {
      const { x, y, width, height } = m.clientBoundsPhysical;
      const rect = { x, y, width, height };
      plan.samples.clientBeforePx ??= rect;
      plan.samples.clientAfterPx = rect;
    }
    return m;
  }
  async function awaitReceipt(m: GeometryReading, revision: number, empty: boolean) {
    const limit = Math.min(end, performance.now() + 500);
    for (;;) {
      let after: GeometryReading;
      try {
        after = await read(limit);
      } catch (error) {
        const failure = Failure.capture(error);
        if (failure.code === 'regions/stale-session' || failure.internal === 'layout/stale-authority') throw failure;
        assertRiskAuthority(risk);
        check();
        if (performance.now() >= limit) throw new LayoutTimeout();
        if (failure.code === 'regions/stale-geometry' || failure.internal === 'layout/stale-geometry')
          throw new Error('layout/stale-geometry');
        throw new Error('layout/unconfirmed');
      }
      assertRiskAuthority(risk);
      check();
      assertFreshAttempt(after, risk, 'layout/unconfirmed');
      if (performance.now() >= limit) throw new LayoutTimeout();
      if (confirm(m, after, revision, empty)) return after;
      await deadline(() => new Promise<void>(resolve => setTimeout(resolve, 20)), limit);
      assertRiskAuthority(risk);
    }
  }
  async function publish(m: GeometryReading, prepare: () => UpdateInteractiveRegionsRequest) {
    assertRiskAuthority(risk);
    check();
    assertFreshAttempt(m, risk);
    let request!: UpdateInteractiveRegionsRequest;
    let reply: null;
    try {
      reply = await deadline(() => {
        request = prepare();
        risk.uncertain = true;
        return observePromise(
          () => port.write({ ...request, webviewSession: m.webviewSession, geometryProof: m.geometryProof }),
          r => r, risk);
      }, end);
      assertRiskAuthority(risk);
    } catch (error) {
      const failure = Failure.capture(error);
      if (failure.code === 'regions/invalid-geometry' || failure.code === 'regions/stale-geometry')
        risk.uncertain = false;
      throw failure;
    }
    if (reply !== null) throw new Error('layout/invalid-reply');
    const empty = !request.regions.length;
    risk.uncertain = false;
    if (empty) risk.pendingEmpty = { reading: m, revision: request.revision };
    else risk.active = true;
    check();
    const after = await awaitReceipt(m, request.revision, empty);
    if (empty) passive();
    return { current: after, revision: request.revision };
  }
  function passive() {
    risk.active = false;
    risk.started = false;
    risk.pendingEmpty = undefined;
  }
  async function clear(m: GeometryReading) {
    // Allocate only once the write can start, including after a timed-out read.
    const { current, revision } = await publish(m, () => {
      assertRiskAuthority(risk);
      check();
      assertFreshAttempt(m, risk);
      if (performance.now() >= end) throw new LayoutTimeout();
      return { revision: next(), dpiScale: m.nativeScaleFactor, regions: [] };
    });
    return { m, current, revision };
  }
  if (pending) {
    try {
      await awaitReceipt(pending.reading, pending.revision, true);
      passive();
      return { revision: pending.revision, layout: undefined };
    } catch (error) {
      const failure = Failure.capture(error);
      if (failure.internal !== 'layout/stale-geometry') throw failure;
      // Only drift permits a fresh proof and a new empty revision.
    }
  }
  let pass = await clear(await read());
  check();
  if (!plan?.input) return { revision: pass.revision, layout: undefined };
  const source = guarded(risk, plan.input);
  const solve = () => {
    check();
    if (source.dpiScale !== dpiScale || !authority.workAreaPhysical || !same(source.workArea, authority.workAreaPhysical))
      throw new Error('layout/constraints-drift');
    return computeIslandLayout(source);
  };
  const prior = pass.current.clientBoundsPhysical;
  const target = solve().windowBounds;
  if (!same(prior, target)) {
    if (pass.revision === Number.MAX_SAFE_INTEGER) throw new Error('regions/revision-exhausted');
    const now = await awaitReceipt(pass.m, pass.revision, true);
    check();
    const c = now.clientBoundsPhysical;
    if (c.x !== target.x || c.y !== target.y || c.width !== target.width) throw new Error('layout/client-drift');
    risk.started = true;
    if (plan.samples) plan.samples.clientAfterPx = null;
    await plan.resize(target, now);
    const actual = await read();
    check();
    if (!same(actual.clientBoundsPhysical, target)) throw new Error('layout/client-drift');
    pass = await clear(actual);
  }
  const layout = solve();
  if (!same(pass.current.clientBoundsPhysical, layout.windowBounds)) throw new Error('layout/client-drift');
  assertRiskAuthority(risk);
  assertFreshAttempt(pass.current, risk);
  const revision = next(true);
  const request = toRegionRequest(layout, revision);
  if (!request.regions.length) throw new Error('layout/no-targets');
  guarded(risk, () => port.stage(layout, revision));
  await publish(pass.current, () => request);
  check();
  guarded(risk, () => port.verify(layout, request));
  check();
  return { revision, layout };
}

/** Native effects of a layout change. Injected so the sync runs without Tauri. */
export interface LayoutHost {
  geometry?: GeometryPort;
  /**
   * `invoke('update_interactive_regions', { webviewSession, ...request })` with the session of this
   * document's latest `get_bootstrap_state({ documentToken })` (D-090). Must reject when native refuses
   * the snapshot.
   */
  sendRegions(request: UpdateInteractiveRegionsRequest, check: () => void): Promise<void>;
  /** Call check again immediately before each physical effect after any await. */
  live?(): LiveScale;
  getWindowBounds?(requested: Rect): Promise<Rect>;
  /** Resolve only once the requested physical client bounds are applied. Reject unsupported bounds. */
  setWindowBounds(bounds: Rect, check: ResizeGuard): Promise<void>;
  /** Runs after native acknowledgement and must succeed before publication. */
  applied?(layout: IslandLayout, revision: number): void | Promise<void>;
}

const fits = (client: Rect, layout: Rect) =>
  client.x === layout.x && client.y === layout.y && client.width >= layout.width && client.height >= layout.height;
const same = (a: Rect, b: Rect) => fits(a, b) && a.width === b.width && a.height === b.height;
const validRect = (r: Rect | null) => !!r && typeof r === 'object' && !Array.isArray(r)
  && Object.keys(r).length === 4 && ['x', 'y', 'width', 'height'].every(k => Object.prototype.hasOwnProperty.call(r, k))
  && [r.x, r.y].every(v => Number.isInteger(v) && v >= -2147483648 && v <= 2147483647)
  && [r.width, r.height].every(v => Number.isInteger(v) && v > 0 && v <= 4294967295);
type Authority = Omit<BootstrapState, 'geometryState'> & { geometryState: 'ready' | 'unavailable' };

function geometryCount(s: BootstrapState | Authority) {
  return Number(s.clientBoundsPhysical !== null) + Number(s.workAreaPhysical !== null)
    + Number(s.nativeScaleFactor !== null);
}

function validateAuthority(s: Authority, prior?: Authority) {
  if (!s || typeof s !== 'object' || Array.isArray(s)
    || typeof s.appVersion !== 'string' || !s.appVersion
    || typeof s.hostInstanceId !== 'string' || !s.hostInstanceId.length
    || !Number.isSafeInteger(s.webviewSession) || s.webviewSession < 1
    || !Number.isSafeInteger(s.constraintsRevision) || s.constraintsRevision < 0
    || !Number.isSafeInteger(s.regionRevision) || s.regionRevision < 0
    || !Number.isSafeInteger(s.preferredWidthLogical) || s.preferredWidthLogical <= 0
    || (s.geometryState !== 'ready' && s.geometryState !== 'unavailable')
    || (s.clientBoundsPhysical !== null && !validRect(s.clientBoundsPhysical))
    || (s.workAreaPhysical !== null && !validRect(s.workAreaPhysical))
    || (s.nativeScaleFactor !== null && (!Number.isFinite(s.nativeScaleFactor) || s.nativeScaleFactor <= 0))
    || (prior && prior.hostInstanceId === s.hostInstanceId && (s.webviewSession < prior.webviewSession
      || s.constraintsRevision < prior.constraintsRevision || s.regionRevision < prior.regionRevision)))
    throw new Error('layout/invalid-authority');
  const present = geometryCount(s);
  if (s.geometryState === 'ready' ? present !== 3 : present === 3)
    throw new Error('layout/invalid-authority');
}

type RequestBatch = { input: LayoutInput; completion: Promise<void> };

/**
 * Publishes the UI layout after native acknowledges a whole snapshot. Native may already be
 * on the new revision during IPC, and the DOM may commit after publication.
 * Snapshot sends, window changes and settle operations share one queue.
 */
export class LayoutSync {
  readonly #host: LayoutHost;
  #layout = $state.raw<IslandLayout>();
  #revision: number;
  #attemptedRevision: number;
  #key = '';
  #blocked = false;
  #resizing = false;
  #transitionGeneration = 0;
  #available = true; // Standalone callers use generation zero.
  #authority: Authority | undefined;
  #candidate: IslandLayout | undefined;
  #pending: RequestBatch | undefined;
  /** Last observed or successfully applied client bounds. */
  #window: Rect | undefined;
  #risk: Risk = { active: false, started: false, uncertain: false };
  #end = Infinity;
  #tail: Promise<void> = Promise.resolve();

  /**
   * `initialRevision` must not be below the revision native already holds, or every snapshot is
   * rejected as stale. Native callers bind each bootstrap via transition().
   */
  constructor(host: LayoutHost, initialRevision = 0) {
    this.#host = host;
    this.#revision = initialRevision;
    this.#attemptedRevision = initialRevision;
  }

  // Native IPC distinguishes partial reads for telemetry. Neither failure state can activate.
  static fromBootstrap(state: BootstrapState): Authority {
    if (state && typeof state === 'object' && !Array.isArray(state)) {
      const present = geometryCount(state);
      if (state.geometryState === 'available' && present === 3) return { ...state, geometryState: 'ready' };
      if ((state.geometryState === 'degraded' && (present === 1 || present === 2))
        || (state.geometryState === 'unavailable' && present === 0))
        return { ...state, geometryState: 'unavailable' };
    }
    throw new Error('layout/invalid-authority');
  }

  /** Suspend with null before IPC. Each new snapshot owns a fresh generation, even for identical pixels. */
  transition(transitionGeneration: number, state: Authority | null | 'browser'): void {
    if (!Number.isSafeInteger(transitionGeneration) || transitionGeneration <= this.#transitionGeneration) {
      throw new Error('layout/stale-transition');
    }
    if (state !== null && state !== 'browser') validateAuthority(state, this.#authority);
    if (state === 'browser' && this.#authority) throw new Error('layout/native-authority-required');
    this.#transitionGeneration = transitionGeneration;
    this.#pending = undefined;
    this.#window = undefined;
    this.#clear();
    this.#available = false;
    if (state === null) return;
    if (state === 'browser') {
      this.#available = true;
      return;
    }
    const { hostInstanceId, webviewSession, regionRevision } = state;
    const prior = this.#authority;
    const sameHost = prior && prior.hostInstanceId === hostInstanceId;
    if (!prior || !sameHost || webviewSession > prior.webviewSession) {
      this.#blocked = false;
      this.#risk = { active: false, started: false, uncertain: false };
    }
    this.#authority = { ...state, workAreaPhysical: state.workAreaPhysical && { ...state.workAreaPhysical } };
    this.#attemptedRevision = sameHost ? Math.max(this.#attemptedRevision, regionRevision) : regionRevision;
    const { geometryState, workAreaPhysical, clientBoundsPhysical, nativeScaleFactor } = state;
    this.#available = geometryState === 'ready' && workAreaPhysical !== null
      && clientBoundsPhysical !== null && nativeScaleFactor !== null;
    if (this.#available && clientBoundsPhysical) this.#window = { ...clientBoundsPhysical };
  }

  #clear(): void {
    this.#key = '';
    this.#candidate = undefined;
    this.#layout = undefined;
    this.#revision = 0;
  }

  matches(generation: number, dpiScale: number): boolean {
    return this.#available && generation === this.#transitionGeneration
      && (!this.#authority || aligned(dpiScale, this.#authority.nativeScaleFactor));
  }

  #check(generation: number, dpiScale: number): void {
    if (generation !== this.#transitionGeneration) throw new Error('layout/stale-transition');
    if (performance.now() >= this.#end) throw new LayoutTimeout();
    if (!this.#available) throw new Error('layout/geometry-unavailable');
    const live = this.#host.live?.();
    if (!this.matches(generation, dpiScale) || (live && (live.activeGeneration !== generation
      || live.dpr !== dpiScale || !aligned(live.dpr, live.nativeScaleFactor)))) {
      this.#clear();
      throw new Error('layout/scale-or-generation-mismatch');
    }
  }

  /** Reactive. The accepted layout; undefined until the first snapshot went through. */
  get layout(): IslandLayout | undefined {
    return this.#layout;
  }

  /** Revision of the published layout, or the initial seed before the first acceptance. */
  get revision(): number {
    return this.#revision;
  }

  /** For `MotionControllerOptions.rectOf`. Undefined for a target the accepted layout does not hold. */
  rectOf = (id: string): Rect | undefined => {
    const layout = this.#candidate ?? this.#layout;
    return layout && layoutRect(layout, id);
  };

  /**
   * Pending inputs are superseded by the newest input in their batch. All callers in that
   * batch share its acceptance or rejection. A batch already running keeps its own result.
   * An identical layout reuses its accepted revision once the client bounds fit.
   */
  request(input: LayoutInput): Promise<void> {
    if (this.#host.geometry) return this.invalidate(input.dpiScale, () => input);
    if (this.#pending) {
      this.#pending.input = input;
      return this.#pending.completion;
    }
    const generation = this.#transitionGeneration;
    const batch: RequestBatch = {
      input,
      completion: this.#enqueue(() => {
        if (this.#pending === batch) this.#pending = undefined;
        return this.#apply(batch.input, generation);
      }),
    };
    this.#pending = batch;
    return batch.completion;
  }

  #next(active = false): number {
    if (active && !Number.isSafeInteger(this.#attemptedRevision + 2)) throw new Error('regions/revision-exhausted');
    if (!Number.isSafeInteger(this.#attemptedRevision + 1)) throw new Error('regions/revision-exhausted');
    return ++this.#attemptedRevision;
  }

  async #revokeNative(failure: Failure, risk: Risk): Promise<never> {
    let primary = failure.original;
    const port = this.#host.geometry;
    const authority = this.#authority;
    if (!port || !authority || risk !== this.#risk) throw primary;
    if (this.#blocked) {
      if (risk.revocationError !== undefined)
        throw new AggregateError([primary, risk.revocationError], 'Native revocation failed');
      throw primary;
    }
    const sessionLost = (reason: Failure) => reason.code === 'regions/stale-session' || !!risk.staleSession;
    const clearExposure = () => {
      risk.active = false;
      risk.uncertain = false;
      risk.started = false;
      risk.pendingEmpty = undefined;
    };
    if (sessionLost(failure)) {
      this.#blocked = true;
      this.#clear();
      clearExposure();
      try { port.clearPublication(); } catch (ui) {
        throw new AggregateError([primary, ui], 'UI cleanup failed');
      }
      throw primary;
    }
    const exposed = isExposed(risk);
    const foreign = failure.internal === 'layout/stale-authority';
    if (foreign && !exposed) throw primary;
    this.#blocked = true;
    this.#clear();
    if (foreign || (exposed && risk.foreignAuthority)) {
      risk.revocationError = foreign ? primary : risk.foreignAuthority?.original;
      const failure = new AggregateError([primary, risk.revocationError], 'Native revocation failed');
      try { port.clearPublication(); } catch (cause) { Object.assign(failure, { cause }); }
      throw failure;
    }
    try { port.clearPublication(); } catch (ui) {
      primary = new AggregateError([primary, ui], 'UI cleanup failed');
    }
    if (exposed) {
      const check = () => {
        if (risk !== this.#risk) throw { code: 'regions/stale-session' };
      };
      try {
        await measured(port, authority, 0, check, () => { check(); return this.#next(); }, performance.now() + 1500, risk);
      } catch (error) {
        const cleanup = Failure.capture(error);
        const revocationError = cleanup.original;
        if (sessionLost(cleanup)) {
          clearExposure();
        } else {
          risk.revocationError = revocationError === undefined ? new Error('layout/missing-revocation-error') : revocationError;
          const failed = new AggregateError([primary, risk.revocationError], 'Native revocation failed');
          // No stale proof and no further writes. The document bootstrap queue
          // atomically retires the session even when measurement cannot reply.
          if (risk === this.#risk && !risk.foreignAuthority && !risk.staleSession) {
            try {
              await deadline(() => port.retire(authority.hostInstanceId, authority.webviewSession));
              clearExposure();
            } catch (cause) {
              Object.assign(failed, { cause });
            }
          }
          throw failed;
        }
      }
    }
    throw primary;
  }

  /** After suspending publication, let the previous session finish its queued
   * cleanup before asking the host to replace that session. */
  beforeBootstrap(): Promise<void> {
    return deadline(() => this.#tail, performance.now() + 5000);
  }

  /** Covers bootstrap and final renderer failures outside invalidate(). */
  abort(primary: unknown): Promise<void> {
    const risk = this.#risk;
    const failure = observeFailure(primary, risk);
    const run = this.#tail.then(() => this.#revokeNative(failure, risk));
    this.#tail = run.catch(() => {});
    return run;
  }

  /** Await this before moving renderer targets at constant DPI. */
  async invalidate(dpiScale: number, move?: () => LayoutInput, samples?: Samples,
    diagnostic?: (snapshot: unknown) => void): Promise<void> {
    if (this.#resizing) throw new Error('layout/reconcile-required');
    this.#pending = undefined;
    const generation = this.#transitionGeneration;
    const risk = this.#risk;
    const validate = () => this.#check(generation, dpiScale);
    const check = this.#host.geometry ? () => {
      guarded(risk, validate);
      assertRiskAuthority(risk);
    } : validate;
    await this.#enqueue(async () => {
      if (generation !== this.#transitionGeneration) throw new Error('layout/stale-transition');
      if (!this.#host.geometry) check();
      try {
        if (this.#host.geometry) check();
        if (!Number.isFinite(dpiScale) || dpiScale <= 0 || (this.#layout && this.#layout.dpiScale !== dpiScale)) {
          throw new Error('layout/invalid-invalidation-scale');
        }
        const next = (active = false) => { check(); return this.#next(active); };
        this.#clear();
        if (this.#host.geometry) {
          if (!this.#authority) throw new Error('layout/missing-bootstrap');
          const port = this.#host.geometry;
          const resize = (target: Rect, measurement: GeometryReading) => deadline(() => (async () => {
            this.#resizing = true;
            try { await observePromise(() => port.setSize(target, measurement), v => v, risk); }
            finally { this.#resizing = false; }
          })(), this.#end);
          const result = await measured(port, this.#authority, dpiScale, check, next, this.#end, risk, { input: move, resize, samples });
          check();
          this.#revision = result.revision;
          this.#layout = result.layout;
        } else {
          const revision = next();
          await deadline(() => this.#host.sendRegions({ revision, dpiScale, regions: [] }, check), this.#end);
          check();
          this.#revision = revision;
        }
      } catch (error) {
        if (this.#host.geometry) {
          const failure = Failure.capture(error);
          try { return await this.#revokeNative(failure, risk); }
          catch (result) {
            if (diagnostic && Object.is(result, failure.original)) {
              try { diagnostic(failure.diagnostic); } catch { /* Preserve the public rejection. */ }
            }
            throw result;
          }
        }
        if (generation === this.#transitionGeneration) {
          this.#blocked = true;
          this.#clear();
        }
        throw error;
      }
    });
  }

  /**
   * Shrinks the window to the accepted layout if it is still larger. Call it when the
   * MotionController is idle: the window has to stay large while a closing surface is still
   * animating out.
   */
  settle(): Promise<void> {
    if (this.#host.geometry) return Promise.reject(new Error('layout/settled-in-transaction'));
    this.#pending = undefined; // Requests arriving after settle start a new batch behind it.
    const generation = this.#transitionGeneration;
    return this.#enqueue(async () => {
      if (generation !== this.#transitionGeneration) throw new Error('layout/stale-transition');
      const layout = this.#layout;
      if (!layout) return;
      const bounds = layout.windowBounds;
      const check = () => this.#check(generation, layout.dpiScale);
      let prior: Rect | undefined;
      try {
        check();
        const client = await this.#readWindow(bounds);
        check();
        if (!client || !fits(client, bounds) || (this.#window && !same(client, this.#window))) throw new Error('layout/client-drift');
        if (!same(bounds, client)) {
          prior = { ...client };
          await this.#resize(bounds, check);
          check();
        }
      } catch (error) {
        if (generation === this.#transitionGeneration) this.#clear();
        return this.#rollback(error, generation, prior, check);
      }
    });
  }

  #enqueue(step: () => Promise<void>): Promise<void> {
    const generation = this.#transitionGeneration;
    const run = this.#tail.then(async () => {
      if (this.#blocked || this.#resizing) throw new Error('layout/reconcile-required');
      this.#end = performance.now() + 5000;
      try {
        await step();
      } catch (error) {
        if (!this.#host.geometry && generation === this.#transitionGeneration && error instanceof LayoutTimeout) {
          this.#blocked = true;
          this.#clear();
        }
        throw error;
      }
    });
    this.#tail = run.catch(() => {});
    return run;
  }

  async #resize(bounds: Rect, check: ResizeGuard): Promise<void> {
    check();
    check.target = bounds;
    this.#window = undefined;
    await deadline(() => observePromise(() => this.#host.setWindowBounds(bounds, check), v => v), this.#end);
    check();
    this.#window = bounds;
  }

  async #rollback(error: unknown, generation: number, prior: Rect | undefined, check: ResizeGuard): Promise<never> {
    error = Failure.capture(error).original;
    if (error instanceof LayoutTimeout) throw error;
    if (prior && generation === this.#transitionGeneration && check.target && !check.refused) {
      try {
        const now = this.#host.getWindowBounds ? await this.#readWindow(prior) : undefined;
        if (generation !== this.#transitionGeneration || (now && !same(now, check.target))) {
          if (generation === this.#transitionGeneration) this.#clear();
          return Promise.reject(error);
        }
        await this.#resize(prior, check);
      } catch (restoreError) {
        restoreError = Failure.capture(restoreError).original;
        if (generation === this.#transitionGeneration && restoreError instanceof LayoutTimeout) this.#blocked = true;
        if (generation === this.#transitionGeneration) this.#clear();
        throw new AggregateError([error, restoreError], 'Client bounds restoration failed');
      }
    }
    throw error;
  }

  async #readWindow(bounds: Rect): Promise<Rect | undefined> {
    const read = this.#host.getWindowBounds;
    if (read) return deadline(() => observePromise(() => read.call(this.#host, bounds), v => v), this.#end);
    return this.#window;
  }

  async #apply(input: LayoutInput, generation: number): Promise<void> {
    const scale = input.dpiScale;
    const check = () => this.#check(generation, scale);
    check();
    const next = computeIslandLayout(input);
    const key = JSON.stringify(next);
    const bounds = next.windowBounds;
    let prior: Rect | undefined;
    let sending = false;
    let revision: number;
    try {
      const client = await this.#readWindow(bounds);
      check();
      if (client && this.#window && !same(client, this.#window)) this.#clear();
      this.#window = client;
      if (!client || !fits(client, bounds)) {
        prior = client && { ...client }; // Verification can reject after the OS has resized.
        await this.#resize(bounds, check);
        check();
      }
      if (key === this.#key) return;
      revision = ++this.#attemptedRevision;
      if (!Number.isSafeInteger(revision)) throw new Error('regions/revision-exhausted');
      const request = toRegionRequest(next, revision);
      check();
      sending = true;
      await deadline(() => observePromise(() => this.#host.sendRegions(request, check), v => v), this.#end);
    } catch (error) {
      const failure = Failure.capture(error);
      const { code } = failure;
      // A standalone, exclusively owned window can keep its publication after restoration.
      const owned = generation === 0 && prior && !this.#host.getWindowBounds;
      if (generation === this.#transitionGeneration && ((!sending && !owned) || code === 'regions/stale-session'
        || code === 'regions/stale-revision')) this.#clear();
      return this.#rollback(failure, generation, prior, check);
    }
    check();
    try {
      // MotionController reads rectOf synchronously during layout-shift.
      this.#candidate = next;
      const applied = this.#host.applied?.(next, revision);
      this.#candidate = undefined;
      await deadline(() => Promise.resolve(applied), this.#end);
      check();
    } catch (error) {
      if (generation === this.#transitionGeneration) this.#clear();
      throw error;
    }
    this.#key = key;
    this.#revision = revision;
    this.#layout = next;
  }
}

/** Input is enabled only for the DOM commit belonging to the current native transition. */
export function canActivateLayout(sync: LayoutSync, gate: LiveScale & {
  ready: boolean; applying: number; geometryState: BootstrapState['geometryState'];
  activeGeneration: number; appliedGeneration: number; domRevision: number;
}): boolean {
  const { ready, applying, geometryState, activeGeneration, appliedGeneration, domRevision } = gate;
  return ready && applying === 0 && geometryState === 'available'
    && activeGeneration === appliedGeneration && domRevision === sync.revision
    && sync.layout?.dpiScale === gate.dpr && aligned(gate.dpr, gate.nativeScaleFactor)
    && sync.matches(activeGeneration, gate.dpr);
}

export const gestureTypes = ['pointerdown', 'pointerup', 'pointercancel', 'click', 'auxclick',
  'contextmenu', 'wheel', 'pointerenter', 'pointerleave'] as const;

export function layoutAttempt(input?: LayoutInput) {
  return {
    solverDpiScale: input?.dpiScale ?? null,
    solverWindowWidth: input?.constraints?.windowWidth ?? null,
    solverWorkArea: input ? { ...input.workArea } : null,
    requestedClientPx: null as Rect | null,
    clientBeforePx: null as Rect | null,
    clientAfterPx: null as Rect | null,
  };
}

export async function measureClient(attempt: ReturnType<typeof layoutAttempt>, requested: Rect, read: () => Promise<Rect>) {
  attempt.requestedClientPx = { ...requested };
  const current = await read();
  attempt.clientBeforePx ??= { ...current };
  attempt.clientAfterPx = { ...current };
  return current;
}

export function updateStatus(nodes: Map<string, { remove(): void }>,
  node: { textContent: string | null; hidden: boolean; style: { pointerEvents: string } }, status: string, clear: boolean) {
  if (clear) {
    for (const element of nodes.values()) element.remove();
    nodes.clear();
  }
  node.style.pointerEvents = 'none';
  node.textContent = status;
  node.hidden = !status;
}

type Gesture = Pick<Event, 'type' | 'timeStamp' | 'target' | 'preventDefault' | 'stopImmediatePropagation'> & {
  button?: number; pointerId?: number; pointerType?: string;
};
type Press = {
  button: number; target: EventTarget; generation: number; id: string;
  down: number; up?: number; menu?: number;
};

function pointerKey({ pointerType, pointerId }: Gesture) {
  if (pointerId !== undefined && Number.isSafeInteger(pointerId) && pointerId >= 0
    && (pointerType === 'mouse' || pointerType === 'pen' || pointerType === 'touch'))
    return pointerType + '/' + pointerId;
  return undefined;
}

const mouseLike = (event: Gesture) => !(event instanceof Event)
  || (typeof MouseEvent !== 'undefined' && event instanceof MouseEvent);

// Chromium dispatches the activation and the release with one hardware timestamp.
// Accept that tie only for the trusted activation of the matching, still-pending press.
function pairedActivation(press: Press | undefined, event: Gesture, generation: number) {
  return press !== undefined && press.up !== undefined && press.up === event.timeStamp
    && press.generation === generation && press.id === pointerKey(event)
    && press.target === event.target && press.button === event.button
    && event.type === ['click', 'auxclick', 'contextmenu'][press.button]
    && typeof MouseEvent !== 'undefined' && event instanceof MouseEvent && event.isTrusted;
}

export function gestureGate(press: Press | undefined, event: Gesture, enabled: boolean, readyAt: number, generation: number) {
  const { type, button, target, timeStamp: t } = event;
  const deny = { allow: false, press };
  const drop = { allow: false, press: undefined };
  if (!mouseLike(event)) return deny;
  if (!enabled || (press && press.generation !== generation)) return drop;
  if (!Number.isFinite(t) || !(t > readyAt) || !target || button === undefined) return deny;
  if (type === 'wheel') return { allow: true, press };
  const down = type === 'pointerdown';
  const cancel = type === 'pointercancel';
  const up = type === 'pointerup';
  const id = pointerKey(event);
  if (!id) return down ? drop : deny;
  if (type === 'pointerenter' || type === 'pointerleave') return { allow: true, press };
  if (down) {
    if (press && press.up === undefined) return drop;
    if (![0, 1, 2].includes(button) || t <= (press?.up ?? -1)) return deny;
    return { allow: true, press: { button, target, generation, id, down: t } as Press };
  }
  if (!press || id !== press.id || t < press.down) return deny;
  if (cancel) return drop;
  if (t === press.down) return deny;
  if (target !== press.target || button !== press.button) return drop;
  if (up) {
    if (press.up !== undefined || t <= (press.menu ?? -1)) return drop;
    return { allow: true, press: press.menu === undefined ? { ...press, up: t } : undefined,
      deferredMenu: press.menu !== undefined };
  }
  if (type === 'auxclick' && button === 2) return deny;
  if (type === 'contextmenu' && button === 2 && press.up === undefined)
    return press.menu === undefined ? { allow: false, press: { ...press, menu: t } } : drop;
  if (press.up === undefined) return drop;
  if (t < press.up || (t === press.up && !pairedActivation(press, event, generation))) return deny;
  return { allow: type === ['click', 'auxclick', 'contextmenu'][button], press: undefined };
}

export function createGestureCapture() {
  let press: Press | undefined;
  const held = new Map<string, number>();
  let quarantined = false;
  const lastConsumedAt = new Map<string, number>();
  let current = -1;
  function reset() {
    press = undefined;
    quarantined = held.size > 0;
  }
  return {
    reset,
    isQuarantined: () => quarantined,
    handle(event: Gesture, enabled: boolean, readyAt: number, generation: number) {
      const stop = () => {
        event.preventDefault();
        event.stopImmediatePropagation();
        return false;
      };
      if (generation > current) {
        current = generation;
        held.clear();
        reset();
        lastConsumedAt.clear();
      }
      if (generation !== current) return stop();
      if (!enabled) reset();
      const { type, timeStamp: t } = event;
      if (!mouseLike(event) || !Number.isFinite(t)) return stop();
      const id = pointerKey(event);
      if (id && type === 'pointercancel' && press?.id === id && t >= press.down) {
        held.delete(id);
        lastConsumedAt.set(id, Math.max(t, lastConsumedAt.get(id) ?? t));
        reset();
        return stop();
      }
      const consumed = id ? lastConsumedAt.get(id) : undefined;
      if (consumed !== undefined && (t < consumed ||
        (t === consumed && !pairedActivation(press, event, generation)))) return stop();
      if (type === 'pointerdown') {
        if (!id) { reset(); return stop(); }
        if (enabled && !(t > readyAt)) return stop();
        const busy = held.size > 0;
        held.set(id, Math.max(t, held.get(id) ?? -Infinity));
        if (busy || !enabled) { reset(); return stop(); }
      } else if (id && (type === 'pointercancel' || type === 'pointerup')) {
        const down = held.get(id);
        if (down !== undefined) {
          if (t < down) return stop();
          const suppress = quarantined || !enabled || type === 'pointercancel';
          if (type === 'pointerup' && t === down) return stop();
          held.delete(id);
          lastConsumedAt.set(id, t);
          if (suppress || !(t > readyAt) || !event.target || event.button === undefined) {
            reset();
            return stop();
          }
        }
      }
      if (!enabled || quarantined) return stop();
      const result = gestureGate(press, event, enabled, readyAt, generation);
      if (press && id === press.id && !held.has(id) && !result.press && t >= press.down) lastConsumedAt.set(id, t);
      press = result.press;
      if (held.size && (!press || (type === 'pointerdown' && !result.allow))) reset();
      if (!result.allow) return stop();
      return 'deferredMenu' in result && result.deferredMenu === true;
    },
  };
}

export async function emitLayoutEvent(
  emit: (name: string, payload: Record<string, unknown>) => Promise<void>,
  state: BootstrapState | undefined,
  data: Record<string, unknown> & { activeGeneration: number; appliedGeneration: number; changeReason: string },
  failed: (error: unknown) => void = () => console.error('poc:ui-event failed'),
): Promise<void> {
  try {
    await emit('poc:ui-event', {
      ...data,
      hostInstanceId: state?.hostInstanceId ?? null,
      webviewSession: state?.webviewSession ?? null,
      constraintsRevision: state?.constraintsRevision ?? null,
      nativeScaleFactor: state?.nativeScaleFactor ?? null,
      geometryState: state?.geometryState ?? 'unavailable',
    });
  } catch (error) {
    failed(error);
  }
}
