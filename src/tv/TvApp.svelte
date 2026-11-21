<script lang="ts">
  // The TV view: what the full-screen player shows (blurred cover, drifting palette, artwork and
  // synced lyrics), laid out for a television across the room. Nothing here is interactive; the
  // Mac or iPhone keeps the controls. Runs in its own window (label "tv", see src-tauri/src/tv.rs)
  // and keeps itself in sync through the same events as the app.
  import { onMount } from "svelte";
  import Cover from "../components/Cover.svelte";
  import Logo from "../components/Logo.svelte";
  import Lyrics from "../components/Lyrics.svelte";
  import { time } from "../lib/format";
  import { api, blurSrc } from "../lib/ipc";
  import { init, player, position, sp } from "../lib/state.svelte";
  import { setTv } from "../lib/tv.svelte";

  const t = $derived(player.track);
  let palette = $state<string[]>([]);
  let ready = $state(false);
  let now = $state(0);

  onMount(() => {
    init()
      .catch(() => {})
      .finally(() => (ready = true));
    // Progress bar clock (lyrics keep their own).
    let raf = 0;
    const tick = () => {
      now = position();
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  });

  $effect(() => {
    const c = t?.cover;
    if (!c) {
      palette = [];
      return;
    }
    api.palette(c).then((p) => (palette = p)).catch(() => (palette = []));
  });
  const c = (i: number, fb: string) => palette[i] ?? fb;

  const dur = $derived(player.status.duration || t?.duration || 0);
  const pct = $derived(dur > 0 ? Math.min(100, (now / dur) * 100) : 0);
  const source = $derived(t?.path.startsWith("spotify:") ? (sp.ad ? "Spotify · Ad" : "Spotify") : t?.path.startsWith("navidrome://") ? "Navidrome" : "");

  // A screen attached to the Mac can still get key presses: Esc turns the TV view off.
  function onKey(e: KeyboardEvent) {
    if (e.key === "Escape") setTv(false).catch(() => {});
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="tv">
  <div class="bg" class:still={!player.status.playing}>
    {#if t?.cover}
      {#key t.cover}<img src={blurSrc(t.cover)} alt="" />{/key}
    {/if}
    <div class="blob b1" style:background="radial-gradient(closest-side, {c(0, '#7a2e2e')}, transparent)"></div>
    <div class="blob b2" style:background="radial-gradient(closest-side, {c(1, '#c8913a')}, transparent)"></div>
    <div class="blob b3" style:background="radial-gradient(closest-side, {c(2, '#3a2a1e')}, transparent)"></div>
    <div class="shade"></div>
  </div>

  {#if t}
    <div class="layout">
      <div class="left">
        {#key t.id}
          <div class="art" class:paused={!player.status.playing}><Cover covers={t.cover} size={900} radius={14} /></div>
        {/key}
        <div class="meta">
          <div class="title ellipsis">{t.title}</div>
          <div class="artist ellipsis">{t.artist}{t.album ? ` — ${t.album}` : ""}</div>
        </div>
        <div class="progress">
          <div class="bar"><div class="fill" style:width="{pct}%"></div></div>
          <div class="times">
            <span>{time(now)}</span>
            {#if source}<span class="src">{source}</span>{/if}
            <span>{time(dur)}</span>
          </div>
        </div>
      </div>
      <div class="right">
        {#key t.id}
          <Lyrics trackId={t.id} />
        {/key}
      </div>
    </div>
  {:else if ready}
    <div class="empty">
      <Logo size={96} />
      <div class="word">Coff-fi</div>
      <p>Play something and it'll show up here.</p>
    </div>
  {/if}

  <div class="brand"><Logo size={26} live={player.status.playing} /><span>Coff-fi</span></div>
</div>

<style>
  :global(html),
  :global(body) {
    background: #111;
    overflow: hidden;
    cursor: none;
  }
  .tv {
    position: fixed;
    inset: 0;
    color: #fff;
    overflow: hidden;
    background: #111;
  }
  .bg,
  .bg img,
  .shade {
    position: absolute;
    inset: 0;
  }
  .bg img {
    width: 100%;
    height: 100%;
    object-fit: cover;
    transform: scale(1.3);
    filter: blur(60px) saturate(1.5) brightness(0.8);
    animation: fade 1.2s var(--ease);
  }
  @keyframes fade {
    from {
      opacity: 0;
    }
  }
  .blob {
    position: absolute;
    width: 75vmax;
    height: 75vmax;
    border-radius: 50%;
    opacity: 0.65;
    mix-blend-mode: soft-light;
    animation: drift 38s ease-in-out infinite alternate;
    will-change: transform;
  }
  .b1 {
    left: -20vmax;
    top: -25vmax;
  }
  .b2 {
    right: -25vmax;
    top: -10vmax;
    animation-duration: 46s;
    animation-delay: -12s;
  }
  .b3 {
    left: 10vmax;
    bottom: -35vmax;
    animation-duration: 52s;
    animation-delay: -25s;
  }
  .still .blob {
    animation-play-state: paused;
  }
  @keyframes drift {
    0% {
      transform: translate(0, 0) scale(1) rotate(0deg);
    }
    50% {
      transform: translate(12vmax, 8vmax) scale(1.15) rotate(40deg);
    }
    100% {
      transform: translate(-8vmax, 14vmax) scale(0.95) rotate(-30deg);
    }
  }
  .shade {
    background: linear-gradient(90deg, rgba(0, 0, 0, 0.2), rgba(0, 0, 0, 0.34));
  }
  /* TVs crop the edges (overscan): keep everything inside a ~5% safe area. */
  .layout {
    position: relative;
    height: 100%;
    display: grid;
    grid-template-columns: minmax(0, 40%) minmax(0, 1fr);
    grid-template-rows: minmax(0, 1fr);
    gap: 5vw;
    padding: 6vh 6vw 6vh 7vw;
  }
  .left {
    align-self: center;
    justify-self: center;
    width: min(32vw, 58vh);
    display: flex;
    flex-direction: column;
  }
  .art {
    width: 100%;
    border-radius: 14px;
    box-shadow: 0 40px 90px rgba(0, 0, 0, 0.5);
    transition: transform 0.8s var(--spring);
    animation: pop 0.9s var(--spring);
  }
  .art.paused {
    transform: scale(0.94);
  }
  @keyframes pop {
    from {
      opacity: 0;
      transform: scale(0.96);
    }
  }
  .meta {
    margin-top: 3.2vh;
    min-width: 0;
  }
  .title {
    font-size: clamp(22px, 2.3vw, 44px);
    font-weight: 700;
    letter-spacing: -0.01em;
  }
  .artist {
    margin-top: 0.6vh;
    font-size: clamp(15px, 1.4vw, 28px);
    color: rgba(255, 255, 255, 0.72);
  }
  .progress {
    margin-top: 2.6vh;
  }
  .bar {
    height: 5px;
    border-radius: 999px;
    background: rgba(255, 255, 255, 0.2);
    overflow: hidden;
  }
  .fill {
    height: 100%;
    border-radius: inherit;
    background: rgba(255, 255, 255, 0.9);
  }
  .times {
    display: flex;
    justify-content: space-between;
    margin-top: 1vh;
    font-size: clamp(12px, 0.95vw, 18px);
    font-variant-numeric: tabular-nums;
    color: rgba(255, 255, 255, 0.6);
  }
  .src {
    font-weight: 600;
    letter-spacing: 0.04em;
  }
  .right {
    height: 100%;
    min-width: 0;
    min-height: 0;
    overflow: hidden;
    /* Lyrics read from across the room. */
    font-size: 1.25em;
  }
  .empty {
    position: relative;
    height: 100%;
    display: grid;
    place-content: center;
    justify-items: center;
    gap: 2vh;
    color: rgba(255, 255, 255, 0.75);
  }
  .empty .word {
    font-family: var(--font-serif);
    font-style: italic;
    font-weight: 600;
    font-size: clamp(36px, 4vw, 72px);
    color: #fff;
  }
  .empty p {
    margin: 0;
    font-size: clamp(14px, 1.3vw, 24px);
  }
  .brand {
    position: absolute;
    right: 4vw;
    bottom: 4vh;
    display: flex;
    align-items: center;
    gap: 8px;
    font-family: var(--font-serif);
    font-style: italic;
    font-weight: 600;
    font-size: clamp(16px, 1.3vw, 24px);
    color: rgba(255, 255, 255, 0.55);
  }
</style>
