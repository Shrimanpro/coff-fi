<script lang="ts">
  /**
   * The full player's moving background: the blurred cover with three slow colour blobs drifting
   * over it (soft-light blended), then a shade.
   *
   * It's painted into one small canvas (about 1/8 of the window) that CSS stretches to full size.
   * Everything in it is soft, so the low resolution is invisible, and the GPU only ever composites a
   * single texture. As DOM layers (a filtered full-screen image plus three 75vmax animated
   * blend-mode blobs) the same picture flickered in WebView2 and cost a lot of GPU memory.
   */
  import { onMount } from "svelte";

  let { src, colors, playing }: { src: string | null; colors: string[]; playing: boolean } = $props();

  const SCALE = 8; // CSS pixels per canvas pixel
  const FPS = 24; // the drift is very slow; more frames would look the same
  const FADE_MS = 700; // cover crossfade

  let canvas: HTMLCanvasElement;
  let hidden = $state(typeof document !== "undefined" && document.hidden);

  // ---- covers: each is pre-rendered once (blur/saturate/brightness), then just drawn ----
  type Base = { img: CanvasImageSource; at: number };
  let base: Base | null = null;
  let prev: Base | null = null;

  function prerender(img: HTMLImageElement): HTMLCanvasElement {
    const w = canvas.width,
      h = canvas.height;
    const c = document.createElement("canvas");
    c.width = w;
    c.height = h;
    const ctx = c.getContext("2d")!;
    // object-fit: cover, scaled 1.3× about the centre.
    const s = Math.max(w / img.naturalWidth, h / img.naturalHeight) * 1.3;
    const dw = img.naturalWidth * s,
      dh = img.naturalHeight * s;
    // The old CSS blur was 50px; in canvas pixels that's 50 / SCALE.
    ctx.filter = `blur(${50 / SCALE}px) saturate(1.5) brightness(0.85)`;
    ctx.drawImage(img, (w - dw) / 2, (h - dh) / 2, dw, dh);
    return c;
  }

  let loadSeq = 0;
  let lastImg: HTMLImageElement | null = null;
  function load(url: string | null) {
    const seq = ++loadSeq;
    if (!url) {
      prev = base;
      base = null;
      lastImg = null;
      kick();
      return;
    }
    const img = new Image();
    img.decoding = "async";
    img.onload = () => {
      if (seq !== loadSeq || !canvas) return;
      lastImg = img;
      prev = base;
      base = { img: prerender(img), at: performance.now() };
      kick();
    };
    img.src = url;
  }

  // ---- blobs: the same paths, timings and sizes as the old CSS keyframes ----
  // Each blob's top-left corner, in vmax, given the window's size in vmax.
  const BLOBS: { fb: string; dur: number; delay: number; x: (vw: number) => number; y: (vh: number) => number }[] = [
    { fb: "#7a2e2e", dur: 38, delay: 0, x: () => -20, y: () => -25 },
    { fb: "#c8913a", dur: 46, delay: -12, x: (vw) => vw + 25 - 75, y: () => -10 },
    { fb: "#3a2a1e", dur: 52, delay: -25, x: () => 10, y: (vh) => vh + 35 - 75 },
  ];
  const KEYS = [
    { x: 0, y: 0, s: 1 },
    { x: 12, y: 8, s: 1.15 },
    { x: -8, y: 14, s: 0.95 },
  ];
  // CSS `ease-in-out` (cubic-bezier(0.42, 0, 0.58, 1)), solved numerically.
  function easeInOut(t: number) {
    const bez = (u: number, a: number, b: number) => 3 * a * u * (1 - u) ** 2 + 3 * b * u * u * (1 - u) + u ** 3;
    let lo = 0,
      hi = 1;
    for (let k = 0; k < 18; k++) {
      const mid = (lo + hi) / 2;
      if (bez(mid, 0.42, 0.58) < t) lo = mid;
      else hi = mid;
    }
    const u = (lo + hi) / 2;
    return bez(u, 0, 1);
  }
  /** `animation: drift <dur> ease-in-out infinite alternate`, at time `t` seconds. */
  function drift(t: number, dur: number) {
    const p = t / dur;
    const n = Math.floor(p);
    let f = p - n;
    if (n % 2) f = 1 - f;
    const seg = f < 0.5 ? 0 : 1;
    const e = easeInOut(seg ? (f - 0.5) * 2 : f * 2);
    const a = KEYS[seg],
      b = KEYS[seg + 1];
    return { x: a.x + (b.x - a.x) * e, y: a.y + (b.y - a.y) * e, s: a.s + (b.s - a.s) * e };
  }

  // ---- drawing ----
  let clock = 0; // seconds of drift (only advances while playing)
  let lastTick = 0;
  let raf = 0;

  function draw(now: number) {
    const ctx = canvas?.getContext("2d");
    if (!ctx) return;
    const w = canvas.width,
      h = canvas.height;
    const vmax = Math.max(w, h) / 100;
    ctx.globalCompositeOperation = "source-over";
    ctx.globalAlpha = 1;
    ctx.fillStyle = "#111";
    ctx.fillRect(0, 0, w, h);

    const fade = base ? Math.min(1, (now - base.at) / FADE_MS) : 1;
    if (prev && fade < 1) ctx.drawImage(prev.img, 0, 0, w, h);
    if (base) {
      ctx.globalAlpha = fade;
      ctx.drawImage(base.img, 0, 0, w, h);
      ctx.globalAlpha = 1;
    }
    if (fade >= 1) prev = null;

    // Blobs, soft-light blended at 65% like before.
    ctx.globalCompositeOperation = "soft-light";
    ctx.globalAlpha = 0.65;
    const vw = w / vmax,
      vh = h / vmax;
    BLOBS.forEach((b, i) => {
      const d = drift(clock - b.delay, b.dur);
      const r = 37.5 * vmax * d.s;
      const cx = (b.x(vw) + 37.5 + d.x) * vmax;
      const cy = (b.y(vh) + 37.5 + d.y) * vmax;
      const g = ctx.createRadialGradient(cx, cy, 0, cx, cy, r);
      const c = colors[i] ?? b.fb;
      g.addColorStop(0, c);
      g.addColorStop(1, "rgba(0,0,0,0)");
      ctx.fillStyle = g;
      ctx.fillRect(cx - r, cy - r, r * 2, r * 2);
    });

    // Shade.
    ctx.globalCompositeOperation = "source-over";
    ctx.globalAlpha = 1;
    const sh = ctx.createLinearGradient(0, 0, w, 0);
    sh.addColorStop(0, "rgba(0,0,0,0.18)");
    sh.addColorStop(1, "rgba(0,0,0,0.3)");
    ctx.fillStyle = sh;
    ctx.fillRect(0, 0, w, h);
  }

  const moving = () => playing && !hidden;
  const fading = (now: number) => !!base && now - base.at < FADE_MS;

  function frame(now: number) {
    raf = 0;
    if (moving()) clock += Math.min(0.25, (now - lastTick) / 1000);
    lastTick = now;
    draw(now);
    if (moving() || fading(now)) raf = requestAnimationFrame(wait);
  }
  // Throttle to FPS.
  function wait(now: number) {
    raf = 0;
    if (now - lastTick >= 1000 / FPS - 2) frame(now);
    else raf = requestAnimationFrame(wait);
  }
  /** Something changed: draw now and keep going if anything is moving. */
  function kick() {
    if (!canvas) return;
    cancelAnimationFrame(raf);
    lastTick = performance.now();
    frame(lastTick);
  }

  // Start each visit somewhere different along the drift, like the CSS delays did.
  clock = Math.random() * 60;

  $effect(() => {
    load(src);
  });
  $effect(() => {
    colors;
    playing;
    hidden;
    kick();
  });

  onMount(() => {
    const ro = new ResizeObserver(() => {
      const w = Math.max(16, Math.ceil(canvas.clientWidth / SCALE));
      const h = Math.max(16, Math.ceil(canvas.clientHeight / SCALE));
      if (w === canvas.width && h === canvas.height) return;
      canvas.width = w;
      canvas.height = h;
      // Re-render the cover at the new size.
      if (lastImg) base = { img: prerender(lastImg), at: 0 };
      prev = null;
      kick();
    });
    ro.observe(canvas);
    const onVis = () => (hidden = document.hidden);
    document.addEventListener("visibilitychange", onVis);
    return () => {
      ro.disconnect();
      document.removeEventListener("visibilitychange", onVis);
      cancelAnimationFrame(raf);
    };
  });
</script>

<canvas bind:this={canvas} aria-hidden="true"></canvas>

<style>
  canvas {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    display: block;
  }
</style>
