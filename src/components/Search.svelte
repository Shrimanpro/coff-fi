<script lang="ts">
  import { tick } from "svelte";
  import { fade } from "svelte/transition";
  import { api } from "../lib/ipc";
  import {
    clicks,
    goToTrack,
    openTile,
    playTile,
    playTracks,
    sp,
    spAlbumRef,
    spArtistRef,
    spOpen,
    spotifyMenu,
    spotifyPlay,
    spPlayRef,
    spRefMenu,
    tileMenu,
    trackMenu,
    ui,
  } from "../lib/state.svelte";
  import type { SearchResults, SpRef, SpSearch, SpTrack, Tile, Track } from "../lib/types";
  import Cover from "./Cover.svelte";
  import Icon from "./Icon.svelte";

  const mac = navigator.userAgent.includes("Mac");
  const EASE = "cubic-bezier(0.22, 1, 0.36, 1)";

  type Hit =
    | { type: "Song"; key: string; name: string; sub: string; covers: (string | null)[]; track: Track; index: number }
    | { type: "Album" | "Artist" | "Playlist"; key: string; name: string; sub: string; covers: string[]; tile: Tile }
    | { type: "Spotify"; key: string; name: string; sub: string; covers: (string | null)[]; sp: SpTrack; list: SpTrack[]; index: number; top?: boolean }
    | { type: "SpAlbum" | "SpArtist"; key: string; name: string; sub: string; covers: (string | null)[]; ref: SpRef; top?: boolean };

  let input = $state<HTMLInputElement>();
  let field = $state<HTMLElement>();
  let pinput = $state<HTMLInputElement>();
  let pfield = $state<HTMLElement>();
  let pbox = $state<HTMLElement>();
  let scrim = $state<HTMLElement>();
  let query = $state("");
  let focused = $state(false);
  let res = $state<SearchResults | null>(null);
  let sel = $state(0);
  let seq = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;

  // Spotify results come from the web player (slower: its own debounce and sequence).
  let spRes = $state<SpTrack[]>([]);
  /** In the Spotify view: the best match, songs, albums and artists. */
  let spAll = $state<SpSearch | null>(null);
  let spSeq = 0;
  /** A Spotify search for the current query has finished (or can't run). */
  let spDone = $state(true);
  let spTimer: ReturnType<typeof setTimeout> | undefined;
  $effect(() => {
    const q = query.trim();
    const ready = sp.ready;
    const all = ui.spotify;
    clearTimeout(spTimer);
    const mine = ++spSeq;
    if (!q || !ready) {
      spRes = [];
      spAll = null;
      spDone = true;
      return;
    }
    spDone = false;
    spTimer = setTimeout(() => {
      if (all) {
        api
          .spotifySearchAll(q, 10)
          .then((r) => {
            if (mine !== spSeq) return;
            spAll = r;
            spRes = [];
            // Spotify's results lead in the Spotify view: start on its best match.
            sel = 0;
          })
          // Fall back to songs only, as outside the Spotify view.
          .catch(() =>
            api.spotifySearch(q, 12).then((r) => {
              if (mine !== spSeq) return;
              spAll = null;
              spRes = r;
            }),
          )
          .catch(() => {
            if (mine === spSeq) spRes = [];
          })
          .finally(() => {
            if (mine === spSeq) spDone = true;
          });
        return;
      }
      spAll = null;
      api
        .spotifySearch(q, 12)
        .then((r) => {
          if (mine === spSeq) spRes = r;
        })
        .catch(() => {
          if (mine === spSeq) spRes = [];
        })
        .finally(() => {
          if (mine === spSeq) spDone = true;
        });
    }, 300);
  });

  $effect(() => {
    const q = query.trim();
    ui.libVersion;
    clearTimeout(timer);
    if (!q) {
      res = null;
      return;
    }
    const mine = ++seq;
    timer = setTimeout(() => {
      api.search(q).then((r) => {
        if (mine === seq) {
          res = r;
          sel = 0;
        }
      });
    }, 110);
  });

  // Your own library (local files or Navidrome) first, grouped by type: playlists, albums, songs,
  // artists, each ranked by the backend. Spotify's songs always come after. They also arrive
  // later, so appending them never shifts the row under the cursor.
  // In the Spotify view, Spotify leads instead: its best match, then songs, albums and artists,
  // then your own library.
  const hits = $derived.by((): Hit[] => {
    if (ui.spotify && spAll) return [...spotifyAllHits(spAll), ...localHits()];
    const spotify = spRes.map(
      (t, i): Hit => ({ type: "Spotify", key: `Spotify:${t.uri}:${i}`, name: t.title, sub: songSub(t), covers: [t.art], sp: t, list: spRes, index: i }),
    );
    return [...localHits(), ...spotify];
  });

  const songSub = (t: SpTrack) => [t.artists.join(", "), t.album].filter(Boolean).join(" · ");

  function spotifyAllHits(r: SpSearch): Hit[] {
    const top = r.top;
    const songs = (top?.kind === "track" ? [top as SpTrack, ...r.tracks] : r.tracks).slice(0, top?.kind === "track" ? 9 : 8);
    const song = (t: SpTrack, i: number): Hit => ({
      type: "Spotify",
      key: `Spotify:${t.uri}:${i}`,
      name: t.title,
      sub: songSub(t),
      covers: [t.art],
      sp: t,
      list: songs,
      index: i,
      top: i === 0 && top?.kind === "track",
    });
    const albumHit = (a: SpSearch["albums"][number], isTop = false): Hit => ({
      type: "SpAlbum",
      key: `SpAlbum:${a.uri}`,
      name: a.name,
      sub: [a.artists.join(", "), a.year].filter(Boolean).join(" · "),
      covers: [a.image],
      ref: spAlbumRef(a),
      top: isTop,
    });
    const artistHit = (a: SpSearch["artists"][number], isTop = false): Hit => ({
      type: "SpArtist",
      key: `SpArtist:${a.uri}`,
      name: a.name,
      sub: "Artist",
      covers: [a.image],
      ref: spArtistRef(a),
      top: isTop,
    });
    const out: Hit[] = [];
    if (top?.kind === "album") out.push(albumHit(top, true));
    else if (top?.kind === "artist") out.push(artistHit(top, true));
    out.push(...songs.map(song));
    out.push(...r.albums.slice(0, 6).map((a) => albumHit(a)));
    out.push(...r.artists.slice(0, 5).map((a) => artistHit(a)));
    return out;
  }

  /** The type badge of a result. */
  function badge(h: Hit): string {
    const kind = h.type === "SpAlbum" ? "Album" : h.type === "SpArtist" ? "Artist" : h.type === "Spotify" && ui.spotify && spAll ? "Song" : h.type;
    return "top" in h && h.top ? `Top result · ${kind}` : kind;
  }

  function localHits(): Hit[] {
    if (!res) return [];
    const tile = (type: "Album" | "Artist" | "Playlist", t: Tile): Hit => ({
      type,
      key: `${type}:${t.id}`,
      name: t.name,
      sub: type === "Album" ? t.subtitle || "Album" : type === "Artist" ? `${t.count} ${t.count === 1 ? "song" : "songs"}` : t.subtitle,
      covers: t.covers,
      tile: t,
    });
    return [
      ...res.playlists.slice(0, 5).map((t) => tile("Playlist", t)),
      ...res.albums.slice(0, 6).map((t) => tile("Album", t)),
      ...res.songs.slice(0, 12).map(
        (t, i): Hit => ({ type: "Song", key: `Song:${t.id}`, name: t.title, sub: [t.artist, t.album].filter(Boolean).join(" · "), covers: [t.cover], track: t, index: i }),
      ),
      ...res.artists.slice(0, 5).map((t) => tile("Artist", t)),
    ];
  }

  const dropdown = $derived(focused && !ui.palette && query.trim().length > 0);

  // ---- centred palette (opened with the keyboard shortcut) ----

  /** Transform that maps the palette's search field onto the top-bar field (for the fly-out). */
  function fromField(): Keyframe | null {
    if (!field || !pfield) return null;
    const a = field.getBoundingClientRect();
    const b = pfield.getBoundingClientRect();
    if (!b.width || !b.height) return null;
    return { transform: `translate(${a.left - b.left}px, ${a.top - b.top}px) scale(${a.width / b.width}, ${a.height / b.height})`, opacity: 0.4 };
  }

  async function openPalette() {
    ui.fullscreen = false;
    ui.settingsOpen = false;
    input?.blur();
    if (ui.palette) {
      pinput?.select();
      return;
    }
    ui.palette = true;
    await tick();
    pinput?.focus();
    pinput?.select();
    const k = fromField();
    if (k) pfield?.animate([k, { transform: "none", opacity: 1 }], { duration: 420, easing: EASE });
    pbox?.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 260, easing: EASE });
  }

  let closing = false;
  async function closePalette() {
    if (!ui.palette || closing) return;
    closing = true;
    const k = fromField();
    const anims = [
      pbox?.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 200, easing: EASE, fill: "forwards" }),
      scrim?.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 260, easing: EASE, fill: "forwards" }),
    ];
    if (k) anims.push(pfield?.animate([{ transform: "none", opacity: 1 }, k], { duration: 320, easing: EASE, fill: "forwards" }));
    await Promise.all(anims.map((a) => a?.finished.catch(() => {})));
    ui.palette = false;
    closing = false;
  }

  async function done() {
    input?.blur();
    // Clear after the palette has faded out, or its results collapse mid-fade.
    if (ui.palette) await closePalette();
    query = "";
  }

  // ---- actions ----

  /** Enter / double click: play it. */
  function play(h: Hit) {
    if (h.type === "Song") playTracks(res?.songs ?? [h.track], h.index, `Search: ${query.trim()}`);
    else if (h.type === "Spotify") spotifyPlay(h.list, h.index, `Spotify: ${query.trim()}`);
    else if ("ref" in h) spPlayRef(h.ref);
    else playTile(h.tile);
    done();
  }

  /** Shift+Enter / single click: open the playlist, album or artist, or go to the song. */
  function openHit(h: Hit) {
    if (h.type === "Song") goToTrack(h.track);
    // Spotify songs have no page here: opening one plays it.
    else if (h.type === "Spotify") return play(h);
    else if ("ref" in h) spOpen(h.ref);
    else openTile(h.tile);
    done();
  }

  function menu(e: MouseEvent, h: Hit) {
    if (h.type === "Song") trackMenu(e, h.track);
    else if (h.type === "Spotify") spotifyMenu(e, h.sp);
    else if ("ref" in h) spRefMenu(e, h.ref);
    else tileMenu(e, h.tile);
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      if (hits.length) sel = (sel + (e.key === "ArrowDown" ? 1 : -1) + hits.length) % hits.length;
      document.querySelector(`[data-hit="${sel}"]`)?.scrollIntoView({ block: "nearest" });
    } else if (e.key === "Enter" && hits[sel]) {
      e.preventDefault();
      if (e.shiftKey) openHit(hits[sel]);
      else play(hits[sel]);
    } else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      if (ui.palette) closePalette();
      else if (query) query = "";
      else input?.blur();
    }
  }

  // Cmd+K on macOS, Ctrl+K elsewhere — works from anywhere in the app.
  function onGlobalKey(e: KeyboardEvent) {
    if ((mac ? e.metaKey : e.ctrlKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "k") {
      e.preventDefault();
      openPalette();
    }
  }
</script>

<svelte:window onkeydown={onGlobalKey} />

{#snippet results()}
  {#if res && hits.length === 0 && spDone}
    <p class="none">Nothing matches “{query.trim()}”.</p>
  {/if}
  {#each hits as h, i (h.key)}
    {@const round = h.type === "Artist" || h.type === "SpArtist"}
    <div
      data-hit={i}
      class="hit"
      class:sel={i === sel}
      role="option"
      aria-selected={i === sel}
      tabindex="-1"
      onmouseenter={() => (sel = i)}
      oncontextmenu={(e) => menu(e, h)}
      use:clicks={{ single: () => openHit(h), double: () => play(h) }}
    >
      <div class="thumb" class:round>
        <Cover covers={h.covers} size={96} radius={round ? 999 : 6} {round} />
      </div>
      <div class="text">
        <div class="name ellipsis">{h.name}</div>
        <div class="sub">
          <span class="type t-{h.type.toLowerCase()}" class:t-spotify={h.type.startsWith("Sp")}>{badge(h)}</span><span class="ellipsis">{h.sub}</span>
        </div>
      </div>
    </div>
  {/each}
{/snippet}

<div class="search" class:focused class:hidden={ui.palette} data-tauri-drag-region="false">
  <label class="field glass" bind:this={field}>
    <Icon name="search" size={16} />
    <input
      bind:this={input}
      bind:value={query}
      type="text"
      placeholder="Search"
      spellcheck="false"
      autocomplete="off"
      aria-label="Search songs, albums, artists and playlists"
      onfocus={() => (focused = true)}
      onblur={() => (focused = false)}
      onkeydown={onKey}
    />
    <kbd class:gone={!!query || focused}>{mac ? "⌘" : "Ctrl"} K</kbd>
  </label>

  {#if dropdown}
    <!-- mousedown keeps focus in the input so the panel stays open while clicking -->
    <div class="panel" role="listbox" tabindex="-1" onmousedown={(e) => e.preventDefault()} out:fade={{ duration: 120 }}>
      {@render results()}
    </div>
  {/if}
</div>

{#if ui.palette}
  <div class="scrim" bind:this={scrim} role="presentation" onclick={closePalette}></div>
  <div class="palette" role="dialog" aria-label="Search">
    <label class="pfield" bind:this={pfield}>
      <Icon name="search" size={20} />
      <input
        bind:this={pinput}
        bind:value={query}
        type="text"
        placeholder="Search playlists, albums, songs and artists"
        spellcheck="false"
        autocomplete="off"
        onkeydown={onKey}
      />
    </label>
    <div class="pbox" bind:this={pbox} role="listbox" tabindex="-1" onmousedown={(e) => e.preventDefault()}>
      {#if query.trim()}
        {@render results()}
      {/if}
      <div class="keys">
        <span><kbd>↵</kbd> Play</span>
        <span><kbd>⇧</kbd><kbd>↵</kbd> Open</span>
        <span><kbd>↑</kbd><kbd>↓</kbd> Move</span>
        <span><kbd>Esc</kbd> Close</span>
      </div>
    </div>
  </div>
{/if}

<style>
  .search {
    position: relative;
  }
  .search.hidden .field {
    visibility: hidden;
  }
  .field {
    display: flex;
    align-items: center;
    gap: 8px;
    height: 42px;
    width: 200px;
    padding: 0 12px 0 14px;
    border-radius: 999px;
    color: var(--text-2);
    cursor: text;
    /* No spring: overshooting the width nudged the centre switch in the top bar. */
    transition: width 0.35s var(--ease);
  }
  .focused .field {
    width: 300px;
    color: var(--text);
  }
  /* Narrow windows: keep clear of the Home | Directory switch in the middle. */
  @media (max-width: 1100px) {
    .field {
      width: 140px;
    }
    .focused .field {
      width: 220px;
    }
    kbd {
      display: none;
    }
  }
  input {
    flex: 1;
    min-width: 0;
    border: 0;
    outline: none;
    background: none;
    color: var(--text);
    font: inherit;
    font-size: 14px;
  }
  input::placeholder {
    color: var(--text-3);
  }
  .field kbd {
    transition: opacity 0.2s var(--ease);
  }
  .field kbd.gone {
    opacity: 0;
  }
  kbd {
    font-family: inherit;
    font-size: 11px;
    font-weight: 600;
    color: var(--text-3);
    padding: 2px 6px;
    border-radius: 6px;
    border: 1px solid var(--rule);
    white-space: nowrap;
  }
  .panel {
    position: absolute;
    top: calc(100% + 8px);
    right: 0;
    width: min(440px, calc(100vw - 32px));
    max-height: min(70vh, 620px);
    overflow-y: auto;
    overscroll-behavior: contain;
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
  .hit {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 7px 10px 7px 7px;
    border-radius: 12px;
    cursor: pointer;
  }
  .hit.sel {
    background: var(--hover);
  }
  .thumb {
    width: 44px;
    flex: none;
    border-radius: 6px;
    overflow: hidden;
  }
  .thumb.round {
    border-radius: 50%;
  }
  .text {
    min-width: 0;
    flex: 1;
  }
  .name {
    font-weight: 600;
    font-size: 14px;
  }
  .sub {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-top: 2px;
    font-size: 12.5px;
    color: var(--text-3);
    min-width: 0;
  }
  .type {
    flex: none;
    font-size: 10.5px;
    font-weight: 700;
    letter-spacing: 0.06em;
    text-transform: uppercase;
    padding: 1px 7px;
    border-radius: 999px;
    color: var(--text-2);
    background: var(--hover);
  }
  .t-spotify {
    color: #1db954;
    background: color-mix(in srgb, #1db954 16%, transparent);
  }
  .t-song {
    color: var(--accent);
    background: color-mix(in srgb, var(--accent) 16%, transparent);
  }
  .scrim {
    position: fixed;
    inset: 0;
    z-index: 90;
    background: rgba(10, 6, 3, 0.32);
    backdrop-filter: blur(3px);
    -webkit-backdrop-filter: blur(3px);
    animation: fade 0.25s var(--ease);
  }
  @keyframes fade {
    from {
      opacity: 0;
    }
  }
  .palette {
    position: fixed;
    z-index: 91;
    top: 16vh;
    left: 50%;
    width: min(640px, calc(100vw - 32px));
    transform: translateX(-50%);
  }
  .pfield {
    display: flex;
    align-items: center;
    gap: 12px;
    height: 58px;
    padding: 0 20px;
    border-radius: 999px;
    color: var(--text-2);
    background: var(--glass-strong);
    backdrop-filter: blur(24px) saturate(160%);
    -webkit-backdrop-filter: blur(24px) saturate(160%);
    border: 1px solid var(--glass-border);
    box-shadow: inset 0 1px 0 var(--glass-hi), var(--shadow);
    transform-origin: 0 0;
  }
  .pfield input {
    font-size: 18px;
  }
  .pbox {
    margin-top: 10px;
    max-height: min(60vh, 560px);
    overflow-y: auto;
    overscroll-behavior: contain;
    padding: 6px;
    border-radius: 20px;
    background: var(--glass-strong);
    backdrop-filter: blur(24px) saturate(160%);
    -webkit-backdrop-filter: blur(24px) saturate(160%);
    border: 1px solid var(--glass-border);
    box-shadow: inset 0 1px 0 var(--glass-hi), var(--shadow);
  }
  .palette .hit {
    padding: 8px 12px 8px 8px;
  }
  .palette .thumb {
    width: 48px;
  }
  .palette .name {
    font-size: 15px;
  }
  .keys {
    display: flex;
    gap: 16px;
    flex-wrap: wrap;
    padding: 8px 10px 4px;
    font-size: 12px;
    color: var(--text-3);
  }
  .keys kbd {
    margin-right: 3px;
  }
  .none {
    margin: 0;
    padding: 18px 14px;
    color: var(--text-3);
    text-align: center;
  }
</style>
