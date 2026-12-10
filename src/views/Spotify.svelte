<script lang="ts" module>
  import type { SpPlaylist, SpTrack } from "../lib/types";

  // Kept across tab switches; refreshed whenever a list is reopened.
  const cache = new Map<string, SpTrack[]>();
  let playlistCache: SpPlaylist[] | null = null;
</script>

<script lang="ts">
  import Cover from "../components/Cover.svelte";
  import Icon from "../components/Icon.svelte";
  import SongRow from "../components/SongRow.svelte";
  import VirtualList from "../components/VirtualList.svelte";
  import { api } from "../lib/ipc";
  import { sp, spAsTrack, spOpen, spotifyEnqueue, spotifyMenu, spotifyPlay, toast, ui } from "../lib/state.svelte";
  import SpotifyPage from "./SpotifyPage.svelte";

  let { scroller }: { scroller: HTMLElement | null } = $props();

  // The web player only starts when Spotify is first used; opening this tab counts.
  api.spotifyConnect().catch(() => {});

  // ---------- track lists (liked songs / a playlist) ----------

  const listKey = $derived(ui.spPlaylist ? ui.spPlaylist.uri : ui.spTab === "liked" ? "liked" : null);
  const title = $derived(ui.spPlaylist ? ui.spPlaylist.name : "Liked Songs");
  let tracks = $state<SpTrack[]>([]);
  let total = $state(0);
  let loading = $state(false);
  let error = $state<string | null>(null);

  /** Loads every page of a list, showing rows as they arrive. */
  async function loadList(key: string) {
    tracks = cache.get(key) ?? [];
    error = null;
    loading = true;
    const page = key === "liked" ? 50 : 100;
    const all: SpTrack[] = [];
    try {
      for (let offset = 0; ; offset += page) {
        const r = key === "liked" ? await api.spotifyLiked(offset, page) : await api.spotifyPlaylist(key, offset, page);
        if (listKey !== key) return;
        all.push(...r.items);
        total = r.total;
        tracks = [...all];
        if (!r.items.length || offset + page >= r.total) break;
      }
      cache.set(key, all);
    } catch (e) {
      if (listKey === key) error = String(e);
    } finally {
      if (listKey === key) loading = false;
    }
  }

  /** Opens the album of a song in the list. */
  function albumOf(t: SpTrack): (() => void) | undefined {
    const uri = t.album_uri;
    if (!uri) return undefined;
    return () => spOpen({ kind: "album", uri, name: t.album, image: t.art });
  }

  /** The album or artist page open on top of the list. */
  const page = $derived(ui.spStack.at(-1) ?? null);

  // ---------- playlists ----------

  let playlists = $state<SpPlaylist[]>(playlistCache ?? []);
  async function loadPlaylists() {
    error = null;
    loading = true;
    try {
      playlists = playlistCache = await api.spotifyPlaylists();
    } catch (e) {
      error = String(e);
    } finally {
      loading = false;
    }
  }

  $effect(() => {
    if (!sp.ready) return;
    if (listKey) loadList(listKey);
    else loadPlaylists();
  });

  const minutes = $derived(Math.round(tracks.reduce((s, t) => s + t.duration_ms, 0) / 60000));
  const rows = $derived(tracks.map(spAsTrack));

  function shuffle() {
    const t = [...tracks];
    for (let i = t.length - 1; i > 0; i--) {
      const j = Math.floor(Math.random() * (i + 1));
      [t[i], t[j]] = [t[j], t[i]];
    }
    spotifyPlay(t, 0, title);
  }

  function openPlaylist(p: SpPlaylist) {
    ui.spPlaylist = { uri: p.uri, name: p.name, image: p.image };
  }

  async function playPlaylist(p: SpPlaylist) {
    try {
      const r = await api.spotifyPlaylist(p.uri, 0, 100);
      spotifyPlay(r.items, 0, p.name);
    } catch (e) {
      toast(String(e));
    }
  }
</script>

<div class="sp">
  {#if !sp.ready}
    <div class="empty">
      <div class="badge"><Icon name="music" size={28} /></div>
      <h1>Spotify</h1>
      <p>Connecting to Spotify's web player… If this stays here, open its window and sign in. Coff-fi drives Spotify's own player, which plays in the background.</p>
      <button class="pill-btn" onclick={() => api.spotifyShow().catch((e) => toast(String(e)))}>Open Spotify window</button>
    </div>
  {:else if page}
    {#key page.uri}
      <SpotifyPage {page} />
    {/key}
  {:else if listKey}
    {#if ui.spPlaylist}
      <button class="back" onclick={() => (ui.spPlaylist = null)}><Icon name="chev-left" size={16} /> Playlists</button>
    {/if}
    <header>
      <div class="art">
        {#if ui.spPlaylist}
          <Cover covers={ui.spPlaylist.image} size={640} radius={14} />
        {:else}
          <div class="liked"><Icon name="star-fill" size={64} /></div>
        {/if}
      </div>
      <div class="info">
        <span class="eyebrow">Spotify {ui.spPlaylist ? "playlist" : ""}</span>
        <h1>{title}</h1>
        <p class="sub">{total} songs{minutes ? ` · ${minutes} min` : ""}{loading ? " · loading…" : ""}</p>
        <div class="actions">
          <button class="pill-btn" disabled={!tracks.length} onclick={() => spotifyPlay(tracks, 0, title)}><Icon name="play" size={16} /> Play</button>
          <button class="pill-btn ghost" disabled={!tracks.length} onclick={shuffle}><Icon name="shuffle" size={16} /> Shuffle</button>
          <button class="icon-btn" title="Add to queue" disabled={!tracks.length} onclick={() => spotifyEnqueue(tracks, false)}><Icon name="plus" /></button>
        </div>
      </div>
    </header>
    {#if error}
      <p class="hint">{error}</p>
    {:else if rows.length}
      <VirtualList items={rows} rowHeight={56} {scroller} key={(t) => t.path}>
        {#snippet row(t, i)}
          <SongRow track={t} index={i} onplay={() => spotifyPlay(tracks, i, title)} onmenu={(e) => spotifyMenu(e, tracks[i])} onalbum={albumOf(tracks[i])} />
        {/snippet}
      </VirtualList>
    {:else if !loading}
      <p class="hint">No songs.</p>
    {/if}
  {:else}
    <h1 class="page-title">Your playlists</h1>
    {#if error}
      <p class="hint">{error}</p>
    {:else}
      <div class="grid">
        {#each playlists as p (p.uri)}
          <div class="tile" role="button" tabindex="0" onclick={() => openPlaylist(p)} onkeydown={(e) => e.key === "Enter" && openPlaylist(p)}>
            <div class="tart">
              <Cover covers={p.image} size={256} radius={14} />
              <button
                class="play"
                aria-label="Play {p.name}"
                onclick={(e) => {
                  e.stopPropagation();
                  playPlaylist(p);
                }}><Icon name="play" size={20} /></button
              >
            </div>
            <div class="name ellipsis" title={p.name}>{p.name}</div>
            <div class="tsub ellipsis">{p.count} songs{p.owner ? ` · ${p.owner}` : ""}</div>
          </div>
        {/each}
      </div>
      {#if loading && !playlists.length}<p class="hint">Loading…</p>{/if}
    {/if}
  {/if}
</div>

<style>
  .empty {
    max-width: 520px;
    margin: 80px auto;
    text-align: center;
    color: var(--text-2);
  }
  .empty h1 {
    color: var(--text);
    margin: 14px 0 8px;
  }
  .empty p {
    margin: 0 0 22px;
    line-height: 1.5;
  }
  .badge {
    width: 64px;
    height: 64px;
    margin: 0 auto;
    border-radius: 50%;
    display: grid;
    place-items: center;
    background: var(--active);
    color: var(--accent);
  }
  .back {
    display: inline-flex;
    align-items: center;
    gap: 4px;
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
  .liked {
    aspect-ratio: 1;
    border-radius: 14px;
    display: grid;
    place-items: center;
    color: #fff;
    background: linear-gradient(135deg, #4a2bd6, #8fb9d8);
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
  .page-title {
    font-size: 34px;
    margin: 0 0 24px;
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
  }
</style>
