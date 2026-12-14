<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { listen } from '@tauri-apps/api/event';
  import { paper, problem, tool, type Note, type Target } from './tools';
  import Access from './Access.svelte';
  import IslandIcon from '../voice/IslandIcon.svelte';
  import './surface.css';

  let { floatingId='', target={}, changed=()=>{} }:{floatingId?:string; target?:Target;changed?:(v:boolean)=>void}=$props();
  const colors:Record<string,string>={lilac:'#d2b6ff',blue:'#91d5ff',rose:'#ffbaca',amber:'#ffda8b'};
  const labels:Record<string,string>={lilac:'Ungu',blue:'Biru',rose:'Merah muda',amber:'Kuning'};
  function fresh(t:Target={}):Note{
    return {id:crypto.randomUUID(),text:t.text||'',revision:'',day:t.day||'',color:'lilac',link:'',updated:0,pinned:false};
  }
  let current=$state<Note>(fresh()), saved=$state(''), all=$state<Note[]>([]);
  let ready=$state(false),busy=$state(false), preview=$state(false), closing=$state(false);
  let error=$state<unknown>(), feature=$state(236), message=$state(''), search=$state('');
  let editor=$state<HTMLTextAreaElement>(), retry=()=>{}, seq=0;
  let drag:{x:number;y:number}|null=null;
  let dirty=$derived(ready&&JSON.stringify(current)!==saved);
  let shown=$derived(all.filter(n=>(n.text+' '+n.day+' '+n.link).toLowerCase().includes(search.trim().toLowerCase()))
    .sort((a,b)=>Number(b.pinned)-Number(a.pinned)||b.updated-a.updated));
  $effect(()=>changed(dirty));
  function select(n:Note,force=false){
    if((dirty||busy)&&!force){message='Simpan atau batalkan perubahan dulu.';return}
    current={...n};saved=JSON.stringify(current);error=undefined;message='';preview=false;ready=true;
    void tick().then(()=>{editor?.focus();editor?.setSelectionRange(n.text.length,n.text.length)});
  }
  function failure(e:unknown,id:number,again:()=>void){
    feature=id;error=e;retry=again;message='';
  }
  async function refresh(initial=false){
    const ticket=++seq;
    try{
      const rows=(await tool<Note[]>('list',{id:floatingId})).filter(Boolean);
      if(ticket!==seq)return;
      all=rows;
      if(initial){
        const found=rows.find(n=>n.id===(floatingId||target.id));
        if(floatingId&&!found)throw 'Catatan tidak ditemukan.';
        select(found||(!target.create&&!target.id&&rows[0])||fresh(target),true);
        if(target.text)saved=JSON.stringify({...current,text:''});
      }else{
        const next=rows.find(n=>n.id===current.id);
        if(next&&next.revision!==current.revision&&!busy){
          if(dirty)message='Versi baru tersedia. Batalkan untuk memuatnya.';
          else select(next,true);
        }
      }
    }catch(e){failure(e,236,()=>void refresh(initial))}
  }
  async function save(){
    if(!ready||busy||!current.text.trim())return;
    busy=true;error=undefined;
    try{
      const record=await tool<Note>('save',$state.snapshot(current));
      select(record,true);
      message='Tersimpan';void refresh();
    }catch(e){failure(e,236,save);void refresh()}
    finally{busy=false}
  }
  async function exportAs(op:'txt'|'md'){
    if(busy)return;
    busy=true;error=undefined;
    try{message=await tool<string>(op,{text:current.text,id:current.id})}
    catch(e){failure(e,32,()=>void exportAs(op))}
    finally{busy=false}
  }
  async function detach(){
    if(dirty||!current.revision){message='Simpan dulu untuk menempel di layar.';return}
    error=undefined;
    try{await paper(current.id,'open');message='Ditempel di layar'}
    catch(e){failure(e,211,detach)}
  }
  function begin(e:PointerEvent){
    if(e.button!==0)return;
    if(floatingId){void paper(floatingId,'drag').catch(e=>message=problem(e));return}
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);drag={x:e.screenX,y:e.screenY};
  }
  function move(e:PointerEvent){
    if(drag&&Math.hypot(e.screenX-drag.x,e.screenY-drag.y)>36){
      drag=null;void detach();
    }
  }
  async function fold(){
    if(dirty||busy){message='Simpan atau batalkan dulu.';return}
    closing=true;
    await new Promise(resolve=>setTimeout(resolve,195));
    try{await paper(floatingId,'close')}catch(e){closing=false;message=problem(e)}
  }
  onMount(()=>{
    const sub=listen('notes:changed',()=>void refresh());
    void refresh(true);
    return ()=>{seq++;void sub.then(off=>off())};
  });
</script>

<div class="notebook" class:floating={!!floatingId} class:closing class:surface={!!floatingId} style:--paper={colors[current.color]}>
  {#if !floatingId}
    <aside>
      <div class="line">
        <input aria-label="Cari catatan" placeholder="Cari catatan" bind:value={search}/>
        <button class="round" aria-label="Catatan baru" title="Catatan baru" onclick={()=>select(fresh())}><IslandIcon name="plus"/></button>
      </div>
      <div class="tiles">
        {#each shown as n (n.id)}
          <button style:--mark={colors[n.color]} class:selected={current.id===n.id} onclick={()=>select(n)}>
            <span>{n.text}</span><small>{n.pinned?'Disematkan':n.day||new Date(n.updated).toLocaleDateString('id-ID',{day:'numeric',month:'short'})}</small>
          </button>
        {:else}<p>{search?'Tidak ditemukan.':'Catatan tersimpan akan muncul di sini.'}</p>{/each}
      </div>
    </aside>
  {/if}
  <section>
    <div class="line tools">
      <button class="grip" aria-label={floatingId?'Geser catatan':'Tarik catatan ke desktop'} onpointerdown={begin} onpointermove={move} onpointerup={()=>drag=null} onpointercancel={()=>drag=null}><i></i></button>
      {#each Object.keys(colors) as c (c)}
        <button class="swatch" style:background={colors[c]} aria-label={labels[c]} aria-pressed={current.color===c} disabled={!ready||busy} onclick={()=>current.color=c}></button>
      {/each}
      <span class="grow"></span>
      {#if floatingId}
        <button disabled={busy} onclick={fold} aria-label="Lipat catatan"><IslandIcon name="down"/></button>
      {:else}
        <button aria-pressed={current.pinned} disabled={!ready||busy} onclick={()=>current.pinned=!current.pinned}>{current.pinned?'Disematkan':'Sematkan'}</button>
        <button disabled={!ready||busy} onclick={detach}>Tempel</button>
      {/if}
    </div>
    {#if preview}
      <div class="preview">
        {#each current.text.split('\n') as line,i (i)}
          {#if /^#{1,3} /.test(line)}<h3>{line.replace(/^#+ /,'')}</h3>
          {:else}<div>{#each line.replace(/^[-*] /,'• ').split('**') as part,k (k)}{#if k%2}<strong>{part}</strong>{:else}{part}{/if}{/each}</div>{/if}
        {/each}
      </div>
    {:else}
      <textarea aria-label="Isi catatan" bind:this={editor} bind:value={current.text} maxlength="16000" disabled={!ready||busy} placeholder="Tulis di sini…" onkeydown={e=>{if(e.ctrlKey&&e.key==='s'){e.preventDefault();void save()}}}></textarea>
    {/if}
    {#if !floatingId}
      <div class="line">
        <input type="date" title="Tautkan ke kalender" aria-label="Tanggal catatan" disabled={busy} bind:value={current.day}/>
        <input placeholder="Tautan atau topik terkait" aria-label="Topik terkait" disabled={busy} maxlength="140" bind:value={current.link}/>
      </div>
    {/if}
    <div class="line footer">
      <button aria-pressed={preview} onclick={()=>preview=!preview}>{preview?'Edit':'Pratinjau'}</button>
      {#if !floatingId}
        <button disabled={!current.text||busy} onclick={()=>exportAs('txt')}>.txt</button>
        <button disabled={!current.text||busy} onclick={()=>exportAs('md')}>.md</button>
      {/if}
      <span class="grow"></span>
      {#if dirty}<button disabled={busy} onclick={()=>select(all.find(n=>n.id===current.id)||JSON.parse(saved),true)}>Batal</button>{/if}
      <button class="accent" disabled={!dirty||busy||!current.text.trim()} onclick={save}>Simpan</button>
    </div>
    <div class="notice" aria-live="polite">
      {#if error && !floatingId}<Access {error} {feature} read={!ready} retry={()=>retry()} />
      {:else}{error?problem(error):dirty&&message==='Tersimpan'?'Belum disimpan':message}{/if}
    </div>
  </section>
</div>
<style>
 .notebook{height:100%;display:grid;grid-template-columns:236px 1fr;gap:16px;min-height:0;grid-template-rows:1fr}
 .notebook.floating{display:block;padding:15px;border-radius:22px 7px 22px 22px;background:linear-gradient(155deg,color-mix(in srgb,var(--paper) 24%,#282832),#222129 92%);transform-origin:top right}
 .notebook.closing{animation:fold .2s ease-in forwards}
 @keyframes fold{to{opacity:0;transform:perspective(340px) rotateX(-45deg) scale(.54)}}
 aside,section{display:flex;flex-direction:column;min-width:0;min-height:0;gap:10px}
 section{border-radius:20px;padding:12px 14px 6px;background:linear-gradient(155deg,color-mix(in srgb,var(--paper) 17%,#24252d),#18191fa8);height:100%}
 .floating section{padding:0;background:none}
 .tools{height:32px}
 button.grip{background:none;cursor:grab;padding:8px 4px;touch-action:none}
 i{display:block;width:34px;height:10px;border-block:2px dotted var(--paper)}
 button.swatch{padding:0;border-radius:50%;width:16px;height:16px;margin:3px}
 button.swatch[aria-pressed=true]{outline:1px solid white;outline-offset:3px}
 .tiles{display:grid;grid-template-columns:1fr 1fr;gap:8px;overflow:auto}
 .tiles button{text-align:left;display:flex;align-items:start;flex-direction:column;gap:8px;padding:12px;overflow:hidden;border:1px solid transparent}
 .tiles span{display:-webkit-box;overflow:hidden;line-clamp:3;-webkit-line-clamp:3;-webkit-box-orient:vertical;overflow-wrap:anywhere;line-height:1.33;height:4em}
 .tiles small{color:var(--mark);font-size:11px}
 .tiles .selected{border-color:var(--mark)}
 p{grid-column:1/-1;opacity:.68}
 .notebook textarea,.preview{flex:1;resize:none;border:none;outline:none;min-height:0;font:16px/1.52 'Segoe UI',sans-serif;background:none;user-select:text;color:white;overflow:auto;white-space:pre-wrap;overflow-wrap:anywhere;padding:4px}
 .preview div{min-height:1.5em}
 .preview h3{margin:4px 0}
 .line input{min-width:0;flex:1}
 .line input[type=date]{max-width:162px}
 aside,.tiles{scrollbar-width:thin}
 .tiles{grid-template-columns:repeat(2,minmax(0,1fr));min-height:0}
 .notice{overflow-wrap:anywhere;overflow:auto;max-height:62px}
 @media(max-width:655px){
  .notebook{grid-template-columns:136px minmax(0,1fr);gap:9px}
  .tiles{grid-template-columns:minmax(0,1fr)}
  section{gap:6px;padding:7px}
  .tools,.footer{gap:5px}
  .tools button,.footer button{padding:6px 7px}
 }
 @media(max-width:500px){
  .notebook:not(.floating){grid-template-columns:minmax(0,1fr);grid-template-rows:42px minmax(0,1fr);overflow:auto}
  .notebook:not(.floating) aside{flex-direction:row}
  .notebook:not(.floating) aside .line{width:44%}
  .notebook:not(.floating) .tiles{display:flex;overflow:auto}
  .notebook:not(.floating) .tiles button{min-width:100px;padding:5px}
  .notebook:not(.floating) .tiles small{display:none}
  .notebook:not(.floating) section{overflow:auto}
  .notebook:not(.floating) textarea{min-height:68px}
 }

 .footer button,.tools button{font-size:12px}
 .notice{min-height:21px;line-height:1.3;font-size:12px;color:var(--paper)}
</style>
