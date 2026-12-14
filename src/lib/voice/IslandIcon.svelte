<script lang="ts">
  const paths = {
    mic: 'M8 6a4 4 0 0 1 8 0v6a4 4 0 0 1-8 0Z M4 11v1a8 8 0 0 0 16 0v-1 M12 20v2',
    ask: 'M5 18a8 8 0 0 1-2-5V10a7 7 0 0 1 7-7h4a7 7 0 0 1 7 7v2a7 7 0 0 1-7 7h-4l-6 3Z M8 9h8M8 13h5',
    today: 'M5 5h14a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2Z M7 3v4m10-4v4M3 10h18M7 14h3m-3 3h6',
    notes: 'M4 5q0-2 2-2h12q2 0 2 2v10l-6 6H6q-2 0-2-2ZM14 21v-4q0-2 2-2h4M8 8h8M8 12h5',
    gear: 'M10 2h4l.7 2.6 2.1 1.2 2.5-.7 2 3.5-1.8 1.9v3l1.8 1.9-2 3.5-2.5-.7-2.1 1.2L14 22h-4l-.7-2.6-2.1-1.2-2.5.7-2-3.5 1.8-1.9v-3L2.7 8.6l2-3.5 2.5.7 2.1-1.2ZM15.4 12a3.4 3.4 0 1 1-6.8 0 3.4 3.4 0 0 1 6.8 0',
    send: 'M12 20V4m-7 7 7-7 7 7',
    close: 'm6 6 12 12M6 18 18 6',
    down: 'm5 9 7 7 7-7',
    search: 'M18 10a7.5 7.5 0 1 1-15 0 7.5 7.5 0 0 1 15 0ZM16 16l5 5',
    sound: 'M3 10h4l5-5v14l-5-5H3ZM16 9a4 4 0 0 1 0 6M19 6a8 8 0 0 1 0 12',
    arrow: 'M4 12h15M13 6l6 6-6 6',
    key: 'M14 12a5 5 0 1 0-2-2L3 19v2h4v-3h3v-3Z M16 7h.01',
    check: 'M12 2 4 5v6c0 5 3 9 8 11 5-2 8-6 8-11V5Z M8 12l3 3 5-6',
    plus: 'M12 4v16M4 12h16'
  };
  let { name, size = 17 }: { name: keyof typeof paths; size?: number } = $props();
</script>

<svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor"
  stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
  <path d={paths[name]} />
</svg>
