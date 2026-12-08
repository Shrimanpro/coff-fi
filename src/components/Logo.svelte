<script lang="ts">
  import { eq } from "../lib/eq";

  let { size = 30, live = false }: { size?: number; live?: boolean } = $props();
  const uid = $props.id();

  // Steam bars from the app icon: x, top (all rise from y = 26.5).
  const BARS: [number, number][] = [
    [23.7, 20.4],
    [27.8, 17.2],
    [32, 11.4],
    [36.1, 15.2],
    [40.2, 18.7],
  ];
  const CUP = "M18 28.3H46V34A14 14 0 0 1 18 34Z";

  // The steam is drawn as HTML bars over the SVG: SVG transforms can't run on the compositor, so
  // animating them repainted the logo on every frame for as long as music played.
  // Positions are in the SVG's viewBox units (8..56), turned into percentages of the box.
  const VB = 48;
  const pct = (v: number) => `${((v / VB) * 100).toFixed(3)}%`;
  const STEAM_TOP = 11.4;
  const BASE = 26.5;
</script>

<!-- The app icon redrawn without its tile: a cup whose steam is an equaliser, on a record-groove saucer. -->
<span class="logo" style:width="{size}px" style:height="{size}px">
<span
  class="steam-box"
  style:top={pct(STEAM_TOP - 8)}
  style:height={pct(BASE - STEAM_TOP)}
  use:eq={{ playing: live, period: 1400, low: 0.4, rest: 0 }}
>
  {#each BARS as [x, top], i (i)}
    <i
      style:left={pct(x - 1.2 - 8)}
      style:width={pct(2.4)}
      style:height="{(((BASE - top) / (BASE - STEAM_TOP)) * 100).toFixed(3)}%"
      style:background-size="100% {(((BASE - STEAM_TOP) / (BASE - top)) * 100).toFixed(3)}%"
    ></i>
  {/each}
</span>
<svg width={size} height={size} viewBox="8 8 48 48" aria-label="Coff-fi">
  <defs>
    <!-- Cuts the cup's highlight out of the bowl. -->
    <mask id="{uid}-cup" maskUnits="userSpaceOnUse" x="0" y="0" width="64" height="64">
      <rect width="64" height="64" fill="#fff" />
      <path d="M21.2 31.3V34.8A10.9 10.9 0 0 0 25.7 43" fill="none" stroke="#000" stroke-width="1.6" stroke-linecap="round" />
    </mask>
    <!-- Keeps a gap between the saucer grooves and the cup, as on the icon. -->
    <mask id="{uid}-rings" maskUnits="userSpaceOnUse" x="0" y="0" width="64" height="64">
      <rect width="64" height="64" fill="#fff" />
      <path d={CUP} fill="#000" stroke="#000" stroke-width="3.2" stroke-linejoin="round" />
    </mask>
  </defs>

  <g class="ink">
    <g fill="none" stroke="currentColor" stroke-width="1.3" mask="url(#{uid}-rings)">
      <ellipse cx="32" cy="48" rx="20.5" ry="4.6" />
      <ellipse cx="32" cy="48" rx="13.5" ry="2.6" />
    </g>
    <g mask="url(#{uid}-cup)" fill="currentColor">
      <path d={CUP} />
      <path d="M45 31.75h2a4.25 4.25 0 0 1 0 8.5h-3.2" fill="none" stroke="currentColor" stroke-width="2.4" />
    </g>
  </g>
</svg>
</span>

<style>
  /* Dark theme mirrors the icon (cream cup, amber steam); light theme inks it in the page's browns. */
  .logo {
    flex: none;
    --logo-ink: #f7e3c2;
    --steam-top: #e2a95c;
    --steam-bottom: #f7e3c2;
  }
  :global(:root[data-theme="light"]) .logo {
    --logo-ink: var(--text);
    --steam-top: var(--accent);
    --steam-bottom: var(--accent-2);
  }
  .logo {
    position: relative;
    display: inline-block;
  }
  .logo svg {
    display: block;
  }
  .ink {
    color: var(--logo-ink);
  }
  /* Clipped at the cup's rim (y = 26.5): bars slide down into it rather than shrinking. */
  .steam-box {
    position: absolute;
    left: 0;
    right: 0;
    overflow: hidden;
  }
  .steam-box i {
    position: absolute;
    bottom: 0;
    border-radius: 999px 999px 0 0;
    /* One gradient across the whole steam height, as on the icon. */
    background: linear-gradient(var(--steam-top), var(--steam-bottom)) bottom / 100% 100% no-repeat;
  }
</style>
