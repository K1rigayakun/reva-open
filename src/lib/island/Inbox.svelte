<script lang="ts">
  import { onMount } from 'svelte';
  import Access from './Access.svelte';
  import { tool } from './tools';
  import {
    categories, contacts, draftReply, isOwn, readMailbox, requestedView, reviewReply, sincePrompt, stamp, summarizeInbox,
    type Category, type Channel, type Lens, type Link, type Mail, type Message, type Owner, type Style
  } from './inbox';

  let { prompt='' }:{prompt?:string}=$props();
  const lenses:Record<Lens,string>={digest:'Ringkasan',waiting:'Menunggu',originals:'Semua pesan'};
  const sections:Category[]=['task','question','change','difference','decision','update'];
  const waitingLabels={mine:'Perlu balasanku',theirs:'Menunggu pihak lain',unclear:'Perlu diperiksa'};
  let rows=$state.raw<Message[]>([]),busy=$state(false),error=$state<unknown>(),cancelled=$state(false);
  let owner=$state<Owner>({whatsapp:'',email:''});
  let priority=$state(''),onlyPriority=$state(false),query=$state(''),origin=$state('');
  let dateChoice=$state<{prompt:string;value:string}>(),checkpoint=$state('');
  const since=$derived(dateChoice?.prompt===prompt?dateChoice.value:sincePrompt(prompt));
  let pair=$state<Link>({whatsapp:'',email:'',origin:''}),link=$state.raw<Link|null>(null);
  let view=$state<{prompt:string;lens:Lens;channel:Channel;index?:number}>();
  let expanded=$state<Category>(),confirmReplace=$state(false),limit=$state(30);
  let drafts=$state<Record<number,{text:string;style:Style;edited:boolean}>>({});
  let draftOpen=$state<number>(),reviewing=$state(false);
  let live=true;
  const chosenSources=$derived(new Set(rows.map(m=>m.origin)).size);

  const participants=$derived(contacts(rows));
  const limited=$derived(rows.length>=500||[...participants.chats.keys()].some(name=>rows.filter(m=>m.source==='WhatsApp'&&m.origin===name).length>=300));
  const active=$derived(view&&view.prompt===prompt?view:requestedView(prompt));
  const current=$derived(view?.prompt===prompt&&view.index!==undefined?rows[view.index]:undefined);
  const data=$derived(summarizeInbox(rows,{channel:active.channel,query,since,priority,onlyPriority,owner,link,origin:active.channel==='WhatsApp'?origin:''}));
  function words(text:string){return text.toLowerCase().replace(/[^\p{L}\p{N}]+/gu,' ').trim()}
  function assignedExcerpt(mail:Message){
    if(!data.assigned.has(mail.index))return false;
    if(mail.source==='Email')return true;
    const name=words(owner.whatsapp);
    return (mail.kind==='task'||mail.kind==='question')&&name.length>1&&(' '+words(mail.preview)+' ').includes(' '+name+' ');
  }
  const counts=$derived({digest:data.incoming.length,waiting:data.waiting.length,originals:data.visible.length});
  const fields=$derived(sections.map(kind=>({kind,items:data.digest.filter(m=>m.kind===kind)})).filter(section=>section.items.length)
    .sort((a,b)=>data.digest.indexOf(a.items[0])-data.digest.indexOf(b.items[0])));
  const first=$derived(data.digest[0]);
  const matched=$derived.by(()=>{
    if(!pair.origin||!pair.whatsapp||!pair.email)return [];
    return rows.filter(m=>m.source==='Email'?m.participants.includes(pair.email):m.fromId===pair.whatsapp&&m.origin===pair.origin);
  });
  const canLink=$derived(!!pair.origin&&!!pair.whatsapp&&!!pair.email&&pair.whatsapp!==owner.whatsapp&&pair.email!==owner.email);
  const activeDraft=$derived(current&&draftOpen===current.index?drafts[current.index]:undefined);
  const review=$derived(current&&activeDraft&&reviewing?reviewReply(rows,current,owner,activeDraft.text):undefined);

  function navigate(lens:Lens,channel:Channel=active.channel,index?:number){
    view={prompt,lens,channel,index};
    expanded=undefined;draftOpen=undefined;reviewing=false;
    if(index===undefined)limit=30;
  }
  function show(m:Message){navigate(active.lens,active.channel,m.index)}
  function resetFilters(){
    query='';origin='';onlyPriority=false;dateChoice={prompt,value:''};
    navigate(active.lens,'all');
  }
  function markTime(){
    const latest=Math.max(...data.visible.map(m=>m.timestamp??0));
    if(!latest)return;
    // Include the last minute again to avoid skipping messages without seconds.
    const d=new Date(latest);
    const pad=(n:number)=>String(n).padStart(2,'0');
    checkpoint=d.getFullYear()+'-'+pad(d.getMonth()+1)+'-'+pad(d.getDate())+'T'+pad(d.getHours())+':'+pad(d.getMinutes());
  }
  function unlink(){
    link=null;
    if(active.channel==='linked')navigate(active.lens,'all');
  }
  function connect(){
    if(!canLink)return;
    link={...pair};onlyPriority=false;query='';
    navigate('originals','linked');
  }
  async function pick(){
    if(busy)return;
    busy=true;error=undefined;cancelled=false;confirmReplace=false;
    try{
      const imported=await tool<Mail[]>('inbox');
      if(!live)return;
      const messages=readMailbox(imported);
      rows=messages;view=undefined;drafts={};expanded=undefined;draftOpen=undefined;limit=30;
      owner={whatsapp:'',email:''};pair={whatsapp:'',email:'',origin:participants.chats.keys().next().value||''};link=null;
      onlyPriority=false;priority='';query='';origin='';dateChoice=undefined;
    }catch(e){
      if(String(e)==='Dibatalkan.')cancelled=true;
      else error=e;
    }finally{busy=false}
  }
  function replace(){
    if(Object.values(drafts).some(d=>d.edited))confirmReplace=true;
    else void pick();
  }
  function openDraft(m:Message){
    if(!drafts[m.index]){
      const style:Style=m.priorityId===priority&&!!priority?'formal':m.source==='Email'?'formal':'team';
      drafts[m.index]={text:draftReply(m,style),style,edited:false};
    }
    draftOpen=m.index;reviewing=false;
  }
  function changeStyle(m:Message,style:Style){
    if(drafts[m.index]?.edited)return;
    drafts[m.index]={text:draftReply(m,style),style,edited:false};
    reviewing=false;
  }
  function editDraft(m:Message,text:string){
    drafts[m.index]={style:drafts[m.index].style,text,edited:true};reviewing=false;
  }
  onMount(()=>{
    void pick();
    return ()=>{live=false};
  });
</script>

{#snippet preview(mail:Message)}
  <button class="message" onclick={()=>show(mail)}>
    <span class="line">
      <strong class="truncate">{mail.from||'Pengirim tidak diketahui'}</strong>
      {#if mail.priorityId&&mail.priorityId===priority}<span class="priority">Prioritas</span>{/if}
      <small class="truncate">{mail.source}</small>
      <small class="stamp">{stamp(mail.time)}</small>
    </span>
    {#if mail.subject}<span class="subject truncate">{mail.subject}</span>
    {:else if mail.source==='WhatsApp'&&participants.chats.size>1}<small class="truncate">{mail.origin}</small>{/if}
    {#if assignedExcerpt(mail)}<small class="assigned">{mail.source==='Email'?'Ditujukan kepadamu':'Namamu disebut'}</small>{/if}
    <span class="excerpt">{mail.preview||(mail.attachments.length?'Pesan dengan lampiran':'Tanpa isi teks')}</span>
    {#if mail.due&&mail.due!==mail.preview}<span class="deadline">{mail.due}</span>{/if}
    {#if mail.attachments.length}<small>{mail.attachments.length} lampiran</small>{/if}
  </button>
{/snippet}

<div class="inbox">
  {#if error}
    <Access {error} feature={32} read retry={()=>void pick()}/>
  {/if}
  {#if busy}
    <p role="status">Menunggu berkas WhatsApp atau email…</p>
  {:else if !rows.length&&!error}
    <p>{cancelled?'Pemilihan dibatalkan.':'Belum ada pesan yang terbaca.'} Pilih ekspor chat WhatsApp (.txt) atau email (.eml).</p>
    <button class="accent" onclick={()=>void pick()}>Pilih berkas</button>
  {:else if current}
    {@const m=current}
    <div class="line">
      <button class="back" onclick={()=>navigate(active.lens)}>‹ Kembali</button>
      <small class="grow truncate" title={m.origin}>{m.origin}</small>
      <small>{stamp(m.time)}</small>
    </div>
    <h2>{m.subject||m.from||'Pesan'}</h2>
    <p>{m.source} · <bdi>{m.from||'Tanpa nama'}</bdi>{#if m.to} → <bdi>{m.to}</bdi>{/if}</p>
    {#if m.unsafeName}<p class="warning">Nama mengandung karakter arah teks. Periksa identitas pada sumber asli.</p>{/if}
    {#if m.attachments.length}
      <p class="attachments">Lampiran · {m.attachments.join(' · ')}</p>
      {#if m.attachments.length>=24}<small>Periksa daftar lengkap di email asal.</small>{/if}
    {/if}
    <details class="original" open={!activeDraft}>
      <summary>Teks sumber</summary>
      {#if m.body.length>=(m.source==='WhatsApp'?3200:6000)}<small>Teks mungkin terpotong. Periksa berkas asal sebelum menanggapi.</small>{/if}
      <article dir="auto">{m.body||'Tanpa teks terbaca.'}</article>
    </details>
    {#if activeDraft}
      <div class="draft">
        <div class="line">
          <strong class="grow">Draf lokal</strong>
          <select aria-label="Gaya balasan" value={activeDraft.style} disabled={activeDraft.edited}
            onchange={e=>changeStyle(m,e.currentTarget.value as Style)}>
            <option value="formal">Atasan</option>
            <option value="team">Tim</option>
            <option value="customer">Pelanggan</option>
          </select>
          <button onclick={()=>{draftOpen=undefined;reviewing=false}}>Lipat</button>
        </div>
        <textarea aria-label="Draf balasan" rows={3} maxlength="4000" value={activeDraft.text}
          oninput={e=>editDraft(m,e.currentTarget.value)}></textarea>
        <div class="line">
          <small class="grow">Hanya di panel ini. Tidak terkirim.</small>
          <button class="accent" disabled={!activeDraft.text.trim()} onclick={()=>reviewing=true}>Periksa draf</button>
        </div>
        {#if review}
          <div class="inspection" role="status">
            <b>{review.route} · <bdi>{review.target}</bdi></b>
            {#each review.alerts as issue (issue)}
              <p class="warning">{issue}</p>
            {:else}
              <p>Periksa kembali alamat penerima dan isi draf sebelum membagikan.</p>
            {/each}
          </div>
        {/if}
      </div>
    {:else if !isOwn(m,owner)}
      <button class="accent" onclick={()=>openDraft(m)}>{drafts[m.index]?'Lanjutkan draf':'Siapkan draf'}</button>
    {/if}
  {:else if rows.length}
    <div class="line title">
      <small class="grow">{rows.length} pesan · {chosenSources} berkas lokal</small>
      <button onclick={replace}>Pilih berkas</button>
    </div>
    {#if limited}<small>Riwayat mungkin terpotong. Maksimal 300 pesan per ekspor WhatsApp dan 500 pesan gabungan.</small>{/if}
    {#if confirmReplace}
      <div class="line warning">
        <span class="grow">Membuka kumpulan baru akan menghapus draf di panel ini.</span>
        <button onclick={()=>confirmReplace=false}>Batal</button>
        <button onclick={()=>void pick()}>Lanjut</button>
      </div>
    {/if}
    <div class="line tabs">
      {#each Object.keys(lenses) as name (name)}
        {@const lens=name as Lens}
        <button aria-pressed={active.lens===lens} onclick={()=>navigate(lens)}>{lenses[lens]} · {counts[lens]}</button>
      {/each}
    </div>
    <div class="line filters">
      <select aria-label="Sumber pesan" value={active.channel} onchange={e=>navigate(active.lens,e.currentTarget.value as Channel)}>
        <option value="all">Semua sumber</option>
        <option value="WhatsApp">WhatsApp</option>
        <option value="Email">Email</option>
        {#if link}<option value="linked">Pasangan kontak</option>{/if}
      </select>
      {#if active.channel==='WhatsApp'&&participants.chats.size>1}
        <select aria-label="Pilih percakapan" bind:value={origin}>
          <option value="">Semua percakapan</option>
          {#each [...participants.chats.keys()] as source (source)}<option value={source}>{source}</option>{/each}
        </select>
      {/if}
      <input class="grow" type="search" aria-label="Cari pesan" placeholder="Nama, topik atau isi" maxlength="160" bind:value={query} />
      <button onclick={resetFilters} disabled={!query&&!since&&!onlyPriority&&active.channel==='all'}>Reset</button>
    </div>
    <details class="options">
      <summary>Identitas, prioritas dan waktu{#if onlyPriority&&priority} · Hanya prioritas{/if}</summary>
      <div class="choices">
        <label>Namaku di WhatsApp
          <select bind:value={owner.whatsapp} onchange={unlink}>
            <option value="">Pilih nama</option>
            {#each participants.whatsapp as name (name)}<option value={name}>{name}</option>{/each}
          </select>
        </label>
        <label>Emailku
          <select bind:value={owner.email} onchange={unlink}>
            <option value="">Pilih alamat</option>
            {#each participants.email as email (email)}<option value={email}>{email}</option>{/each}
          </select>
        </label>
        <label>Kontak prioritas
          <select bind:value={priority}>
            <option value="">Semua setara</option>
            {#each participants.priority as contact (contact[0])}<option value={contact[0]}>{contact[1]}</option>{/each}
          </select>
        </label>
        <label>Sejak waktu setempat
          <input type="datetime-local" value={since} oninput={e=>dateChoice={prompt,value:e.currentTarget.value}}/>
        </label>
      </div>
      {#if priority}
        <label class="line check"><input type="checkbox" bind:checked={onlyPriority}/>Hanya prioritas</label>
      {/if}
      <div class="line marker">
        <button disabled={!data.visible.some(m=>m.timestamp!==undefined)} onclick={markTime}>Ingat waktu terakhir</button>
        {#if checkpoint}
          <button onclick={()=>dateChoice={prompt,value:checkpoint}}>Sejak {stamp(checkpoint)}</button>
        {/if}
      </div>
      <small>Pilihan hanya untuk sesi ini. Status dibaca di aplikasi asal tetap sama.</small>
    </details>
    {#if participants.whatsapp.length&&participants.email.length}
      <details class="options">
        <summary>{link?'Kontak terhubung · '+link.whatsapp:'Hubungkan percakapan'}</summary>
        {#if link}
          <p>{link.whatsapp} · {link.email}</p>
          <button onclick={unlink}>Lepaskan</button>
        {:else}
          {#if participants.chats.size>1}
            <label>Pilih percakapan
              <select value={pair.origin} onchange={e=>{pair.origin=e.currentTarget.value;pair.whatsapp=''}}>
                {#each [...participants.chats.keys()] as source (source)}<option value={source}>{source}</option>{/each}
              </select>
            </label>
          {/if}
          <div class="choices">
            <label>Nama WhatsApp
              <select bind:value={pair.whatsapp}>
                <option value="">Pilih pengirim</option>
                {#each [...(participants.chats.get(pair.origin)??[])] as name (name)}<option value={name} disabled={name===owner.whatsapp}>{name}</option>{/each}
              </select>
            </label>
            <label>Alamat email
              <select bind:value={pair.email}>
                <option value="">Pilih alamat</option>
                {#each participants.email as email (email)}<option value={email} disabled={email===owner.email}>{email}</option>{/each}
              </select>
            </label>
          </div>
          {#if canLink}
            <p>{matched.length} pesan cocok. Pastikan nama dan alamat ini milik orang yang sama.</p>
            <button class="accent" onclick={connect}>Identitas cocok, lihat bersama</button>
          {/if}
        {/if}
      </details>
    {/if}
    {#if since}<small>Sejak {stamp(since)} · {data.undated} pesan tanpa waktu dikecualikan.</small>{/if}
    {#if !data.visible.length}
      <p>Tidak ada pesan yang cocok.</p>
    {:else if active.lens==='digest'}
      {#if first}
        <div class="lead">
          <h3>{data.threads} percakapan · {data.incoming.filter(m=>m.asks).length} pertanyaan atau permintaan</h3>
          {#if data.assigned.size}<small>{data.assigned.size} kemungkinan ditujukan kepadamu.</small>{/if}
          {#if data.visible.some(m=>m.source==='WhatsApp'?!owner.whatsapp:!owner.email)}
            <small>Pilih identitasmu untuk menyisihkan pesan yang kamu kirim.</small>
          {/if}
        </div>
        {#each fields as section (section.kind)}
          <section>
            <h3>{categories[section.kind]} · {section.items.length}</h3>
            {#each section.items.slice(0,expanded===section.kind?limit:2) as item (item.index)}
              {@render preview(item)}
            {/each}
            {#if section.items.length>(expanded===section.kind?limit:2)}
              <button class="more" onclick={()=>{limit=expanded===section.kind?limit+30:30;expanded=section.kind}}>Lihat lainnya</button>
            {/if}
          </section>
        {/each}
      {:else}
        <p>Semua pesan yang dipilih berasal darimu.</p>
      {/if}
    {:else if active.lens==='waiting'}
      <p class="hint">Perkiraan dari urutan pesan. Balasan di luar berkas tidak terlihat.</p>
      {#each data.waiting.slice(0,limit) as pending (pending.mail.index)}
        <h3>{waitingLabels[pending.status]} · <small>{pending.reason}</small></h3>
        {@render preview(pending.mail)}
      {:else}
        <p>Tidak ditemukan permintaan terbuka pada pesan yang terbaca.</p>
      {/each}
      {#if data.waiting.length>limit}<button class="more" onclick={()=>limit+=30}>Lihat lainnya</button>{/if}
    {:else}
      {#each data.visible.slice(0,limit) as mail (mail.index)}
        {@render preview(mail)}
      {/each}
      {#if data.visible.length>limit}<button class="more" onclick={()=>limit+=30}>Lihat lainnya</button>{/if}
    {/if}
  {/if}
</div>
<style>
  .inbox{--accent:var(--reva-accent,#dfccff);font-size:14px;overflow-wrap:anywhere}
  .inbox :is(h2,h3,p){margin:0}
  .inbox h2{font-size:18px;font-weight:600;letter-spacing:-.3px}
  .inbox h3{font-size:14px;color:var(--accent);font-weight:600;margin:12px 0 4px}
  .inbox p{margin:6px 0 10px}
  small,.hint{font-size:12px;color:#e2e1ed;font-weight:400}
  .title,.filters,.tabs,.choices,.original{margin-bottom:10px}
  .title,.tabs,.filters{flex-wrap:wrap}
  .inbox button,.inbox input,.inbox select{padding:6px 10px;font-size:13px}
  .tabs{gap:6px}
  .filters input{min-width:120px}.filters select{max-width:39%}.marker{margin:6px 0;flex-wrap:wrap}.options select{max-width:100%}
  .options{padding:4px 0}
  summary{cursor:pointer;color:var(--accent);font-size:13px}
  .options[open] summary{margin-bottom:9px}
  .choices{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:9px 12px}
  .choices label{display:grid;gap:4px;font-size:12px;min-width:0}
  .choices :is(select,input){width:100%;min-width:0}
  .check{font-size:13px;margin:5px 0}
  .lead{border-left:2px solid var(--accent);padding:5px 12px;margin:8px 0;background:linear-gradient(95deg,#ffffff10,transparent)}
  .lead h3{margin:4px 0}.lead small{display:block;margin:3px 0}.assigned{color:var(--accent)}
  .inbox button.message{display:grid;gap:3px;justify-content:stretch;width:100%;min-width:0;grid-template-columns:minmax(0,1fr);
    border-radius:0;padding:11px 3px;text-align:left;background:none;border-bottom:1px solid #ffffff24}
  .inbox .message:hover{background:#ffffff10}
  .message .line strong{flex:1;min-width:0}
  .priority,.deadline,.warning{color:#ffdbac}
  .deadline{font-size:12px}
  .subject{font-weight:550}
  .excerpt{overflow:hidden;display:-webkit-box;line-clamp:2;-webkit-line-clamp:2;-webkit-box-orient:vertical;color:#eeeff8}
  .truncate{overflow:hidden;white-space:nowrap;text-overflow:ellipsis;min-width:0}
  .inbox .more{margin-top:8px;color:var(--accent)}
  .attachments{font-size:13px;color:var(--accent)}
  article{white-space:pre-wrap;padding:10px 0;line-height:1.55}
  .draft{border-top:1px solid #ffffff24;margin-top:12px;padding-top:12px}
  textarea{width:100%;margin:8px 0;resize:vertical}
  .inspection{margin-top:10px}
  @media(max-width:450px){.choices{grid-template-columns:1fr}.stamp{max-width:105px}}
</style>
