<script lang="ts">
  import { onMount } from 'svelte';
  import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
  let current = $state('');
  let more = $state(false);
  let page = $state(0);
  onMount(() => {
    const panel = getCurrentWebviewWindow();
    const measure = document.querySelector<HTMLElement>('[data-transcript-measure]');
    if (!measure) return;
    let timer: ReturnType<typeof setTimeout>;
    let remaining = '';
    const advance = () => {
      clearTimeout(timer);
      if (!remaining) { current = ''; void panel.hide(); return; }
      // Newlines and wide glyphs can overflow a fixed character count. Measure
      // only the next page, with the same font and width as the visible text.
      const chars = Array.from(remaining.slice(0, 480)).slice(0, 240);
      let low = 1;
      let high = chars.length;
      while (low < high) {
        const mid = Math.ceil((low + high) / 2);
        measure.textContent = chars.slice(0, mid).join('');
        if (measure.scrollHeight <= measure.clientHeight) low = mid;
        else high = mid - 1;
      }
      measure.textContent = '';
      if (low < chars.length || remaining.length > chars.join('').length) {
        for (let end = low; end > low / 2; end--) {
          if (/\s/u.test(chars[end - 1])) { low = end; break; }
        }
      }
      const part = chars.slice(0, low).join('');
      current = part.trimEnd();
      remaining = remaining.slice(part.length).trimStart();
      more = !!remaining;
      page++;
      timer = setTimeout(advance, 13500);
    };
    const sub = panel.listen<string>('voice:transcript', event => {
      clearTimeout(timer);
      remaining = event.payload.trim();
      page = 0;
      current = '';
      if (remaining) advance();
    });
    return () => { clearTimeout(timer); void sub.then(off => off()); };
  });
</script>

<p data-transcript-measure aria-hidden="true"></p>
{#if current}
  <aside aria-label="Transkrip jawaban" aria-live="polite">
    <header><b></b> REVA <span>Transkrip</span><small>Halaman {page}</small></header>
    {#key page}<p>{current}</p>{/key}
    <footer>Esc untuk menutup</footer>
    {#if more}<span class="next">Berlanjut…</span>{/if}
  </aside>
{/if}

<style>
  aside, [data-transcript-measure] {font:15px/1.45 'Segoe UI Variable',system-ui,sans-serif}
  aside {position:relative;margin:6px;padding:18px 20px;border:1px solid #ffffff25;border-radius:24px;
    color:#f3f9f7;background:#102624f5;
    animation:arrive .3s cubic-bezier(.18,.8,.24,1)}
  header, footer {display:flex;align-items:center;gap:9px;color:#a4ebcc;font-size:12px;font-weight:650;letter-spacing:.06em}
  header span,footer,small {color:#bbd1ce;font-weight:400;letter-spacing:0}
  small {margin-left:auto;font-size:12px}
  b {width:9px;height:9px;background:#95f3cb;border-radius:50%;box-shadow:0 0 0 4px #a1f0ce1f}
  p {white-space:pre-line;overflow-wrap:anywhere;margin:14px 0;animation:arrive .24s ease-out}
  [data-transcript-measure] {position:fixed;visibility:hidden;pointer-events:none;animation:none;
    margin:0;width:calc(100vw - 54px);height:calc(100vh - 118px);overflow:hidden}
  .next {position:absolute;bottom:18px;right:20px;color:#bbd1ce;font-size:12px}
  @keyframes arrive {from {opacity:0;transform:translateX(10px)}}
  @media (prefers-reduced-motion:reduce){aside,p{animation:none}}
</style>
