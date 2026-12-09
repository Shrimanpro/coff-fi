<script lang="ts">
  import { untrack } from "svelte";
  import { coverSrc } from "../lib/ipc";
  import { ui } from "../lib/state.svelte";
  import Icon from "./Icon.svelte";

  let {
    covers,
    size = 256,
    radius = 10,
    round = false,
    icon = "music",
  }: { covers: (string | null)[] | string | null | undefined; size?: number; radius?: number; round?: boolean; icon?: string } = $props();

  const base = $derived(coverSrc(covers, size));
  let failed = $state(false);
  // Covers can 404 while the first library sync is still filling the covers table; retry
  // failed ones when the library changes (the query is ignored by the cover protocol).
  let retry = $state(0);
  const src = $derived(base && retry ? `${base}?r=${retry}` : base);
  $effect(() => {
    base;
    failed = false;
    retry = 0;
  });

  // Image layers: when the cover changes, the old one stays until the new one has loaded and faded
  // in over it (instead of the placeholder flashing over the old art).
  type Layer = { src: string; loaded: boolean };
  let layers = $state<Layer[]>([]);
  $effect(() => {
    const s = src && !failed ? src : null;
    untrack(() => {
      if (!s) {
        layers = [];
        return;
      }
      if (layers.at(-1)?.src === s) return;
      // Keep only the newest loaded layer underneath the incoming one.
      const under = layers.filter((l) => l.loaded).slice(-1);
      layers = [...under, { src: s, loaded: false }];
    });
  });
  let dropTimer: ReturnType<typeof setTimeout> | undefined;
  function loadedLayer(l: Layer) {
    l.loaded = true;
    clearTimeout(dropTimer);
    // After the fade, drop what's underneath.
    dropTimer = setTimeout(() => {
      const i = layers.indexOf(l);
      if (i > 0) layers = layers.slice(i);
    }, 400);
  }
  function failedLayer(l: Layer) {
    if (layers.at(-1) === l) failed = true;
    layers = layers.filter((x) => x !== l);
  }
  $effect(() => () => clearTimeout(dropTimer));
  const showing = $derived(layers.some((l) => l.loaded));
  $effect(() => {
    const v = ui.libVersion;
    if (v && untrack(() => failed)) {
      failed = false;
      retry = v;
    }
  });
</script>

<div class="cover" style:border-radius={round ? "50%" : `${radius}px`}>
  <div class="ph" class:gone={showing}><Icon name={icon} size={Math.max(16, Math.min(44, size / 5))} /></div>
  {#each layers as l (l.src)}
    <img src={l.src} alt="" loading="lazy" decoding="async" class:loaded={l.loaded} onload={() => loadedLayer(l)} onerror={() => failedLayer(l)} draggable="false" />
  {/each}
</div>

<style>
  .cover {
    position: relative;
    width: 100%;
    aspect-ratio: 1;
    overflow: hidden;
    background: var(--placeholder);
    flex: none;
  }
  img {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: cover;
    opacity: 0;
    transition: opacity 0.35s var(--ease);
  }
  img.loaded {
    opacity: 1;
  }
  .ph {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    color: color-mix(in srgb, var(--text) 35%, transparent);
    transition: opacity 0.35s var(--ease);
  }
  .ph.gone {
    opacity: 0;
  }
</style>
