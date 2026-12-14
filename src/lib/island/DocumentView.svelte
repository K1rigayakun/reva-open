<script lang="ts">
  import { table, series, summarize, type Format } from './document';
  import { type Doc } from './tools';
  let { doc, format, prompt, save }:{doc:Doc;format:Format;prompt:string;save:(rows:string[][])=>void}=$props();
  const rows=$derived(table(doc));
  const data=$derived(series(rows,prompt));
  const labels={text:'Isi dokumen',summary:'Ringkasan',table:'Tabel',excel:'Pratinjau Excel',bars:'Grafik batang',pie:'Komposisi',diagram:'Poin penting'};
  const palette=['var(--reva-accent,#cba9ff)','#8ac9f9','#f4b5bf','#f2d08f','#97ddd0','#c5c7f5'];
  const total=$derived(data?.points.reduce((s,p)=>s+p.value,0)??0);
  const scale=$derived(Math.max(1,...(data?.points.map(p=>Math.abs(p.value))||[])));
  const pie=$derived.by(()=>{
    let n=0;
    return 'conic-gradient('+(data?.points||[]).map(({value},i)=>{
      const start=n; n+=100*value/total;
      return palette[i%palette.length]+' '+start+'% '+n+'%';
    }).join(',')+')';
  });
</script>
<div class="line">
  <strong>{labels[format]}</strong><span class="source" title={doc.name}>{doc.name} · {doc.source}</span>
  {#if format==='excel'}<button class="accent" onclick={()=>save(rows)}>Simpan .xlsx</button>{/if}
</div>
{#if doc.truncated}<p role="status">Hanya bagian yang terbaca ditampilkan dan disertakan saat ekspor.</p>{/if}
{#if format==='summary'}
  <ul>{#each summarize(doc,prompt) as item,i (i)}<li>{item}</li>{/each}</ul>
{:else if format==='diagram'}
  <div class="map">
    <b>{doc.name}</b>
    {#each summarize(doc,prompt) as item,i (i)}<div>{item}</div>{/each}
  </div>
{:else if format==='bars'||format==='pie'}
  {#if !data}
    <p>Aku perlu tabel dengan nama dan angka, atau baris seperti “Transportasi: 150000”.</p>
  {:else if format==='pie'&&(total<=0||data.points.some(p=>p.value<0))}
    <p>Diagram lingkaran membutuhkan nilai positif. Coba grafik batang.</p>
  {:else}
    <p>{data.key} · {data.points.length} nilai{data.skipped?' · '+data.skipped+' baris tanpa angka':''}</p>
    <div class="chart">
      {#if format==='pie'}<div class="disk" style:background={pie}></div>{/if}
      <div class="grow">
        {#each data.points as p,i (i)}
          <div class="line point" style:--hue={palette[i%palette.length]}>
            {#if format==='pie'}<i></i>{/if}
            <span>{p.label}</span>
            <div class="grow">{#if format==='bars'}<div class="bar" style:width={100*Math.abs(p.value)/scale+'%'} style:background={p.value<0?'#ff9696':'var(--hue)'}></div>{/if}</div>
            <b>{p.raw}</b>
            {#if format==='pie'}<small>{(100*p.value/total).toLocaleString('id-ID',{maximumFractionDigits:1})}%</small>{/if}
          </div>
        {/each}
      </div>
    </div>
  {/if}
{:else if format==='text'&&doc.text}
  <article>{doc.text}</article>
{:else}
  <table><tbody>{#each rows as row,i (i)}
    <tr>{#each row as cell,k (k)}{#if i===0}<th>{cell}</th>{:else}<td>{cell}</td>{/if}{/each}</tr>
  {/each}</tbody></table>
{/if}
<style>
 strong{white-space:nowrap;color:var(--reva-accent,#dcbcff)}
 .source{overflow:hidden;text-overflow:ellipsis;color:#c9c9d3;flex:1;white-space:nowrap;font-size:13px}
 article,li,.map div{white-space:pre-wrap;line-height:1.6;overflow-wrap:anywhere;margin-top:12px}
 table{border-collapse:collapse;width:100%;margin-top:14px}
 td,th{padding:9px 12px;border-bottom:1px solid #fff2;text-align:left;max-width:400px;overflow-wrap:anywhere;vertical-align:top}
 th{background:color-mix(in srgb,var(--reva-accent,#d6b8ff) 14%,transparent);color:var(--reva-accent,#e2c9ff)}
 .map{display:grid;grid-template-columns:auto 1fr;align-items:center;gap:4px 20px}
 .map b{grid-row:1/5;max-width:180px;overflow-wrap:anywhere}
 .map div{border-left:2px solid var(--reva-accent,#bda0ff);border-radius:4px;background:#ffffff09;padding:8px 12px}
 .chart{display:flex;gap:28px;align-items:start}
 .point{margin:11px 0;font-variant-numeric:tabular-nums}
 .point span{width:26%;overflow-wrap:anywhere}
 .point i{width:10px;height:10px;background:var(--hue);border-radius:50%}
 .bar{height:12px;border-radius:6px}
 .disk{width:140px;height:140px;border-radius:50%;mask:radial-gradient(circle,transparent 39%,black 40%)}
</style>
