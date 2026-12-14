<script lang="ts">
  import { onMount } from 'svelte';
  import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
  let text = $state('');
  let page = $state(0);
  let pages = $derived(text.match(/(?:[\s\S]{1,240}(?:\s|$)|[\s\S]{1,240})/gu) ?? []);
  onMount(() => {
    const panel = getCurrentWebviewWindow();
    let timer: ReturnType<typeof setTimeout>;
    const advance = () => {
      clearTimeout(timer);
      timer = setTimeout(() => {
        if (page + 1 < pages.length) { page++; advance(); }
        else { text = ''; void panel.hide(); }
      }, 13500);
    };
    const sub = panel.listen<string>('voice:transcript', event => {
      text = event.payload;
      page = 0;
      advance();
    });
    return () => { clearTimeout(timer); void sub.then(off => off()); };
  });
</script>

{#if text}
  <aside aria-label="Transkrip jawaban" aria-live="polite">
    <header><b></b> REVA <span>Transkrip</span><small>{page+1} / {pages.length}</small></header>
    {#key page}<p>{pages[page]?.trim()}</p>{/key}
    <footer>Esc untuk menutup</footer>
  </aside>
{/if}

<style>
  aside {margin:6px;padding:18px 20px;border:1px solid #ffffff25;border-radius:24px;
    color:#f3f9f7;background:#102624f5;font:15px/1.45 'Segoe UI Variable',system-ui,sans-serif;
    animation:arrive .3s cubic-bezier(.18,.8,.24,1)}
  header, footer {display:flex;align-items:center;gap:9px;color:#a4ebcc;font-size:12px;font-weight:650;letter-spacing:.06em}
  header span,footer,small {color:#bbd1ce;font-weight:400;letter-spacing:0}
  small {margin-left:auto;font-size:12px}
  b {width:9px;height:9px;background:#95f3cb;border-radius:50%;box-shadow:0 0 0 4px #a1f0ce1f}
  p {white-space:pre-line;overflow-wrap:anywhere;margin:14px 0;animation:arrive .24s ease-out}
  @keyframes arrive {from {opacity:0;transform:translateX(10px)}}
  @media (prefers-reduced-motion:reduce){aside,p{animation:none}}
</style>
