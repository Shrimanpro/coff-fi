<script lang="ts" module>
  import type { SpAlbumPage, SpArtistPage } from "../lib/types";

  // Kept across visits; refreshed whenever a page is reopened.
  const albums = new Map<string, SpAlbumPage>();
  const artists = new Map<string, SpArtistPage>();
</script>

<script lang="ts">
  import Cover from "../components/Cover.svelte";
  import Icon from "../components/Icon.svelte";
  import SongRow from "../components/SongRow.svelte";
  import { api } from "../lib/ipc";
  import { spAlbumRef, spAsTrack, spBack, spOpen, spotifyEnqueue, spotifyMenu, spotifyPlay, spPlayRef, spRefMenu, ui } from "../lib/state.svelte";
  import type { SpAlbum, SpRef, SpTrack } from "../lib/types";

  let { page }: { page: SpRef } = $props();

  let album = $state<SpAlbumPage | null>(null);
  let artist = $state<SpArtistPage | null>(null);
  let loading = $state(false);
  let error = $state<string | null>(null);

  async function load(r: SpRef) {
    error = null;
    loading = true;
    album = r.kind === "album" ? (albums.get(r.uri) ?? null) : null;
    artist = r.kind === "artist" ? (artists.get(r.uri) ?? null) : null;
    try {
      if (r.kind === "album") {
        const a = await api.spotifyAlbum(r.uri);
        albums.set(r.uri, a);
        if (page.uri === r.uri) album = a;
      } else {
        const a = await api.spotifyArtist(r.uri);
        artists.set(r.uri, a);
        if (page.uri === r.uri) artist = a;
      }
    } catch (e) {
      if (page.uri === r.uri) error = String(e);
    } finally {
      if (page.uri === r.uri) loading = false;
    }
  }

  $effect(() => {
    load(page);
  });

  const tracks = $derived<SpTrack[]>(album?.tracks ?? artist?.tracks ?? []);
  const rows = $derived(tracks.map(spAsTrack));
  const name = $derived(album?.album.name || artist?.artist.name || page.name);
  const image = $derived(album?.album.image ?? artist?.artist.image ?? page.image);
  const minutes = $derived(Math.round(tracks.reduce((s, t) => s + t.duration_ms, 0) / 60000));
  const sub = $derived.by(() => {
    const parts: string[] = [];
    if (album) {
      if (album.album.artists.length) parts.push(album.album.artists.join(", "));
      if (album.album.year) parts.push(String(album.album.year));
    }
    if (tracks.length) parts.push(`${tracks.length} ${tracks.length === 1 ? "song" : "songs"}`);
    if (minutes) parts.push(`${minutes} min`);
    if (loading) parts.push("loading…");
    return parts.join(" · ");
  });

  /** What Back returns to. */
  const backLabel = $derived(ui.spStack.at(-2)?.name ?? ui.spPlaylist?.name ?? (ui.spTab === "liked" ? "Liked Songs" : "Playlists"));

  function shuffle() {
    const t = [...tracks];
    for (let i = t.length - 1; i > 0; i--) {
      const j = Math.floor(Math.random() * (i + 1));
      [t[i], t[j]] = [t[j], t[i]];
    }
    spotifyPlay(t, 0, name);
  }

  function openAlbum(a: SpAlbum) {
    spOpen(spAlbumRef(a));
  }
</script>

{#snippet grid(title: string, list: SpAlbum[])}
  {#if list.length}
    <h2>{title}</h2>
    <div class="grid">
      {#each list as a (a.uri)}
        <div
          class="tile"
          role="button"
          tabindex="0"
          onclick={() => openAlbum(a)}
          onkeydown={(e) => e.key === "Enter" && openAlbum(a)}
          oncontextmenu={(e) => spRefMenu(e, spAlbumRef(a))}
        >
          <div class="tart">
            <Cover covers={a.image} size={256} radius={14} />
            <button
              class="play"
              aria-label="Play {a.name}"
              onclick={(e) => {
                e.stopPropagation();
                spPlayRef(spAlbumRef(a));
              }}><Icon name="play" size={20} /></button
            >
          </div>
          <div class="name ellipsis" title={a.name}>{a.name}</div>
          <div class="tsub ellipsis">{a.year ?? ""}</div>
        </div>
      {/each}
    </div>
  {/if}
{/snippet}

<button class="back" onclick={spBack}><Icon name="chev-left" size={16} /> {backLabel}</button>
<header>
  <div class="art" class:round={page.kind === "artist"}>
    <Cover covers={image} size={640} radius={page.kind === "artist" ? 999 : 14} round={page.kind === "artist"} />
  </div>
  <div class="info">
    <span class="eyebrow">Spotify {page.kind}</span>
    <h1>{name}</h1>
    <p class="sub">{sub}</p>
    <div class="actions">
      <button class="pill-btn" disabled={!tracks.length} onclick={() => spotifyPlay(tracks, 0, name)}><Icon name="play" size={16} /> Play</button>
      <button class="pill-btn ghost" disabled={!tracks.length} onclick={shuffle}><Icon name="shuffle" size={16} /> Shuffle</button>
      <button class="icon-btn" title="Add to queue" disabled={!tracks.length} onclick={() => spotifyEnqueue(tracks, false)}><Icon name="plus" /></button>
    </div>
  </div>
</header>

{#if error}
  <p class="hint">{error}</p>
{:else}
  {#if artist && rows.length}<h2>Popular</h2>{/if}
  {#each rows as t, i (t.path + i)}
    {@const sp = tracks[i]}
    <SongRow
      track={t}
      index={i}
      showArt={!album}
      showAlbum={!album}
      onplay={() => spotifyPlay(tracks, i, name)}
      onmenu={(e) => spotifyMenu(e, sp)}
      onalbum={sp.album_uri ? () => spOpen({ kind: "album", uri: sp.album_uri!, name: sp.album, image: sp.art }) : undefined}
    />
  {/each}
  {#if !loading && !rows.length && !artist?.albums.length && !artist?.singles.length}
    <p class="hint">No songs.</p>
  {/if}
  {#if artist}
    {@render grid("Albums", artist.albums)}
    {@render grid("Singles and EPs", artist.singles)}
  {/if}
{/if}

<style>
  .back {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    max-width: 100%;
    color: var(--text-2);
    margin-bottom: 18px;
    padding: 4px 10px 4px 6px;
    border-radius: 999px;
  }
  .back:hover {
    background: var(--hover);
    color: var(--text);
  }
  header {
    display: flex;
    gap: 32px;
    align-items: flex-end;
    margin-bottom: 30px;
  }
  .art {
    width: 230px;
    flex: none;
    border-radius: 14px;
    box-shadow: var(--tile-shadow);
  }
  .art.round {
    border-radius: 50%;
  }
  .info {
    min-width: 0;
  }
  h1 {
    font-size: 52px;
    line-height: 1.02;
    margin: 6px 0 8px;
    overflow-wrap: anywhere;
  }
  h2 {
    font-size: 22px;
    margin: 34px 0 16px;
  }
  h2:first-of-type {
    margin-top: 0;
  }
  .sub {
    color: var(--text-2);
    margin: 0 0 18px;
  }
  .actions {
    display: flex;
    gap: 10px;
    align-items: center;
  }
  .hint {
    color: var(--text-3);
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(168px, 1fr));
    gap: 28px 22px;
  }
  .tile {
    min-width: 0;
    outline: none;
    cursor: pointer;
  }
  .tart {
    position: relative;
    border-radius: 14px;
    box-shadow: var(--tile-shadow);
    transition: transform 0.35s var(--spring);
  }
  .tile:hover .tart,
  .tile:focus-visible .tart {
    transform: translateY(-4px) scale(1.015);
  }
  .play {
    position: absolute;
    right: 10px;
    bottom: 10px;
    width: 44px;
    height: 44px;
    border-radius: 50%;
    display: grid;
    place-items: center;
    background: var(--accent);
    color: var(--accent-ink);
    box-shadow: 0 6px 18px rgba(0, 0, 0, 0.35);
    opacity: 0;
    transform: translateY(8px) scale(0.9);
    transition: opacity 0.25s var(--ease), transform 0.3s var(--spring);
  }
  .tile:hover .play {
    opacity: 1;
    transform: none;
  }
  .name {
    margin-top: 10px;
    font-weight: 600;
    font-size: 14.5px;
  }
  .tsub {
    color: var(--text-3);
    font-size: 12.5px;
    margin-top: 2px;
    min-height: 1.2em;
  }
</style>
