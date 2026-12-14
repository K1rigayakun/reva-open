<script lang="ts">
  import type { series } from './document';
  import { colName } from './document';
  import { amount } from './documentInsights';

  let {data,kind}:{data:ReturnType<typeof series>;kind:'line'|'bars'|'pie'}=$props();
  const palette=['var(--reva-accent,#cba9ff)','#8ac9f9','#f4b5bf','#f2d08f','#97ddd0','#c5c7f5','#edaf91','#b3db8d'];
  const points=$derived(data?.points||[]);
  const total=$derived(points.reduce((sum,p)=>sum+p.value,0));
  const low=$derived(Math.min(0,...points.map(p=>p.value)));
  const high=$derived(Math.max(0,...points.map(p=>p.value)));
  const range=$derived(high-low||1);
  const baseline=$derived(-low/range*100);
  const pie=$derived.by(()=>{
    if(total<=0||low<0)return '';
    let n=0;
    return 'conic-gradient('+points.map(({value},i)=>{
      const start=n;n+=100*value/total;
      return palette[i%palette.length]+' '+start+'% '+n+'%';
    }).join(',')+')';
  });
  const coords=$derived(points.map((point,i)=>({
    x:points.length===1?250:8+i/(points.length-1)*484,
    y:8+(high-point.value)/range*112
  })));
  let selected=$state<number>();
  const focus=$derived(Math.max(0,Math.min(selected??points.length-1,points.length-1)));
</script>

{#if !data||!points.length}
  <p>Tidak ada nilai angka yang cocok. Periksa pilihan kolom atau filter.</p>
{:else if kind==='pie'&&!pie}
  <p>Lingkaran memerlukan nilai nonnegatif dengan total di atas nol. Coba grafik batang.</p>
{:else}
  <p class="caption">{data.key} · {points.length} nilai{data.skipped?' · '+data.skipped+' baris tanpa angka':''}</p>
  <div class={['chart',{split:kind==='pie'}]}>
    {#if kind==='pie'}
      <div class="disk" style:background={pie} aria-hidden="true"></div>
    {:else if kind==='line'}
      <div class="trend">
        <div class="line">
          <span class="grow">{points[focus].label} · {colName(data.col)}{points[focus].line}</span>
          <strong>{points[focus].raw}</strong>
        </div>
        <svg viewBox="0 0 500 128" role="img" aria-label={'Grafik garis '+data.key+' mengikuti urutan baris'}>
          <line x1="8" x2="492" y1={8+high/range*112} y2={8+high/range*112} stroke="#fff5" stroke-dasharray="4 4" />
          <polyline fill="none" stroke="currentColor" stroke-width="2.4" stroke-linejoin="round"
            points={coords.map(p=>p.x+','+p.y).join(' ')} />
          <circle cx={coords[focus].x} cy={coords[focus].y} r="5" fill="currentColor" stroke="white" />
        </svg>
        {#if points.length>1}
          <input type="range" aria-label="Telusuri nilai" aria-valuetext={points[focus].label+' '+points[focus].raw}
            min="0" max={points.length-1} value={focus} oninput={e=>selected=Number(e.currentTarget.value)} />
        {/if}
      </div>
    {/if}
    <div class="grow">
      {#each points as p,i (p.line)}
        <div class={['line point',{selected:kind==='line'&&i===focus}]} style:--hue={palette[i%palette.length]}>
          {#if kind==='pie'}<i></i>{/if}
          <span class="name">{p.label}</span>
          <div class="grow">
            {#if kind==='bars'}
              <div class="axis">
                <div class={['bar',{negative:p.value<0}]} style:left={Math.min(baseline,(p.value-low)/range*100)+'%'}
                  style:width={100*Math.abs(p.value)/range+'%'}></div>
                <div class="zero" style:left={baseline+'%'}></div>
              </div>
            {/if}
          </div>
          <b>{p.raw}</b>
          {#if kind==='pie'}<span>{amount(100*p.value/total)}%</span>{/if}
          <small>{colName(data.col)}{p.line}</small>
        </div>
      {/each}
    </div>
  </div>
{/if}

<style>
  .caption{color:#dedeea;margin:8px 0 3px}
  .chart{font-variant-numeric:tabular-nums;--accent:var(--reva-accent,#d8bfff)}
  .split{display:flex;gap:20px;align-items:start}
  .point{padding:7px 4px;border-bottom:1px solid #ffffff16;overflow-wrap:anywhere}
  .point.selected{background:color-mix(in srgb,var(--accent) 17%,transparent);border-radius:9px}
  .name{width:29%}
  .point b{max-width:28%}
  .point small{color:#dad9e7;min-width:40px;text-align:right}
  .point i{flex:none;width:10px;height:10px;background:var(--hue);border-radius:50%}
  .axis,.bar{height:10px;border-radius:6px}
  .axis{position:relative;background:#ffffff0a}
  .bar{position:absolute;background:var(--accent)}
  .bar.negative{background:#ffada6}
  .zero{position:absolute;top:-3px;height:16px;width:1px;background:#ffffff52}
  .disk{width:clamp(90px,23vw,140px);aspect-ratio:1;flex:none;margin-top:10px;border-radius:50%;mask:radial-gradient(circle,transparent 39%,black 40%)}
  .trend{color:var(--accent);background:#ffffff0a;border-radius:16px;padding:12px;overflow-wrap:anywhere}
  .trend strong{max-width:45%}
  .trend svg{display:block;width:100%;height:116px}
  .trend input[type=range]{width:100%;margin:0;accent-color:var(--accent);padding:0;cursor:ew-resize}
  @media(max-width:500px){.split{display:block}.disk{margin:8px auto}}
</style>
