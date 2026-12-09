<script lang="ts">
  import type { Snippet } from "svelte";

  let {
    side,
    open,
    width,
    onenter,
    onleave,
    children,
  }: { side: "left" | "right"; open: boolean; width: number; onenter: () => void; onleave: () => void; children: Snippet } = $props();
</script>

<aside
  class="panel glass {side}"
  class:open
  style:width="{width}px"
  onmouseenter={onenter}
  onmouseleave={onleave}
  aria-hidden={!open}
  inert={!open}
>
  {@render children()}
</aside>

<style>
  .panel {
    position: fixed;
    top: 76px;
    bottom: 20px;
    z-index: 50;
    border-radius: 24px;
    background: var(--glass-strong);
    display: flex;
    flex-direction: column;
    overflow: hidden;
    opacity: 0;
    /* Closed panels are hidden once they've slid out, so their glass blur isn't composited (and
       re-blurred) while they're off screen. No spring here: it overshot past the window edge. */
    visibility: hidden;
    transition:
      transform 0.42s var(--ease),
      opacity 0.3s var(--ease),
      visibility 0s linear 0.42s;
  }
  .left {
    left: 14px;
    transform: translate3d(calc(-100% - 30px), 0, 0);
  }
  .right {
    right: 14px;
    transform: translate3d(calc(100% + 30px), 0, 0);
  }
  .open {
    transform: none;
    opacity: 1;
    visibility: visible;
    transition:
      transform 0.42s var(--ease),
      opacity 0.25s var(--ease),
      visibility 0s;
  }
</style>
