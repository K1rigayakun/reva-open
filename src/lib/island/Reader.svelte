<script lang="ts">
  import { onMount } from 'svelte';
  import { getCurrentWindow } from '@tauri-apps/api/window';
  import DocumentView from './DocumentView.svelte';
  import { metrics, table, type Format } from './document';
  import { readResult, type Reading } from './reader';
  import './surface.css';

  // Only passive views are available here. Never pass a writable mode from IPC.
  const labels = {
    text: 'Teks', summary: 'Ringkasan', table: 'Tabel', bars: 'Batang', line: 'Garis',
    pie: 'Lingkaran', diagram: 'Poin penting', timeline: 'Garis waktu', flow: 'Alur',
    checks: 'Analisis', compare: 'Perbandingan'
  } satisfies Partial<Record<Format, string>>;
  type View = keyof typeof labels;
  function views(result: Reading) {
    const { doc, format, reference } = result;
    const rows = table(doc);
    const original: View = doc.text.trim() ? 'text' : 'table';
    const first: View = typeof format === 'string' && Object.hasOwn(labels, format) &&
      (format !== 'compare' || reference) && (format !== 'text' || doc.text.trim())
      ? format as View : format === 'excel' ? 'table' : original;
    const modes: View[] = [first, 'summary', original];
    if (doc.rows.length || rows[0]?.length > 1) {
      modes.push('table');
      if (metrics(rows).length) modes.push('bars', 'line', 'pie');
    }
    return modes.filter((mode, index) => modes.indexOf(mode) === index);
  }

  let reading = $state.raw<Reading>();
  let failed = $state(false);
  let view = $state<View>('summary');
  let options = $state.raw<View[]>([]);
  const prose = $derived(['summary', 'text', 'timeline', 'flow', 'diagram'].includes(view));
  let viewport = $state<HTMLElement>();
  let fullscreen = $state(false);
  let changing = $state(false);
  let warning = $state('');
  const screenLabel = $derived(fullscreen ? 'Keluar dari layar penuh' : 'Layar penuh');

  onMount(() => {
    let disposed = false;
    void readResult().then(result => {
      if (disposed) return;
      options = views(result);
      view = options[0];
      reading = result;
    }).catch(() => {
      if (!disposed) failed = true;
    });
    void getCurrentWindow().isFullscreen().then(value => {
      if (!disposed && !changing) fullscreen = value;
    }).catch(() => { /* A subsequent explicit toggle can retry the query. */ });
    return () => { disposed = true };
  });

  async function changeScreen(exit = false) {
    if (changing) return;
    changing = true;
    warning = '';
    try {
      const win = getCurrentWindow();
      const current = await win.isFullscreen();
      const next = !exit && !current;
      if (next !== current) await win.setFullscreen(next);
      fullscreen = next;
    } catch {
      warning = 'Mode layar penuh belum bisa diubah. Coba lagi.';
    } finally {
      changing = false;
    }
  }

  function keydown(event: KeyboardEvent) {
    if (event.defaultPrevented || event.ctrlKey || event.altKey || event.metaKey || event.isComposing) return;
    if (event.key !== 'F11' && !(event.key === 'Escape' && fullscreen)) return;
    event.preventDefault();
    if (!event.repeat) void changeScreen(event.key === 'Escape');
  }

  function select(mode: View) {
    if (view === mode) return;
    view = mode;
    viewport?.scrollTo(0, 0);
  }
</script>

<svelte:window onkeydown={keydown} />

<main class="reader">
  <header>
    <div class="brand">
      <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" aria-hidden="true">
        <path d="M2 10v4m4-8v12m4-15v18m4-15v12m4-10v8m4-6v4"/>
      </svg>
      <span>REVA</span>
    </div>
    {#if reading}
      <nav aria-label="Tampilan dokumen">
        {#each options as mode (mode)}
          <button type="button" aria-pressed={view === mode} onclick={() => select(mode)}>{labels[mode]}</button>
        {/each}
      </nav>
    {/if}
    <button type="button" class="screen" aria-label={screenLabel} title={screenLabel + ' (F11)'}
      aria-pressed={fullscreen} disabled={changing} onclick={() => changeScreen()}>
      <svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor"
        stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
        <path d={fullscreen
          ? 'M9 3v6H3m12-6v6h6M3 15h6v6m6 0v-6h6'
          : 'M3 9V3h6m6 0h6v6m0 6v6h-6m-6 0H3v-6'}/>
      </svg>
      <span>{screenLabel}</span>
    </button>
  </header>

  {#if warning}<p role="alert">{warning}</p>{/if}
  {#if reading}
    <section class="surface reading" aria-label={reading.doc.name} bind:this={viewport}>
      <div class={['content', { prose }]}>
        <DocumentView doc={reading.doc} reference={reading.reference}
          prompt={reading.prompt} format={view} save={() => {}} />
      </div>
    </section>
  {:else if failed}
    <p class="state" role="alert">Hasil ini tidak tersedia. Buka kembali dokumennya dari REVA.</p>
  {:else}
    <p class="state" role="status">Menyiapkan dokumen…</p>
  {/if}
</main>

<style>
  .reader {
    --ink: var(--reva-accent, #dfc6ff);
    --backdrop: var(--reva-base, #37384b);
    --gap: clamp(12px, 2.2vw, 34px);
    width: 100%;
    height: 100%;
    display: flex;
    flex-direction: column;
    gap: var(--gap);
    padding: var(--gap);
    background:
      radial-gradient(ellipse at 12% 0%, color-mix(in srgb, var(--ink) 11%, transparent), transparent 64%),
      linear-gradient(145deg, color-mix(in srgb, var(--backdrop) 30%, #15161e),
        color-mix(in srgb, var(--backdrop) 10%, #0f1016) 88%);
    color: #faf9ff;
  }
  :global(html[data-material=glass]) .reader {
    --ink: #49414f;
    --reva-accent: #634482;
    color: #25232a;
    background:
      radial-gradient(ellipse at 0% 20%, #f4f0f9, transparent 70%),
      linear-gradient(135deg, #fdfdfd, #e1e3e6);
  }
  :global(html[data-material=glass]) .reader .surface {
    color: inherit;
    text-shadow: none;
    background: var(--reva-glass), #ffffff6b;
  }
  :global(html[data-material=glass]) .reader :global(:is(.meta,.meta .sub,.sub,.heading,.source,.muted,.caption,small,td,th,.state,p)) { color: inherit }
  :global(html[data-material=glass]) .reader nav { background: #3222400e; gap: 3px; border-color: #32224016 }
  :global(html[data-material=glass]) .reader nav button:not([aria-pressed=true]) { background: transparent }
  :global(html[data-material=glass]) .reader nav button:not([aria-pressed=true]):hover { background: #fff9 }
  :global(html[data-material=glass]) .reader .content :global(:is(td,th,.meta,.point,.diff div)) { border-color: #2c22381c }
  :global(html[data-material=glass]) .reader :global(:is(input,select,button)) {
    color: inherit;
    background-color: #ffffff70;
    border-color: #28222d26;
  }
  :global(html[data-material=glass]) .reader :global(button[aria-pressed=true]) {
    background: #403749;
    color: white;
  }
  :global(html[data-material=glass]) .reader :global(input::placeholder) { color: #55515a }
  :global(html[data-material=glass]) .reader .content :global(thead th) { background: #ececf0 }
  header, .brand, nav, button { display: flex; align-items: center }
  header { gap: clamp(12px, 2vw, 28px); justify-content: space-between }
  .brand { gap: 10px; font-size: 15px; font-weight: 650; letter-spacing: 1.4px }
  .brand svg { color: var(--ink) }
  nav {
    min-width: 0;
    overflow-x: auto;
    padding: 4px;
    border-radius: 22px;
    background: #09091145;
    border: 1px solid #ffffff17;
    scrollbar-width: thin;
  }
  button {
    border: none;
    border-radius: 20px;
    padding: 8px clamp(12px, 1.2vw, 20px);
    cursor: pointer;
    white-space: nowrap;
    color: #dfdeeb;
    font: 500 14px/1.25 var(--type-family);
    background: transparent;
  }
  button:hover { color: white; background: #ffffff17 }
  button:focus-visible, .reading:focus-visible { outline: 2px solid var(--ink); outline-offset: -2px }
  nav button[aria-pressed=true] { background: var(--ink); color: #22182d; font-weight: 600 }
  .screen { flex: none; gap: 9px; padding: 10px 14px; border: 1px solid #ffffff26 }
  .state { margin: auto; font-size: 16px }
  p { text-align: center; margin: 0; color: #e6deed }
  .reading {
    min-height: 0;
    flex: 1;
    overflow: auto;
    scrollbar-gutter: stable both-edges;
    padding: clamp(18px, 3vw, 54px) clamp(8px, 2.5vw, 48px);
    background: linear-gradient(#161720b8, #12121ad1), var(--reva-panel, #2b2b38);
    background-color: #252630;
    border-radius: clamp(18px, 2.5vw, 34px);
    font-size: clamp(15px, 1.2vw, 19px);
    overflow-wrap: anywhere;
  }
  .content { max-width: 1600px; margin-inline: auto }
  .prose { max-width: 82ch }
  .content :global(.heading) { align-items: baseline; gap: 14px; flex-wrap: wrap }
  .content :global(.heading strong) { font-size: clamp(20px, 2vw, 31px); font-weight: 580; letter-spacing: -.4px }
  .content :global(.heading .source) { font-size: .94em; flex: 1 1 240px; white-space: normal }
  .content :global(.meta) { margin: 12px 0 22px; padding-bottom: 18px; border-bottom: 1px solid #fff2 }
  .content :global(small) { font-size: .86em }
  .content :global(.meta :is(input,select)) { width: min(42%, 230px); font-size: .94em; padding: 8px 12px }
  .content :global(option) { color: white; background: #272734 }
  .content :global(article), .content :global(li) { line-height: 1.78 }
  .content :global(ul) { padding-left: 1.3em }
  .content :global(ul li::marker) { color: var(--ink) }
  .content :global(ul li + li) { margin-top: 1.15em }
  .content :global(.trend svg) { height: auto; max-height: 42vh }
  .content :global(.disk) { width: clamp(120px, 27vw, 400px); position: sticky; top: 0 }
  .content :global(.chart.split) { gap: clamp(20px, 4vw, 72px) }
  .content :global(.point) { padding: 11px 6px }
  .content :global(.grid) { max-height: 65vh; overflow: auto }
  .content :global(thead th) { position: sticky; top: 0; z-index: 1; background: #343342 }
  .content :global(td), .content :global(th) { padding: .72em .9em }
  @media (max-width: 920px) {
    .screen span { display: none }
    .screen { padding: 10px }
  }
  @media (max-width: 720px) {
    header { flex-wrap: wrap; gap: 10px }
    nav { order: 1; max-width: 100%; margin: auto }
    .content :global(.disk) { position: static }
    .content :global(.chart.split) { display: block }
    .content :global(.chart .disk) { margin: 0 auto 16px }
  }
  @media (max-width: 540px) {
    .content :global(.meta .grow) { flex-basis: 100% }
    .content :global(.meta :is(input,select)) { flex: 1 }
    .content :global(.map) { display: block }
    .content :global(.point) { flex-wrap: wrap }
    .content :global(.heading) { gap: 3px }
  }
  @media (max-height: 480px) {
    .reader { --gap: 8px }
    .brand, .screen span { display: none }
    .screen { padding: 9px }
    header { flex-wrap: nowrap }
    nav { order: 0; margin: 0 }
    .reading { padding-block: 12px }
    .content :global(.meta) { margin: 6px 0 12px; padding-bottom: 9px }
  }
</style>
