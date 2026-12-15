<script lang="ts">
  import { onMount } from 'svelte';
  import { listen } from '@tauri-apps/api/event';
  import { mountIsland } from '../../../design/island/engine.mjs';
  import { runRoutine } from './routine';
  import './island.css';
  let root: HTMLDivElement;
  onMount(() => {
    const surface=mountIsland(root);
    const stopRoutine=runRoutine(surface.daily,surface.alarms);
    const subscriptions=Object.entries(surface.events).map(([name,handle]) => listen(name,event=>handle(event.payload)));
    return () => { stopRoutine(); surface.dispose(); for(const task of subscriptions)void task.then(off=>off()); };
  });
</script>
<div id="island" bind:this={root}>
  <div id="scene" data-look="glass">
    <canvas id="layer" aria-hidden="true"></canvas>
    <canvas id="rings" aria-hidden="true"></canvas>
    <div id="pieces"></div>
  </div>
</div>
