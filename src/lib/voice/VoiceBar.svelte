<script lang="ts">
  import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
  import { invoke } from '@tauri-apps/api/core';
  import { onMount, tick } from 'svelte';
  import Icon from './IslandIcon.svelte';
  import { attachBar } from './bar-host';
  import { observeTeardown } from './bar-lifecycle';
  import { createMeeting, SAMPLE, PEOPLE, DAYS, TIMES, type Receipt } from './meeting';
  import { browserAudio, createLocalAudio, type VoicePhase } from './local-audio';

  let { native, pingCount, ping }: { native: boolean; pingCount: number; ping: () => void } = $props();
  type DeskPage = 'ask' | 'today' | 'notes' | 'voice' | 'settings';
  const tabs = [
    ['ask','Tanya REVA','ask'], ['today','Hari ini','today'], ['notes','Catatan','notes'],
    ['voice','Suara','mic'], ['settings','Pengaturan','gear']
  ] as const;
  let openPage = $state<DeskPage | ''>('');
  async function openDesk(target: DeskPage) {
    if (!can()) return;
    try { await invoke('open_settings_window', {page:target}); }
    catch { indicate('Asisten belum bisa dibuka.'); }
  }
  let shortcutHint = $state('Alt + R + V');
  let folded = $state(false);
  let hidden = $state(false);
  let armed = $state(false);
  let listening = $state(false);
  let activeUntil = 0;
  let previous: PointerState | undefined;
  let hoverTimer: ReturnType<typeof setTimeout> | undefined;
  let idleTimer: ReturnType<typeof setTimeout> | undefined;
  let reply = $state('');
  let replyTimer: ReturnType<typeof setTimeout>;
  type PointerState = { zone: 'edge' | 'near' | 'over' | 'far'; covered: boolean };
  function expand() {
    clearTimeout(hoverTimer); hoverTimer = undefined;
    clearTimeout(idleTimer); idleTimer = undefined;
    if (!folded) return;
    folded = false;
    host?.fold(false);
  }
  function proximity(pointerState: PointerState) {
    const {zone, covered} = pointerState;
    const now = performance.now();
    const avoidTabs = covered && localStorage.getItem('reva.avoidTabs') !== 'off';
    hidden = avoidTabs || localStorage.getItem('reva.idle') === 'hide';
    if (previous?.covered !== covered || previous.zone !== zone) {
      clearTimeout(idleTimer); idleTimer = undefined;
      clearTimeout(hoverTimer); hoverTimer = undefined;
    }
    previous = pointerState;
    if (openPage || page !== 'home' || busy || listening || activeUntil > now) { expand(); return; }
    if (folded) {
      if (!hidden && (zone === 'near' || zone === 'edge')) expand();
      else if (zone === 'edge' && hoverTimer === undefined) {
        hoverTimer = setTimeout(() => { if (previous?.zone === 'edge' && !destroyed) expand(); }, 165);
      }
      return;
    }
    if (zone === 'far' && ready && idleTimer === undefined) {
      idleTimer = setTimeout(() => {
        idleTimer = undefined;
        if (!destroyed && previous?.zone === 'far' && page === 'home' && !openPage &&
            !busy && !listening && performance.now() >= activeUntil && ready) {
          folded = true;
          host?.fold(true);
        }
      }, avoidTabs ? 300 : 1600);
    }
  }
  function indicate(message: string) {
    shortcutHint = message;
    listening = message.startsWith('Mendengarkan');
    activeUntil = performance.now() + (listening ? 19000 : 4100);
    expand();
  }
  const desk = createMeeting();
  let model = $state.raw(desk.view());
  let rail: HTMLDivElement;
  let track = $state<HTMLDivElement>();
  let host: ReturnType<typeof attachBar> | undefined;
  let audio: ReturnType<typeof createLocalAudio> | undefined;
  let ready = $state(false);
  let notice = $state('Menyiapkan bilah');
  let voice = $state('Ketik atau tahan untuk bicara');
  let transcript = $state(SAMPLE);
  let phase = $state<VoicePhase | 'manual'>('manual');
  let blocked = $state(false);
  const busy = $derived(phase === 'checking' || phase === 'activating' || phase === 'recording' || phase === 'finishing');
  const usable = $derived((phase === 'manual' || phase === 'final') && !!transcript.trim());
  let page = $state<'home' | 'command' | 'answer' | 'schedule' | 'topic' | 'preview' | 'history' | 'keys'>('home');
  let keyTarget = $state<'command' | 'topic'>('command');
  let keyGroup = $state(0);
  let chunk = $state(0);
  let voiceTicket: ReturnType<typeof desk.beginVoice> | undefined;
  let mouseHeld = false;
  let captureWatch: ReturnType<typeof setInterval> | undefined;
  let pointer: number | undefined;
  let owner: HTMLButtonElement | undefined;
  let destroyed = false;
  const groups = ['abcdefghi', 'jklmnopqr', 'stuvwxyz', '0123456789', '.,?!:-()'];
  const pages = $derived(model.preview?.display.match(/.{1,42}/g) ?? []);
  const can = () => !!host?.can() && !destroyed;
  function refresh() {
    if (destroyed) return;
    const next = desk.view();
    if (phase === 'manual' && next.active !== model.active) transcript = '';
    model = next;
  }
  function detach() {
    clearInterval(captureWatch); captureWatch = undefined;
    const id = pointer, button = owner;
    pointer = undefined; owner = undefined; mouseHeld = false;
    try { if (id !== undefined && button?.hasPointerCapture(id)) button.releasePointerCapture(id); }
    catch { /* pointer sudah berakhir */ }
  }
  function updateAudio(message: string, next?: VoicePhase) {
    if (destroyed) return;
    voice = message; blocked = !!audio?.blocked();
    if (!next) return;
    phase = next;
    if (next === 'failed' || next === 'final') detach();
    if (next === 'failed') {
      voiceTicket = undefined; transcript = ''; desk.interrupt('Suara batal.'); refresh();
    }
  }
  function silence() {
    detach(); audio?.interrupt();
    if (busy || phase === 'final') updateAudio('Suara batal. Gunakan ketik.', 'failed');
  }
  function processInput() {
    if (!can() || !usable) return;
    const text = transcript, ticket = voiceTicket;
    const spoken = phase === 'final';
    if (!spoken && desk.view().active !== model.active) { refresh(); return; }
    voiceTicket = undefined; transcript = ''; phase = 'manual';
    silence();
    if (spoken) desk.consumeVoice(ticket, text);
    else desk.turn(text);
    refresh(); show(model.preview ? 'preview' : 'answer');
  }
  function suspend() { if (destroyed) return; silence(); desk.interrupt('Interupsi atau perubahan layout.'); refresh(); }
  function show(next: typeof page) {
    page = next; chunk = 0;
    void tick().then(() => { if (!destroyed && track) track.scrollLeft = 0; });
  }
  function run(action: () => unknown, next: typeof page = 'answer') {
    if (!can()) return;
    silence(); action(); refresh(); show(next);
  }
  function changeText(value: string) {
    if (!can()) return;
    silence(); desk.interrupt('Transkrip berubah.'); phase = 'manual'; transcript = value.slice(0, 400); refresh();
  }
  function editTopic(value: string) {
    if (!can()) return;
    silence(); desk.edit('topic', value.slice(0, 140)); refresh();
  }
  function keys(target: 'topic' | 'command') {
    if (!can()) return;
    suspend(); keyTarget = target; keyGroup = 0; show('keys');
  }
  function typeKey(char: string) {
    const old = keyTarget === 'topic' ? model.active?.topic ?? '' : transcript;
    const value = char === 'hapus' ? old.slice(0, -1) : char === 'bersih' ? '' : old + char;
    if (keyTarget === 'topic') editTopic(value); else changeText(value);
  }
  function hold(e: PointerEvent) {
    if (!can() || !e.isTrusted || !e.isPrimary || e.button !== 0 || (e.buttons & 1) === 0 || pointer !== undefined || !audio) return;
    const element = e.currentTarget;
    if (!(element instanceof HTMLButtonElement)) return;
    if (busy || blocked) return;
    silence(); transcript = ''; phase = 'checking';
    const ticket = desk.beginVoice(); refresh();
    pointer = e.pointerId; owner = element; mouseHeld = e.pointerType === 'mouse';
    try {
      element.setPointerCapture(e.pointerId);
      if (!element.hasPointerCapture(e.pointerId)) throw new Error('capture');
    } catch { updateAudio('Tahan gagal. Gunakan ketik.', 'failed'); return; }
    if (!can() || audio.blocked()) { updateAudio('Audio belum siap. Gunakan ketik.', 'failed'); return; }
    captureWatch = setInterval(() => {
      if (pointer !== undefined && !ownsCapture()) suspend();
    }, 100);
    void audio.hold(text => {
      if (!can() || !desk.finishVoice(ticket, text)) return false;
      voiceTicket = ticket; transcript = text; refresh(); show('command'); return true;
    });
  }
  function checkButtons(e: MouseEvent) {
    if (pointer === undefined || !e.isTrusted) return;
    if (e instanceof PointerEvent) {
      if (e.pointerId !== pointer) return;
      if (!ownsCapture()) { suspend(); return; }
    }
    if (mouseHeld && (e.buttons & 1) === 0) suspend();
  }
  function ownsCapture() {
    try { return pointer !== undefined && !!owner?.isConnected && owner.hasPointerCapture(pointer); }
    catch { return false; }
  }
  function release(e: PointerEvent) {
    if (e.pointerId !== pointer) return;
    if (!ownsCapture()) { suspend(); return; }
    detach(); audio?.release();
  }
  function lost(e: PointerEvent) { if (pointer === e.pointerId) suspend(); }
  function beginReview() {
    if (!can()) return;
    silence(); desk.review(); refresh(); show(model.preview ? 'preview' : 'answer');
  }
  function cancelProof(e: MouseEvent, receipt: Receipt) { run(() => desk.undo(e, receipt), 'history'); }
  function scroll(direction: number) { if (track) track.scrollBy({ left: direction * Math.max(100, track.clientWidth * 0.75), behavior: 'instant' }); }
  onMount(() => {
    const buttons = new AbortController();
    const options = { capture: true, signal: buttons.signal };
    window.addEventListener('pointermove', checkButtons, options);
    window.addEventListener('mouseup', checkButtons, options);
    audio = createLocalAudio(browserAudio(), updateAudio, () => can() && (pointer === undefined || ownsCapture()));
    host = attachBar(rail, native, (value, message) => { ready = value; notice = message; }, suspend);
    const win = native ? getCurrentWebviewWindow() : null;
    if (win) window.addEventListener('storage', event => {
      if (event.key === 'reva.section' && openPage && tabs.some(([id]) => id === event.newValue))
        openPage = event.newValue as DeskPage;
      if (previous && (event.key === 'reva.avoidTabs' || event.key === 'reva.idle')) proximity(previous);
    }, { signal: buttons.signal });
    const subscriptions = win ? [
      win.listen<DeskPage | ''>('assistant:open', e => {
        if (destroyed) return;
        openPage = e.payload;
        if (openPage) expand();
        else if (previous) proximity(previous);
      }),
      win.listen<string>('voice:state', e => { if (!destroyed) indicate(e.payload); }),
      win.listen<boolean>('voice:armed', e => { armed = e.payload; }),
      win.listen<PointerState>('voice:proximity', e => { if (!destroyed) proximity(e.payload); }),
      win.listen<string>('voice:reply', e => {
        if (destroyed) return;
        clearTimeout(replyTimer);
        if (!e.payload) { reply = ''; return; }
        reply = Array.from(e.payload).length > 100 || e.payload.includes('\n')
          ? 'Transkrip di sisi kanan' : e.payload;
        replyTimer = setTimeout(() => { reply = ''; }, 6300);
      })
    ] : [];
    const expiry = setInterval(() => { if (desk.expire()) { silence(); refresh(); if (page === 'preview') show('answer'); } }, 250);
    return () => {
      clearTimeout(idleTimer); clearTimeout(hoverTimer);
      clearTimeout(replyTimer);
      for (const sub of subscriptions) void sub.then(off => off());
      destroyed = true; clearInterval(expiry); buttons.abort(); detach();
      desk.interrupt('Komponen dilepas.');
      void observeTeardown(audio, host);
    };
  });
</script>

{#if native && folded}
  <div class="compact" class:hidden aria-hidden="true">
    <i class:armed></i> REVA
  </div>
{/if}
<div bind:this={rail} inert class="rail" class:folded class:listening data-region-id="main" data-testid="reva-scaffold-shell" data-mounted="true" data-host-mode={native ? 'tauri-webview2' : 'browser-dev'}>
  <div class="surface" class:desktop={native}>
  {#if ready}
    {@const state = model}
    {#if blocked}<strong role="alert">Status audio belum pasti</strong>{/if}
    {#if page === 'home' || (native && listening)}
      {#if native}<span class="brand" aria-hidden="true"><i></i><i></i><i></i><i></i></span>{/if}
      <strong>REVA</strong>
      {#if native}
        {#if listening}
          <span class="wave" aria-hidden="true">{#each [0,1,2,3,4,5,6] as bar (bar)}<i style:animation-delay={bar * -0.12 + 's'}></i>{/each}</span>
          <span class="grow" role="status">Mendengarkan…</span>
          <span class="sub">Esc · Batal</span>
        {:else}
          <span class="grow" role="status" title={shortcutHint}>
            {reply || (armed && shortcutHint === 'Alt + R + V' ? 'Hey Reva aktif' : shortcutHint)}
          </span>
          {#each tabs as [id, label, icon] (id)}
            <button type="button" aria-label={label} title={label} class="tab"
              class:selected={openPage === id || (!openPage && id === 'ask')}
              aria-expanded={openPage === id} onclick={() => openDesk(id)}>
              <Icon name={icon} size={16}/>{#if id !== 'settings'}<span>{label}</span>{/if}
            </button>
          {/each}
        {/if}
      {:else}
      <span class="sub">SYS-1B-UI</span>
      <span class="grow">{native ? 'Island' : 'Browser'} · Siap</span>
      <button type="button" onclick={() => { if (can()) ping(); }}>Ping ({pingCount})</button>
      <button type="button" class="primary" onclick={() => show('command')}>Rapat Pak Arif</button>
      {/if}
    {:else}
      <button type="button" class="badge" aria-label="Menu perintah, simulasi tanpa pengiriman" onclick={() => { silence(); show('command'); }}>SIM · 0 kirim</button>
      <button type="button" aria-label="Geser ke kiri" onclick={() => scroll(-1)}>‹</button>
      <div class="track" bind:this={track}>
        {#if page === 'command'}
          <button type="button" class="mic" disabled={blocked} data-phase={phase} onblur={() => { if (pointer !== undefined) suspend(); }} onpointerdown={hold} onpointerup={release} onlostpointercapture={lost} onpointercancel={suspend}>Tahan bicara</button>
          <input aria-label="Perintah sintetis" value={transcript} readonly={native || busy} maxlength="400" autocomplete="off" spellcheck="false" oninput={e => changeText(e.currentTarget.value)} />
          <button type="button" onclick={() => keys('command')}>Ketik</button>
          <button type="button" class="primary" disabled={!usable} onclick={processInput}>Proses</button>
          <button type="button" onclick={() => changeText(SAMPLE)}>Contoh</button>
          <button type="button" onclick={() => run(() => desk.turn('yang tadi bagaimana'))}>Yang tadi</button>
          <span role="status">{voice}</span>
          <button type="button" onclick={() => { silence(); show('answer'); }}>Jawaban</button>
        {:else if page === 'answer'}
          <strong>{state.phase}</strong>
          <span role="status">{state.reply}</span>
          {#if !state.active && state.jobs.length}
            {#each state.jobs as j (j.id)}
              <button type="button" onclick={() => run(() => desk.choose(j.id))}>{j.id} · {j.person ?? 'Arif?'} · {j.time ?? '?'}</button>
            {/each}
          {/if}
          {#if state.active}
            <button type="button" class="primary" onclick={() => show('schedule')}>Jadwal</button>
            <button type="button" onclick={() => show('topic')}>Isi</button>
            <button type="button" onclick={beginReview}>Tinjau</button>
            <button type="button" onclick={() => run(() => desk.cancel(true))}>Tolak</button>
            <button type="button" onclick={() => run(() => desk.cancel())}>Batal</button>
          {/if}
          <button type="button" onclick={() => run(() => desk.start(null))}>Draf baru</button>
          <button type="button" onclick={() => run(() => desk.turn('yang tadi'))}>Yang tadi</button>
          <button type="button" disabled={blocked} onclick={() => { if (can() && !blocked) audio?.speak(state.preview?.display ?? state.reply); }}>Bacakan</button>
          <span role="status">{voice}</span>
        {:else if page === 'schedule'}
          {#if state.active}
            <strong>{state.active.id} v{state.active.version}</strong>
            {#each PEOPLE as person (person)}
              <button type="button" aria-pressed={!state.required.includes('person') && state.active?.person === person} onclick={() => run(() => desk.edit('person', person), 'schedule')}>Arif {person.slice(-2)}</button>
            {/each}
            {#each DAYS as day (day)}
              <button type="button" aria-pressed={!state.required.includes('day') && state.active?.day === day} onclick={() => run(() => desk.edit('day', day), 'schedule')}>{day.slice(0, 2)} Des 2026</button>
            {/each}
            {#each TIMES as time (time)}
              {#if time !== '14.30' || state.active.day === DAYS[2]}
                <button type="button" aria-pressed={!state.required.includes('time') && state.active?.time === time && !state.active?.confirmTime} onclick={() => run(() => desk.edit('time', time))}>{time} WIB</button>
              {/if}
            {/each}
            <span role="status">{state.reply}</span>
            <button type="button" class="primary" onclick={beginReview}>Tinjau</button>
          {/if}
          <button type="button" onclick={() => show('answer')}>Kembali</button>
        {:else if page === 'topic'}
          <input aria-label="Isi agenda rekaan" value={state.active?.topic ?? ''} readonly={native} maxlength="140" autocomplete="off" spellcheck="false" oninput={e => editTopic(e.currentTarget.value)} />
          <button type="button" onclick={() => keys('topic')}>Ketik isi</button>
          <button type="button" onclick={() => editTopic('Evaluasi hasil demo.')}>Isi contoh lain</button>
          <button type="button" class="primary" onclick={beginReview}>Tinjau ulang</button>
          <button type="button" onclick={() => show('answer')}>Kembali</button>
        {:else if page === 'keys'}
          <span class="typed">{(keyTarget === 'topic' ? state.active?.topic ?? '' : transcript).slice(-24)}</span>
          {#each Array.from(groups[keyGroup] ?? '') as character (character)}
            <button type="button" class="key" onclick={() => typeKey(character)}>{character}</button>
          {/each}
          <button type="button" onclick={() => { keyGroup = (keyGroup + 1) % groups.length; }}>Grup {keyGroup + 1}/5</button>
          <button type="button" onclick={() => typeKey(' ')}>Spasi</button>
          <button type="button" onclick={() => typeKey('hapus')}>Hapus</button>
          <button type="button" onclick={() => typeKey('bersih')}>Kosongkan</button>
          <button type="button" class="primary" onclick={() => show(keyTarget)}>Selesai</button>
        {:else if page === 'preview'}
          {#if state.preview}
            {@const p = state.preview}
            {#key p}
              <strong>{p.id} · {chunk + 1}/{pages.length}</strong>
              <button type="button" disabled={chunk === 0} onclick={() => { chunk--; }}>Balik</button>
              <span class="paper" role="status">{pages[chunk] ?? ''}</span>
              {#if chunk + 1 < pages.length}
                <button type="button" class="primary" onclick={() => { chunk++; }}>Lanjut</button>
              {:else if state.grant}
                {@const g = state.grant}
                {#key g}
                  <button type="button" class="primary" data-action="commit" onclick={e => run(() => desk.commit(e, g), 'history')}>Buat bukti SIMULASI</button>
                {/key}
              {:else}
                <button type="button" class="primary" data-action="allow" onclick={e => { if (can()) { silence(); desk.allow(e, p); refresh(); } }}>Izinkan sekali</button>
              {/if}
              <button type="button" onclick={() => show('topic')}>Edit</button>
              <button type="button" onclick={() => show('schedule')}>Jam</button>
              <button type="button" onclick={() => run(() => desk.cancel(true))}>Tolak</button>
            {/key}
          {:else}
            <span>{state.reply}</span>
            <button type="button" onclick={beginReview}>Tinjau ulang</button>
          {/if}
        {:else if page === 'history'}
          <strong>{state.phase}</strong>
          <span role="status">{state.reply}</span>
          {#each [...state.receipts].reverse() as r (r.id)}
            <span>{r.id} · {r.kind} · {r.preview.person} · {r.preview.day} · {r.preview.time} WIB · v{r.preview.job.version}</span>
            {#if state.revoked.includes(r.id)}
              <strong>Dibatalkan</strong>
            {:else}
              <button type="button" data-action="undo" onclick={e => cancelProof(e, r)}>Batalkan {r.id}</button>
            {/if}
          {/each}
          {#each [...state.history].reverse() as event (event)}
            <span class="sub">{event}</span>
          {/each}
          <button type="button" onclick={() => show('answer')}>Kembali</button>
        {/if}
      </div>
      <button type="button" aria-label="Geser ke kanan" onclick={() => scroll(1)}>›</button>
      <button type="button" onclick={() => { silence(); show('history'); }}>Bukti</button>
      <button type="button" onclick={suspend}>Henti</button>
      <button type="button" aria-label="Tutup rapat" onclick={() => { suspend(); show('home'); }}>×</button>
    {/if}
  {:else}
    <span role="status">{notice}</span>
  {/if}
  </div>
</div>

<style>
  .compact {position:fixed;pointer-events:none;top:1px;left:50%;translate:-50% 0;
    border-radius:16px;display:flex;align-items:center;justify-content:center;gap:8px;
    width:100px;height:24px;background:#102624;color:#e8fff6;
    font:600 11px/1 system-ui;letter-spacing:1.4px;transition:transform .26s ease;animation:settle .28s ease-out}
  .compact.hidden {transform:translateY(-22px)}
  .compact i {background:#94b4b0;width:6px;height:6px;border-radius:50%}
  .compact i.armed {background:#74f7bf}
  .rail.folded {visibility:hidden}
  .rail:not(.folded)[data-host-mode='tauri-webview2'] .surface {animation:stretch .29s cubic-bezier(.2,.85,.22,1)}
  .rail.listening .surface {border-color:#6be4c0;background:#103a34}
  .wave {display:flex;align-items:center;gap:3px;margin:0 9px}
  .wave i {width:3px;height:17px;border-radius:4px;background:#86ffd3;animation:pulse .68s ease-in-out infinite alternate}
  @keyframes pulse {from{transform:scaleY(.22)}to{transform:scaleY(1.1)}}
  @keyframes stretch {from{clip-path:inset(0 42% round 20px)}to{clip-path:inset(0 round 20px)}}
  @keyframes settle {from{opacity:.45;scale:1.25 1}}
  @media(prefers-reduced-motion:reduce){.compact,.wave i,.rail:not(.folded)[data-host-mode='tauri-webview2'] .surface{animation:none;transition:none}}
  .rail { clip-path: inset(0); position: fixed; top: 8px; left: 8px; width: min(760px, 95vw); height: 32px; padding: 0; border: 0; border-radius: 0; overflow: visible; pointer-events: none; box-sizing: border-box; }
  .surface { width: 100%; height: 100%; display: flex; align-items: center; gap: 5px; padding: 2px 7px; box-sizing: border-box; overflow: hidden; color: var(--text-primary, #f4faf8); background: #162729; border: 1px solid #54716c; border-radius: 18px; font: 12px/1.25 system-ui, sans-serif; white-space: nowrap; }
  .surface > * { flex-shrink: 0; }
  .desktop {background:#0c2523;border-color:#2b5549;gap:7px;padding:2px 6px 2px 15px;font:13px/1.2 'Segoe UI',sans-serif}
  .desktop strong {letter-spacing:.5px;font-size:14px}
  .desktop .grow {margin-inline:8px;color:#c5dad4;white-space:nowrap}
  .brand {display:flex;align-items:end;gap:2px;height:15px}
  .brand i {border-radius:8px;width:3px;background:#a1f6d2;height:5px}
  .brand i:nth-child(2){height:8px}.brand i:nth-child(3){height:12px}.brand i:nth-child(4){height:15px}
  .desktop .tab {display:flex;align-items:center;gap:7px;height:27px;padding:0 12px;background:transparent;color:#eef8f4;border:0;border-radius:20px;font-weight:530;transition:background .2s}
  .desktop .tab:hover {background:#244842}
  .desktop .tab.selected {background:#a0f5d1;color:#082a20}
  @media(max-width:710px){.desktop .tab span{display:none}.desktop .tab{padding:0 8px}}
  @media(max-width:425px){.desktop .grow,.desktop .brand{display:none}.desktop{justify-content:space-between;gap:1px;padding:2px 6px}.desktop .tab{padding:0 4px}}
  .rail .grow { flex: 1 1 auto; min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .rail .track { display: flex; align-items: center; flex: 1 1 0; min-width: 0; height: 100%; gap: 5px; overflow-x: auto; overflow-y: hidden; scrollbar-width: none; overscroll-behavior: contain; }
  .track::-webkit-scrollbar { display: none; }
  .track > * { flex: 0 0 auto; }
  button, input { box-sizing: border-box; color: inherit; font: inherit; height: 25px; max-height: 100%; border: 1px solid #557771; border-radius: 8px; background: #263f40; padding: 2px 8px; }
  button { cursor: pointer; touch-action: manipulation; }
  button:hover, button[aria-pressed='true'] { background: #3b615b; }
  button:focus-visible, input:focus-visible { outline: 2px solid #ffd27d; outline-offset: -2px; }
  button:disabled { opacity: .5; cursor: default; }
  .primary { background: #a1f0ce; color: #103c31; border-color: #a1f0ce; font-weight: 700; }
  .primary:hover { background: #c3ffe2; }
  .mic { touch-action: none; user-select: none; }
  .badge { color: #ffe5ab; background: #403921; border-color: #8c7646; }
  input { width: 245px; background: #0c2021; }
  .sub { color: #b6ceca; }
  .paper, .typed { font: 12px/1.2 ui-monospace, monospace; white-space: pre; }
  .key { min-width: 25px; padding-inline: 5px; }
  @media (max-width: 580px) { .surface { gap: 3px; padding-inline: 4px; font-size: 11px; } button { padding-inline: 5px; } .sub { display: none; } }
</style>
