import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type { PermissionKind } from '../features/feature-types';
import type { PermissionState } from './tauri-client';

/**
 * Typed client for the Rust-to-frontend events (docs/05 §8). Wire samples shared with Rust live
 * in tests/safe-mode/event-contract.fixture.json.
 */

/** Payload version this client understands. Events with another version are dropped. */
export const EVENT_VERSION = 1;

interface EventBase {
  eventVersion: number;
  /** Host-wide order of all events, starting at 1. Ignore anything not newer than what you hold. */
  sequence: number;
}

/** Only `inactive` means the dispatcher is open. */
export type SafeModeMode = 'active' | 'restoring' | 'inactive';

export type SafeModeTrigger = 'startup' | 'process' | 'detector-unavailable' | 'detection-stale' | 'cleared';

export interface SafeModeChanged extends EventBase {
  mode: SafeModeMode;
  trigger: SafeModeTrigger;
  /** The configured executable name that is running, when `trigger` is `process`. */
  processName: string | null;
  /** Enabled features Safe Mode is holding off, ascending. Empty when `mode` is `inactive`. */
  disabledFeatureIds: number[];
}

export interface PermissionStatusChanged extends EventBase {
  permission: PermissionKind;
  state: PermissionState;
  /** Features using the permission right now. Non-empty means the privacy indicator is on. */
  activeFeatureIds: number[];
  /** The feature whose start or stop caused this, when it was a single one. */
  sourceFeatureId: number | null;
}

export interface EventMap {
  'safe-mode:changed': SafeModeChanged;
  'permission:status-changed': PermissionStatusChanged;
}

/** Subscribes to one event. Resolves to the function that unsubscribes. */
export function onEvent<K extends keyof EventMap>(name: K, handler: (payload: EventMap[K]) => void): Promise<UnlistenFn> {
  return listen<EventMap[K]>(name, (event) => {
    if (event.payload.eventVersion === EVENT_VERSION) handler(event.payload);
  });
}
