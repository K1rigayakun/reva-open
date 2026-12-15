<script lang="ts">
  import { isTauri } from '@tauri-apps/api/core';
  import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
  import Island from './lib/island/Island.svelte';
  import { mountTheme } from './lib/island/theme';
  import Workspace from './lib/island/Workspace.svelte';
  import Reader from './lib/island/Reader.svelte';
  import Notes from './lib/island/Notes.svelte';
  import Transcript from './lib/voice/Transcript.svelte';
  import VoiceBar from './lib/voice/VoiceBar.svelte';

  let mounted = $state(false);
  let hostMode = $state<'tauri-webview2' | 'browser-dev'>('browser-dev');
  let windowLabel = $state('browser');
  let bridgeError = $state<string | null>(null);
  let pingCount = $state(0);
  $effect(() => {
    if (mounted && hostMode === 'tauri-webview2') return mountTheme(windowLabel);
  });

  $effect(() => {
    mounted = true;

    if (isTauri()) {
      hostMode = 'tauri-webview2';
      try {
        windowLabel = getCurrentWebviewWindow().label;
        bridgeError = null;
      } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        bridgeError = message;
        windowLabel = 'error';
        console.error('[SYS-1B-UI] Failed to query Tauri WebviewWindow label:', error);
      }
    } else {
      hostMode = 'browser-dev';
      windowLabel = 'vite-dev';
      bridgeError = null;
    }
  });

  function handlePing(): void {
    pingCount += 1;
  }
</script>

{#if mounted && !bridgeError && windowLabel === 'transcript'}
  <Transcript />
{:else if mounted && !bridgeError && windowLabel === 'settings'}
  <Workspace />
{:else if mounted && !bridgeError && windowLabel.startsWith('reader-')}
  <Reader />
{:else if mounted && !bridgeError && windowLabel.startsWith('paper-')}
  <Notes floatingId={windowLabel.slice(6)} />
{:else if mounted && !bridgeError && windowLabel === 'island'}
  <Island />
{:else if mounted && !bridgeError && hostMode === 'browser-dev'}
  <VoiceBar native={false} {pingCount} ping={handlePing} />
{:else}
<main class="scaffold-viewport" aria-label="Reva frontend scaffold">
  <section
    class="scaffold-shell"
    data-testid="reva-scaffold-shell"
    data-mounted={mounted}
    data-host-mode={hostMode}
  >
    <div class="scaffold-brand">
      <svg
        class="scaffold-icon"
        width="16"
        height="16"
        viewBox="0 0 16 16"
        fill="none"
        aria-hidden="true"
      >
        <rect
          x="1.5"
          y="4"
          width="13"
          height="8"
          rx="4"
          stroke="currentColor"
          stroke-width="1.5"
        />
        <circle cx="5.5" cy="8" r="1.5" fill="currentColor" />
      </svg>
      <span class="scaffold-title">Reva</span>
      <span class="scaffold-badge" data-status={mounted ? 'ready' : 'init'}>
        {mounted ? 'SVELTE 5 MOUNTED' : 'INIT'}
      </span>
    </div>

    <dl class="scaffold-meta" aria-label="Runtime status">
      <div class="meta-item">
        <dt>Slice</dt>
        <dd>SYS-1B-UI</dd>
      </div>
      <div class="meta-item">
        <dt>Host</dt>
        <dd>{hostMode}</dd>
      </div>
      <div class="meta-item">
        <dt>Window</dt>
        <dd>{windowLabel}</dd>
      </div>
    </dl>

    {#if bridgeError}
      <span
        class="scaffold-error"
        role="alert"
        data-testid="reva-bridge-error"
        title={bridgeError}
      >
        Bridge error: {bridgeError}
      </span>
    {/if}

    <button type="button" class="scaffold-button" onclick={handlePing}>
      Ping ({pingCount})
    </button>
  </section>
</main>
{/if}

<style>
  .scaffold-viewport {
    display: flex;
    justify-content: center;
    align-items: center;
    width: 100%;
    height: 100%;
    padding: 4px 8px;
    background: transparent;
  }

  .scaffold-shell {
    display: flex;
    flex-direction: row;
    align-items: center;
    justify-content: space-between;
    gap: var(--spacing-grid-gap);
    width: min(100%, 760px);
    min-height: 40px;
    height: min(var(--size-main-compact-height), calc(100% - 2px));
    padding: 4px var(--spacing-capsule-compact-padding);
    border-radius: var(--shape-capsule-radius);
    background: var(--glass-base);
    backdrop-filter: var(--glass-backdrop-filter);
    border: var(--glass-inner-border);
    box-shadow: inset 0 1px 0 0 var(--glass-top-lip);
    color: var(--text-primary);
    overflow: hidden;
  }

  .scaffold-brand {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    flex-shrink: 0;
  }

  .scaffold-icon {
    color: var(--accent-primary);
    flex-shrink: 0;
  }

  .scaffold-title {
    font-size: 13px;
    font-weight: 600;
    letter-spacing: 0.01em;
    white-space: nowrap;
  }

  .scaffold-badge {
    padding: 2px 7px;
    border-radius: var(--shape-control-radius);
    background: var(--glass-tile-surface);
    color: var(--status-success);
    font-size: 10px;
    font-weight: 600;
    letter-spacing: 0.03em;
    white-space: nowrap;
  }

  .scaffold-meta {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 0;
    min-width: 0;
    flex: 1 1 auto;
    justify-content: center;
  }

  .meta-item {
    display: inline-flex;
    align-items: baseline;
    gap: 4px;
    padding: 3px 8px;
    border-radius: var(--shape-control-radius);
    background: var(--glass-tile-surface);
    min-width: 0;
    white-space: nowrap;
  }

  .meta-item dt {
    color: var(--text-secondary);
    font-size: 11px;
  }

  .meta-item dd {
    margin: 0;
    font-size: 11px;
    font-weight: 600;
    color: var(--text-primary);
  }

  .scaffold-error {
    padding: 3px 8px;
    border-radius: var(--shape-control-radius);
    background: var(--glass-tile-surface);
    color: var(--status-danger);
    font-size: 11px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    max-width: 180px;
  }

  .scaffold-button {
    appearance: none;
    border: var(--glass-inner-border);
    border-radius: var(--shape-control-radius);
    background: var(--glass-tile-surface);
    color: var(--text-primary);
    font-family: inherit;
    font-size: 11px;
    font-weight: 600;
    line-height: 1;
    padding: 6px 10px;
    cursor: pointer;
    white-space: nowrap;
    flex-shrink: 0;
    transition: border-color 120ms ease;
  }

  .scaffold-button:hover {
    border-color: var(--accent-primary);
  }

  .scaffold-button:focus-visible {
    outline: 2px solid var(--accent-primary);
    outline-offset: 2px;
  }

  @media (max-width: 560px) {
    .scaffold-shell {
      gap: 6px;
      padding: 4px 8px;
    }

    .meta-item dt {
      display: none;
    }
  }
</style>
