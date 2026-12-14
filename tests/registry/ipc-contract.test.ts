import { describe, expect, it, vi } from 'vitest';
import type { UpdateInteractiveRegionsRequest } from '../../src/lib/layout/compute-island-layout';
import {
  awaitDocumentToken,
  invokeCommand,
  toIpcError,
  type BootstrapState,
  type CommandMap,
  type DispatchFeatureRequest,
  type FeatureStatusView,
  type GeometryState,
  type IpcErrorCode,
  type PermissionState,
  type PermissionStatus,
  type SettingsSnapshot,
} from '../../src/lib/services/tauri-client';
import fixture from './ipc-contract.fixture.json';

// IPC-002. Every sample below is checked by tsc against the client types (`satisfies`) and at
// run time against the fixture that the Rust tests (IPC-001) serialize to and parse from.
// The transport is mocked: this proves the TypeScript side of the contract, not native IPC.

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

const DEFAULT_ENABLED_IDS = [1, 2, 3, 4, 15, 29, 32, 68, 135, 168, 201, 223, 230, 235, 236];

describe('IPC-002 client types match the shared wire fixture', () => {
  it('get_bootstrap_state', () => {
    const available = {
      appVersion: '0.0.1',
      hostInstanceId: '1a2b-17c0ffee',
      webviewSession: 1,
      regionRevision: 7,
      constraintsRevision: 1,
      clientBoundsPhysical: { x: -1510, y: 0, width: 1100, height: 80 },
      workAreaPhysical: { x: -1920, y: 0, width: 1920, height: 1032 },
      nativeScaleFactor: 1.25,
      preferredWidthLogical: 880,
      geometryState: 'available',
    } satisfies BootstrapState;
    const unavailable = {
      ...available,
      webviewSession: 3,
      constraintsRevision: 2,
      clientBoundsPhysical: null,
      workAreaPhysical: null,
      nativeScaleFactor: null,
      geometryState: 'unavailable',
    } satisfies BootstrapState;
    const request = { documentToken: '3-0f8e2c1a3b4d4e5f8a9b0c1d2e3f4a5b' } satisfies CommandMap['get_bootstrap_state'][0];
    expect(request).toEqual(fixture.get_bootstrap_state.request);
    expect(available).toEqual(fixture.get_bootstrap_state.response);
    expect(unavailable).toEqual(fixture.get_bootstrap_state.unavailableResponse);

    const states = { available: true, degraded: true, unavailable: true } satisfies Record<GeometryState, true>;
    expect(Object.keys(states)).toContain(fixture.get_bootstrap_state.response.geometryState);
  });

  it('dispatch_feature requests and their refusal codes', () => {
    const requests = [
      { featureId: 1, action: 'play', payload: { sessionId: 'example' }, requestId: 'req-1' },
      { featureId: 1, action: 'open', requestId: 'req-2' },
      { featureId: 999, action: 'open', requestId: 'req-3' },
      { featureId: 1, action: 'delete-all', requestId: 'req-4' },
      { featureId: 5, action: 'open', requestId: 'req-5' },
      { featureId: 32, action: 'open', requestId: 'req-6' },
      { featureId: 4, action: 'open', requestId: 'req-7' },
      { featureId: 1, action: 'play', requestId: '' },
    ] satisfies DispatchFeatureRequest[];
    const codes = [
      'dispatch/service-unavailable',
      'dispatch/service-unavailable',
      'dispatch/unknown-feature',
      'dispatch/unknown-action',
      'dispatch/feature-disabled',
      'dispatch/safe-mode-blocked',
      'dispatch/permission-required',
      'dispatch/invalid-request',
    ] satisfies IpcErrorCode[];
    const { cases } = fixture.dispatch_feature;
    expect(requests).toEqual(cases.map((entry) => entry.request));
    expect(codes).toEqual(cases.map((entry) => entry.code));
  });

  it('measure_interactive_geometry forwards the session and distinguishes pending from confirmed', async () => {
    type Measure = CommandMap['measure_interactive_geometry'];
    const sample = fixture.measure_interactive_geometry;
    const request = { webviewSession: 1 } satisfies Measure[0];
    const pending = {
      hostInstanceId: '1a2b-17c0ffee', webviewSession: 1, geometryGeneration: '2', measurementAttempt: '3',
      geometryProof: '1-2-3-00000000000000000000000000000001',
      clientBoundsPhysical: { x: -1510, y: 0, width: 1100, height: 80 },
      workAreaPhysical: { x: -1920, y: 0, width: 1920, height: 1032 },
      nativeScaleFactor: 1.25, effective: null,
    } satisfies Measure[1];
    const confirmed = {
      ...pending, measurementAttempt: '4', geometryProof: '1-2-4-00000000000000000000000000000002',
      effective: { revision: 8, committedAttempt: '3', empty: false, passive: false },
    } satisfies Measure[1];
    expect(request).toEqual(sample.request);
    for (const [reply, expected] of [[sample.response, pending], [sample.confirmedResponse, confirmed]] as const) {
      invoke.mockResolvedValueOnce(reply);
      await expect(invokeCommand('measure_interactive_geometry', request)).resolves.toEqual(expected);
      expect(invoke).toHaveBeenLastCalledWith('measure_interactive_geometry', request);
    }
  });

  it('passes the latest proof and only the target height for a native resize', async () => {
    const { webviewSession, geometryProof } = fixture.measure_interactive_geometry.response;
    const request = { webviewSession, geometryProof, height: 140 } satisfies CommandMap['resize_interactive_geometry'][0];
    invoke.mockResolvedValueOnce(null);
    await expect(invokeCommand('resize_interactive_geometry', request)).resolves.toBeNull();
    expect(invoke).toHaveBeenLastCalledWith('resize_interactive_geometry', request);
  });

  it('update_interactive_regions binds the snapshot to its measurement', () => {
    const snapshot = {
      revision: 8,
      dpiScale: 1.25,
      regions: [{ id: 'main-island', x: 377, y: 8, w: 126, h: 48, margin: 4.8 }],
    } satisfies UpdateInteractiveRegionsRequest;
    const { geometryProof } = fixture.measure_interactive_geometry.response;
    const request = { webviewSession: 1, geometryProof, ...snapshot } satisfies CommandMap['update_interactive_regions'][0];
    const reply = null satisfies CommandMap['update_interactive_regions'][1];
    expect(request).toEqual(fixture.update_interactive_regions.request);
    expect(fixture.update_interactive_regions.staleSessionCode).toBe('regions/stale-session');
    expect(reply).toBe(fixture.update_interactive_regions.response);

    // B2: native's last revision is exactly the last integer JavaScript can still count from.
    const { maxSafeRevision } = fixture.update_interactive_regions;
    expect(maxSafeRevision).toBe(Number.MAX_SAFE_INTEGER);
    expect(maxSafeRevision - 1 + 1).toBe(maxSafeRevision);
    expect(maxSafeRevision + 1 + 1).toBe(maxSafeRevision + 1); // one past it, counting stops working
  });

  it('get_settings_snapshot and update_setting', () => {
    const initial = { settingsRevision: 0, enabledFeatureIds: DEFAULT_ENABLED_IDS, grantedPermissions: [] } satisfies SettingsSnapshot;
    const request = { change: { kind: 'feature-enabled', featureId: 5, enabled: true } } satisfies CommandMap['update_setting'][0];
    const updated = {
      settingsRevision: 1,
      enabledFeatureIds: [...DEFAULT_ENABLED_IDS, 5].sort((a, b) => a - b),
      grantedPermissions: [],
    } satisfies SettingsSnapshot;
    expect(initial).toEqual(fixture.get_settings_snapshot.response);
    expect(request).toEqual(fixture.update_setting.request);
    expect(updated).toEqual(fixture.update_setting.response);

    // F-05: consent is a settings change of its own kind.
    const consent = { change: { kind: 'permission-consent', permission: 'camera', granted: true } } satisfies CommandMap['update_setting'][0];
    const consented = { settingsRevision: 1, enabledFeatureIds: DEFAULT_ENABLED_IDS, grantedPermissions: ['camera'] } satisfies SettingsSnapshot;
    expect(consent).toEqual(fixture.update_setting.consent.request);
    expect(consented).toEqual(fixture.update_setting.consent.response);
  });

  it('request_permission', () => {
    const request = { featureId: 4, permission: 'system_audio_or_audio_device' } satisfies CommandMap['request_permission'][0];
    const reply = { ...request, state: 'pending' } satisfies PermissionStatus;
    expect(request).toEqual(fixture.request_permission.request);
    expect(reply).toEqual(fixture.request_permission.response);

    const states = { granted: true, pending: true } satisfies Record<PermissionState, true>;
    expect(Object.keys(states)).toContain(fixture.request_permission.response.state);
  });

  it('get_feature_status and open_settings_window', () => {
    const first = { id: 1, availability: 'v1_candidate', implementationStatus: 'planned', evidence: [] } satisfies FeatureStatusView;
    const reply = null satisfies CommandMap['open_settings_window'][1];
    expect(first).toEqual(fixture.get_feature_status.first);
    expect(reply).toBe(fixture.open_settings_window.response);
  });

  it('IpcErrorCode lists exactly the Rust error codes plus the transport code', () => {
    const codes = {
      'dispatch/invalid-request': true,
      'dispatch/unknown-feature': true,
      'dispatch/unknown-action': true,
      'dispatch/feature-disabled': true,
      'dispatch/safe-mode-blocked': true,
      'dispatch/permission-required': true,
      'dispatch/service-unavailable': true,
      'settings/invalid-change': true,
      'settings/unknown-feature': true,
      'permission/unknown-feature': true,
      'permission/unknown-kind': true,
      'permission/not-declared': true,
      'window/settings-unavailable': true,
      'window/settings-show-failed': true,
      'regions/stale-revision': true,
      'regions/unsafe-revision': true,
      'regions/revision-exhausted': true,
      'regions/invalid-dpi-scale': true,
      'regions/too-many': true,
      'regions/invalid-id': true,
      'regions/duplicate-id': true,
      'regions/invalid-geometry': true,
      'regions/stale-geometry': true,
      'regions/stale-session': true,
      'regions/stale-document': true,
      'regions/invalid-document': true,
      'regions/session-exhausted': true,
      'ipc/rejected': true,
    } satisfies Record<IpcErrorCode, true>;
    expect(Object.keys(codes)).toEqual([...fixture.errorCodes, 'ipc/rejected']);
  });
});

describe('IPC-002 invokeCommand (mock transport)', () => {
  it('passes the command name and the flat argument object through', async () => {
    invoke.mockResolvedValue(fixture.get_settings_snapshot.response);
    await expect(invokeCommand('get_settings_snapshot')).resolves.toEqual(fixture.get_settings_snapshot.response);
    expect(invoke).toHaveBeenLastCalledWith('get_settings_snapshot', undefined);

    const request: DispatchFeatureRequest = { featureId: 1, action: 'open', requestId: 'req-2' };
    invoke.mockResolvedValue({ requestId: 'req-2', data: null });
    await expect(invokeCommand('dispatch_feature', request)).resolves.toEqual({ requestId: 'req-2', data: null });
    expect(invoke).toHaveBeenLastCalledWith('dispatch_feature', request);
  });

  it('keeps Rust errors and wraps everything else as ipc/rejected', async () => {
    const refused = { code: 'dispatch/unknown-action', message: 'action delete-all is not allowed for feature 1' };
    invoke.mockRejectedValue(refused);
    await expect(invokeCommand('dispatch_feature', { featureId: 1, action: 'delete-all', requestId: 'r' })).rejects.toEqual(refused);

    invoke.mockRejectedValue('update_setting not allowed. Permissions associated with this command: allow-update-setting');
    await expect(invokeCommand('get_feature_status')).rejects.toMatchObject({ code: 'ipc/rejected' });

    expect(toIpcError(new Error('boom'))).toEqual({ code: 'ipc/rejected', message: 'Error: boom' });
    expect(toIpcError({ code: 7, message: 'not ours' }).code).toBe('ipc/rejected');
    expect(toIpcError(undefined).code).toBe('ipc/rejected');
  });
});

// D-090 R2: the frontend never invents an identity. It waits for the host's token and fails
// closed without one. The token script itself is checked in Rust (commands::tests::token_in).
describe('D-090 awaitDocumentToken', () => {
  const TOKEN = '3-0f8e2c1a3b4d4e5f8a9b0c1d2e3f4a5b';
  const page = () => Object.assign(new EventTarget(), {} as Record<string, unknown>);
  const deliver = (target: EventTarget & Record<string, unknown>, token: unknown) => {
    target.__REVA_DOCUMENT_TOKEN__ = token;
    target.dispatchEvent(new Event('reva:document-token'));
  };

  it('takes a token that is already there', async () => {
    const target = page();
    target.__REVA_DOCUMENT_TOKEN__ = TOKEN;
    await expect(awaitDocumentToken(target, 10)).resolves.toBe(TOKEN);
  });

  it('waits for the token event and ignores malformed values', async () => {
    vi.useFakeTimers();
    try {
      const target = page();
      const waiting = awaitDocumentToken(target, 1000);
      deliver(target, 'not-a-token');
      deliver(target, TOKEN.toUpperCase());
      deliver(target, '0f8e2c1a3b4d4e5f8a9b0c1d2e3f4a5b');
      deliver(target, `3-${'0'.repeat(32)}`);
      deliver(target, '9007199254740992-0f8e2c1a3b4d4e5f8a9b0c1d2e3f4a5b');
      deliver(target, TOKEN);
      await expect(waiting).resolves.toBe(TOKEN);
    } finally {
      vi.useRealTimers();
    }
  });

  it('rejects without a token instead of inventing one', async () => {
    vi.useFakeTimers();
    try {
      const target = page();
      const waiting = awaitDocumentToken(target, 1000);
      const settled = expect(waiting).rejects.toThrow('no token');
      vi.advanceTimersByTime(1000);
      await settled;
      deliver(target, TOKEN); // too late: the listener is gone and nothing throws
    } finally {
      vi.useRealTimers();
    }
  });
});

// D-090 R3: the exact script the host evaluates (Rust checks it equals this fixture sample). It
// installs the token once into the context it runs in, sealed, and reports `held:<generation>`
// for every later script, which the host turns into a revocation.
describe('D-090 R3 host token script', () => {
  const { token, script } = fixture.get_bootstrap_state.tokenScript;
  // Evaluates the script with `window` bound to a fake page, as ExecuteScript does in a document.
  const run = (page: EventTarget, source: string): unknown => new Function('window', `return ${source}`)(page);

  it('installs once, sealed, raises the event, then reports what the context holds', async () => {
    const page = new EventTarget();
    let events = 0;
    page.addEventListener('reva:document-token', () => (events += 1));
    expect(run(page, script)).toBe('installed');
    expect(events).toBe(1);
    await expect(awaitDocumentToken(page, 10)).resolves.toBe(token);

    const later = script.replace(token, '5-1f8e2c1a3b4d4e5f8a9b0c1d2e3f4a5b');
    expect(run(page, later)).toBe('held:3');
    expect(run(page, script)).toBe('held:3');
    expect(events).toBe(1);
    run(page, 'window.__REVA_DOCUMENT_TOKEN__ = "9-ffffffffffffffffffffffffffffffff"');
    expect(run(page, 'delete window.__REVA_DOCUMENT_TOKEN__')).toBe(false);
    expect((page as unknown as Record<string, unknown>).__REVA_DOCUMENT_TOKEN__).toBe(token);
  });

  it('reports held for a context that already defined the global', () => {
    const page = Object.assign(new EventTarget(), { __REVA_DOCUMENT_TOKEN__: 'something-else' });
    expect(run(page, script)).toBe('held:something');
  });
});
