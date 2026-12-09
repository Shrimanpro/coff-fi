<script lang="ts">
  import SongRow from "../components/SongRow.svelte";
  import TileC from "../components/Tile.svelte";
  import VirtualList from "../components/VirtualList.svelte";
  import { api } from "../lib/ipc";
  import { playTracks, toast, ui } from "../lib/state.svelte";
  import type { Home, Tile } from "../lib/types";

  let { scroller }: { scroller: HTMLElement | null } = $props();

  let data = $state<Home | null>(null);
  let allAlbums = $state(false);
  let allArtists = $state(false);
  let allPlaylists = $state(false);

  $effect(() => {
    ui.libVersion;
    ui.statsVersion;
    api.home().then((h) => (data = h)).catch((e) => toast(String(e)));
  });

  const greeting = (() => {
    const h = new Date().getHours();
    return h < 5 ? "Late night listening" : h < 12 ? "Good morning" : h < 18 ? "Good afternoon" : "Good evening";
  })();

  const SHELF = 18;
  const shelf = (list: Tile[], all: boolean) => (all ? list : list.slice(0, SHELF));
</script>

<div class="home">
  <header>
    <h1>{greeting}</h1>
    <p class="eyebrow">{new Date().toLocaleDateString(undefined, { weekday: "long", month: "long", day: "numeric" })}</p>
  </header>

  {#if !data}
    <div class="empty">Brewing your library…</div>
  {:else if data.songs.length === 0}
    <div class="empty">
      <h2>Your shelves are empty</h2>
      <p>{ui.scanning ? "Scanning your music folder…" : "Pick a music folder in Settings to start listening."}</p>
      <button class="pill-btn" onclick={() => (ui.settingsOpen = true)}>Open settings</button>
    </div>
  {:else}
    <section>
      <div class="grid big">
        {#each data.playlists as t (t.id)}
          <TileC tile={t} size={640} />
        {/each}
      </div>
    </section>

    {#if data.server_playlists.length}
      <section>
        <div class="sec-head">
          <h2>Playlists</h2>
          <span class="count">from Navidrome</span>
          {#if data.server_playlists.length > SHELF}
            <button class="more" onclick={() => (allPlaylists = !allPlaylists)}>{allPlaylists ? "Show less" : `Show all ${data.server_playlists.length}`}</button>
          {/if}
        </div>
        <div class="grid" class:shelf={!allPlaylists}>
          {#each shelf(data.server_playlists, allPlaylists) as t (t.id)}
            <TileC tile={t} />
          {/each}
        </div>
      </section>
    {/if}

    {#if data.albums.length}
      <section>
        <div class="sec-head">
          <h2>Albums</h2>
          {#if data.albums.length > SHELF}
            <button class="more" onclick={() => (allAlbums = !allAlbums)}>{allAlbums ? "Show less" : `Show all ${data.albums.length}`}</button>
          {/if}
        </div>
        <div class="grid" class:shelf={!allAlbums}>
          {#each shelf(data.albums, allAlbums) as t (t.id)}
            <TileC tile={t} />
          {/each}
        </div>
      </section>
    {/if}

    {#if data.artists.length}
      <section>
        <div class="sec-head">
          <h2>Artists</h2>
          {#if data.artists.length > SHELF}
            <button class="more" onclick={() => (allArtists = !allArtists)}>{allArtists ? "Show less" : `Show all ${data.artists.length}`}</button>
          {/if}
        </div>
        <div class="grid small" class:shelf={!allArtists}>
          {#each shelf(data.artists, allArtists) as t (t.id)}
            <TileC tile={t} />
          {/each}
        </div>
      </section>
    {/if}

    <section>
      <div class="sec-head">
        <h2>Songs</h2>
        <span class="count">{data.songs.length}</span>
      </div>
      <VirtualList items={data.songs} rowHeight={56} {scroller} key={(t) => t.id}>
        {#snippet row(t, i)}
          <SongRow track={t} index={i} onplay={() => data && playTracks(data.songs, i, "All Songs")} />
        {/snippet}
      </VirtualList>
    </section>
  {/if}
</div>

<style>
  header {
    margin-bottom: 26px;
  }
  h1 {
    font-size: 46px;
    font-style: italic;
    font-weight: 500;
    line-height: 1.05;
  }
  header .eyebrow {
    margin: 8px 0 0;
  }
  section {
    margin-bottom: 40px;
  }
  .sec-head {
    display: flex;
    align-items: baseline;
    gap: 14px;
    margin-bottom: 16px;
    padding-bottom: 8px;
    border-bottom: 1px solid var(--rule);
  }
  h2 {
    font-size: 28px;
  }
  .count {
    color: var(--text-3);
  }
  .more {
    margin-left: auto;
    color: var(--text-2);
    font-size: 13px;
  }
  .more:hover {
    color: var(--accent);
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(168px, 1fr));
    gap: 28px 22px;
  }
  .grid.big {
    grid-template-columns: repeat(auto-fill, minmax(230px, 1fr));
    gap: 32px 28px;
  }
  .grid.small {
    grid-template-columns: repeat(auto-fill, minmax(140px, 1fr));
  }
  .grid.shelf {
    grid-auto-flow: column;
    grid-template-columns: none;
    grid-auto-columns: 168px;
    overflow-x: auto;
    /* Room for the hover lift and the tile shadow, which a scroll container clips on every side.
       Negative margins keep the tiles where they were. */
    padding: 14px 20px 30px;
    margin: -14px -20px -16px;
    scroll-padding-inline: 20px;
    scroll-snap-type: x proximity;
  }
  .grid.small.shelf {
    grid-auto-columns: 140px;
  }
  .grid.shelf > :global(*) {
    scroll-snap-align: start;
  }
  .empty {
    display: grid;
    justify-items: center;
    gap: 10px;
    padding: 80px 0;
    color: var(--text-2);
    text-align: center;
  }
  .empty h2 {
    font-size: 30px;
    color: var(--text);
  }
  .empty p {
    margin: 0 0 8px;
  }
</style>
