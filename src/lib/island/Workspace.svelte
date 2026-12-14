<script lang="ts">
  import { onMount,tick } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import VoiceDesk from '../voice/VoiceDesk.svelte';
  import IslandIcon from '../voice/IslandIcon.svelte';
  import Notes from './Notes.svelte';
  import DocumentView from './DocumentView.svelte';
  import Access from './Access.svelte';
  import { dayKey,tool,problem,type Target,type Note,type Doc } from './tools';
  import { documentFormat,type Format } from './document';
  import './surface.css';

  const titles={ask:'Tanya REVA',notes:'Catatan',today:'Agenda',settings:'Pengaturan',voice:'Suara'};
  type Page=keyof typeof titles;
  let page=$state<Page>('ask'), pending=$state(false), error=$state<unknown>(), status=$state(''), dirty=$state(false);
  let doc=$state.raw<Doc|null>(null), target=$state<Target>({}), entries=$state<Note[]>([]);
  let when=$state(new Date()), prompt=$state(''), last=$state(''), answer=$state(''), format=$state<Format>('text');
  let version=$state(0), input=$state<HTMLInputElement>(), retry=()=>{}, feature=$state(32);
  const voice=(op:string,text='')=>invoke<{text?:string;message:string}>('voice_action',{request:{op,text,lang:'id',people:0}});
  function clear(){
    status='';error=undefined;answer='';
  }
  function canMove(){
    if(dirty){status='Simpan atau batalkan perubahan catatan dulu.';return false}
    if(pending){status='Tunggu proses yang sedang berjalan.';return false}
    clear();return true;
  }
  async function agenda(){
    try{entries=(await tool<Note[]>('list')).filter(n=>n.day===dayKey(when))}
    catch(e){status=problem(e)}
  }
  let leaving=$state(false),motion=$state(0),exitTicket=0;
  async function show(name:string,hint?:Target){
    exitTicket++;leaving=false;motion++;
    if(name==='resume')return;
    if(!canMove())return;
    if(name==='tool'){
      const request=await tool<string|null>('take').catch(()=>null);
      if(request){await ask(request);return}
    }
    if(name==='notes'){
      const stored=localStorage.getItem('reva.note-target');
      localStorage.removeItem('reva.note-target');
      try{target=hint||JSON.parse(stored||'{}')||{}}catch{target={}}
      version++;
    }
    if(name==='today'){when=new Date();void agenda()}
    page=Object.hasOwn(titles,name)?name as Page:'ask';
    if(page==='ask'){await tick();input?.focus()}
  }
  async function dismiss(park=false){
    if(leaving||(!park&&(dirty||pending))){if(dirty)status='Simpan atau batalkan perubahan dulu.';return}
    const ticket=++exitTicket;
    leaving=true;
    if(!matchMedia('(prefers-reduced-motion: reduce)').matches)
      await new Promise(resolve=>setTimeout(resolve,325));
    if(ticket!==exitTicket)return;
    try{
      await voice('dismiss');
      if(!park){doc=null;prompt=last='';page='ask';target={};entries=[]}
    }catch(e){leaving=false;status=problem(e)}
  }
  async function save(rows:string[][]){
    if(pending)return;
    pending=true;clear();
    try{status=await tool<string>('xlsx',{rows})}
    catch(e){feature=32;error=e;retry=()=>void save(rows)}
    finally{pending=false}
  }
  async function ask(value:string){
    const text=value.trim(),q=text.toLowerCase();
    if(!text||!canMove())return;
    prompt='';
    if(/(?:transkrip(?:sikan)?|salin)\s+(?:rekaman|rapat)\b/.test(q)){
      page='ask';pending=true;
      try{
        const result=await voice('meeting',/pilih|lain/.test(q)?'':'latest');
        answer=result.text||result.message;
      }catch(e){status=problem(e)}
      finally{pending=false}
      return;
    }
    if(/(?:buka|lihat|tampilkan|buat|tulis|tambah)\w*\s+(?:catatan|nota|notes)\b|catatan (cepat|tempel)/.test(q)){
      const create=/(buat|tulis|tambah)/.test(q);
      await show('notes',create?{create,text:text.replace(/^.*?(?:catatan|nota|notes)(?: baru)?\s*[:,-]?\s*/i,'')}:{});
      return;
    }
    const isDocument=/dokumen|berkas|\bfile\b|excel|xlsx|\bpdf\b|grafik|visualisasi|diagram|pie chart|tabel|\.csv|\.docx|\.pptx|\.txt|ringkas (ini|yang tadi|saja)|rangkum (ini|yang tadi|saja)|tampilkan isinya|poin penting|spreadsheet/.test(q)
      ||!!doc&&/poin|ringkas|rangkum|simpul|teks|tulisan|bacakan|isinya|batang|donat|lingkaran|perbandingan|komposisi|chart|alur/.test(q);
    if(!isDocument&&/\b(kalender|agenda|jadwal)\b/.test(q)&&!/\b(buat|ubah|hapus|ingatkan|jadwalkan)/.test(q)){
      const d=new Date();
      if(q.includes('besok'))d.setDate(d.getDate()+1);
      if(q.includes('lusa'))d.setDate(d.getDate()+2);
      when=d;page='today';await agenda();return;
    }
    page='ask';pending=true;
    try{
      if(isDocument){
        if(!doc||/\b(lain|baru|ganti|pilih|berbeda)\b/.test(q)||/^(?:tolong )?(buka|cari)\w* (?:file|dokumen|berkas)/.test(q)&&!/tadi|itu|ini/.test(q)){
          const selected=await tool<Doc>('choose');
          doc=selected;
        }
        last=q;format=documentFormat(q);
      }else{
        const response=await voice('assistant',text);
        if(response.message==='REVA_DOCUMENT' && response.text?.includes('dokumen')){
          pending=false;
          return await ask(response.text);
        }
        answer=response.text||response.message;
      }
    }catch(e){
      if(isDocument&&String(e)!=='Dibatalkan.'){feature=32;error=e;retry=()=>void ask(text)}
      else status=problem(e);
    }finally{pending=false;await tick();input?.focus()}
  }
  let restoring=false;
  async function restorePapers(){
    const keys=Object.keys(localStorage).filter(k=>/^reva\.paper\.[a-f0-9-]{36}$/.test(k));
    if(!keys.length||restoring)return;
    restoring=true;
    try{
      const flags=await invoke<{enabledFeatureIds:number[];grantedPermissions:string[]}>('get_settings_snapshot');
      if(![211,236].every(id=>flags.enabledFeatureIds.includes(id))||!flags.grantedPermissions.includes('local_files_or_storage'))return;
      const rows=await tool<Note[]>('list');
      for(const key of keys.slice(0,12)){
        const id=key.slice('reva.paper.'.length);
        const position=JSON.parse(localStorage.getItem(key)||'null');
        if(!rows.some(n=>n.id===id)||!Array.isArray(position)||position.length!==2||!position.every(Number.isInteger))continue;
        await invoke('note_window',{action:'restore',id,position});
      }
    }catch(e){if(e!=='dispatch/safe-mode-blocked')status=problem(e)}
    finally{restoring=false}
  }
  onMount(()=>{
    void restorePapers();
    const events=[listen('safe-mode:changed',()=>void restorePapers()),listen('assistant:park',()=>void dismiss(true)),listen<string>('assistant:page',e=>void show(e.payload)),listen('notes:changed',()=>{if(page==='today')void agenda()})];
    void show(location.hash.slice(1));
    return ()=>{for(const sub of events)void sub.then(off=>off())};
  });
</script>
<svelte:window onkeydown={e=>{if(e.key==='Escape')void dismiss()}}/>
<div class="surface workspace" class:leaving class:alternate={motion%2===0} inert={leaving} class:calendar-editor={page==='notes'&&!!target.day}>
  <header class="line">
    <IslandIcon name={page==='notes'?'notes':page==='today'?'today':page==='settings'?'gear':page==='voice'?'mic':'ask'} size={21}/>
    <h1>{page==='notes'?(target.day?'Catatan kalender':'Catatan cepat'):titles[page]}</h1>
    <span class="grow"></span>
    {#if page!=='ask'}<button title="Tanya REVA" aria-label="Tanya REVA" class="round" onclick={()=>show('ask')}><IslandIcon name="ask"/></button>{/if}
    {#if page!=='settings'}<button title="Pengaturan" aria-label="Pengaturan" class="round" onclick={()=>show('settings')}><IslandIcon name="gear"/></button>{/if}
    <button title="Tutup" aria-label="Tutup" class="round" onclick={()=>dismiss()}><IslandIcon name="close"/></button>
  </header>
  {#if page==='notes'}
    <div class="content">{#key version}<Notes {target} changed={v=>dirty=v}/>{/key}</div>
  {:else if page==='today'}
    <div class="content scroll">
      <h2>{when.toLocaleDateString('id-ID',{weekday:'long',day:'numeric',month:'long',year:'numeric'})}</h2>
      {#each entries as n (n.id)}
        <button class="agenda" onclick={()=>show('notes',{id:n.id,day:n.day})}>{n.text.split('\n')[0]}</button>
      {:else}<p>Belum ada catatan untuk tanggal ini.</p>{/each}
    </div>
  {:else if page==='settings'||page==='voice'}
    <div class="content preferences">{#key page}<VoiceDesk restore={()=>void restorePapers()} startInVoice={page==='voice'}/>{/key}</div>
  {:else}
    <div class="content scroll">
      {#if answer}<article>{answer}</article>
      {:else if doc}<DocumentView {doc} {format} prompt={last} {save}/>
      {:else if !error}
        <div class="welcome"><IslandIcon name="sound" size={30}/><h2>Apa yang ingin kamu lihat?</h2>
          <p>{pending?'Sedang diproses…':'Tanyakan lewat suara atau ketik permintaanmu.'}</p></div>
      {/if}
    </div>
    {#if error}<Access {error} {feature} read={feature===32&&format!=='excel'} retry={()=>retry()} />{/if}
    <form class="line" onsubmit={e=>{e.preventDefault();void ask(prompt)}}>
      <input class="grow" bind:this={input} aria-label="Permintaan" placeholder={doc?'Mau ditampilkan seperti apa?':'Tanya REVA…'} maxlength="5000" bind:value={prompt} disabled={pending}/>
      <button type="submit" class="accent round" aria-label="Kirim" disabled={!prompt.trim()||pending}><IslandIcon name="send" size={20}/></button>
    </form>
  {/if}
  {#if status}<div role="status">{status}</div>{/if}
</div>
<style>
 .workspace{display:flex;flex-direction:column;gap:12px;padding:16px 21px 19px}
 .workspace.calendar-editor:not(.leaving){animation:none}
 .workspace{transform-origin:50% 0}
 .workspace.leaving{opacity:0;pointer-events:none}
 @media(prefers-reduced-motion:no-preference){
   .workspace.alternate:not(.leaving){animation-name:reopen}
   .workspace.leaving{animation:withdraw .32s cubic-bezier(.56,.02,.72,.47) both}
   .workspace.leaving>*{animation:fade-out .13s ease-in both}
   @keyframes reopen{from{transform:translateY(-9px) scale(.97);opacity:.25}}
   @keyframes fade-out{to{opacity:0;transform:translateY(-5px)}}
   @keyframes withdraw{0%{opacity:1;transform:none}38%{opacity:.97;transform:scale(.98,.96)}
     84%{opacity:.7;transform:translateY(-9px) scale(.48,.14);border-radius:95px}
     100%{opacity:0;transform:translateY(-19px) scale(.23,.055);border-radius:120px}}
 }
 @media(prefers-reduced-motion:no-preference){
   .calendar-editor .content,.calendar-editor header{animation:reveal .24s ease-out both}
   @keyframes reveal{from{opacity:0;transform:translateY(5px)}}
 }
 header{color:var(--reva-accent,#dfc2ff)}
 h1{letter-spacing:-.35px;font-size:19px;font-weight:580;color:white;margin:0}
 h2{font-weight:520;margin:8px 0 4px;font-size:22px;letter-spacing:-.5px}
 p{margin:4px 0;color:#c8c7d2}
 .content{min-height:0;flex:1}
 .scroll{overflow:auto;padding:6px}
 .welcome{height:100%;display:flex;flex-direction:column;justify-content:center;align-items:center}
 .welcome :global(svg){color:var(--reva-accent,#d4b0ff)}
 article{white-space:pre-wrap;font-size:16px;line-height:1.6}
 .agenda{display:block;width:100%;margin:8px 0;text-align:left}
 form input{background:#12131a75;font-size:16px;padding:12px 17px;border-radius:22px}
 [role=status]{color:var(--reva-accent,#e4ccff);max-height:60px;overflow:auto;overflow-wrap:anywhere}
 @media(max-width:600px){.workspace{padding:10px 14px;gap:7px}h1{font-size:16px}header button{max-height:30px}}

 .preferences{border-top:1px solid #ffffff1c;padding-top:14px}
</style>
