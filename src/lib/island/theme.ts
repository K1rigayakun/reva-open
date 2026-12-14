// The sampled colour stays in memory. New REVA windows ask the island for
// its current swatch. Never persist any part of the user's screen.
let channel: BroadcastChannel | undefined;
let sample: string | undefined;
let owner = false;

export function applyTheme() {
  const root = document.documentElement;
  const mode = localStorage.getItem('reva.look');
  const fixed = localStorage.getItem('reva.tint') || '#352b50';
  const tone = mode === 'adaptive' ? sample || '#233867'
    : mode === 'fixed' && /^#[0-9a-f]{6}$/i.test(fixed) ? fixed : '';
  if (tone) {
    root.style.setProperty('--reva-base', tone);
    root.style.setProperty('--reva-accent', 'color-mix(in oklch, var(--reva-base) 32%, white)');
    root.style.setProperty('--reva-panel', 'linear-gradient(155deg,color-mix(in srgb,var(--reva-base),white 9%),var(--reva-base) 52%,color-mix(in srgb,var(--reva-base),black 24%))');
  } else {
    for (const key of ['base','accent','panel']) root.style.removeProperty('--reva-' + key);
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
