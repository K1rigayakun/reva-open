<script lang="ts">
  import { onMount } from 'svelte';
  import { tool, type Note } from './tools';
  import Access from './Access.svelte';
  import IslandIcon from '../voice/IslandIcon.svelte';
  import { assess,decode,draft,fields,groups,labels,localStamp,marker,next,numeric,outdated,progress,questions,time,total,validate,type Row,type Order } from './orders';

  let { request,changed }:{request:string;changed:(dirty:boolean)=>void}=$props();
  let rows=$state.raw<Row[]>([]),selected=$state.raw<Row>(),form=$state<Order>(draft());
  let loading=$state(false),error=$state<unknown>(),message=$state(''),query=$state('');
  let mode=$state<'list'|'edit'|'preview'|'handover'>('list');
  let before=$state.raw<Order>(draft()),version=$state(''),id=$state('');
  let now=$state(new Date()), ready=$state(false), retry=$state<()=>void>(()=>{});
  const dirty=$derived((mode==='edit'||mode==='preview')&&JSON.stringify(form)!==JSON.stringify(before));
  $effect(()=>changed(dirty||loading));
  const invalid=$derived(validate(form));
  const stale=$derived(selected?outdated(before,form):[]);
  const missing=$derived(questions(form));
  const impact=$derived(assess(form,id,rows,now));
  const visible=$derived(rows.filter(({order:o})=>[o.customer,o.item,o.assignee,o.source].join(' ').toLowerCase().includes(query.trim().toLowerCase()))
    .sort((a,b)=>(next(a.order)||'~').localeCompare(next(b.order)||'~')));
  const currentMinute=$derived(localStamp(now));
  const needsContact=(o:Order)=>!!o.contact.trim()&&!o.contacted.trim();
  const handover=$derived(visible.filter(r=>!r.order.receipt.trim() || needsContact(r.order)));
  function edit(row?:Row,seed=''){
    if(loading)return;
    selected=row;mode='edit';message='';error=undefined;version='';
    id=row?.note.id||crypto.randomUUID();
    before=row?.order||draft();form=row?{...row.order}:draft(seed);
  }
  function cancel(){
    if(loading)return;
    mode='list';message='';error=undefined;selected=undefined;version='';
    form=draft();before=draft();
  }
  const read=async()=>decode(await tool<Note[]>('list',{scope:'order'}));
  const stamp=(data:Row[])=>JSON.stringify(data.map(r=>[r.note.id,r.note.revision]).sort());
  async function load(initial=false){
    if(loading)return;
    loading=true;error=undefined;message='';
    try{rows=await read();ready=true}
    catch(e){error=e;retry=()=>void load(initial);return}
    finally{loading=false}
    if(initial && /\b(serah terima|delegasi tugas)\b/i.test(request))mode='handover';
    else if(initial && /\b(catat(?:kan)?|tambah(?:kan)?|buat(?:kan)?|pesanan baru)\b/i.test(request)
      && !/\b(jangan|tidak|batal)\b/i.test(request))edit(undefined,request);
  }
  async function review(){
    if(loading||!dirty||invalid||stale.length)return;
    loading=true;error=undefined;message='';
    try{
      rows=await read();
      if(rows.find(r=>r.note.id===id)?.note.revision!==selected?.note.revision){
        message='Versi pesanan berubah. Batalkan dan buka kembali untuk memeriksa perubahan.';return;
      }
      version=stamp(rows);mode='preview';now=new Date();
    }catch(e){error=e;retry=()=>void review()}
    finally{loading=false}
  }
  async function approve(){
    if(mode!=='preview'||loading||invalid||stale.length||!version)return;
    loading=true;error=undefined;message='';
    try{
      const latest=await read();
      if(version!==stamp(latest)){
        rows=latest;version='';mode='edit';
        message='Daftar pekerjaan berubah. Periksa lagi dampaknya.';return;
      }
      const note=await tool<Note>('save',{scope:'order',id,revision:selected?.note.revision||'',text:JSON.stringify(form),
        day:'',link:marker,color:'blue',pinned:false});
      rows=[...decode([note]),...latest.filter(r=>r.note.id!==id)];
      version='';mode='list';message='Pesanan tersimpan di perangkat. Belum ada pesan dikirim.';
      selected=undefined;form=draft();before=draft();
    }catch(e){version='';mode='edit';error=e;retry=()=>void review()}
    finally{loading=false}
  }
  function postpone(){
    const date=new Date(Math.max(Date.now(),Date.parse(form.contact)||0)+30*60_000);
    form.contact=localStamp(date);
  }
  onMount(()=>{
    void load(true);
    const timer=setInterval(()=>{now=new Date()},60000);
    return ()=>clearInterval(timer);
  });
</script>

{#snippet deadline(label:string,stamp:string)}
  <span class:urgent={!!stamp&&stamp<=currentMinute}>
    {label} · {time(stamp)}
    {#if stamp&&stamp<currentMinute} · <strong>Terlambat</strong>
    {:else if stamp===currentMinute} · Sekarang{/if}
  </span>
{/snippet}

{#snippet obligations(o:Order)}
  {#if needsContact(o)}{@render deadline(labels.contact,o.contact)}{/if}
  {#if !o.receipt.trim()}{@render deadline(labels.due,o.due)}{/if}
{/snippet}

<div class="book">
  {#if error}<Access {error} feature={236} {retry} read={mode==='list'}/>{/if}
  {#if message}<p role="status">{message}</p>{/if}
  {#if mode==='list'||mode==='handover'}
    <div class="line wrap">
      <input class="grow" type="search" aria-label="Cari pesanan" placeholder="Pelanggan, barang, atau tim" bind:value={query}/>
      <button disabled={loading||!ready} onclick={()=>mode=mode==='list'?'handover':'list'}>{mode==='list'?'Serah terima':'Semua pesanan'}</button>
      <button class="round" aria-label="Catat pesanan baru" disabled={loading||!ready} onclick={()=>edit()}><IslandIcon name="plus"/></button>
    </div>
    <div class="scroll">
      {#if mode==='handover'}
        <h2>Untuk pengganti</h2>
        {#each handover as {note,order:o} (note.id)}
          <article>
            <strong>{o.assignee||'Belum ditugaskan'} · {o.item} {o.quantity}</strong>
            <p>{o.criteria || 'Syarat selesai belum dicatat.'}</p>
            <div class="milestones">{@render obligations(o)}</div>
            <small>{o.acceptance.trim()?'Penerimaan tugas tercatat':'Belum ada bukti penerimaan tugas'}</small>
          </article>
        {:else}<p>Belum ada urusan yang perlu diteruskan.</p>{/each}
        <details><summary>Khusus pemilik</summary>
          {#each visible.filter(r=>r.order.pending.trim()) as row (row.note.id)}
            <p>{row.order.customer} · {row.order.pending}</p>
          {:else}<p>Belum ada keputusan khusus.</p>{/each}
        </details>
      {:else}
        {#each visible as row (row.note.id)}
          {@const o=row.order}
          <button class="row" disabled={loading} onclick={()=>edit(row)}>
            <span class="grow"><strong>{o.customer}</strong> · {o.item}
              <small>{progress(o)}{o.assignee?' · '+o.assignee:''}</small>
            </span>
            <small class="milestones">{@render obligations(o)}</small>
          </button>
        {:else}
          {#if ready}<p>{query?'Tidak ada pesanan yang cocok.':'Belum ada permintaan pelanggan.'}</p>
          {:else if loading}<p>Memeriksa pesanan…</p>{/if}
        {/each}
      {/if}
    </div>
  {:else}
    <div class="line wrap"><h2 class="grow">{mode==='preview'?'Periksa perubahan':selected?'Rincian pesanan':'Permintaan baru'}</h2>
      {#if total(form)}<strong>{total(form)}</strong>{/if}
    </div>
    {#key mode}
      <div class="scroll">
        {#if mode==='edit'}
          {#each groups as group,index (group.title)}
            <details open={index===0}>
              <summary>{group.title}</summary>
              <div class="grid">
                {#each group.items as key (key)}
                  <label>{labels[key]}
                    {#if key==='contact'||key==='due'}
                      <input type="datetime-local" disabled={loading} bind:value={form[key]}/>
                    {:else if key==='checked'}
                      <input type="date" disabled={loading} bind:value={form[key]}/>
                    {:else if key==='detail'||key==='pending'||key==='criteria'}
                      <textarea maxlength="5000" rows="2" disabled={loading} bind:value={form[key]}></textarea>
                    {:else}
                      <input maxlength="400" inputmode={numeric.includes(key)?'numeric':'text'} disabled={loading} bind:value={form[key]}/>
                    {/if}
                  </label>
                {/each}
              </div>
              {#if index===0 && form.contact && !form.contacted.trim()}
                <button disabled={loading} onclick={postpone}>Tunda kabar 30 menit</button>
              {/if}
            </details>
          {/each}
        {:else}
          <dl>
            {#each fields.filter(k=>form[k]||before[k]) as k (k)}
              <dt>{labels[k]}</dt>
              <dd>{#if before[k]&&before[k]!==form[k]}<del>{before[k]}</del> → {/if}{form[k]||'Dihapus'}</dd>
            {/each}
          </dl>
          {#if selected && total(before)!==total(form)}<p>Total sebelumnya · {total(before)||'Belum ada harga'}</p>{/if}
          <p>Hanya menyimpan catatan lokal. Tidak ada janji atau pesan yang dikirim.</p>
        {/if}
        {#if missing.length}<p>{missing.join(' ')}</p>{/if}
        {#each impact as warning (warning)}<p>{warning}</p>{/each}
      </div>
    {/key}
    {#if stale.length}<p role="alert">Periksa ulang bukti versi lama · {stale.map(k=>labels[k]).join(', ')}. Perbarui atau kosongkan dahulu.</p>
    {:else if invalid && dirty}<p role="alert">{invalid}</p>{/if}
    <div class="line">
      <button disabled={loading} onclick={cancel}>Batal</button><div class="grow"></div>
      {#if mode==='edit'}
        <button class="accent" disabled={loading||!dirty||!!invalid||!!stale.length} onclick={review}>Tinjau</button>
      {:else}
        <button disabled={loading} onclick={()=>{mode='edit';version=''}}>Ubah</button>
        <button class="accent" disabled={loading} onclick={approve}>Simpan pesanan</button>
      {/if}
    </div>
  {/if}
</div>

<style>
  .milestones{display:grid;gap:5px;min-width:0;overflow-wrap:anywhere}
  article .milestones{margin:4px 0}
  .row .milestones{text-align:right}
  @media (max-width:540px){.row .milestones{text-align:left;width:100%}.row{flex-wrap:wrap}}
  .book{display:flex;flex-direction:column;gap:9px;height:100%;overflow-wrap:anywhere}
  .wrap{flex-wrap:wrap}
  .scroll{flex:1;overflow:auto;min-height:0;padding-right:6px}
  h2{font-size:18px;font-weight:580;margin:0}
  p{margin:4px 0}
  .book button.row{display:flex;width:100%;text-align:left;justify-content:space-between;gap:12px;margin:7px 0;padding:11px 14px}
  small{display:block;color:#e2e2eb}
  .urgent,[role=alert]{color:#ffdbab}
  article,details{background:#ffffff0b;border-radius:14px;margin:0 0 7px;padding:10px 14px}
  summary{cursor:pointer;color:var(--reva-accent,#e1defa);font-weight:600}
  .grid{display:grid;grid-template-columns:1fr 1fr;gap:10px;padding-block:8px}
  label{display:grid;gap:4px;font-size:13px;min-width:0;color:#e5e6ee}
  label input,label textarea{min-width:0;width:100%;color-scheme:dark}
  dl{display:grid;grid-template-columns:minmax(100px,30%) 1fr;gap:6px;margin:5px 0 14px}
  dt{color:var(--reva-accent,#e1defa)}
  dd{margin:0;white-space:pre-wrap}
  del{opacity:.75}
  @media(max-width:500px){.grid{grid-template-columns:1fr}}
</style>
