<script lang="ts">
  // "Show on TV" (desktop): puts the full-screen Now Playing, lyrics and all, on a second display.
  // For an Apple TV that means AirPlay with "Use As Separate Display", which macOS only lets the
  // user start, so the popover walks through it. See src-tauri/src/tv.rs.
  import { onMount } from "svelte";
  import { fade } from "svelte/transition";
  import { toast } from "../lib/state.svelte";
  import { openDisplaySettings, setTv, tv, watchTv } from "../lib/tv.svelte";
  import Icon from "./Icon.svelte";

  /** "up": the popover opens above the button (mini player); "down": below it. */
  let { placement = "up", tone = "default" }: { placement?: "up" | "down"; tone?: "default" | "light" } = $props();

  const mac = navigator.userAgent.includes("Mac");
  let btn = $state<HTMLButtonElement>();
  let pop = $state<HTMLDivElement>();
  let open = $state(false);
  let pos = $state({ x: 0, y: 0 });

  onMount(watchTv);

  /** Renders the popover at the end of <body>: the mini player clips (transform + overflow). */
  function portal(node: HTMLElement) {
    document.body.appendChild(node);
    return { destroy: () => node.remove() };
  }

  function toggleOpen() {
    open = !open;
    if (!open || !btn) return;
    const r = btn.getBoundingClientRect();
    // Centred on the button, but kept on screen (the popover is 320px wide).
    const x = Math.min(Math.max(r.left + r.width / 2, 176), window.innerWidth - 176);
    pos = { x, y: placement === "up" ? r.top - 10 : r.bottom + 10 };
  }

  function outside(e: MouseEvent) {
    if (!open) return;
    const t = e.target as Node;
    if (pop?.contains(t) || btn?.contains(t)) return;
    open = false;
  }

  function set(on: boolean) {
    setTv(on).catch((e) => toast(String(e)));
  }

  const label = $derived(tv.showing ? `Showing on ${tv.display ?? "TV"}` : tv.on ? "Waiting for a TV…" : "Show on TV");
</script>

<svelte:window onmousedown={outside} onkeydown={(e) => open && e.key === "Escape" && (e.stopPropagation(), (open = false))} />

<button bind:this={btn} class="icon-btn" class:tv-open={open} class:on={tv.on} class:light={tone === "light"} title={label} aria-label={label} aria-expanded={open} onclick={toggleOpen}>
  <Icon name="airplay" />
</button>

{#if open}
  <div
    use:portal
    bind:this={pop}
    class="pop"
    class:up={placement === "up"}
    style:left="{pos.x}px"
    style:top="{pos.y}px"
    role="dialog"
    aria-label="Show on TV"
    out:fade={{ duration: 140 }}
  >
    <div class="head">
      <span class="ic"><Icon name="airplay" size={18} /></span>
      <div>
        <div class="h">Show on TV</div>
        <div class="s">
          {#if tv.showing}On {tv.display ?? "your TV"}: artwork and synced lyrics
          {:else if tv.display}{tv.display} is connected
          {:else}Full-screen player with lyrics on an Apple TV{/if}
        </div>
      </div>
    </div>

    <label class="switch">
      <input type="checkbox" checked={tv.on} onchange={(e) => set(e.currentTarget.checked)} /><span></span>
      {tv.display ? `Show on ${tv.display}` : "Show when a TV connects"}
    </label>

    {#if !tv.display}
      <ol class="steps">
        {#if mac}
          <li>Open <b>Control Center</b> → <b>Screen Mirroring</b> and pick your Apple TV.</li>
          <li>Choose <b>Use As Separate Display</b>. (Mirroring would just copy this screen.)</li>
          <li>Coff-fi opens the player on the TV. Sound follows your Mac's output, so pick the TV under <b>Sound</b> too.</li>
        {:else}
          <li>Connect a second display (or a TV) and extend your desktop onto it.</li>
          <li>Coff-fi opens the player there.</li>
        {/if}
      </ol>
      {#if mac}
        <button class="pill-btn ghost small" onclick={() => openDisplaySettings().catch((e) => toast(String(e)))}>Open Display settings</button>
      {/if}
    {:else if tv.showing}
      <p class="note">Press Esc on the TV view, or switch this off, to close it.</p>
    {/if}
  </div>
{/if}

<style>
  .icon-btn.on {
    color: var(--accent);
  }
  .icon-btn.light {
    color: rgba(255, 255, 255, 0.9);
  }
  .icon-btn.light.on {
    color: #fff;
    background: rgba(255, 255, 255, 0.16);
  }
  .pop {
    position: fixed;
    z-index: 200;
    width: 320px;
    padding: 14px;
    border-radius: 18px;
    transform: translateX(-50%);
    color: var(--text);
    background: var(--glass-strong);
    backdrop-filter: blur(24px) saturate(160%);
    -webkit-backdrop-filter: blur(24px) saturate(160%);
    border: 1px solid var(--glass-border);
    box-shadow: inset 0 1px 0 var(--glass-hi), var(--shadow);
    animation: drop 0.22s var(--ease);
  }
  .pop.up {
    transform: translate(-50%, -100%);
    animation-name: rise;
  }
  /* `translate` (not margin) so the entrance doesn't re-lay out; it composes with `transform`. */
  @keyframes drop {
    from {
      opacity: 0;
      translate: 0 -6px;
    }
  }
  @keyframes rise {
    from {
      opacity: 0;
      translate: 0 6px;
    }
  }
  .head {
    display: flex;
    gap: 12px;
    align-items: center;
    margin-bottom: 12px;
  }
  .ic {
    display: grid;
    place-items: center;
    width: 36px;
    height: 36px;
    flex: none;
    border-radius: 11px;
    color: var(--accent);
    background: color-mix(in srgb, var(--accent) 16%, transparent);
  }
  .h {
    font-weight: 700;
    font-size: 14.5px;
  }
  .s {
    font-size: 12.5px;
    color: var(--text-3);
    margin-top: 1px;
  }
  .switch {
    display: flex;
    align-items: center;
    gap: 10px;
    cursor: pointer;
    font-size: 13.5px;
    font-weight: 600;
  }
  .switch input {
    display: none;
  }
  .switch span {
    position: relative;
    width: 38px;
    height: 22px;
    border-radius: 999px;
    background: color-mix(in srgb, var(--text) 18%, transparent);
    transition: background-color 0.25s;
    flex: none;
  }
  .switch span::after {
    content: "";
    position: absolute;
    top: 3px;
    left: 3px;
    width: 16px;
    height: 16px;
    border-radius: 50%;
    background: #fff;
    box-shadow: 0 1px 3px rgba(0, 0, 0, 0.3);
    transition: transform 0.3s var(--spring);
  }
  .switch input:checked + span {
    background: var(--accent);
  }
  .switch input:checked + span::after {
    transform: translateX(16px);
  }
  .steps {
    margin: 12px 0 10px;
    padding-left: 18px;
    font-size: 12.5px;
    line-height: 1.5;
    color: var(--text-2);
  }
  .steps li + li {
    margin-top: 4px;
  }
  .note {
    margin: 10px 0 0;
    font-size: 12.5px;
    color: var(--text-3);
  }
  .small {
    height: 32px;
    font-size: 12.5px;
  }
</style>
