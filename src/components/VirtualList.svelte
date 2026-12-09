<script lang="ts" generics="T">
  import type { Snippet } from "svelte";

  let {
    items,
    rowHeight,
    scroller,
    row,
    overscan = 8,
    key,
  }: {
    items: T[];
    rowHeight: number;
    scroller: HTMLElement | null | undefined;
    row: Snippet<[T, number]>;
    overscan?: number;
    /** Identity of an item. Without it rows are keyed by position, so when the list changes each
     *  row's DOM is handed another item (covers flash, transitions run on the wrong rows). */
    key?: (item: T) => string | number;
  } = $props();

  let el: HTMLDivElement;
  let start = $state(0);
  let end = $state(40);

  function update() {
    if (!scroller || !el) return;
    const offset = el.getBoundingClientRect().top - scroller.getBoundingClientRect().top + scroller.scrollTop;
    const top = scroller.scrollTop - offset;
    start = Math.max(0, Math.floor(top / rowHeight) - overscan);
    end = Math.min(items.length, Math.ceil((top + scroller.clientHeight) / rowHeight) + overscan);
  }

  $effect(() => {
    items.length;
    const s = scroller;
    if (!s) return;
    update();
    s.addEventListener("scroll", update, { passive: true });
    const ro = new ResizeObserver(update);
    ro.observe(s);
    return () => {
      s.removeEventListener("scroll", update);
      ro.disconnect();
    };
  });

  const visible = $derived.by((): { item: T; k: string | number }[] => {
    const slice = items.slice(start, Math.max(start, end));
    if (!key) return slice.map((item, i) => ({ item, k: start + i }));
    // The same item may appear twice (a song queued twice): number the repeats.
    const seen = new Map<string | number, number>();
    return slice.map((item) => {
      const base = key(item);
      const n = seen.get(base) ?? 0;
      seen.set(base, n + 1);
      return { item, k: n ? `${base}#${n}` : base };
    });
  });
</script>

<div bind:this={el} class="vlist" style:height="{items.length * rowHeight}px">
  <div class="win" style:transform="translateY({start * rowHeight}px)">
    {#each visible as { item, k }, i (k)}
      {@render row(item, start + i)}
    {/each}
  </div>
</div>

<style>
  .vlist {
    position: relative;
    contain: strict;
    /* Scroll anchoring: as rows are swapped inside the moved window, Chromium thinks the content
       shifted and "corrects" the scroll position, which jumped long lists back up and kept them
       from reaching the bottom. The list keeps its own place. */
    overflow-anchor: none;
    width: 100%;
  }
  .win {
    position: absolute;
    inset: 0 0 auto 0;
    will-change: transform;
  }
</style>
