<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { listen } from '@tauri-apps/api/event';
  import { paper, problem, tool, type Note, type Target } from './tools';
  import Access from './Access.svelte';
  import IslandIcon from '../voice/IslandIcon.svelte';
  import {getReminder,reminderPrefix} from './reminder';
  import './surface.css';

  let { floatingId='', target={}, changed=()=>{} }:{floatingId?:string; target?:Target;changed?:(v:boolean)=>void}=$props();
  const colors:Record<string,string>={lilac:'#d2b6ff',blue:'#91d5ff',rose:'#ffbaca',amber:'#ffda8b'};
  const labels:Record<string,string>={lilac:'Ungu',blue:'Biru',rose:'Merah muda',amber:'Kuning'};
  function fresh(t:Target={}):Note{
    return {id:crypto.randomUUID(),text:t.text||'',revision:'',day:t.day||'',color:'amber',link:'',updated:0,pinned:false};
  }
  const calendarDay=$derived(target.day||'');
  let current=$state<Note>(fresh()), saved=$state(''), all=$state<Note[]>([]);
  let ready=$state(false),busy=$state(false), preview=$state(false), closing=$state(false);
  let error=$state<unknown>(), feature=$state(236), message=$state(''), search=$state('');
  let editor=$state<HTMLTextAreaElement>(), retry=()=>{}, seq=0;
  type Pull={x:number;y:number;id:number;started:boolean;cancelled:boolean};
  let drag:Pull|null=null, autosave:ReturnType<typeof setTimeout>|undefined;
  let writing:Promise<void>|undefined, saving=$state(false), moving=$state(false);
  let carried=$state<{x:number;y:number}|null>(null);
  let dirty=$derived(ready&&JSON.stringify(current)!==saved);
  let shown=$derived(all.filter(n=>(n.text+' '+n.day+' '+n.link).toLowerCase().includes(search.trim().toLowerCase()))
    .sort((a,b)=>Number(b.pinned)-Number(a.pinned)||b.updated-a.updated));
  $effect(()=>changed(dirty||saving));
  function select(n:Note,force=false){
    if((dirty||busy||saving||moving)&&!force){message='Tunggu sebentar sampai catatan tersimpan.';return}
    clearTimeout(autosave);autosave=undefined;
    current={...n};saved=JSON.stringify(current);error=undefined;message='';preview=false;ready=true;
    if(!floatingId)void tick().then(()=>{editor?.focus();editor?.setSelectionRange(n.text.length,n.text.length)});
  }
  function failure(e:unknown,id:number,again:()=>void){
    feature=id;error=e;retry=again;message='';
  }
  async function refresh(){
    const ticket=++seq;
    try{
      const rows=(await tool<Note[]>('list',{id:floatingId})).filter(n=>
        n && !['REVA:memory:v1','REVA:order:v1'].includes(n.link)
          && (floatingId ? n.id===floatingId : n.day===calendarDay));
      if(ticket!==seq)return;
      all=rows;
      // A retry can finish after editing has begun. Initialise the editor
      // only once and preserve unsaved text on all later list reads.
      if(!ready){
        const found=rows.find(n=>n.id===(floatingId||target.id));
        if(floatingId&&!found)throw 'Catatan tidak ditemukan.';
        select(found||(!target.create&&!target.id&&rows[0])||fresh(target),true);
        if(target.text)saved=JSON.stringify({...current,text:''});
      }else{
        const next=rows.find(n=>n.id===current.id);
        if(next&&next.revision!==current.revision&&!busy&&!saving){
          if(dirty)message='Versi baru tersedia. Batalkan untuk memuatnya.';
          else select(next,true);
        }
      }
    }catch(e){
      if(ticket!==seq)return;
      failure(e,236,()=>{error=undefined;void refresh()});
    }
  }
  // Schedule only user edits. A suggestion arriving from the assistant stays a draft.
  function edited(){
    clearTimeout(autosave);
    message='';
    autosave=setTimeout(()=>void save(),460);
  }
  async function persist(){
    const snapshot=$state.snapshot(current);
    saving=true;error=undefined;
    try{
      const record=await tool<Note>('save',snapshot);
      if(current.id!==snapshot.id)return;
      // Keep the caret, trailing spaces and any typing that arrived during the write.
      current.revision=record.revision;
      current.updated=record.updated;
      saved=JSON.stringify({...snapshot,revision:record.revision,updated:record.updated});
      all=[record,...all.filter(n=>n.id!==record.id)];
      message=dirty||floatingId?'':'Tersimpan';
    }catch(e){
      failure(e,236,()=>void save());
      if(e!=='dispatch/feature-disabled'&&e!=='dispatch/permission-required'&&e!=='dispatch/safe-mode-blocked')void refresh();
    }
    finally{saving=false;writing=undefined}
  }
  async function save(){
    clearTimeout(autosave);autosave=undefined;
    const id=current.id;
    if(writing){
      await writing;
      if(error||current.id!==id)return;
    }
    if(!ready||!dirty||busy||writing||!current.text.trim())return;
    if(calendarDay&&!current.day){message='Pilih tanggal agenda.';return}
    writing=persist();
    await writing;
  }
  async function exportAs(op:'txt'|'md'){
    if(busy||saving)return;
    busy=true;error=undefined;
    const resume=autosave!==undefined;
    try{message=await tool<string>(op,{text:current.text,id:current.id})}
    catch(e){failure(e,32,()=>void exportAs(op))}
    finally{busy=false;if(dirty&&resume)edited()}
  }
  async function detach(pull?:Pull){
    if(busy||moving||!ready)return;
    if(!current.text.trim()){message='Tulis sesuatu untuk ditempel.';return}
    const key='reva.paper.'+current.id, previous=localStorage.getItem(key);
    moving=true;
    try{
      if(dirty||saving){
        await save();
        if(dirty||!current.revision||error){retry=()=>void detach();return}
      }
      if(pull?.cancelled||!current.revision)return;
      error=undefined;
      await paper(current.id,pull?'carry':'open');
      message='Ditempel di layar';
    }catch(e){
      if(e==='Operasi dibatalkan.'&&pull){
        if(previous===null)localStorage.removeItem(key);
        else localStorage.setItem(key,previous);
        message='Penempatan dibatalkan.';
      }else failure(e,211,()=>void detach());
    }
    finally{moving=false;carried=null}
  }
  function begin(e:PointerEvent){
    if(e.button!==0||!ready||moving||closing||!e.isPrimary)return;
    if(floatingId){
      void paper(floatingId,'drag').catch(e=>message=problem(e));
      return;
    }
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    drag={x:e.clientX,y:e.clientY,id:e.pointerId,started:false,cancelled:false};
  }
  function move(e:PointerEvent){
    if(!drag||drag.id!==e.pointerId)return;
    if(!drag.started&&Math.hypot(e.clientX-drag.x,e.clientY-drag.y)>6){
      drag.started=true;
      void detach(drag);
    }
    if(drag.started&&moving)carried={x:e.clientX,y:e.clientY};
  }
  function release(e:PointerEvent){
    if(!drag||drag.id!==e.pointerId)return;
    drag.cancelled=e.type==='pointercancel';
    carried=null;
    drag=null;
  }
  async function fold(){
    if(busy||closing)return;
    if(dirty||saving){await save();if(dirty||error||saving)return}
    closing=true;
    if(!matchMedia("(prefers-reduced-motion: reduce)").matches)await new Promise(resolve=>setTimeout(resolve,320));
    const key='reva.paper.'+floatingId;
    const previous=localStorage.getItem(key);
    localStorage.removeItem(key);
    try{await paper(floatingId,'close')}catch(e){if(previous)localStorage.setItem(key,previous);closing=false;message=problem(e)}
  }
  function escape(e:KeyboardEvent){
    if(e.key!=='Escape'||!drag)return;
    drag.cancelled=true;drag=null;carried=null;
  }
  onMount(()=>{
    const position=floatingId?listen<{x:number;y:number}>('paper:place',e=>{
      if(!closing)localStorage.setItem('reva.paper.'+floatingId,JSON.stringify([e.payload.x,e.payload.y]));
    }):undefined;
    if(position)void position.then(()=>paper(floatingId,'locate')).catch(e=>message=problem(e));
    const sub=listen('notes:changed',()=>void refresh());
    const lifted=floatingId?undefined:listen<string>('paper:lifted',e=>{
      if(e.payload===current.id){carried=null;drag=null}
    });
    void refresh();
    return ()=>{seq++;clearTimeout(autosave);if(position)void position.then(off=>off());if(lifted)void lifted.then(off=>off());void sub.then(off=>off())};
  });
</script>

<svelte:window onkeydown={escape}/>
<div class="notebook" class:floating={!!floatingId} class:closing class:surface={!!floatingId} style:--paper={colors[current.color]}>
  {#if !floatingId}
    <aside>
      <div class="line">
        <input aria-label="Cari catatan" placeholder={calendarDay?'Cari di tanggal ini':'Cari catatan cepat'} bind:value={search}/>
        <button class="round" aria-label="Catatan baru" title="Catatan baru" onclick={()=>select(fresh({day:calendarDay}))}><IslandIcon name="plus"/></button>
      </div>
      <div class="tiles">
        {#each shown as n (n.id)}
          <button style:--mark={colors[n.color]} class:selected={current.id===n.id} onclick={()=>select(n)}>
            <span>{n.text}</span><small>{n.pinned?'Disematkan':n.day||new Date(n.updated).toLocaleDateString('id-ID',{day:'numeric',month:'short'})}</small>
          </button>
        {:else}<p>{search?'Tidak ditemukan.':calendarDay?'Belum ada catatan pada tanggal ini.':'Catatan cepat tersimpan di sini.'}</p>{/each}
      </div>
    </aside>
  {/if}
  <section>
    <div class="line tools">
      <button class="grip" aria-label={floatingId?'Geser catatan':'Tarik catatan ke desktop'} onpointerdown={begin} onpointermove={move} onpointerup={release} onpointercancel={release}><i></i></button>
      {#each Object.keys(colors) as c (c)}
        <button class="swatch" style:background={colors[c]} aria-label={labels[c]} aria-pressed={current.color===c} disabled={!ready||busy||closing} onclick={()=>{current.color=c;edited()}}></button>
      {/each}
      <span class="grow"></span>
      {#if floatingId}
        <button disabled={busy} onclick={fold} aria-label="Lipat catatan"><IslandIcon name="down"/></button>
      {:else}
        <button aria-pressed={current.pinned} disabled={!ready||busy} onclick={()=>{current.pinned=!current.pinned;edited()}}>{current.pinned?'Disematkan':'Sematkan'}</button>
        <button disabled={!ready||busy||moving} onclick={()=>void detach()}>Tempel</button>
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
      <textarea aria-label="Isi catatan" bind:this={editor} bind:value={current.text} maxlength="16000" disabled={!ready||busy||closing} oninput={edited} placeholder={calendarDay?'Apa yang perlu diingat pada tanggal ini?':'Tulis catatan cepat…'} onkeydown={e=>{if(e.ctrlKey&&e.key==='s'){e.preventDefault();void save()}}}></textarea>
    {/if}
    {#if !floatingId}
      <div class="line">
        {#if calendarDay}
          <input type="date" title="Tanggal kalender" aria-label="Tanggal catatan" readonly value={calendarDay}/>
        {/if}
        {#if current.link.startsWith(reminderPrefix)}
          <small class="grow">{getReminder(current.link,current.text)?.detail||'Periksa jam mulai. Pengingat tidak aktif.'}</small>
          <button disabled={busy||saving} onclick={()=>{current.link='';edited()}}>Lepas pengingat</button>
        {:else}
          <input placeholder="Tautan atau topik terkait" aria-label="Topik terkait" disabled={busy} maxlength="140" bind:value={current.link} oninput={edited}/>
        {/if}
      </div>
    {/if}
    {#if !floatingId}
      <div class="line footer">
        <button aria-pressed={preview} onclick={()=>preview=!preview}>{preview?'Edit':'Pratinjau'}</button>
        <button disabled={!current.text||busy||saving} onclick={()=>exportAs('txt')}>.txt</button>
        <button disabled={!current.text||busy||saving} onclick={()=>exportAs('md')}>.md</button>
        <span class="grow"></span>
        {#if dirty}<button disabled={busy||saving} onclick={()=>select(all.find(n=>n.id===current.id)||JSON.parse(saved),true)}>Batal</button>{/if}
        <button class="accent" disabled={!dirty||busy||saving||!current.text.trim()} onclick={save}>Simpan</button>
      </div>
    {:else if dirty && (error||!current.text.trim()) && !saving}
      <div class="line">
        <button onclick={()=>select(all.find(n=>n.id===current.id)||JSON.parse(saved),true)}>Batal</button>
        {#if current.text.trim()}<button onclick={save}>Coba lagi</button>{/if}
      </div>
    {/if}
    <div class="notice" aria-live="polite">
      {#if error && !floatingId}<Access {error} {feature} read={!ready} retry={()=>retry()} />
      {:else}{error?problem(error):dirty&&message==='Tersimpan'?'Belum disimpan':message}{/if}
    </div>
  </section>
  {#if carried}
    <div class="carried" aria-hidden="true" style:left={carried.x+'px'} style:top={carried.y+'px'}>{current.text}</div>
  {/if}
</div>
<style>
 .notebook{height:100%;display:grid;grid-template-columns:236px 1fr;gap:16px;min-height:0;grid-template-rows:1fr}
 .notebook.floating{display:block;position:relative;transform-origin:top right}
 .notebook.floating{border:0;padding:10px 14px 7px;border-radius:3px;isolation:isolate;color:#332d28;
   clip-path:polygon(0 0,100% 0,100% calc(100% - 29px),calc(100% - 29px) 100%,0 100%);
   background:linear-gradient(175deg,#ffffff48,transparent 25%,#6744190a 85%,#6943221f),
     linear-gradient(#64522915 0 40px,transparent 40px),color-mix(in srgb,var(--paper) 63%,#fffbe8);
   box-shadow:inset 0 1px 1px #ffffffaf,inset 0 -1px 2px #7e642926}
 .notebook.floating:after{content:"";position:absolute;bottom:0;right:0;width:29px;height:29px;border-top-left-radius:4px;
   background:linear-gradient(138deg,#fffef6 10%,var(--paper) 51%,#0000 52%);box-shadow:-3px -3px 6px #492c1828;pointer-events:none}
 .notebook.floating :is(textarea,.preview){color:#302b28;line-height:26px;font-size:17px;padding:0 5px;
   background:repeating-linear-gradient(transparent 0 25px,#56391720 25px 26px)}
 .notebook.floating textarea::placeholder{color:#605448}
 .floating button:not(.swatch){background:transparent;color:#392e25}
 .floating button:not(.swatch):hover{background:#44362113}
 .floating button.swatch{outline:1px solid #513a282b}
 .floating button.swatch[aria-pressed=true]{outline:1.5px solid #513a28}
 .floating .notice{color:#554738;min-height:15px}
 .floating .notice:empty{display:none}
 .carried{position:fixed;z-index:8;pointer-events:none;transform:translate(-34px,-23px) rotate(-2deg);transform-origin:34px 23px;
   color:#302b28;width:320px;height:300px;padding:52px 19px 15px;overflow:hidden;white-space:pre-wrap;overflow-wrap:anywhere;
   font:17px/26px 'Segoe UI',sans-serif;box-shadow:0 7px 17px #23180949;
   background:linear-gradient(#64522915 0 40px,transparent 40px),repeating-linear-gradient(transparent 0 25px,#56391720 25px 26px),color-mix(in srgb,var(--paper) 63%,#fffbe8)}
 .floating i{border-color:#725d44}
 .floating .tools{flex-shrink:0}
 .grip:active{cursor:grabbing}
 .notebook.closing{animation:fold .32s ease-in forwards}
 @media(prefers-reduced-motion:reduce){.notebook.closing{animation:none}}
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
