<script lang="ts">
  import { onMount, tick } from 'svelte';
  import Access from './Access.svelte';
  import { tool, type Note, type Target } from './tools';
  import { freshMemory, interpret, kinds, links, marker, rankCases, readMemory, relations, spaces,
    type Data, type Edge, type Entry, type Space } from './memory';

  let {request='',changed=()=>{},open}:{request?:string;changed?:(v:boolean)=>void;open?:(n:Target)=>void}=$props();
  const intent=$derived(interpret(request));
  let entries=$state.raw<Entry[]>([]), notes=$state.raw<Note[]>([]);
  let space=$state<Space|null>(null), start=$state(false), decisions=$state(false), query=$state('');
  let active=$state(''), draft=$state<Data|null>(null), original=$state.raw<Entry|null>(null);
  let draftId='';
  let relation=$state<Edge['relation']>('Terkait'), peer=$state(''), picking=$state(false);
  let busy=$state(false), ready=$state(false), error=$state<unknown>(), confirming=$state(false), message=$state('');
  const matches=$derived(rankCases(entries,space,query,decisions));
  const selected=$derived(matches.find(m=>m.n.id===active)??matches[0]);
  const locked=$derived(busy||!!draft||confirming);
  const candidates=$derived(entries.filter(n=>n.space===space&&n.id!==original?.id&&!draft?.edges.some(e=>e.id===n.id)));
  $effect(()=>changed(!!draft||confirming||busy&&ready));
  const label=(n:Entry)=>n.topic||n.body.slice(0,64);
  const date=(time:number)=>new Date(time).toLocaleDateString('id-ID',{day:'numeric',month:'short',year:'numeric'});
  function choose(s:Space){
    if(locked)return;
    if(space&&space!==s)query='';
    space=s;active='';message='';notes=[];
    if(start&&ready)edit();
  }
  function edit(n?:Entry){
    if(!space||busy||!ready)return;
    original=n??null;
    draftId=n?.id??crypto.randomUUID();
    const base=freshMemory(space,decisions,intent.create&&start?intent.body:'');
    if(n){
      const {space,kind,body,topic,source,owner,review,reason,evidence,created,edges,noteId}=n;
      draft={space,kind,body,topic,source,owner,review,reason,evidence,created,edges:edges.map(e=>({...e})),noteId};
    }else draft=base;
    start=false;message='';relation='Terkait';peer='';picking=false;
  }
  function reset(){
    draft=null;original=null;confirming=false;picking=false;notes=[];message='';error=undefined;
  }
  function jump(id:string){
    query='';decisions=false;active=id;message='';
  }
  async function reload(){
    if(busy)return;
    busy=true;error=undefined;
    try{
      entries=(await tool<Note[]>('list',{scope:'memory'})).flatMap(readMemory);
      ready=true;
    }catch(e){error=e}
    finally{busy=false}
    if(space&&ready&&start)edit();
  }
  async function save(){
    if(!draft||busy||!draft.body.trim()||!draft.source.trim()||draft.space!==space)return;
    busy=true;error=undefined;
    try{
      const data=draft.kind==='Keputusan'?draft:{...draft,owner:'',review:'',evidence:''};
      const record=await tool<Note>('save',{scope:'memory',link:marker,day:'',color:'blue',pinned:false,
        id:draftId,revision:original?.revision??'',text:JSON.stringify(data)});
      const [stored]=readMemory(record);
      if(!stored)throw 'Verifikasi penyimpanan gagal.';
      entries=[stored,...entries.filter(n=>n.id!==stored.id)];
      reset();jump(stored.id);message='Tersimpan di perangkat ini.';
    }catch(e){error=e}
    finally{busy=false}
  }
  async function forget(n:Entry){
    if(busy||!confirming||n.space!==space)return;
    busy=true;error=undefined;
    try{
      await tool('forget',{id:n.id,revision:n.revision});
      entries=entries.filter(row=>row.id!==n.id);
      reset();active='';message='Ingatan dihapus. Catatan sumber tetap ada.';
    }catch(e){error=e;confirming=false}
    finally{busy=false}
  }
  async function source(id?:string){
    if(busy)return;
    busy=true;error=undefined;message='';
    try{
      const rows=(await tool<Note[]>('list',id?{id}:{})).filter(n=>n&&!n.link.startsWith('REVA:'));
      if(id){
        const found=rows.find(n=>n.id===id);
        if(found&&open){
          busy=false;
          await tick();
          open({id,day:found.day});
        }
        else message='Catatan sumber tidak ditemukan.';
      }else{notes=rows;picking=true}
    }catch(e){error=e}
    finally{busy=false}
  }
  onMount(()=>{
    space=intent.space;decisions=intent.decision;query=intent.query;start=intent.create;
    void reload();
  });
</script>

<section class="memory" aria-label="Ingatan lokal">
  <div class="line spaces">
    {#each spaces as s (s)}
      <button aria-pressed={space===s} disabled={locked} onclick={()=>choose(s)}>{s}</button>
    {/each}
    <span class="grow"></span>
    {#if space&&!draft}<button disabled={locked} onclick={()=>edit()}>+ Baru</button>{/if}
  </div>
  {#if error}<Access {error} feature={236} read={!ready} retry={()=>void reload()}/>{/if}
  {#if message}<div role="status">{message}</div>{/if}
  {#if !ready}
    {#if busy}<p>Memuat ingatan…</p>{/if}
  {:else if !space}
    <p>Pilih ruang untuk {start?'menyimpan':'melihat'} ingatan.</p>
  {:else if draft}
    <div class="fields">
      <label>Jenis<select disabled={busy||!!original} bind:value={draft.kind}>{#each kinds as kind (kind)}<option>{kind}</option>{/each}</select></label>
      <label>Orang atau urusan<input maxlength="120" disabled={busy} bind:value={draft.topic}/></label>
      <label class="full">{draft.kind}<textarea disabled={busy} bind:value={draft.body} maxlength="2500" rows="3"></textarea></label>
      <label>Asal informasi<input disabled={busy} bind:value={draft.source} maxlength="250"/></label>
      <label>Alasan<input disabled={busy} bind:value={draft.reason} maxlength="500"/></label>
      {#if draft.kind==='Keputusan'}
        <label>Penanggung jawab<input disabled={busy} bind:value={draft.owner} maxlength="120"/></label>
        <label>Tinjau kembali<input type="date" disabled={busy} bind:value={draft.review}/></label>
        <label class="full">Dokumen atau bukti<input disabled={busy} bind:value={draft.evidence} maxlength="400"/></label>
      {/if}
      <div class="full">
        {#each draft.edges as edge (edge.id)}
          <button disabled={busy} onclick={()=>{if(draft)draft.edges=draft.edges.filter(e=>e.id!==edge.id)}}>
            {edge.relation} · {entries.find(n=>n.id===edge.id&&n.space===space)?.topic||'Ingatan'} ×
          </button>
        {/each}
        {#if candidates.length&&draft.edges.length<16}
          <div class="line">
            <select disabled={busy} aria-label="Hubungan" bind:value={relation}>{#each relations as rel (rel)}<option>{rel}</option>{/each}</select>
            <select class="grow" disabled={busy} aria-label="Ingatan terkait" bind:value={peer}>
              <option value="">Pilih ingatan</option>
              {#each candidates as n (n.id)}<option value={n.id}>{label(n)} · {date(n.updated)}</option>{/each}
            </select>
            <button disabled={busy||!peer} onclick={()=>{draft?.edges.push({id:peer,relation});peer=''}}>Hubungkan</button>
          </div>
        {/if}
        {#if picking}
          <select aria-label="Catatan sumber" bind:value={draft.noteId} disabled={busy}>
            <option value="">Tanpa catatan</option>
            {#each notes as n (n.id)}<option value={n.id}>{n.day||'Catatan'} · {n.text.slice(0,52)}</option>{/each}
          </select>
        {:else}
          <button disabled={busy} onclick={()=>void source()}>{draft.noteId?'Ganti catatan sumber':'Tautkan catatan atau agenda'}</button>
        {/if}
      </div>
    </div>
    <div class="line">
      <span class="grow"></span><button disabled={busy} onclick={reset}>Batal</button>
      <button class="accent" disabled={busy||!draft.body.trim()||!draft.source.trim()} onclick={save}>{original?'Simpan koreksi':'Setujui dan ingat'}</button>
    </div>
  {:else}
    <div class="line">
      <input class="grow" aria-label="Cari ingatan" placeholder="Cari orang, sumber atau kasus serupa" disabled={locked} bind:value={query} oninput={()=>{active='';message=''}}/>
      <button aria-pressed={decisions} disabled={locked} onclick={()=>{decisions=!decisions;active=''}}>Keputusan</button>
    </div>
    {#if selected}
      {@const n=selected.n}
      <div class="split">
        <aside>
          {#each matches as row (row.n.id)}
            <button class:chosen={row.n.id===n.id} disabled={locked} onclick={()=>{active=row.n.id;message=''}}>
              <small>{row.n.kind} · {date(row.n.updated)}</small>
              <span>{label(row.n)}</span>
            </button>
          {/each}
        </aside>
        {#key n.id}
          <article>
            <small>{n.kind} · {date(n.created)}{selected.old?' · Digantikan':''}</small>
            {#if n.topic}<h3>{n.topic}</h3>{/if}
            <p>{n.body}</p>
            {#if n.reason}<p>Alasan · {n.reason}</p>{/if}
            {#if n.owner}<p>Penanggung jawab · {n.owner}</p>{/if}
            {#if n.review}<p>Tinjau kembali · {n.review}</p>{/if}
            {#if n.evidence}<p>Bukti · {n.evidence}</p>{/if}
            <small>Sumber · {n.source}</small>
            {#if selected.common.length&&n.kind==='Keputusan'&&!selected.old}
              <div class="case">
                <strong>Kesamaan · {selected.common.join(', ')}</strong>
                {#if selected.different.length}<p>Belum tercakup · {selected.different.join(', ')}</p>{/if}
                <p>{selected.different.length?'Periksa perbedaannya sebelum mengambil keputusan.':'Apakah keputusan ini masih cocok untuk kasus sekarang?'}</p>
                <button disabled={locked} onclick={()=>{edit();if(draft){draft.kind='Keputusan';draft.body=n.body;draft.topic=query;draft.edges=[{id:n.id,relation:'Berdasarkan'}]}}}>Siapkan keputusan baru</button>
              </div>
            {/if}
            {#if n.noteId&&open}<button disabled={locked} onclick={()=>void source(n.noteId)}>Buka catatan sumber</button>{/if}
            {#each links(entries,n) as edge (edge.entry.id+edge.reverse+edge.relation)}
              <button class="edge" disabled={locked} onclick={()=>jump(edge.entry.id)}>
                {edge.reverse?'←':'→'} {edge.relation} · {label(edge.entry)}
              </button>
            {/each}
            {#if confirming}
              <p>Hapus ingatan ini dari perangkat?</p>
              <button disabled={busy} onclick={()=>confirming=false}>Batal</button>
              <button disabled={busy} onclick={()=>void forget(n)}>Ya, hapus</button>
            {:else}
              <div class="line actions">
                <button disabled={busy} onclick={()=>edit(n)}>Koreksi</button>
                <button disabled={busy} onclick={()=>confirming=true}>Lupakan</button>
              </div>
            {/if}
          </article>
        {/key}
      </div>
    {:else}<p>{query?'Tidak ada kecocokan di ruang ini.':'Belum ada ingatan di ruang ini.'}</p>{/if}
  {/if}
</section>
<style>
  .memory{display:flex;flex-direction:column;height:100%;min-height:0;gap:10px;overflow:auto;overflow-wrap:anywhere}
  .line{flex-wrap:wrap}
  .memory button{font-size:13px;padding:7px 11px}
  .fields,.split{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));min-height:0;gap:10px;overflow:auto}
  .fields{padding:2px;grid-auto-rows:max-content}
  .split{grid-template-columns:minmax(140px,33%) minmax(0,1fr);gap:16px;flex:1}
  aside,article{min-height:0;overflow:auto;scrollbar-width:thin;padding-right:5px}
  aside button,.edge{width:100%;flex-direction:column;align-items:start;gap:4px;text-align:left;margin-bottom:6px}
  aside button.chosen,.case{background:color-mix(in srgb,var(--reva-accent,#dbc2ff) 17%,transparent)}
  aside span{display:-webkit-box;overflow:hidden;-webkit-box-orient:vertical;line-clamp:2;-webkit-line-clamp:2}
  .case{padding:10px 13px;border-radius:16px;margin:10px 0}
  .actions,.edge{margin-top:10px}
  .full{grid-column:1/-1}
  label{display:grid;gap:4px;color:#e7e6f0;font-size:13px}
  input,select,textarea{min-width:0;max-width:100%;width:100%;font-size:14px}
  input.grow,select.grow{width:auto}
  textarea{resize:vertical}
  option{background:#292b36;color:white}
  h3,p{margin:5px 0 9px;white-space:pre-wrap}
  small,[role=status]{font-size:12px;color:var(--reva-accent,#dbc2ff)}
  @media(max-width:510px){.split,.fields{grid-template-columns:minmax(0,1fr)}.split{grid-template-rows:90px 1fr}.spaces{gap:4px}}
</style>
