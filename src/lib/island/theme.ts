// The sampled colour stays in memory. New REVA windows ask the island for
// its current swatch. Never persist any part of the user's screen.
let channel: BroadcastChannel | undefined;
let sample: string | undefined;
let owner = false;

export function applyTheme() {
  const root = document.documentElement;
  const mode = localStorage.getItem('reva.look');
  const fixed = localStorage.getItem('reva.tint') || '#352b50';
  const tone = mode === 'adaptive' ? sample || '#485364'
    : mode === 'fixed' && /^#[0-9a-f]{6}$/i.test(fixed) ? fixed : '';
  root.dataset.material = tone ? (mode === 'adaptive' ? 'adaptive' : 'fixed') : 'glass';
  // Keep the centre clear. Most of the light belongs at the curved rim.
  root.style.setProperty('--reva-glass', [
    'radial-gradient(78% 42% at 20% -23%,#ffffffc2,transparent 76%)',
    'radial-gradient(68% 35% at 90% 118%,#e8fbff91,transparent 76%)',
    'linear-gradient(145deg,#ffffff24,#e8eff809 36%,#2727320d 69%,#ffffff1f)'
  ].join(','));
  if (tone) {
    for (const key of ['bevel','frost','legibility']) root.style.removeProperty('--reva-' + key);
    root.style.setProperty('--reva-base', tone);
    root.style.setProperty('--reva-accent', 'color-mix(in oklch, var(--reva-base) 32%, white)');
    root.style.setProperty('--reva-panel', 'linear-gradient(155deg,color-mix(in srgb,var(--reva-base),white 9%),var(--reva-base) 52%,color-mix(in srgb,var(--reva-base),black 24%))');
  } else {
    for (const key of ['base','accent']) root.style.removeProperty('--reva-' + key);
    root.style.setProperty('--reva-panel','var(--reva-glass),linear-gradient(#25252a37,#19191c46)');
    root.style.setProperty('--reva-frost','blur(9px) saturate(125%)');
    root.style.setProperty('--reva-legibility','0 1px 2px #000b,0 0 5px #0008');
    root.style.setProperty('--reva-bevel',[
      'inset 0 1px 1px #ffffffde','inset 1px 1px 3px #ffffff7d',
      'inset -1px -2px 3px #e5ffff91','inset 0 0 0 2px #15151d17',
      'inset 0 4px 9px #2020281e','inset 0 -4px 9px #ffffff26'
    ].join(','));
  }
}

export function shareTone(rgb?: number[]) {
  sample = rgb?.length === 3 && rgb.every(v=>Number.isInteger(v)&&v>=0&&v<=255)
    ? '#' + rgb.map(v=>v.toString(16).padStart(2,'0')).join('') : undefined;
  if (owner) channel?.postMessage(sample || '');
  applyTheme();
}

export function mountTheme(isIsland: boolean) {
  owner = isIsland;
  applyTheme();
  window.addEventListener('storage', applyTheme);
  if (typeof BroadcastChannel !== 'undefined') {
    channel = new BroadcastChannel('reva:appearance');
    channel.onmessage = ({data}) => {
      if (owner) {
        if (data === 'request') channel?.postMessage(sample || '');
      } else if (typeof data === 'string' && (!data || /^#[0-9a-f]{6}$/i.test(data))) {
        sample = data || undefined;
        applyTheme();
      }
    };
    if (!owner) channel.postMessage('request');
  }
  return () => {
    window.removeEventListener('storage', applyTheme);
    channel?.close();
    channel = undefined;
    sample = undefined;
  };
}
