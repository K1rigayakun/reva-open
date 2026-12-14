// Generated reference from docs/04_UI_UX_DAN_ANIMASI_STYLE_GUIDE.md and tools/spring_fit.py.
// Target path in the native project: src/lib/motion/motion-presets.ts.
export type MotionOwner = "svelte-spring" | "animejs" | "state-machine" | "particle-scheduler";
export interface MotionPreset { id: string; trigger: string; owner: MotionOwner; durationMs: number; stiffness?: number; damping?: number; precision?: number; animeEase?: string; notes: string; }
export const motionPresets: Record<string, MotionPreset> = {
  "main-hover-bounds": { id: "main-hover-bounds", trigger: "state change", owner: "svelte-spring", durationMs: 333.33, stiffness: 0.09, damping: 0.4, precision: 0.01, notes: "Main Island bounds retarget." },
  "pill-retarget": { id: "pill-retarget", trigger: "state change", owner: "svelte-spring", durationMs: 216.67, stiffness: 0.2, damping: 0.56, precision: 0.01, notes: "Pill layout bounds; retarget from current value." },
  "pointer-impact-rebound": { id: "pointer-impact-rebound", trigger: "state change", owner: "svelte-spring", durationMs: 183.33, stiffness: 0.27, damping: 0.63, precision: 0.01, notes: "Pointer impulse, max displacement 10 px." },
  "arc-wheel-fling-settle": { id: "arc-wheel-fling-settle", trigger: "state change", owner: "svelte-spring", durationMs: 283.33, stiffness: 0.12, damping: 0.45, precision: 0.01, notes: "Arc angle; preserveMomentum may be used." },
  "calendar-layout-settle": { id: "calendar-layout-settle", trigger: "state change", owner: "svelte-spring", durationMs: 316.67, stiffness: 0.1, damping: 0.42, precision: 0.01, notes: "Calendar dock rect." },
  "droplet-split": { id: "droplet-split", trigger: "semantic event", owner: "animejs", durationMs: 560, animeEase: "SVG path only; spring({ bounce: .22, duration: 560 }).", notes: "Do not write Spring-owned geometry properties." },
  "droplet-merge": { id: "droplet-merge", trigger: "semantic event", owner: "animejs", durationMs: 480, animeEase: "SVG path only; spring({ bounce: .16, duration: 480 }).", notes: "Do not write Spring-owned geometry properties." },
  "arc-menu-unfold": { id: "arc-menu-unfold", trigger: "semantic event", owner: "animejs", durationMs: 480, animeEase: "SVG path only; spring({ bounce: .18, duration: 480 }).", notes: "Do not write Spring-owned geometry properties." },
  "calendar-grow": { id: "calendar-grow", trigger: "semantic event", owner: "animejs", durationMs: 620, animeEase: "SVG liquid path only; spring({ bounce: .14, duration: 620 }).", notes: "Do not write Spring-owned geometry properties." },
  "press-ripple": { id: "press-ripple", trigger: "semantic event", owner: "animejs", durationMs: 760, animeEase: "SVG radius/opacity only; out(3).", notes: "Do not write Spring-owned geometry properties." },
  "main-ripple": { id: "main-ripple", trigger: "semantic event", owner: "animejs", durationMs: 620, animeEase: "SVG radius/opacity only; out(3).", notes: "Do not write Spring-owned geometry properties." },
  "note-tear": { id: "note-tear", trigger: "semantic event", owner: "animejs", durationMs: 700, animeEase: "Paper edge/path/curl/shadow only; spring({ bounce: .12, duration: 700 }).", notes: "Do not write Spring-owned geometry properties." },
  "note-fold-back": { id: "note-fold-back", trigger: "semantic event", owner: "animejs", durationMs: 560, animeEase: "Paper edge/path only; spring({ bounce: .10, duration: 560 }).", notes: "Do not write Spring-owned geometry properties." },
  "alert-reveal": { id: "alert-reveal", trigger: "semantic event", owner: "animejs", durationMs: 360, animeEase: "SVG liquid silhouette only; spring({ bounce: .12, duration: 360 }).", notes: "Do not write Spring-owned geometry properties." },
  "chat-click-arbitration": { id: "chat-click-arbitration", trigger: "semantic event", owner: "state-machine", durationMs: 280, animeEase: "Assumption; validate 220–320 ms against Windows double-click/accessibility settings.", notes: "Do not write Spring-owned geometry properties." },
  "weather-particles": { id: "weather-particles", trigger: "semantic event", owner: "particle-scheduler", durationMs: 1200, animeEase: "One-shot particle lifetime range 900–1600 ms; stop when disabled.", notes: "Do not write Spring-owned geometry properties." },
};
