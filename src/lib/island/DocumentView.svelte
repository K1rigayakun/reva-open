<script lang="ts">
  import { colName, coverage, docInfo, filterRows, metrics, requestedMetric, series, summarize, table, textLines, type Format } from './document';
  import { compareFiles, extractSteps, inspectRows, previewEdit } from './documentInsights';
  import { problem, tool, type Doc } from './tools';
  import DocumentChart from './DocumentChart.svelte';
  import DocumentNote from './DocumentNote.svelte';

  type Props={doc:Doc;reference?:Doc|null;format:Format;prompt:string;save:(rows:string[][])=>void};
  let { doc, reference=null, format, prompt, save }:Props=$props();
  const labels:Record<Format,string>={
    text:'Isi dokumen',summary:'Ringkasan',table:'Tabel',excel:'Pratinjau Excel',bars:'Grafik batang',
    pie:'Komposisi',diagram:'Poin penting',line:'Grafik garis',flow:'Alur',timeline:'Garis waktu',
    compare:'Bandingkan',checks:'Analisis',edit:'Sunting salinan',note:'Catatan dari dokumen'
  };
  let filter=$state(''),writing=$state(false);
  let selection=$state<{prompt:string;col:number}>();
  let notice=$state<{prompt:string;message:string}>();
  const rows=$derived(table(doc));
  const hasTable=$derived(doc.rows.length>0||rows[0]?.length>1);
  const chart=$derived(format==='bars'||format==='pie'||format==='line');
  const filterable=$derived(hasTable&&!['compare','edit','note'].includes(format)&&
    !(doc.text&&['text','flow','timeline','summary','diagram'].includes(format)));
  const items=$derived(filterRows(rows,filterable?filter:''));
  const visible=$derived([rows[0],...items.map(item=>item.cells)]);
  const keys=$derived(metrics(rows));
  const column=$derived(selection?.prompt===prompt?selection.col:requestedMetric(keys,prompt)?.col??selection?.col);
  const data=$derived(series(rows,prompt,items,column));
  const report=$derived(format==='compare'&&reference?compareFiles(doc,reference,prompt):format==='checks'?inspectRows(rows,items,prompt,column):null);
  const edit=$derived(format==='edit'?previewEdit(doc,prompt):null);
  const info=$derived(docInfo(doc));
  const loaded=$derived(info.readAt?new Date(info.readAt).toLocaleString('id-ID',{day:'numeric',month:'short',hour:'2-digit',minute:'2-digit'}):'');
  const section=$derived(prompt.match(/\b(?:halaman|hal\.?|slide)\s*(\d+)\b/i)?.[1]);
  const requestedCell=$derived(prompt.match(/\bsel\s+([a-z]{1,2})([1-9]\d{0,3})\b/i));
  const cell=$derived.by(()=>{
    if(format!=='table'||!requestedCell)return null;
    const col=[...requestedCell[1].toUpperCase()].reduce((n,x)=>26*n+x.charCodeAt(0)-64,0)-1;
    const line=Number(requestedCell[2]);
    return {col,line,value:doc.rows[line-1]?.[col]};
  });
  const sourceLines=$derived.by(()=>{
    const lines=textLines(doc);
    if(!section)return lines;
    return lines.filter(part=>part.source==='Hal. '+section||part.source==='Slide '+section);
  });
  async function exportText(text:string){
    if(writing)return;
    writing=true;notice=undefined;
    const request=prompt;
    try{notice={prompt:request,message:await tool<string>('txt',{text})}}
    catch(e){notice={prompt:request,message:problem(e)}}
    finally{writing=false}
  }
</script>

<div class="line heading">
  <strong>{labels[format]}</strong>
  <span class="source" title={doc.name}>{doc.name} · {doc.source}</span>
  {#if format==='excel'}<button class="accent" disabled={!items.length} onclick={()=>save(visible)}>Simpan .xlsx</button>{/if}
</div>
<div class="line meta">
  <small class="grow">{loaded?'Dibuka '+loaded+' · ':''}{coverage(doc)}</small>
  {#if filterable}
    {#if (chart||format==='checks'&&report?.headers.includes('Sel'))&&keys.length>1}
      <select aria-label="Kolom angka" value={data?.col} onchange={e=>selection={prompt,col:Number(e.currentTarget.value)}}>
        {#each keys as m (m.col)}<option value={m.col}>{m.key}</option>{/each}
      </select>
    {/if}
    <input type="search" aria-label="Filter baris" placeholder="Filter baris" bind:value={filter} maxlength="100"/>
  {/if}
</div>
{#if info.blankPages?.length}<p role="status">Halaman tanpa teks terbaca · {info.blankPages.join(', ')}.</p>{/if}
{#if doc.truncated}<p role="status">Sebagian isi terpotong. Analisis dan ekspor hanya mencakup bagian yang terbaca.</p>{/if}
{#if filterable&&filter}<small>{items.length} dari {rows.length-1} baris cocok. Filter ikut diterapkan saat ekspor.</small>{/if}

{#if format==='note'}
  {#key prompt}<DocumentNote {doc} {prompt}/>{/key}
{:else if format==='edit'}
  {#if edit}
    <p>{edit.location}</p>
    <div class="diff">
      <div><small>Sebelumnya</small>{edit.before||'Kosong'}</div>
      <div><small>Pengganti</small>{edit.after}</div>
    </div>
    <p>{edit.copy?'Ekspor hanya nilai tabel yang terbaca. Rumus dan format sumber tidak disalin.':'Ekspor hanya teks yang terbaca. Tata letak asli tidak disalin.'}</p>
    {#if edit.copy}
      <button class="accent" onclick={()=>{if(edit?.copy)save(edit.copy)}}>Simpan salinan .xlsx</button>
    {:else}
      <button class="accent" disabled={writing} onclick={()=>{if(edit)void exportText(edit.text)}}>Simpan salinan .txt</button>
    {/if}
    {#if notice?.prompt===prompt}<p role="status">{notice.message}</p>{/if}
  {:else}
    <p>Belum ada bagian yang cocok. Sebutkan sel seperti “ubah B2 menjadi 45000” atau teks persis seperti “ganti "Senin" menjadi "Rabu"”.</p>
  {/if}
{:else if report}
  <h2>{report.title}</h2>
  <p>{report.summary}</p>
  {#if report.results.length}
    <div class="grid">
      <table>
        <thead><tr>{#each report.headers as cell,k (k)}<th scope="col">{cell}</th>{/each}</tr></thead>
        <tbody>{#each report.results as row,i (i)}
          <tr>{#each row as cell,k (k)}<td>{cell}</td>{/each}</tr>
        {/each}</tbody>
      </table>
    </div>
  {/if}
  {#if report.notice}<p class="muted">{report.notice}</p>{/if}
{:else if format==='compare'}
  <p>Pilih berkas kedua untuk membandingkan isinya.</p>
{:else if format==='summary'}
  <ul>{#each summarize(doc,prompt,items) as item,i (i)}<li>{item}</li>{:else}<li>Tidak ada baris yang sesuai.</li>{/each}</ul>
{:else if format==='diagram'}
  <div class="map">
    <b>{doc.name}</b>
    {#each summarize(doc,prompt,items) as item,i (i)}<div>{item}</div>{/each}
  </div>
{:else if format==='flow'||format==='timeline'}
  <p class="muted">Mengikuti urutan sumber · hingga 80 bagian.</p>
  <ol>
    {#each extractSteps(doc,format==='timeline',items) as item,i (i)}
      <li><small>{item.source}</small>{item.line}</li>
    {:else}
      <li>Belum ditemukan tanggal atau waktu yang dapat dibaca.</li>
    {/each}
  </ol>
{:else if format==='bars'||format==='pie'||format==='line'}
  <DocumentChart {data} kind={format}/>
{:else if format==='text'&&doc.text}
  {#if section}
    <article>{sourceLines.map(p=>p.line).join('\n')||'Bagian ini tidak memiliki teks terbaca.'}</article>
  {:else}
    <article>{doc.text}</article>
  {/if}
{:else}
  {#if cell}
    <p><strong>{colName(cell.col)}{cell.line}</strong> · {cell.value||'Kosong atau di luar bagian terbaca'}</p>
  {/if}
  {#if format==='excel'}<small>Salinan baru berisi nilai yang tampil. Rumus dan format sumber tidak disalin.</small>{/if}
  <div class="grid">
    <table>
      <thead><tr><th scope="col">Baris</th>{#each rows[0] as cell,k (k)}<th scope="col">{cell||colName(k)}</th>{/each}</tr></thead>
      <tbody>{#each items as item (item.line)}
        <tr><th scope="row">{item.line}</th>{#each item.cells as value,k (k)}<td class={{focus:cell?.line===item.line&&cell.col===k}} title={colName(k)+item.line}>{value}</td>{/each}</tr>
      {/each}</tbody>
    </table>
  </div>
{/if}

<style>
  strong{white-space:nowrap;color:var(--reva-accent,#dcbcff)}
  .source{min-width:0;overflow:hidden;text-overflow:ellipsis;color:#dcdce7;flex:1;white-space:nowrap;font-size:13px}
  .heading button{white-space:nowrap}
  .meta{flex-wrap:wrap;margin:8px 0}
  .meta :is(input,select){padding:5px 9px;font-size:13px;width:min(145px,42%);border-radius:9px}
  h2{font-size:18px;margin:12px 0 4px;font-weight:580}
  p{margin:7px 0 12px}
  .muted,small{font-size:12px;color:#d3d3e2}
  article,li,.map div,.diff div{white-space:pre-wrap;line-height:1.6;overflow-wrap:anywhere;margin-top:10px}
  .grid{overflow-x:auto;scrollbar-width:thin;padding:2px 0 7px}
  table{border-collapse:collapse;width:100%;margin-top:7px;font-variant-numeric:tabular-nums}
  td,th{padding:9px 10px;border-bottom:1px solid #fff2;text-align:left;max-width:350px;min-width:84px;overflow-wrap:anywhere;vertical-align:top}
  th{background:color-mix(in srgb,var(--reva-accent,#d6b8ff) 14%,transparent);color:var(--reva-accent,#e2c9ff)}
  td.focus{outline:1px solid var(--reva-accent,#dcbcff);outline-offset:-2px;background:#ffffff14}
  th[scope=row],th[scope=col]:first-child{min-width:48px}
  th[scope=row]{font-weight:460;color:#d6d6e2;background:#ffffff06}
  .map{display:grid;grid-template-columns:auto 1fr;align-items:center;gap:4px 20px}
  .map b{grid-row:1/7;max-width:145px;overflow-wrap:anywhere}
  .map div,ol li,.diff div{border-left:2px solid var(--reva-accent,#bda0ff);border-radius:5px;background:#ffffff09;padding:8px 12px}
  ol{padding-left:22px}
  ol li small,.diff small{display:block;color:var(--reva-accent,#dfcaff)}
  .diff{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:9px;margin-bottom:12px}
  .diff div:first-child{border-color:#ffffff47}
</style>
