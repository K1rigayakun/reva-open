<script lang="ts">
  import { GOO_BLUR } from './liquid-renderer';

  let { id, element = $bindable() }: { id: string; element?: SVGFilterElement } = $props();
</script>

<defs>
  <filter bind:this={element} {id} filterUnits="userSpaceOnUse" primitiveUnits="userSpaceOnUse" color-interpolation-filters="sRGB">
    <feGaussianBlur in="SourceGraphic" stdDeviation={GOO_BLUR} result="blur" />
    <feColorMatrix in="blur" type="matrix" values="1 0 0 0 0  0 1 0 0 0  0 0 1 0 0  0 0 0 18 -7" />
  </filter>
</defs>
