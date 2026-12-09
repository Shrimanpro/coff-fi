<script lang="ts">
  import { fade } from "svelte/transition";
  import { ui } from "../lib/state.svelte";

  let el = $state<HTMLDivElement | null>(null);
  // Tied to the menu it was measured for, so a new menu never shows at the last one's position.
  let pos = $state.raw<{ x: number; y: number; origin: string; for: unknown }>({ x: 0, y: 0, origin: "top left", for: null });

  // Keep the menu inside the window; when it's pushed back from an edge, grow from that side.
  $effect.pre(() => {
    const m = ui.menu;
    if (!m) return;
    queueMicrotask(() => {
      if (!el || ui.menu !== m) return;
      const r = el.getBoundingClientRect();
      const x = Math.min(m.x, innerWidth - r.width - 8);
      const y = Math.min(m.y, innerHeight - r.height - 8);
      pos = { x, y, origin: `${y < m.y ? "bottom" : "top"} ${x < m.x ? "right" : "left"}`, for: m };
    });
  });
  const placed = $derived(!!ui.menu && pos.for === ui.menu);

  const close = () => (ui.menu = null);
</script>

<svelte:window
  onkeydown={(e) => e.key === "Escape" && ui.menu && (e.stopPropagation(), close())}
  onblur={close}
/>

{#if ui.menu}
  <div class="scrim" role="presentation" onpointerdown={close} oncontextmenu={(e) => (e.preventDefault(), close())}></div>
  <div
    class="menu glass"
    class:placed
    role="menu"
    bind:this={el}
    style:left="{placed ? pos.x : ui.menu.x}px"
    style:top="{placed ? pos.y : ui.menu.y}px"
    style:transform-origin={placed ? pos.origin : null}
    out:fade={{ duration: 100 }}
  >
    {#each ui.menu.items as it (it.label)}
      <button
        role="menuitem"
        onclick={() => {
          close();
          it.action();
        }}>{it.label}</button
      >
    {/each}
  </div>
{/if}

<style>
  .scrim {
    position: fixed;
    inset: 0;
    z-index: 90;
  }
  .menu {
    position: fixed;
    z-index: 91;
    min-width: 190px;
    padding: 6px;
    border-radius: 14px;
    background: var(--glass-strong);
    display: flex;
    flex-direction: column;
    transform-origin: top left;
    /* Hidden until measured and placed, then it pops in from the right corner. */
    visibility: hidden;
  }
  .menu.placed {
    visibility: visible;
    animation: pop 0.18s var(--ease);
  }
  @keyframes pop {
    from {
      opacity: 0;
      transform: scale(0.94);
    }
  }
  button {
    text-align: left;
    padding: 8px 12px;
    border-radius: 9px;
    font-size: 13.5px;
  }
  button:hover {
    background: var(--accent);
    color: var(--accent-ink);
  }
</style>
