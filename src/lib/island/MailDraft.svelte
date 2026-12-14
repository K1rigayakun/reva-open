<script lang="ts">
  import { onDestroy,onMount } from 'svelte';
  import { tool, problem } from './tools';

  let { request, changed, done }:{request:string;changed:(dirty:boolean)=>void;done:()=>void}=$props();
  type Receipt={file:string;attachment:string;digest:string;bytes:number};
  function recipient(text:string){
    const all=text.match(/[^\s,;<>]+@[^\s,;<>]+/g)??[];
    return all.length===1&&text.split('@').length===2?all[0].replace(/[.!?]+$/,''):'';
  }
  let to=$state(''),subject=$state('Dokumen untuk ditinjau');
  let body=$state('Dengan hormat,\n\nBerikut saya lampirkan dokumen untuk ditinjau. Terima kasih.');
  let busy=$state(false),error=$state(''),result=$state<Receipt>();
  const ready=$derived(!!to.trim()&&!!subject.trim()&&!!body.trim()&&!busy);
  onMount(()=>{
    to=recipient(request);
    changed(true);
  });
  onDestroy(()=>changed(false));
  async function prepare(){
    if(!ready||result)return;
    busy=true;error='';
    try{
      result=await tool<Receipt>('maildraft',{to:to.trim(),subject:subject.trim(),body:body.trim()});
      changed(false);
    }catch(e){
      error=e==='dispatch/feature-disabled'||e==='dispatch/permission-required'
        ? 'Periksa izin berkas lokal sebelum menyimpan draf.' : problem(e);
    }finally{busy=false}
  }
</script>

{#if result}
  <section aria-label="Hasil draf">
    <h2>Draf tersimpan di perangkat</h2>
    <p>{result.file} · {to}</p>
    <p>Lampiran {result.attachment} · {result.bytes.toLocaleString('id-ID')} byte</p>
    <details><summary>Periksa versi lampiran</summary><code>SHA-256 · {result.digest}</code></details>
    <p>Belum ada email yang dikirim.</p>
    <button class="accent" onclick={done}>Selesai</button>
  </section>
{:else}
  <form onsubmit={e=>e.preventDefault()}>
    <label>Penerima<input type="email" autocomplete="off" spellcheck="false" disabled={busy} maxlength="254" bind:value={to} required /></label>
    <label>Subjek<input disabled={busy} maxlength="120" bind:value={subject} required /></label>
    <label class="message">Pesan<textarea disabled={busy} maxlength="3000" bind:value={body} required></textarea></label>
    <small role="status">{error||'Pilih versi akhir. Draf EML berisi salinan lengkap dan tidak akan dikirim.'}</small>
    <div class="line">
      <span class="grow"></span>
      <button type="button" disabled={busy} onclick={()=>{changed(false);done()}}>Batalkan</button>
      <button type="button" class="accent" disabled={!ready} onclick={e=>{if(e.currentTarget.form?.reportValidity())void prepare()}}>
        {busy?'Menyiapkan…':'Pilih lampiran dan simpan draf'}
      </button>
    </div>
  </form>
{/if}

<style>
  form{display:flex;flex-direction:column;height:100%;gap:10px;min-height:0;overflow:auto;padding:5px}
  label{display:grid;grid-template-columns:84px minmax(0,1fr);align-items:center;gap:8px;font-size:14px}
  .message{flex:1;min-height:88px}
  textarea{height:100%;resize:none;font:inherit;line-height:1.45}
  input,textarea{width:100%;min-width:0;padding:10px 12px}
  small{line-height:1.45;overflow-wrap:anywhere}
  section{overflow:auto;padding:10px;overflow-wrap:anywhere;max-height:100%}
  h2{font-size:19px}
  summary{color:var(--reva-accent);cursor:pointer}
  code{display:block;margin:10px 0}
</style>
