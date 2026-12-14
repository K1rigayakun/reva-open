import { describe, expect, it, vi } from 'vitest';
import {
  EVENT_VERSION,
  onEvent,
  type EventMap,
  type PermissionStatusChanged,
  type SafeModeChanged,
  type SafeModeMode,
  type SafeModeTrigger,
} from '../../src/lib/services/event-client';
import type { PermissionState } from '../../src/lib/services/tauri-client';
import { PermissionStore } from '../../src/lib/state/permission-state.svelte';
import fixture from './event-contract.fixture.json';

// CORE-001 / SAFE-004, TypeScript side. The fixture is what the Rust core emitted for one fixed
// scenario (src-tauri/src/app/tests/policy.rs compares against the same file). The Tauri event
// transport is mocked: this proves the client types and the store, not delivery into WebView2.

type Handler = (event: { payload: unknown }) => void;
const listeners = vi.hoisted(() => new Map<string, (event: { payload: unknown }) => void>());
vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn((name: string, handler: Handler) => {
    listeners.set(name, handler);
    return Promise.resolve(() => listeners.delete(name));
  }),
}));

const { events } = fixture;
const payloadsOf = <K extends keyof EventMap>(name: K) =>
  events.filter((event) => event.name === name).map((event) => event.payload as unknown as EventMap[K]);

describe('CORE-001 event payloads match the shared wire fixture', () => {
  it('every event is versioned and the sequence has no gap', () => {
    expect(events.length).toBeGreaterThan(0);
    events.forEach((event, index) => {
      expect(event.payload.eventVersion).toBe(EVENT_VERSION);
      expect(event.payload.sequence).toBe(index + 1);
    });
    const names = { 'safe-mode:changed': true, 'permission:status-changed': true } satisfies Record<keyof EventMap, true>;
    expect([...new Set(events.map((event) => event.name))].sort()).toEqual(Object.keys(names).sort());
  });

  it('safe-mode:changed has exactly the typed fields and enum values', () => {
    const sample = {
      eventVersion: 1,
      sequence: 10,
      mode: 'active',
      trigger: 'process',
      processName: 'VALORANT-Win64-Shipping.exe',
      disabledFeatureIds: [4, 32, 68, 158, 168, 223, 230, 235, 236],
    } satisfies SafeModeChanged;
    const changes = payloadsOf('safe-mode:changed');
    expect(changes).toContainEqual(sample);
    for (const change of changes) expect(Object.keys(change).sort()).toEqual(Object.keys(sample).sort());

    const modes = { active: true, restoring: true, inactive: true } satisfies Record<SafeModeMode, true>;
    expect([...new Set(changes.map((change) => change.mode))].sort()).toEqual(Object.keys(modes).sort());
    // `startup` is the state before the first report; the backend never announces it.
    const triggers = {
      startup: false,
      process: true,
      'detector-unavailable': true,
      'detection-stale': true,
      cleared: true,
    } satisfies Record<SafeModeTrigger, boolean>;
    const announced = Object.entries(triggers).flatMap(([trigger, sent]) => (sent ? [trigger] : []));
    expect([...new Set(changes.map((change) => change.trigger))].sort()).toEqual(announced.sort());
    // Only `inactive` reports nothing held off.
    for (const change of changes) expect(change.disabledFeatureIds.length === 0).toBe(change.mode === 'inactive');
  });

  it('permission:status-changed has exactly the typed fields and enum values', () => {
    const sample = {
      eventVersion: 1,
      sequence: 8,
      permission: 'camera',
      state: 'granted',
      activeFeatureIds: [158],
      sourceFeatureId: 158,
    } satisfies PermissionStatusChanged;
    const statuses = payloadsOf('permission:status-changed');
    expect(statuses).toContainEqual(sample);
    for (const status of statuses) expect(Object.keys(status).sort()).toEqual(Object.keys(sample).sort());

    const states = { granted: true, pending: true } satisfies Record<PermissionState, true>;
    expect([...new Set(statuses.map((status) => status.state))].sort()).toEqual(Object.keys(states).sort());
  });
});

describe('SAFE-004 the permission store reflects permission:status-changed', () => {
  it('starts fail-closed and follows the scenario to the revoke', () => {
    const store = new PermissionStore();
    expect(store.state('camera')).toBe('pending');
    expect(store.activeFeatureIds('camera')).toEqual([]);

    const seen: Array<[PermissionState, number[]]> = [];
    for (const status of payloadsOf('permission:status-changed')) {
      store.apply(status);
      if (status.permission === 'camera') seen.push([store.state('camera'), store.activeFeatureIds('camera')]);
    }
    // Granted, session running (indicator on), stopped by Safe Mode (indicator off), revoked.
    expect(seen).toEqual([
      ['granted', []],
      ['granted', [158]],
      ['granted', []],
      ['pending', []],
    ]);
    expect(store.state('windows_system_control')).toBe('granted');
    expect(store.state('microphone')).toBe('pending');
  });

  it('drops an event that is older than the one it holds', () => {
    const store = new PermissionStore();
    const [granted, running] = payloadsOf('permission:status-changed').filter((status) => status.permission === 'camera');
    store.apply(running);
    store.apply(granted);
    store.apply(running);
    expect(store.activeFeatureIds('camera')).toEqual([158]);
  });

  it('follows the backend through the event client and ignores other payload versions', async () => {
    const store = new PermissionStore();
    const disconnect = await store.connect();
    const emit = listeners.get('permission:status-changed');
    expect(emit).toBeDefined();
    const [granted] = payloadsOf('permission:status-changed').filter((status) => status.permission === 'camera');

    emit?.({ payload: { ...granted, eventVersion: EVENT_VERSION + 1 } });
    expect(store.state('camera')).toBe('pending');
    emit?.({ payload: granted });
    expect(store.state('camera')).toBe('granted');

    disconnect();
    expect(listeners.has('permission:status-changed')).toBe(false);

    const heard: SafeModeChanged[] = [];
    await onEvent('safe-mode:changed', (change) => heard.push(change));
    for (const change of payloadsOf('safe-mode:changed')) listeners.get('safe-mode:changed')?.({ payload: change });
    expect(heard.map((change) => change.mode)).toEqual(['active', 'active', 'restoring', 'inactive', 'active', 'restoring', 'inactive', 'active']);
  });
});
