<script module lang="ts">
  export const transcriptDelayKey = 'reva.transcriptAutoCloseSeconds';
  export const transcriptDelays = [
    [0, 'Sampai saya tutup'], [15, 'Setelah 15 detik'], [30, 'Setelah 30 detik'],
    [60, 'Setelah 1 menit'], [120, 'Setelah 2 menit'],
  ] as const;

  export function transcriptDelay(): number {
    try {
      const saved = localStorage.getItem(transcriptDelayKey);
      return transcriptDelays.find(([seconds]) => String(seconds) === saved)?.[0] ?? 0;
    } catch { return 0; }
  }
</script>

<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
  import IslandIcon from './IslandIcon.svelte';
  let current = $state('');
  let closing = $state<'manual' | 'automatic' | null>(null);
  let panel = $state<HTMLElement>();
  let body = $state<HTMLElement>();
  let ticket = 0;
  let disposed = false;
  let playing = false;
  let timer: ReturnType<typeof setTimeout>;

  function cancel() {
    clearTimeout(timer);
    ticket++;
    closing = null;
  }

  function reading() {
    const selection = document.getSelection();
    return playing || panel?.matches(':hover, :focus-within') ||
      (body && selection && !selection.isCollapsed && selection.containsNode(body, true));
  }

  function close(mode: 'manual' | 'automatic') {
    if (disposed || closing === 'manual') return;
    cancel();
    const version = ticket;
    closing = mode;
    const duration = matchMedia('(prefers-reduced-motion: reduce)').matches ? 0 : 245;
    timer = setTimeout(() => {
      if (version !== ticket) return;
      if (mode === 'automatic' && (reading() || !transcriptDelay())) {
        cancel();
        return;
      }
      current = '';
      closing = null;
      void getCurrentWebviewWindow().hide();
    }, duration);
  }

  // An interaction can also interrupt an automatic fade. Explicit dismissal always wins.
  function restart() {
    if (disposed || !current || closing === 'manual') return;
    cancel();
    const seconds = transcriptDelay();
    if (!seconds || reading()) return;
    const version = ticket;
    timer = setTimeout(() => {
      if (version === ticket && !reading() && transcriptDelay() === seconds) close('automatic');
    }, seconds * 1000);
  }

  onMount(() => {
    const win = getCurrentWebviewWindow();
    const listeners = [
      win.listen<boolean>('voice:playing', event => {
        if (disposed || playing === event.payload) return;
        playing = event.payload;
        restart();
      }),
      win.listen<string>('voice:transcript', event => {
        if (disposed) return;
        const text = event.payload.trim();
        if (!text) { close('manual'); return; }
        cancel();
        current = text;
        const version = ticket;
        void tick().then(() => {
          if (version !== ticket) return;
          body?.scrollTo(0, 0);
          restart();
        });
      }),
    ];
    function preference(event: StorageEvent) {
      if (event.key === transcriptDelayKey || event.key === null) restart();
    }
    window.addEventListener('storage', preference);
    document.addEventListener('selectionchange', restart);
    return () => {
      disposed = true;
      cancel();
      window.removeEventListener('storage', preference);
      document.removeEventListener('selectionchange', restart);
      for (const listener of listeners) void listener.then(off => off());
    };
  });
</script>

{#if current}
  <aside bind:this={panel} class:closing={!!closing} aria-label="Transkrip jawaban"
    onpointerenter={restart} onpointerleave={restart} onfocusin={restart} onfocusout={restart}>
    <header><IslandIcon name="sound" size={18}/> REVA <span>Transkrip</span>
      <button aria-label="Tutup transkrip" onclick={() => close('manual')}><IslandIcon name="close" size={17}/></button>
    </header>
    <article bind:this={body} aria-live="polite" onscroll={restart}>{current}</article>
  </aside>
{/if}
<style>
  aside{box-sizing:border-box;width:calc(100vw - 12px);display:flex;flex-direction:column;max-height:calc(100vh - 12px);margin:6px;padding:14px 17px 18px;
    border:1px solid #ffffff66;border-radius:24px;color:#fbfbff;font:15px/1.5 'Segoe UI Variable','Segoe UI',sans-serif;
    background:var(--reva-panel,linear-gradient(150deg,#626978cc,#222634d6));box-shadow:var(--reva-bevel,inset 0 2px 9px #ffffff25)}
  header{display:flex;align-items:center;gap:9px;color:var(--reva-accent,#dfc2ff);font-size:13px;font-weight:650}
  header span{color:#e7e7f0;font-weight:400}
  button{cursor:pointer;display:grid;place-items:center;margin-left:auto;border:none;border-radius:50%;width:28px;height:28px;background:#ffffff12;color:inherit}
  button:hover{background:#ffffff24}
  article{scrollbar-gutter:stable;min-height:0;overflow:auto;margin-top:9px;padding-right:6px;white-space:pre-wrap;overflow-wrap:anywhere;scrollbar-width:thin;user-select:text}
  :global(html[data-material='glass']) aside{
    position:relative;border-color:transparent;color:white;
    background:var(--reva-panel,var(--reva-glass,linear-gradient(145deg,#fff3,#16181c36)));
    backdrop-filter:var(--reva-frost,blur(16px) saturate(125%));
    text-shadow:var(--reva-legibility,0 1px 2px #000b,0 0 4px #0008);
    box-shadow:var(--reva-bevel,inset 0 1px 2px #fffc,inset 0 -2px 4px #fff4),0 2px 5px #0002;
  }
  :global(html[data-material='glass']) aside::before{
    content:'';position:absolute;inset:-1px;pointer-events:none;border-radius:inherit;padding:1px;
    background:linear-gradient(135deg,#fffffff5,#ffffff42 36%,#ffffff12 57%,#ffffffbb);
    mask:linear-gradient(#fff 0 0) content-box,linear-gradient(#fff 0 0);mask-composite:exclude;
  }
  :global(html[data-material='glass']) header,
  :global(html[data-material='glass']) header span{color:inherit}
  :global(html[data-material='glass']) header :global(svg){filter:drop-shadow(0 1px 1px #0009)}
  :global(html[data-material='glass']) article{font-weight:500;line-height:1.56}
  @media(prefers-reduced-motion:no-preference){
    aside{animation:arrive .33s cubic-bezier(.2,.84,.23,1) both}
    aside.closing{animation:leave .24s ease-in both}
    @keyframes arrive{from{opacity:0;transform:translateX(18px) scale(.96)}}
    @keyframes leave{to{opacity:0;transform:translateX(20px) scale(.94)}}
  }
</style>
