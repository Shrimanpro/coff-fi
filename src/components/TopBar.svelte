<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { fade } from "svelte/transition";
  import { remote as connect } from "../lib/remote.svelte";
  import { conf, player, setTheme, setView, toast, ui } from "../lib/state.svelte";
  import Icon from "./Icon.svelte";
  import Logo from "./Logo.svelte";
  import Search from "./Search.svelte";

  const mac = navigator.userAgent.includes("Mac");
  const view = $derived(ui.base);
  const remote = $derived(!!conf.s?.navidrome.active);
  const source = $derived(ui.spotify ? "spotify" : remote ? "navidrome" : "local");
  const SOURCES = [
    { id: "local", label: "Local", icon: "folder", desc: "Music files on this computer" },
    { id: "navidrome", label: "Navidrome", icon: "library", desc: "Your Navidrome server" },
    { id: "spotify", label: "Spotify", icon: "music", desc: "Songs join your current queue" },
  ] as const;
  const current = $derived(SOURCES.find((s) => s.id === source) ?? SOURCES[0]);

  let menuOpen = $state(false);
  let srcBox = $state<HTMLElement>();
  function pick(id: (typeof SOURCES)[number]["id"]) {
    menuOpen = false;
    if (id !== source) setView(id);
  }
  function outside(e: MouseEvent) {
    if (menuOpen && srcBox && !srcBox.contains(e.target as Node)) menuOpen = false;
  }
  function onKey(e: KeyboardEvent) {
    if (menuOpen && e.key === "Escape") {
      e.stopPropagation();
      menuOpen = false;
    }
  }

  // The whole bar acts as a title bar (macOS has none with the overlay style):
  // press anywhere but a control to move the window, double-click to zoom.
  const CONTROLS = "button, input, label, a, nav, .search, .srcbox, .palette, .scrim";
  function drag(e: MouseEvent) {
    if (e.button !== 0 || (e.target as Element).closest(CONTROLS)) return;
    e.preventDefault();
    const win = getCurrentWindow();
    if (e.detail === 2) win.toggleMaximize();
    // On macOS the move normally starts natively (below) and this press never reaches the page.
    else win.startDragging().catch((x) => toast(`Couldn't move the window: ${x}`));
  }

  // macOS: a move requested from the page arrives after AppKit has finished with the click, so
  // it ends at once. The native side starts it from the real mouse-down instead, and only needs
  // to know whether the pointer is over an empty part of this bar (src-tauri/src/window_drag.rs).
  let overBar = false;
  function hover(el: EventTarget | null) {
    const on = mac && el instanceof Element && !!el.closest("header.top") && !el.closest(CONTROLS);
    if (on === overBar) return;
    overBar = on;
    invoke("window_drag_hover", { on }).catch(() => {});
  }

  // The bar now catches the pointer, so pass scrolling through to the page beneath it, except
  // over its own pop-ups (search results, source menu), which scroll themselves.
  function wheel(e: WheelEvent) {
    if ((e.target as Element).closest(".search, .srcbox, .palette, .scrim")) return;
    document.querySelector("main")?.scrollBy({ top: e.deltaY, left: e.deltaX });
  }

  function go(v: "home" | "directory") {
    ui.collection = null;
    ui.base = v;
  }

  function spGo(t: "liked" | "playlists") {
    ui.spPlaylist = null;
    ui.spStack = [];
    ui.spTab = t;
  }

  // "Connecting…" pulse. Driven from script so that when connecting ends the pulse finishes its
  // current breath instead of snapping back to full opacity.
  let pickerBtn = $state<HTMLButtonElement>();
  $effect(() => {
    if (!ui.switching || !pickerBtn) return;
    const PULSE = 1200;
    const a = pickerBtn.animate([{ opacity: 1 }, { opacity: 0.45 }, { opacity: 1 }], { duration: PULSE, iterations: Infinity, easing: "ease-in-out" });
    return () => {
      const t = Number(a.currentTime ?? 0);
      a.effect?.updateTiming({ iterations: Math.floor(t / PULSE) + 1 });
    };
  });
</script>

<svelte:window
  onmousedown={outside}
  onkeydown={onKey}
  onmouseover={(e) => hover(e.target)}
  onmouseout={(e) => !e.relatedTarget && hover(null)}
  onblur={() => hover(null)}
/>

<!-- svelte-ignore a11y_no_static_element_interactions (mouse-only window dragging) -->
<header class="top" class:mac onmousedown={drag} onwheel={wheel}>
  <div class="brand glass">
    <div class="logo-word">
      <Logo size={26} live={player.status.playing} />
      <span class="word">Coff-fi</span>
    </div>
    <span class="sep"></span>
    <button class="icon-btn" title="Settings" onclick={() => (ui.settingsOpen = true)}><Icon name="gear" /></button>
    <button class="icon-btn theme" title={ui.theme === "dark" ? "Light mode" : "Dark mode"} onclick={() => setTheme(ui.theme === "dark" ? "light" : "dark")}>
      {#key ui.theme}
        <span class="swap"><Icon name={ui.theme === "dark" ? "sun" : "moon"} /></span>
      {/key}
    </button>
  </div>

  <!-- One nav for both sources, so switching slides the thumb instead of rebuilding the control. -->
  <nav class="seg glass">
    <span class="thumb" class:right={ui.spotify ? ui.spTab === "playlists" : view === "directory"}></span>
    {#if ui.spotify}
      <button class:on={ui.spTab === "liked"} onclick={() => spGo("liked")}>Liked Songs</button>
      <button class:on={ui.spTab === "playlists"} onclick={() => spGo("playlists")}>Playlists</button>
    {:else}
      <button class:on={view === "home"} onclick={() => go("home")}>Home</button>
      <button class:on={view === "directory"} onclick={() => go("directory")}>Directory</button>
    {/if}
  </nav>

  <div class="right">
    <Search />
  {#if connect.target}
  <button class="source glass on-device" title="Choose where music plays" onclick={() => (connect.picker = true)}>
    <Icon name="devices" size={16} /><span class="src-label">On {connect.target.name}</span>
  </button>
  {:else}
  <button class="source glass dev-btn" title="Play on another device" aria-label="Play on…" onclick={() => (connect.picker = true)}><Icon name="devices" size={16} /></button>
  <div class="srcbox" bind:this={srcBox}>
    <button
      bind:this={pickerBtn}
      class="source glass picker"
      class:busy={ui.switching}
      disabled={ui.switching}
      aria-haspopup="listbox"
      aria-expanded={menuOpen}
      title="Choose what to browse"
      onclick={() => (menuOpen = !menuOpen)}
    >
      <Icon name={current.icon} size={16} />
      <span class="src-label">{ui.switching ? "Connecting…" : current.label}</span>
      <span class="chev" class:up={menuOpen}><Icon name="chev-down" size={14} /></span>
    </button>
    {#if menuOpen}
      <div class="srcmenu" role="listbox" aria-label="Source" out:fade={{ duration: 120 }}>
        {#each SOURCES as s (s.id)}
          <button role="option" aria-selected={source === s.id} class:on={source === s.id} onclick={() => pick(s.id)}>
            <span class="mi"><Icon name={s.icon} size={17} /></span>
            <span class="mt"><span class="ml">{s.label}</span><span class="md">{s.desc}</span></span>
            {#if source === s.id}<span class="mc"><Icon name="check" size={15} /></span>{/if}
          </button>
        {/each}
      </div>
    {/if}
  </div>
  {/if}
  </div>
</header>

<style>
  .top {
    position: fixed;
    inset: 0 0 auto 0;
    height: 72px;
    z-index: 45;
    /* Equal side columns keep the middle switch centred; each side can still grow to fit its
       content, which pushes the switch over instead of letting things overlap. */
    display: grid;
    grid-template-columns: minmax(max-content, 1fr) auto minmax(max-content, 1fr);
    align-items: center;
    gap: 12px;
    padding: 0 18px;
    user-select: none;
    -webkit-user-select: none;
  }
  .top.mac {
    padding-left: 84px;
  }
  .brand {
    justify-self: start;
    display: flex;
    align-items: center;
    gap: 4px;
    height: 48px;
    padding: 0 8px 0 14px;
    border-radius: 999px;
  }
  .logo-word {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-right: 6px;
  }
  .word {
    font-family: var(--font-serif);
    font-size: 23px;
    font-weight: 600;
    font-style: italic;
    letter-spacing: 0.01em;
  }
  .sep {
    width: 1px;
    height: 22px;
    background: var(--rule);
    margin: 0 4px;
  }
  .swap {
    display: grid;
    animation: swap 0.45s var(--spring);
  }
  @keyframes swap {
    from {
      transform: rotate(-90deg) scale(0.4);
      opacity: 0;
    }
  }
  .seg {
    position: relative;
    display: grid;
    grid-template-columns: 1fr 1fr;
    height: 42px;
    padding: 4px;
    border-radius: 999px;
  }
  .seg button {
    position: relative;
    z-index: 1;
    padding: 0 22px;
    border-radius: 999px;
    color: var(--text-2);
    font-weight: 600;
    font-size: 13.5px;
    transition: color 0.25s;
  }
  .seg button.on {
    color: var(--text);
  }
  .thumb {
    position: absolute;
    top: 4px;
    bottom: 4px;
    left: 4px;
    width: calc(50% - 4px);
    border-radius: 999px;
    background: var(--active);
    box-shadow: inset 0 1px 0 var(--glass-hi);
    /* No spring: its overshoot pushed the thumb past the padding onto the pill's edge. */
    transition: transform 0.4s var(--ease);
  }
  .thumb.right {
    transform: translateX(100%);
  }
  .right {
    justify-self: end;
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .source {
    display: flex;
    align-items: center;
    gap: 10px;
    height: 42px;
    padding: 0 8px 0 16px;
    border-radius: 999px;
    cursor: pointer;
    font-size: 13.5px;
    font-weight: 600;
    color: var(--text-2);
  }
  .dev-btn {
    padding: 0 13px;
  }
  .on-device {
    color: var(--accent);
    gap: 8px;
  }
  .srcbox {
    position: relative;
  }
  .picker {
    gap: 8px;
    padding: 0 12px 0 14px;
    color: var(--text);
  }
  .picker:disabled {
    cursor: progress;
  }
  .chev {
    display: grid;
    color: var(--text-3);
    transition: transform 0.3s var(--spring);
  }
  .chev.up {
    transform: rotate(180deg);
  }
  .srcmenu {
    position: absolute;
    top: calc(100% + 8px);
    right: 0;
    width: 260px;
    padding: 6px;
    border-radius: 18px;
    background: var(--glass-strong);
    backdrop-filter: blur(24px) saturate(160%);
    -webkit-backdrop-filter: blur(24px) saturate(160%);
    border: 1px solid var(--glass-border);
    box-shadow: inset 0 1px 0 var(--glass-hi), var(--shadow);
    animation: drop 0.22s var(--ease);
  }
  @keyframes drop {
    from {
      opacity: 0;
      transform: translateY(-6px);
    }
  }
  .srcmenu button {
    display: flex;
    align-items: center;
    gap: 12px;
    width: 100%;
    padding: 9px 10px;
    border-radius: 12px;
    text-align: left;
    color: var(--text-2);
  }
  .srcmenu button:hover {
    background: var(--hover);
  }
  .srcmenu button.on {
    color: var(--text);
    background: var(--active);
  }
  .mi {
    display: grid;
    place-items: center;
    width: 32px;
    height: 32px;
    flex: none;
    border-radius: 10px;
    background: var(--hover);
  }
  .mt {
    display: flex;
    flex-direction: column;
    min-width: 0;
    flex: 1;
  }
  .ml {
    font-weight: 600;
    font-size: 13.5px;
  }
  .md {
    font-size: 12px;
    color: var(--text-3);
  }
  .mc {
    display: grid;
    color: var(--accent);
  }
  /* Narrow windows: drop the wordmark and the source name (icons stay). */
  @media (max-width: 980px) {
    .word,
    .logo-word + .sep {
      display: none;
    }
    .seg button {
      padding: 0 16px;
    }
  }
  @media (max-width: 860px) {
    .picker .src-label {
      display: none;
    }
  }
</style>
