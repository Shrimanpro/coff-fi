<script lang="ts">
  // Downloads (Library → Downloads): what's kept on the device for offline listening.
  import Icon from "../../components/Icon.svelte";
  import VirtualList from "../../components/VirtualList.svelte";
  import { haptic } from "../../lib/haptics";
  import { clearDownloads, downloadedTracks, formatBytes, off, setTileDownload } from "../../lib/offline.svelte";
  import { playTracks, shufflePlay, toast } from "../../lib/state.svelte";
  import type { Track } from "../../lib/types";
  import MSongRow from "../MSongRow.svelte";
  import { openSheet, push } from "../nav.svelte";
  import PageHead from "../PageHead.svelte";

  let { scroller }: { scroller: HTMLElement | null } = $props();
  let tracks = $state<Track[]>([]);

  // Reload whenever the set of downloaded songs changes.
  $effect(() => {
    off.s.track_ids.length;
    downloadedTracks()
      .then((t) => (tracks = t))
      .catch((e) => toast(String(e)));
  });

  const collections = $derived(off.s.pins.filter((p) => p.kind !== "song"));
  const LABEL: Record<string, string> = { album: "Album", artist: "Artist", playlist: "Playlist", folder: "Folder" };

  function pinSheet(p: { kind: string; id: string; name: string }) {
    openSheet(
      [
        { label: "Open", icon: "chev-right", action: () => (p.kind === "folder" ? push({ type: "folder", path: p.id }) : push({ type: "collection", kind: p.kind as "album", id: p.id })) },
        { label: "Remove Download", icon: "trash", danger: true, action: () => setTileDownload({ kind: p.kind as "album", id: p.id, name: p.name }, false).catch((e) => toast(String(e))) },
      ],
      p.name,
      LABEL[p.kind],
    );
  }

  function removeAll() {
    openSheet(
      [
        {
          label: "Remove All Downloads",
          icon: "trash",
          danger: true,
          action: () => {
            haptic("warning");
            clearDownloads().catch((e) => toast(String(e)));
          },
        },
      ],
      "Remove all downloads?",
      `Frees ${formatBytes(off.s.bytes)}. Songs stay in your library and stream again when you're online.`,
    );
  }
</script>

<PageHead title="Downloads" />

<div class="summary">
  {#if off.s.offline}<p class="offline"><Icon name="info" size={15} /> You're offline. Downloaded songs still play.</p>{/if}
  <p>
    {off.s.done} {off.s.done === 1 ? "song" : "songs"} · {formatBytes(off.s.bytes)}
    {#if off.s.done < off.s.total}
      · {off.s.offline ? `${off.s.total - off.s.done} waiting for a connection` : `downloading ${off.s.total - off.s.done} more`}
    {/if}
  </p>
  {#if off.s.downloading.length && !off.s.offline}<p class="now ellipsis">Now: {off.s.downloading.join(", ")}</p>{/if}
  {#if off.s.failed}<p class="now">{off.s.failed} couldn't be downloaded; they'll be retried.</p>{/if}
  {#if tracks.length}
    <div class="actions">
      <button class="pill-btn" onclick={() => playTracks(tracks, 0, "Downloads")}><Icon name="play" size={15} /> Play</button>
      <button class="pill-btn ghost" onclick={() => shufflePlay(tracks, "Downloads")}><Icon name="shuffle" size={15} /> Shuffle</button>
    </div>
  {/if}
</div>

{#if collections.length}
  <h2>Albums & playlists</h2>
  <ul class="pins">
    {#each collections as p (p.kind + p.id)}
      <li>
        <button onclick={() => pinSheet(p)}>
          <span class="ic"><Icon name={p.kind === "artist" ? "artist" : p.kind === "playlist" ? "playlist" : p.kind === "folder" ? "folder" : "album"} size={20} /></span>
          <span class="name ellipsis">{p.name}</span>
          <span class="kind">{LABEL[p.kind]}</span>
        </button>
      </li>
    {/each}
  </ul>
{/if}

{#if tracks.length}
  <h2>Songs</h2>
  <VirtualList items={tracks} rowHeight={62} {scroller}>
    {#snippet row(t, i)}
      <MSongRow track={t} onplay={() => playTracks(tracks, i, "Downloads")} />
    {/snippet}
  </VirtualList>
  <div class="foot"><button class="pill-btn ghost danger" onclick={removeAll}><Icon name="trash" size={15} /> Remove all downloads</button></div>
{:else if !off.s.total}
  <div class="empty">
    <Icon name="download" size={34} />
    <p>Nothing downloaded yet. Long-press an album, playlist or song from Navidrome and choose <b>Download</b> to keep it for when you're offline.</p>
  </div>
{/if}

<style>
  .summary {
    padding: 0 18px 8px;
    color: var(--text-3);
    font-size: 14px;
  }
  .summary p {
    margin: 0 0 4px;
  }
  .offline {
    display: flex;
    align-items: center;
    gap: 6px;
    color: var(--accent);
    font-weight: 600;
  }
  .now {
    font-size: 13px;
  }
  .actions {
    display: flex;
    gap: 10px;
    margin-top: 12px;
  }
  h2 {
    margin: 20px 18px 6px;
    font-size: 20px;
    font-weight: 700;
  }
  .pins {
    list-style: none;
    margin: 0;
    padding: 0 0 0 18px;
  }
  .pins button {
    width: 100%;
    display: flex;
    align-items: center;
    gap: 12px;
    height: 50px;
    padding-right: 18px;
    border-bottom: 0.5px solid var(--rule);
    color: var(--text);
    font-size: 16px;
    text-align: left;
  }
  .pins button:active {
    background: var(--hover);
  }
  .ic {
    display: grid;
    color: var(--accent);
  }
  .name {
    flex: 1;
    min-width: 0;
  }
  .kind {
    font-size: 13px;
    color: var(--text-3);
  }
  .foot {
    display: flex;
    justify-content: center;
    padding: 24px 0 8px;
  }
  .danger {
    color: #d0554a;
  }
  .empty {
    display: grid;
    justify-items: center;
    gap: 12px;
    padding: 60px 36px;
    text-align: center;
    color: var(--text-3);
  }
  .empty p {
    margin: 0;
    line-height: 1.5;
  }
</style>
