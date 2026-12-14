/**
 * One live Anime.js animation or timer.
 * `cancel` freezes it where it is, `finish` jumps it to its end state; both must release the channel.
 */
export interface MotionHandle {
  cancel(): void;
  finish(): void;
}

/**
 * Single registry of everything that can keep a frame loop alive.
 * A channel (`id` + `channel`) has at most one handle, so a property never has two live writers.
 */
export class AnimationLifecycle {
  #handles = new Map<string, { id: string; handle: MotionHandle }>();
  #pendingSprings = 0;

  /** Live Anime.js animations and timers. */
  get activeAnimationCount(): number {
    return this.#handles.size;
  }

  /** Svelte Springs whose ticker has not settled yet. */
  get pendingSpringCount(): number {
    return this.#pendingSprings;
  }

  has(id: string, channel: string): boolean {
    return this.#handles.has(key(id, channel));
  }

  /** Makes `handle` the only writer of the channel; the previous writer is cancelled first. */
  claim(id: string, channel: string, handle: MotionHandle): void {
    this.#handles.get(key(id, channel))?.handle.cancel();
    this.#handles.set(key(id, channel), { id, handle });
  }

  release(id: string, channel: string, handle: MotionHandle): void {
    if (this.#handles.get(key(id, channel))?.handle === handle) this.#handles.delete(key(id, channel));
  }

  /** Cancels every handle, or only those of `id`. */
  cancel(id?: string): void {
    for (const entry of [...this.#handles.values()]) if (id === undefined || entry.id === id) entry.handle.cancel();
  }

  cancelChannel(id: string, channel: string): void {
    this.#handles.get(key(id, channel))?.handle.cancel();
  }

  /** Jumps every current handle to its end state. Handles started by their completion are left running. */
  finish(): void {
    for (const entry of [...this.#handles.values()]) entry.handle.finish();
  }

  springPending(delta: 1 | -1): void {
    this.#pendingSprings += delta;
  }
}

const key = (id: string, channel: string): string => `${id}\u0000${channel}`;
