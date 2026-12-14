import { invoke } from '@tauri-apps/api/core';
import type { FeatureAvailability, PermissionKind } from '../features/feature-types';
import type { UpdateInteractiveRegionsRequest } from '../layout/compute-island-layout';

/**
 * Typed client for the nine REVA-R4-B02 commands. Wire samples shared with
 * Rust live in tests/registry/ipc-contract.fixture.json.
 */

/** Stable error codes. Branch on `code`; `message` is for logs and may change. */
export type IpcErrorCode =
  | 'dispatch/invalid-request'
  | 'dispatch/unknown-feature'
  | 'dispatch/unknown-action'
  | 'dispatch/feature-disabled'
  | 'dispatch/safe-mode-blocked'
  | 'dispatch/permission-required'
  | 'dispatch/service-unavailable'
  | 'settings/invalid-change'
  | 'settings/unknown-feature'
  | 'permission/unknown-feature'
  | 'permission/unknown-kind'
  | 'permission/not-declared'
  | 'window/settings-unavailable'
  | 'window/settings-show-failed'
  | 'regions/stale-revision'
  /** The proposed revision is above `Number.MAX_SAFE_INTEGER`. */
  | 'regions/unsafe-revision'
  /** Native already holds `Number.MAX_SAFE_INTEGER`; only an app restart starts a new counter. */
  | 'regions/revision-exhausted'
  | 'regions/invalid-dpi-scale'
  | 'regions/too-many'
  | 'regions/invalid-id'
  | 'regions/duplicate-id'
  | 'regions/invalid-geometry'
  | 'regions/stale-geometry'
  /** The write carried a session other than the current one: a navigation or a newer bootstrap fenced it (D-090). */
  | 'regions/stale-session'
  /** Bootstrap with a token other than the one the host gave the current document; nothing changed (D-090). */
  | 'regions/stale-document'
  /** `documentToken` is not `<generation>-<32 lowercase hex digits>` with a non-zero nonce. */
  | 'regions/invalid-document'
  /** No unique session is left; bootstraps and region writes fail until the app restarts. */
  | 'regions/session-exhausted'
  /** Raised by Tauri itself: bad argument types, or a command this window's capability does not allow. */
  | 'ipc/rejected';

export interface IpcError {
  code: IpcErrorCode;
  message: string;
}

export interface DispatchFeatureRequest {
  featureId: number;
  action: string;
  payload?: unknown;
  requestId: string;
}

export interface CommandResponse<T> {
  requestId: string;
  data: T;
}

/** Physical px in virtual-screen coordinates; x and y may be negative (D-032). */
export interface PhysicalRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export type GeometryState = 'available' | 'degraded' | 'unavailable';

/** docs/05 §11.4 (D-033). A geometry field is `null` when its native query failed. */
export interface BootstrapState {
  appVersion: string;
  hostInstanceId: string;
  /** Session this bootstrap issued to the calling document. Every region write must carry it; other sessions are fenced. */
  webviewSession: number;
  /** Seed for the next region proposal. Not an acknowledgement of any layout (D-028). */
  regionRevision: number;
  /** Independent of `regionRevision` (D-032). */
  constraintsRevision: number;
  clientBoundsPhysical: PhysicalRect | null;
  workAreaPhysical: PhysicalRect | null;
  /** Context only. Region transforms use the scale WebView2 renders with (D-021). */
  nativeScaleFactor: number | null;
  preferredWidthLogical: number;
  geometryState: GeometryState;
}

/** `get_bootstrap_state` arguments: the token the host handed this document when it started loading ({@link awaitDocumentToken}). */
export interface BootstrapRequest {
  documentToken: string;
}

/** `update_interactive_regions` arguments: the layout snapshot plus the session of the caller's latest bootstrap. */
export type FencedRegionsRequest = UpdateInteractiveRegionsRequest & { webviewSession: number; geometryProof: string };

export interface GeometryReading {
  hostInstanceId: string;
  webviewSession: number;
  geometryGeneration: string;
  measurementAttempt: string;
  geometryProof: string;
  clientBoundsPhysical: PhysicalRect;
  workAreaPhysical: PhysicalRect | null;
  nativeScaleFactor: number;
  effective: null | { revision: number; committedAttempt: string; empty: boolean; passive: boolean };
}

export interface SettingsSnapshot {
  settingsRevision: number;
  enabledFeatureIds: number[];
  /** Permissions the user has consented to, in grant order. */
  grantedPermissions: PermissionKind[];
}

export type SettingChange =
  | { kind: 'feature-enabled'; featureId: number; enabled: boolean }
  /** Consent for one permission kind. `granted: false` revokes and stops everything that uses it. */
  | { kind: 'permission-consent'; permission: PermissionKind; granted: boolean };

export type PermissionState = 'granted' | 'pending';

export interface PermissionStatus {
  featureId: number;
  permission: PermissionKind;
  state: PermissionState;
}

/** Implementation progress, from features/feature-status.v1.json. Not the registry `availability`. */
export type ImplementationStatus = 'planned' | 'partial' | 'experimental' | 'implemented' | 'blocked';

export interface FeatureStatusView {
  id: number;
  availability: FeatureAvailability;
  implementationStatus: ImplementationStatus;
  evidence: string[];
}

/** Command name to `[arguments, reply]`. `undefined` arguments mean the command takes none. */
export interface CommandMap {
  get_bootstrap_state: [BootstrapRequest, BootstrapState];
  dispatch_feature: [DispatchFeatureRequest, CommandResponse<unknown>];
  resize_interactive_geometry: [{ webviewSession: number; geometryProof: string; height: number }, null];
  measure_interactive_geometry: [{ webviewSession: number }, GeometryReading];
  update_interactive_regions: [FencedRegionsRequest, null];
  get_settings_snapshot: [undefined, SettingsSnapshot];
  /** Settings window only; the island capability does not grant it. */
  update_setting: [{ change: SettingChange }, SettingsSnapshot];
  request_permission: [{ featureId: number; permission: PermissionKind }, PermissionStatus];
  get_feature_status: [undefined, FeatureStatusView[]];
  open_settings_window: [{ page?: 'ask' | 'today' | 'notes' | 'voice' | 'settings' }, null];
}

type CommandArgs<K extends keyof CommandMap> = CommandMap[K][0] extends undefined ? [] : [args: CommandMap[K][0]];

/** Global and event the host's token script writes (src-tauri `poc/mod.rs`, `token_script`). */
const TOKEN_GLOBAL = '__REVA_DOCUMENT_TOKEN__';
const TOKEN_EVENT = 'reva:document-token';
/** `<generation>-<nonce>`: generation 1..2^53-1 in decimal, nonce 32 lowercase hex digits, not all zero. */
const TOKEN_PATTERN = /^[1-9][0-9]{0,15}-(?!0{32}$)[0-9a-f]{32}$/;

/**
 * Waits for the token the host hands this document when it starts loading (D-090). The token
 * stays in this document's memory only. Rejects when none arrives within `timeoutMs`: the caller
 * must then not bootstrap at all (fail closed). There is no fallback identity.
 * The host installs at most one token per document, sealed; a later one is never installed.
 */
export function awaitDocumentToken(target: EventTarget = window, timeoutMs = 5000): Promise<string> {
  const read = (): string | undefined => {
    const value: unknown = (target as unknown as Record<string, unknown>)[TOKEN_GLOBAL];
    if (typeof value !== 'string' || !TOKEN_PATTERN.test(value)) return undefined;
    return Number(value.slice(0, value.indexOf('-'))) <= Number.MAX_SAFE_INTEGER ? value : undefined;
  };
  return new Promise((resolve, reject) => {
    const ready = read();
    if (ready) return resolve(ready);
    const onToken = () => {
      const token = read();
      if (token) finish(() => resolve(token));
    };
    const timer = setTimeout(() => finish(() => reject(new Error('the host handed this document no token'))), timeoutMs);
    function finish(settle: () => void) {
      clearTimeout(timer);
      target.removeEventListener(TOKEN_EVENT, onToken);
      settle();
    }
    target.addEventListener(TOKEN_EVENT, onToken);
  });
}

/** Rust errors arrive as `{ code, message }`; anything else came from Tauri itself. */
export function toIpcError(error: unknown): IpcError {
  if (typeof error === 'object' && error !== null && 'code' in error && 'message' in error) {
    const { code, message } = error;
    if (typeof code === 'string' && typeof message === 'string') return { code: code as IpcErrorCode, message };
  }
  return { code: 'ipc/rejected', message: String(error) };
}

/** Calls one allowlisted command. Rejects with an {@link IpcError}. */
export async function invokeCommand<K extends keyof CommandMap>(command: K, ...args: CommandArgs<K>): Promise<CommandMap[K][1]> {
  try {
    return await invoke<CommandMap[K][1]>(command, args[0] as Record<string, unknown> | undefined);
  } catch (error) {
    throw toIpcError(error);
  }
}
