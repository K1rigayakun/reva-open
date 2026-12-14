<script lang="ts">
  import { tool, type Doc, type Note } from './tools';
  import { numeric, summarize, textLines } from './document';
  import Access from './Access.svelte';

  let {doc,prompt}:{doc:Doc;prompt:string}=$props();
  const expense=$derived(/\bpengeluaran\b/i.test(prompt));
  const lines=$derived(textLines(doc));
  const amountLine=$derived(lines.find(({line})=>/^(grand total|total(?: bayar| harga)?|jumlah bayar|nominal)\b/i.test(line)));
  const dateLine=$derived(lines.find(({line})=>/\b\d{1,4}[-/]\d{1,2}[-/]\d{1,4}\b/.test(line)));
  const candidateAmount=$derived(amountLine?.line.match(/(?:rp\.?\s*)?\d[\d.,]*/i)?.[0]||'');
  const candidateDate=$derived(dateLine?.line.match(/\b(\d{1,4})[-/](\d{1,2})[-/](\d{1,4})\b/));
  const isoDay=$derived.by(()=>{
    if(!candidateDate)return '';
    const [,a,b,c]=candidateDate;
    if(a.length!==4&&c.length!==4)return '';
    const day=a.length===4?[a,b,c]:[c,b,a];
    const value=day.map(x=>x.padStart(2,'0')).join('-');
    const d=new Date(value+'T00:00:00Z');
    return Number.isFinite(d.getTime())&&d.toISOString().startsWith(value)?value:'';
  });

  const id=crypto.randomUUID();
  let writing=$state(false),saved=$state(false),error=$state<unknown>();
  let amount=$state<string>(),date=$state<string>(),category=$state(''),details=$state<string>(),link=$state('');
  const sum=$derived(amount??candidateAmount);
  const day=$derived(date??isoDay);
  const body=$derived(details??(expense?'':summarize(doc,prompt).join('\n').slice(0,2400)));
  const valid=$derived(expense?!!day&&numeric(sum)>0&&!!category.trim()&&!sum.includes('%'):!!body.trim());

  async function confirm(){
    if(writing||saved||!valid)return;
    const headline=expense?'Pengeluaran · '+category.trim()+'\n'+day+' · Rp'+numeric(sum).toLocaleString('id-ID',{maximumFractionDigits:6})+'\n':'';
    const origin=[doc.name,doc.source,expense&&amountLine?.source].filter(Boolean).join(' · ');
    const text=headline+body.trim()+'\n\nSumber · '+origin;
    const record={id,revision:'',day:'',pinned:false,color:expense?'amber':'blue',
      text,link:(link.trim()||doc.name).slice(0,140)};
    writing=true;error=undefined;
    try{
      await tool<Note>('save',record);
      saved=true;
    }catch(e){error=e}
    finally{writing=false}
  }
</script>

{#if saved}
  <p role="status">Tersimpan di Catatan cepat dengan rujukan ke {doc.name}.</p>
{:else}
  <div class="draft">
    {#if expense}
      <div class="expense">
        <label>Nominal (Rp)
          <input inputmode="decimal" maxlength="36" value={sum} oninput={e=>amount=e.currentTarget.value} disabled={writing} />
        </label>
        <label>Tanggal
          <input type="date" value={day} oninput={e=>date=e.currentTarget.value} disabled={writing}/>
        </label>
        <label>Kategori<input maxlength="64" bind:value={category} disabled={writing}/></label>
      </div>
      {#if amountLine}<small>{amountLine.source} · {amountLine.line.slice(0,200)}</small>{/if}
      {#if dateLine}<small>{dateLine.source} · {dateLine.line.slice(0,200)}</small>{/if}
    {/if}
    <label>Kaitkan dengan
      <input maxlength="140" placeholder="Nama, rapat, pelanggan atau tugas" bind:value={link} disabled={writing}/>
    </label>
    <label>{expense?'Keterangan':'Isi catatan'}
      <textarea maxlength="4500" rows={expense?2:4} value={body} oninput={e=>details=e.currentTarget.value} disabled={writing}></textarea>
    </label>
    <div class="line">
      <small class="grow">Sumber · {doc.name}</small>
      {#if !error}<button class="accent" disabled={!valid||writing} onclick={confirm}>{writing?'Menyimpan…':'Setujui dan simpan'}</button>{/if}
    </div>
    {#if error}<Access {error} feature={236} retry={()=>{error=undefined}}/>{/if}
  </div>
{/if}

<style>
  .draft{display:grid;gap:12px;margin-top:14px}
  label{display:grid;gap:4px;color:#efedf7;font-size:13px}
  input,textarea{min-width:0;width:100%;resize:vertical}
  small{font-size:12px;color:#d5d5e4;overflow-wrap:anywhere}
  .expense{display:grid;grid-template-columns:1fr 1fr 1fr;gap:12px}
  @media(max-width:520px){.expense{grid-template-columns:1fr}}
</style>
