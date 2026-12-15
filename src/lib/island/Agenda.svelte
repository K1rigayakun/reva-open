<script lang="ts">
  import { onMount } from 'svelte';
  import IslandIcon from '../voice/IslandIcon.svelte';
  import {getReminder,reminderPrefix} from './reminder';
  import { dayKey, type Note, type Target } from './tools';
  import { agendaRows, clock, inCategory, options, relativeDay, shiftDay, viewFor, views, type View } from './agenda';

  let { entries, when, request='', open }:{
    entries:Note[]; when:Date; request?:string; open:(target:Target)=>void
  }=$props();

  let now=$state(new Date());
  onMount(()=>{
    const id=setInterval(()=>{now=new Date()},60_000);
    return ()=>clearInterval(id);
  });
  let view:View=$derived(viewFor(request));
  let date=$derived(new Date(when));
  const isDay=$derived(view==='Agenda'||view==='Rekap');
  const day=$derived(agendaRows(entries,date));
  const visible=$derived(isDay?day:inCategory(entries,view,date));
  const tomorrow=$derived(agendaRows(entries,shiftDay(date,1)).filter(r=>!r.done));
  const remaining=$derived(day.filter(r=>!r.done));
  const clashes=$derived(day.filter(r=>r.conflict).length);
  const decisions=$derived(remaining.filter(r=>r.decision));
  const priority=$derived(remaining.find(r=>r.priority));
  const alternatives=$derived(options(day,date,now));
  const zone=$derived(new Intl.DateTimeFormat('id-ID',{timeZoneName:'short'}).formatToParts(date)
    .find(part=>part.type==='timeZoneName')?.value);
  const title=$derived(date.toLocaleDateString('id-ID',{weekday:'long',day:'numeric',month:'long',year:'numeric'}));
  function openNote(note:Note){open({id:note.id,day:note.day})}
  function countdown(minutes:number){
    const diff=minutes-now.getHours()*60-now.getMinutes();
    if(dayKey(date)!==dayKey(now) || diff<0 || diff>60)return '';
    return diff===0?'Sekarang':diff+' menit lagi';
  }
</script>

<section aria-label="Agenda lokal">
  <div class="line heading">
    {#if isDay}
      <button class="round previous" aria-label="Hari sebelumnya" onclick={()=>date=shiftDay(date,-1)}><IslandIcon name="arrow"/></button>
      <h2>{title}</h2>
      <button class="round" aria-label="Hari berikutnya" onclick={()=>date=shiftDay(date,1)}><IslandIcon name="arrow"/></button>
      <span class="zone">{zone}</span>
      <div class="grow"></div>
      <button class="round" aria-label="Tambah agenda" onclick={()=>open({day:dayKey(date),create:true})}><IslandIcon name="plus"/></button>
    {:else}
      <h2>{view==='Masa berlaku'?'Perpanjangan dan tenggat':view==='Keluarga'?'Keluarga dan rumah':'Perjalanan dan paket'}</h2>
    {/if}
  </div>
  <nav aria-label="Tampilan agenda">
    {#each views as label (label)}
      {#if label===view || label==='Agenda' || label==='Rekap' || inCategory(entries,label,date).length}
        <button aria-pressed={view===label} onclick={()=>view=label}>{label}</button>
      {/if}
    {/each}
  </nav>
  {#if isDay}
    {#if view==='Rekap'}
      <div class="summary">
        <p>{day.length-remaining.length} ditandai selesai · {remaining.length} belum ditandai selesai</p>
        {#each decisions as decision (decision.note.id)}
          <button onclick={()=>openNote(decision.note)}>Perlu keputusan · {decision.title}</button>
        {/each}
        {#if tomorrow.length}
          <button onclick={()=>{date=shiftDay(date,1);view='Agenda'}}>
            Hari berikutnya · {tomorrow.length} kegiatan · {tomorrow[0].title}
          </button>
          {#if tomorrow.some(r=>r.conflict)}<strong>Periksa bentrok untuk hari berikutnya</strong>{/if}
        {:else}
          <small>Belum ada agenda untuk hari berikutnya.</small>
        {/if}
      </div>
    {:else if priority}
      <button class="priority" onclick={()=>openNote(priority.note)}>Prioritas · {priority.title}</button>
    {/if}
    {#if clashes}
      <div class="conflicts" role="status">
        <strong>{clashes} agenda bertabrakan</strong>
        {#if alternatives}
          <p>Untuk “{alternatives.title}”, pertimbangkan {alternatives.choices.map(clock).join(' atau ')}.</p>
          <small>Berdasarkan jam dan jeda tercatat, antara 08.00 dan 18.00.</small>
        {:else}
          <p>Periksa waktu selesai dan jeda perjalanan sebelum menggeser agenda.</p>
        {/if}
      </div>
    {:else if day.some(row=>!row.done&&row.timing)}
      <p class="subtle">{remaining.some(row=>!row.timing?.end)?'Belum semua jam mulai dan selesai tercatat.':'Tidak ada bentrok pada jam yang tercatat.'}</p>
    {/if}
  {/if}
  <div class="items" aria-live="polite">
    {#each visible as row (row.note.id)}
      <button class={['item',{conflict:row.conflict,done:row.done}]} onclick={()=>openNote(row.note)}>
        {#if isDay}
          <span class="time">{row.timing?clock(row.timing.start):'—'}
            {#if row.timing?.end}<small>{clock(row.timing.end)}</small>{/if}
          </span>
        {/if}
        <i aria-hidden="true"></i>
        <span class="text">
          {#if !isDay}<small>{relativeDay(row.date,now)}</small>{/if}
          <span>{isDay && row.timing ? row.timing.label : row.title}</span>
          {#if row.date!==row.note.day}<small>Berulang · Buka catatan asal</small>{/if}
          {#if row.note.link.startsWith(reminderPrefix)}
            {#if !row.done}<small>{getReminder(row.note.link,row.title)?.detail||'Periksa jam pengingat'}</small>{/if}
          {:else if row.note.link}<small>{row.note.link}</small>{/if}
          {#if row.timing && row.timing.from<row.timing.start}
            <small>Mulai perjalanan atau jeda pukul {clock(row.timing.from)}</small>
          {/if}
        </span>
        {#if row.conflict}<strong>Bentrok</strong>
        {:else if row.done}<small>Selesai</small>
        {:else if isDay && row.timing && countdown(row.timing.start)}<small>{countdown(row.timing.start)}</small>
        {:else if row.priority}<small>Prioritas</small>{/if}
      </button>
    {:else}
      <p class="empty">{isDay?'Belum ada catatan untuk tanggal ini.':'Belum ada catatan kalender yang sesuai.'}</p>
    {/each}
  </div>
</section>

<style>
  section {--accent:var(--reva-accent,#dedff1);font-variant-numeric:tabular-nums}
  .heading{flex-wrap:wrap;gap:5px;min-height:36px}
  .heading button{background:transparent;padding:8px}
  .previous :global(svg){transform:rotate(180deg)}
  h2{font-size:clamp(16px,3vw,22px);font-weight:570;margin:0;letter-spacing:-.4px}
  .zone,small,.subtle,.empty{font-size:13px;color:#e1e4ed}
  nav{display:flex;flex-wrap:wrap;gap:6px;padding:10px 0 14px}
  nav button{font-size:13px;min-height:30px;padding:5px 12px;border-radius:22px}
  .summary,.items{display:grid;gap:5px}
  .summary button,.priority,.items button{justify-content:flex-start;text-align:left;overflow-wrap:anywhere}
  .summary button,.priority{color:var(--accent);background:transparent;padding:5px 0}
  .summary,.subtle,.priority,.conflicts{margin:0 0 10px}
  .conflicts{background:#ffc89013;padding:11px 14px;border-radius:16px}
  strong{font-weight:570;color:#ffdaaf}
  p{margin:3px 0}
  .items button{gap:14px;padding:11px 16px;border-radius:16px;min-width:0}
  .item.conflict{background:#ffc89013}
  .text{flex:1 1 0;min-width:0}
  .text span,.text small,.time small{display:block}
  .time{width:42px;font-weight:580}
  .time small{font-weight:400}
  i{width:9px;height:9px;border-radius:50%;background:var(--accent);flex:none}
  .conflict i{background:#ffce95}
  .done i{background:transparent;box-shadow:inset 0 0 0 1px #fff9}
  .done .text span{text-decoration:line-through;color:#e1e4ed}
  .empty{padding:14px 0}
  @media (max-width:460px){.items button{padding:9px;gap:8px}.zone{display:none}}
</style>
