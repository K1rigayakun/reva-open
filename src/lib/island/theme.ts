import { invoke } from '@tauri-apps/api/core';

export function applyTheme() {
  const root = document.documentElement;
  const mode = localStorage.getItem('reva.look');
  const fixed = localStorage.getItem('reva.tint') || '#352b50';
  const tone = mode === 'adaptive' ? '#484848'
    : mode === 'fixed' && /^#[0-9a-f]{6}$/i.test(fixed) ? fixed : '';
  const keep = root.dataset.material === 'adaptive' && mode === 'adaptive';
  if (!keep) glideTone(root);
  root.dataset.material = tone ? (mode === 'adaptive' ? 'adaptive' : 'fixed') : 'glass';
  // Keep the centre clear. Most of the light belongs at the curved rim.
  root.style.setProperty('--reva-glass', [
    'radial-gradient(78% 42% at 20% -23%,#ffffffc2,transparent 76%)',
    'radial-gradient(68% 35% at 90% 118%,#ffffff91,transparent 76%)',
    'linear-gradient(145deg,#ffffff24,#ffffff09 36%,#16161609 69%,#ffffff1f)'
  ].join(','));
  if (tone) {
    for (const key of ['bevel','frost','legibility']) root.style.removeProperty('--reva-' + key);
    if (!keep) root.style.setProperty('--reva-base', tone);
    root.style.setProperty('--reva-accent', 'color-mix(in oklch, var(--reva-base) 32%, white)');
    root.style.setProperty('--reva-panel', 'linear-gradient(155deg,color-mix(in srgb,var(--reva-base),white 9%),var(--reva-base) 52%,color-mix(in srgb,var(--reva-base),black 24%))');
  } else {
    for (const key of ['base','accent']) root.style.removeProperty('--reva-' + key);
    root.style.setProperty('--reva-panel','var(--reva-glass),linear-gradient(#1616162e,#13131339)');
    root.style.setProperty('--reva-frost','blur(9px) saturate(125%)');
    root.style.setProperty('--reva-legibility','0 1px 2px #000d,0 0 4px #0009,0 0 1px #0008');
    root.style.setProperty('--reva-bevel',[
      'inset 0 1px 1px #ffffffde','inset 1px 1px 3px #ffffff7d',
      'inset -1px -2px 3px #ffffff91','inset 0 0 0 2px #16161617',
      'inset 0 4px 9px #2020201a','inset 0 -4px 9px #ffffff26'
    ].join(','));
  }
  document.dispatchEvent(new Event('reva:look'));
}

// Each surface tracks just its own last colour. Never store or transmit swatches.
const tones = new WeakMap<HTMLElement, { value: number[]; target: string; frame: number }>();
export function glideTone(node: HTMLElement, rgb?: number[], repaint?: () => void) {
  const last = tones.get(node);
  if (!rgb || rgb.length !== 3 || !rgb.every(n=>Number.isInteger(n) && n>=0 && n<=255)) {
    if (last) cancelAnimationFrame(last.frame);
    tones.delete(node);
    node.style.removeProperty('--reva-base');
    return;
  }
  const target = rgb.join(',');
  if (last?.target === target) return;
  if (last) cancelAnimationFrame(last.frame);
  const from = last?.value ?? [72,72,72];
  const state = {value: from, target, frame: 0};
  tones.set(node, state);
  const start = performance.now();
  const duration = matchMedia('(prefers-reduced-motion: reduce)').matches ? 0 : 540;
  const step = (now: number) => {
    const progress = duration ? Math.max(0,Math.min(1,(now-start)/duration)) : 1;
    const t = progress*progress*(3-2*progress);
    state.value = from.map((v,i)=>Math.round(v + (rgb[i]-v)*t));
    node.style.setProperty('--reva-base','rgb('+state.value.join(',')+')');
    repaint?.();
    if (progress<1) state.frame=requestAnimationFrame(step);
  };
  step(start);
}

export function mountTheme(label: string) {
  const root = document.documentElement;
  const panel = label === 'settings' || label === 'transcript' || label.startsWith('reader-');
  let generation = 0;
  let timer: ReturnType<typeof setTimeout>;
  function refresh() {
    const pass = ++generation;
    clearTimeout(timer);
    if (!panel || root.dataset.material !== 'adaptive') return;
    if (document.hidden) {
      glideTone(root);
      root.style.setProperty('--reva-base','#484848');
      return;
    }
    async function sample() {
      let tone;
      try { tone = (await invoke<number[][]>('island_tint'))[0]; }
      catch { /* No active permission or the native window is hidden. */ }
      if (generation !== pass) return;
      glideTone(root,tone);
      if (!tone) root.style.setProperty('--reva-base','#484848');
      timer = setTimeout(sample, 1100);
    }
    void sample();
  }
  function stored(e: StorageEvent) {
    if (!e.key || e.key === 'reva.look' || e.key === 'reva.tint') applyTheme();
  }
  document.addEventListener('reva:look',refresh);
  document.addEventListener('visibilitychange',refresh);
  window.addEventListener('storage',stored);
  applyTheme();
  return () => {
    generation++;
    clearTimeout(timer);
    document.removeEventListener('reva:look',refresh);
    document.removeEventListener('visibilitychange',refresh);
    window.removeEventListener('storage',stored);
    glideTone(root);
  };
}
