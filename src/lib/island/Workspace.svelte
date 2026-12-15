<script lang="ts">
  import { onMount,tick } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { listen } from '@tauri-apps/api/event';
  import { onEvent } from '../services/event-client';
  import VoiceDesk from '../voice/VoiceDesk.svelte';
  import IslandIcon from '../voice/IslandIcon.svelte';
  import Notes from './Notes.svelte';
  import DocumentView from './DocumentView.svelte';
  import { opensReader,showResult,type Reading } from './reader';
  import Access from './Access.svelte';
  import GoogleReader from './GoogleReader.svelte';
  import Orders from './Orders.svelte';
  import { orderRequest } from './orders';
  import Memory from './Memory.svelte';
  import { memoryRequest } from './memory';
  import Inbox from './Inbox.svelte';
  import MailDraft from './MailDraft.svelte';
  import { inboxRequest } from './inbox';
  import Agenda from './Agenda.svelte';
  import MeetingDraft from './MeetingDraft.svelte';
  import { agendaRequest } from './agenda';
  import { clauses, followDate, inspectSteps, type Step } from './steps';
  import { tool,problem,type Target,type Note,type Doc } from './tools';
  import { contextualDocument,compareDocument,documentFormat,type Format } from './document';
  import './surface.css';

  const titles={gmail:'Gmail',calendar:'Kalender Google',draft:'Draf email',memory:'Ingatan',orders:'Pesanan',inbox:'Kotak masuk',ask:'Tanya REVA',notes:'Catatan',today:'Agenda',settings:'Pengaturan',voice:'Suara'};
  let connecting=$state(false);
  type Page=keyof typeof titles;
  let page=$state<Page>('ask'), pending=$state(false), error=$state<unknown>(), status=$state(''), dirty=$state(false);
  let doc=$state.raw<Doc|null>(null), target=$state<Target>({}), entries=$state<Note[]>([]);
  let when=$state(new Date()), prompt=$state(''), answer=$state('');
  let version=$state(0), input=$state<HTMLInputElement>(), ready=$state(false);
  let generation=0;
  const voice=(op:string,text='')=>invoke<{text?:string;message:string}>('voice_action',{request:{op,text,lang:'id',people:0}});
  type Match={id:number;title:string;folder:string;modified:number};
  type Results={files:Match[];limited:boolean;total:number};
  type Search={query:string;prompt:string;format:Format};
  let inline=$state.raw<Reading|null>(null), matches=$state.raw<(Results & Search)|null>(null);
  let agendaPrompt=$state(''), localPrompt=$state(''), inboxPrompt=$state('');
  let report=$state<Step[]>([]);
  let focus:{day:Date|null;at:number}|null=null;
  function clear(){
    inline=null;matches=null;report=[];
    status='';error=undefined;answer='';
  }
  function revoke(all:boolean){
    // Invalidate pending results even if access is granted again before they arrive.
    generation++;
    pending=false;doc=null;prompt='';inboxPrompt='';
    clear();
    if(all){
      entries=[];target={};focus=null;agendaPrompt='';
      connecting=false;
    }
    if(all||page==='draft')localPrompt='';
    if(page==='inbox'||page==='draft'||(all&&page!=='settings'&&page!=='voice')){
      dirty=false;page='ask';
    }
  }
  function fileFailure(e:unknown){
    doc=null;clear();
    const code=typeof e==='string'?e:(e as {code?:string})?.code;
    if(code==='dispatch/permission-required'||code==='dispatch/feature-disabled'||code==='dispatch/safe-mode-blocked'){
      revoke(code!=='dispatch/feature-disabled');
      error=code;
    }else status=problem(e);
  }
  function requestAgain(){
    error=undefined;
    status='Ulangi permintaan dan pilih kembali berkasnya.';
  }
  async function presentDoc(reading:Reading,token:number){
    if(token!==generation)return;
    if(opensReader(reading.format)){
      await showResult(reading);
      if(token!==generation)return;
      // Keep only the authorized source for follow-ups. The reader owns the result.
      doc=reading.doc;
      await dismiss(true);
    }else{
      doc=reading.doc;inline=reading;
    }
  }
  async function selectMatch(id:number){
    if(pending||!matches)return;
    const token=generation,{prompt,format}=matches;
    pending=true;clear();
    try{
      const selected=await tool<Doc>('match',{match:id});
      await presentDoc({doc:selected,format,prompt,reference:null},token);
    }catch(e){if(token===generation)fileFailure(e)}
    finally{if(token===generation)pending=false}
  }
  async function find({query,prompt,format}:Search,folder=false){
    if(pending)return;
    const token=generation;
    page='ask';pending=true;clear();doc=null;
    try{
      const results=await tool<Results>(folder?'folder':'find',{query});
      if(token!==generation)return;
      matches={...results,query,prompt,format};
      if(matches.total===1&&!matches.limited&&/\b(buka|tampil|rangkum|ringkas|lihat)\w*/i.test(prompt)){
        pending=false;await selectMatch(matches.files[0].id);
      }
    }catch(e){if(token===generation)fileFailure(e)}
    finally{if(token===generation)pending=false}
  }
  function canMove(){
    if(!ready)return false;
    if(dirty){status='Simpan atau batalkan perubahan dulu.';return false}
    if(pending){status='Tunggu proses yang sedang berjalan.';return false}
    clear();return true;
  }
  async function agenda(){
    const token=generation;
    try{
      const rows=await tool<Note[]>('list');
      if(token===generation)entries=rows.filter(n=>n.day);
    }catch(e){if(token===generation){entries=[];status=problem(e)}}
  }
  let leaving=$state(false),motion=$state(0),exitTicket=0;
  async function show(name:string,hint?:Target){
    exitTicket++;leaving=false;motion++;
    if(name==='resume')return;
    if(!canMove())return;
    if(name==='tool'){
      const token=generation,ticket=exitTicket;
      const request=await tool<string|null>('take').catch(()=>null);
      if(token!==generation||ticket!==exitTicket)return;
      if(request){await ask(request);return}
    }
    if(name==='notes'){
      const stored=localStorage.getItem('reva.note-target');
      localStorage.removeItem('reva.note-target');
      try{target=hint||JSON.parse(stored||'{}')||{}}catch{target={}}
      version++;
    }
    if(name==='today'||name==='renewals'||name==='recap'){
      agendaPrompt=name==='renewals'?'masa berlaku':name==='recap'?'rekap sore':'';
      when=new Date();focus={day:when,at:Date.now()};page='today';void agenda();return;
    }
    if(name==='orders'){localPrompt='Tindak lanjut pelanggan';version++}
    page=Object.hasOwn(titles,name)?name as Page:'ask';
    if(page==='ask'){await tick();input?.focus()}
  }
  async function dismiss(park=false){
    if(park && connecting)return;
    if(page==='gmail'||page==='calendar')park=false;
    if(leaving||(!park&&(dirty||pending))){if(dirty)status='Simpan atau batalkan perubahan dulu.';return}
    const ticket=++exitTicket;
    leaving=true;
    if(!matchMedia('(prefers-reduced-motion: reduce)').matches)
      await new Promise(resolve=>setTimeout(resolve,325));
    if(ticket!==exitTicket)return;
    try{
      await voice('dismiss');
      if(!park){revoke(true);page='ask'}
    }catch(e){leaving=false;status=problem(e)}
  }
  async function save(rows:string[][]){
    if(pending||!inline)return;
    const token=generation;
    pending=true;status='';
    try{
      const result=await tool<string>('xlsx',{rows});
      if(token===generation)status=result;
    }catch(e){if(token===generation)fileFailure(e)}
    finally{if(token===generation)pending=false}
  }
  async function ask(value:string){
    const text=value.trim(),q=text.toLowerCase();
    if(!text||!canMove())return;
    const token=generation;
    prompt='';
    const google=q.match(/^(?:(?:hey reva|hai reva|reva|tolong|coba|bantu)[,\s]+)*(?:(?:sambungkan|hubungkan|lihat|buka|cek|periksa|tampilkan|bacakan)\s+)?(?:(?:akun|agenda|jadwal|daftar email|kotak masuk|email masuk)(?: di| dari)?\s+)?(gmail|kalender google|google calendar)(?: saya| aku|ku)?[.!?]*$/);
    if(google){
      version++;page=google[1]==='gmail'?'gmail':'calendar';return;
    }
    const attachment=/\b(?:dokumen|file|berkas|lampiran|pdf|xlsx|excel)\b/.test(q)
      &&/\b(?:kirim\w*|lampirkan|bagikan|teruskan|draf (?:e-?mail|surel))\b/.test(q)
      &&!/\b(?:pesan suara|voice note)\b/.test(q);
    // A recipient may have a Gmail address. Only a local attachment draft may
    // bypass the account guard, and it must return before assistant dispatch.
    if(!attachment&&/\b(?:g[ -]?mail|kalender\s+google|google\s+calendar)(?:ku)?\b/.test(q)){
      page='ask';
      answer='Belum ada akses akun untuk perintah ini. Coba “cek Gmail” atau “lihat Kalender Google”.';
      return;
    }
    if(/\b(?:pesan suara|voice note)\b/.test(q)){
      page='ask';
      if(/\b(?:jangan|tidak usah|ga usah|gak usah|batal|tanpa|kirim\w*|balas\w*|teruskan|hapus\w*|bagikan|simpan\w*)\b/.test(q)){
        answer='Tidak ada rekaman yang diproses atau dibagikan.';return;
      }
      if(!/\b(?:transkrip\w*|transkripsi\w*|salin\w*|ubah\w* (?:pesan suara|voice note) (?:ke|jadi|menjadi) teks)\b/.test(q)){
        answer='Untuk membaca rekaman, minta “transkrip pesan suara” lalu pilih berkasnya.';return;
      }
      pending=true;
      try{
        const result=await voice('meeting','voice-note');
        if(token===generation)answer=result.text||result.message;
      }catch(e){if(token===generation)status=problem(e)}
      finally{if(token===generation)pending=false}
      return;
    }
    const now=new Date();
    if(attachment){
      page='ask';
      if(/\b(?:jangan|tidak usah|ga usah|gak usah|tanpa|batal)\b/.test(q)){
        answer='Tidak ada berkas yang dikirim atau dilampirkan.';
      }else if(/\b(?:wa|whats\s*app|telegram)\b/.test(q)){
        answer='Kanal itu belum terhubung. Tidak ada berkas yang dikirim.';
      }else if(!/\b(?:e-?mail|surel)\b|@/.test(q)){
        answer='Sebutkan kanal tujuan. Aku bisa menyiapkan draf email di perangkat.';
      }else{
        localPrompt=text;page='draft';
      }
      return;
    }
    const follow=followDate(q,focus,now);
    if(follow){
      when=follow;agendaPrompt='agenda';page='today';focus={day:when,at:Date.now()};await agenda();return;
    }
    const steps=clauses(text);
    if(steps.length){
      page='ask';pending=true;
      const ticket=exitTicket;
      try{
        const result=await inspectSteps(steps,doc,focus,now);
        if(token===generation&&ticket===exitTicket){
          report=result.steps;
          focus=result.day?{day:result.day,at:Date.now()}:null;
        }
      }finally{if(token===generation){pending=false;await tick();input?.focus()}}
      return;
    }
    if(/(?:transkrip(?:sikan)?|salin)\s+(?:rekaman|rapat)\b/.test(q)){
      page='ask';pending=true;
      try{
        const result=await voice('meeting',/pilih|lain/.test(q)?'':'latest');
        if(token===generation)answer=result.text||result.message;
      }catch(e){if(token===generation)status=problem(e)}
      finally{if(token===generation)pending=false}
      return;
    }
    if(/(?:buka|lihat|tampilkan|buat|tulis|tambah)\w*\s+(?:catatan|nota|notes)\b|catatan (cepat|tempel)/.test(q)){
      const create=/(buat|tulis|tambah)/.test(q);
      await show('notes',create?{create,text:text.replace(/^.*?(?:catatan|nota|notes)(?: baru)?\s*[:,-]?\s*/i,'')}:{});
      return;
    }
    const internet=/\byou\s*tube\b|(?:di|lewat|dari) (?:internet|web|google)\b/.test(q);
    if(!internet&&!/\b(?:file|dokumen|berkas|lampiran|tabel|grafik|diagram|pdf|xlsx|excel)\b/.test(q)){
      if(memoryRequest(q)||orderRequest(q)){
        version++;localPrompt=text;page=memoryRequest(q)?'memory':'orders';return;
      }
      if(inboxRequest(q)){inboxPrompt=text;page='inbox';return}
      if(/\b(?:kirim(?:kan)?|teruskan|balas(?:kan)?|hapus)\b.*\b(?:chat|email|wa|whats\s*app|pesan|surel)\b/.test(q)){
        page='ask';answer='Belum ada yang dikirim atau diubah. Hubungkan akun dan periksa penerima serta isinya dahulu.';return;
      }
    }
    const search=internet?null:text.match(/\b(cari(?:kan|in)?|temukan|buka(?:kan)?|tampilkan|lihat|ringkas(?:kan)?|rangkum(?:kan)?)\s+(?:saya\s+|aku\s+)?(file|dokumen|berkas|folder)\s+(?:(bernama|namanya|judulnya|dengan nama|yang namanya)\s+)?(.+)$/i);
    const targetName=search?.[4].trim()||'';
    const quoted=targetName.match(/^["“]([^"”]+)["”]|^'([^']+)'/);
    const explicit=!!search?.[3]||!!quoted;
    // Resolve references before stripping formatting instructions or clearing the active document.
    const currentDoc=search?.[2].toLowerCase()!=='folder'&&!explicit&&
      /^(?:yang\s+)?(?:tadi|ini|itu|tersebut)(?=$|[.!?]+$|[,\s])/i.test(targetName);
    const query=(quoted?.[1]||quoted?.[2]||targetName
      .replace(/\s+(?:untuk (?:bos|atasan|direktur)|secara (?:lengkap|rinci|detail|singkat)|dalam bentuk (?:tabel|grafik|teks)|halaman \d+)[.?!]*$/i,'')
      .replace(/\s+(?:di laptop|di komputer|di folder|yang tadi|terbaru|terakhir)(?: ini)?[.?!]*$/i,'')).replace(/^[ "'“]+|[ "'.”?!]+$/g,'');
    if(search&&query&&!currentDoc&&(explicit||!/^(?:baru|lain|lainnya|berbeda|terbaru|terakhir)$/i.test(query))){
      const format=/^(?:rangkum|ringkas)/i.test(search[1])?'summary':documentFormat(text);
      await find({query,prompt:text,format},/\bdi folder\b/.test(q));return;
    }
    const compare=compareDocument(q);
    const isDocument=!internet&&(/dokumen|berkas|\bfile\b|excel|xlsx|\bpdf\b|grafik|visualisasi|diagram|pie chart|tabel|\.csv|\.docx|\.pptx|\.txt|ringkas (ini|yang tadi|saja)|rangkum (ini|yang tadi|saja)|tampilkan isinya|poin penting|spreadsheet/.test(q)
      ||compare||/cek stok|tagihan ganda|arus kas|profil pelanggan|bandingkan pemasok|(?:catat|siapkan) pengeluaran (dari|berdasarkan)/.test(q)
      ||!!doc&&!/\b(terbaru|saat ini|terkini)\b/.test(q)&&(contextualDocument(q)||/poin|ringkas|rangkum|simpul|teks|tulisan|bacakan|isinya|batang|donat|lingkaran|perbandingan|komposisi|chart|alur/.test(q)));
    const date=!isDocument&&!internet&&agendaRequest(q);
    if(date){when=date;focus={day:when,at:Date.now()};agendaPrompt=q;page='today';await agenda();return}
    page='ask';pending=true;
    try{
      if(isDocument){
        const chooseNew=/\b(?:pilih|ganti|buka) (?:dokumen|file|berkas)\b|\b(?:dokumen|file|berkas) (?:lain|baru|berbeda)\b/.test(q)
          &&documentFormat(q)!=='edit';
        const browse=/^(?:tolong )?(buka|cari)\w* (?:file|dokumen|berkas)/.test(q)&&!/\b(?:tadi|itu|ini)\b/.test(q);
        const reuse=doc&&(compare||currentDoc||!(chooseNew||browse));
        const selected=reuse?doc:await tool<Doc>('choose');
        if(!selected||token!==generation)return;
        const reference=compare?await tool<Doc>('choose'):null;
        await presentDoc({doc:selected,reference,format:documentFormat(q),prompt:text},token);
      }else{
        const response=await voice('assistant',text);
        if(token!==generation)return;
        if(response.message==='REVA_READER'){
          await dismiss(true);
          return;
        }
        if(response.message==='REVA_DOCUMENT' && response.text?.includes('dokumen')){
          pending=false;
          return await ask(response.text);
        }
        answer=response.text||response.message;
      }
    }catch(e){
      if(token!==generation)return;
      if(isDocument)fileFailure(e);
      else if(!isDocument&&(e==='dispatch/permission-required'||e==='dispatch/feature-disabled')){
        status='Periksa izin Tanya AI, Jaringan dan Model lokal di Pengaturan.';
      }else status=problem(e);
    }finally{if(token===generation){pending=false;await tick();if(!leaving)input?.focus()}}
  }
  let restoring=false;
  async function restorePapers(){
    const token=generation;
    const keys=Object.keys(localStorage).filter(k=>/^reva\.paper\.[a-f0-9-]{36}$/.test(k));
    if(!keys.length||restoring)return;
    restoring=true;
    try{
      const flags=await invoke<{enabledFeatureIds:number[];grantedPermissions:string[]}>('get_settings_snapshot');
      if(token!==generation||![211,236].every(id=>flags.enabledFeatureIds.includes(id))||!flags.grantedPermissions.includes('local_files_or_storage'))return;
      const rows=await tool<Note[]>('list');
      for(const key of keys.slice(0,12)){
        if(token!==generation)return;
        const id=key.slice('reva.paper.'.length);
        const position=JSON.parse(localStorage.getItem(key)||'null');
        if(!rows.some(n=>n.id===id)||!Array.isArray(position)||position.length!==2||!position.every(Number.isInteger))continue;
        await invoke('note_window',{action:'restore',id,position});
      }
    }catch(e){if(token===generation&&e!=='dispatch/safe-mode-blocked')status=problem(e)}
    finally{restoring=false}
  }
  onMount(()=>{
    let alive=true;
    const events=[
      listen('reader:revoked',()=>revoke(false)),
      onEvent('safe-mode:changed',e=>{
        if(e.mode!=='inactive')revoke(true);
        else if(ready)void restorePapers();
      }),
      onEvent('permission:status-changed',e=>{
        if(e.state!=='granted'&&(e.permission==='local_files_or_storage'||e.permission==='windows_system_control'))revoke(true);
      }),
      listen('assistant:park',()=>void dismiss(true)),
      listen<string>('assistant:page',e=>void show(e.payload)),
      listen('notes:changed',()=>{if(page==='today')void agenda()})
    ];
    void Promise.all(events).then(()=>{
      if(!alive)return;
      ready=true;
      void restorePapers();
      void show(location.hash.slice(1));
    }).catch(()=>{if(alive)status='Pemantauan izin belum siap. Buka kembali panel ini.'});
    return ()=>{
      alive=false;ready=false;generation++;
      for(const sub of events)void sub.then(off=>off()).catch(()=>{});
    };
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
  {#if inboxPrompt}
    <div hidden={page!=='inbox'} inert={page!=='inbox'} class="content scroll"><Inbox prompt={inboxPrompt}/></div>
  {/if}
  {#if page==='gmail'||page==='calendar'}
    <div class="content scroll">
      {#key version}
        <GoogleReader service={page} settings={()=>void show('settings')} busy={value=>connecting=value}/>
      {/key}
    </div>
  {:else if page==='draft'}
    <div class="content"><MailDraft request={localPrompt} changed={v=>dirty=v} done={()=>void show('ask')}/></div>
  {:else if page==='memory'}
    <div class="content">{#key version}<Memory request={localPrompt} changed={v=>dirty=v} open={target=>void show('notes',target)}/>{/key}</div>
  {:else if page==='orders'}
    <div class="content">{#key version}<Orders request={localPrompt} changed={v=>dirty=v}/>{/key}</div>
  {:else if page==='notes'}
    <div class="content">{#key version}<Notes {target} changed={v=>dirty=v}/>{/key}</div>
  {:else if page==='today'}
    <div class="content scroll">
      <Agenda {entries} {when} request={agendaPrompt} open={target=>void show('notes',target)}/>
    </div>
  {:else if page==='settings'||page==='voice'}
    <div class="content preferences">{#key page}<VoiceDesk restore={()=>void restorePapers()} startInVoice={page==='voice'}/>{/key}</div>
  {:else if page==='ask'}
    <div class="content scroll">
      {#if report.length}
        <ol class="steps" aria-label="Hasil pemeriksaan" aria-live="polite">
          {#each report as step,index (index)}
            <li><div class="line"><strong>{step.title}</strong><span>{step.state}</span></div>
              {#if step.draft}
                {#key step.draft}
                  <MeetingDraft draft={step.draft} saved={date=>{if(report.includes(step)){step.state='Tersimpan';focus={day:date,at:Date.now()}}}}
                    busy={value=>{if(report.includes(step))pending=value}} cancelled={()=>step.state='Dibatalkan'}/>
                {/key}
              {:else}
                <p>{step.detail}</p>
              {/if}
            </li>
          {/each}
        </ol>
      {:else if answer}<article>{answer}</article>
      {:else if matches}
        <h2>{matches.total ? matches.total+' dokumen' : 'Belum ditemukan'} · {matches.query}</h2>
        <p>Dokumen, Unduhan dan Desktop atau folder pilihan{matches.limited?' · pencarian sebagian':''}</p>
        {#each matches.files as row (row.id)}
          <button class="result" disabled={pending} onclick={()=>void selectMatch(row.id)}>
            <span>{row.title}</span><small>{row.folder} · {new Date(row.modified*1000).toLocaleDateString('id-ID')}</small>
          </button>
        {/each}
        <button disabled={pending} onclick={()=>{if(matches)void find(matches,true)}}>Cari di folder lain</button>
      {:else if inline}{#key inline}<DocumentView {...inline} {save}/>{/key}
      {:else if !error}
        <div class="welcome"><IslandIcon name="sound" size={30}/><h2>Apa yang ingin kamu lihat?</h2>
          <p>{pending?'Sedang diproses…':'Tanyakan lewat suara atau ketik permintaanmu.'}</p></div>
      {/if}
    </div>
    {#if error}<Access {error} feature={32} retry={requestAgain} />{/if}
    <form class="line" onsubmit={e=>{e.preventDefault();void ask(prompt)}}>
      <input class="grow" bind:this={input} aria-label="Permintaan" placeholder={doc?'Mau ditampilkan seperti apa?':'Tanya REVA…'} maxlength="5000" bind:value={prompt} disabled={!ready||pending}/>
      <button type="submit" class="accent round" aria-label="Kirim" disabled={!ready||!prompt.trim()||pending}><IslandIcon name="send" size={20}/></button>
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
 .surface button.result{display:flex;justify-content:space-between;width:100%;margin:8px 0;text-align:left;gap:8px;overflow-wrap:anywhere}
 .result small{flex-shrink:0;max-width:46%;color:#dae2f0}
 form input{background:#12131a75;font-size:16px;padding:12px 17px;border-radius:22px}
 [role=status]{color:var(--reva-accent,#e4ccff);max-height:60px;overflow:auto;overflow-wrap:anywhere}
 @media(max-width:600px){.workspace{padding:10px 14px;gap:7px}h1{font-size:16px}header button{max-height:30px}}

 .preferences{border-top:1px solid #ffffff1c;padding-top:14px}
 .steps{margin:0;padding:0;list-style:none}
 .steps li{padding:13px 3px;overflow-wrap:anywhere}
 .steps li+li{border-top:1px solid #fff2}
 .steps .line{justify-content:space-between;align-items:baseline}
 .steps span{color:var(--reva-accent,#d4b0ff);font-size:13px;flex-shrink:0}
 .steps p{white-space:pre-wrap;line-height:1.45;opacity:.88;color:inherit}
</style>
