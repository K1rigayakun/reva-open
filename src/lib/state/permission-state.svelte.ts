import type { PermissionKind } from '../features/feature-types';
import { onEvent, type PermissionStatusChanged } from '../services/event-client';
import type { PermissionState } from '../services/tauri-client';

/**
 * Consent and sensor-in-use state, as last reported by `permission:status-changed`.
 * Until an event arrives every permission reads `pending` and not in use, which is also what the
 * backend starts with.
 */
export class PermissionStore {
  #statuses = $state<Partial<Record<PermissionKind, PermissionStatusChanged>>>({});

  /** Applies one event. An event that is not newer than the one held for its permission is dropped. */
  apply(event: PermissionStatusChanged): void {
    const held = this.#statuses[event.permission];
    if (!held || event.sequence > held.sequence) this.#statuses[event.permission] = event;
  }

  state(permission: PermissionKind): PermissionState {
    return this.#statuses[permission]?.state ?? 'pending';
  }

  /** Features using the permission right now. Non-empty means: show the privacy indicator. */
  activeFeatureIds(permission: PermissionKind): number[] {
    return this.#statuses[permission]?.activeFeatureIds ?? [];
  }

  /** Starts following the backend. Resolves to the function that stops it. */
  connect(): Promise<() => void> {
    return onEvent('permission:status-changed', (event) => this.apply(event));
  }
}
