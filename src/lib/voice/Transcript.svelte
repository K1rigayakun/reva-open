<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { getCurrentWebviewWindow } from '@tauri-apps/api/webviewWindow';
  import IslandIcon from './IslandIcon.svelte';
  let current = $state('');
  let closing = $state(false);
  let body = $state<HTMLElement>();
  let ticket = 0;
  async function close() {
    if(closing)return;
    const version=++ticket;
    closing=true;
    if(!matchMedia('(prefers-reduced-motion: reduce)').matches)
      await new Promise(resolve=>setTimeout(resolve,245));
    if(version!==ticket)return;
    current='';
    closing=false;
    await getCurrentWebviewWindow().hide();
  }
  onMount(()=>{
    const sub=getCurrentWebviewWindow().listen<string>('voice:transcript',event=>{
      if(!event.payload){void close();return}
      ticket++;closing=false;current=event.payload.trim();
      void tick().then(()=>body?.scrollTo(0,0));
    });
    return ()=>{ticket++;void sub.then(off=>off())};
  });
</script>

{#if current}
  <aside class:closing aria-label="Transkrip jawaban">
    <header><IslandIcon name="sound" size={18}/> REVA <span>Transkrip</span>
      <button aria-label="Tutup transkrip" onclick={close}><IslandIcon name="close" size={17}/></button>
    </header>
    <article bind:this={body} aria-live="polite">{current}</article>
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
