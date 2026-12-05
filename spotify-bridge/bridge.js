// coff-fi ↔ Spotify web player bridge.
//
// Injected into the hidden open.spotify.com window. It drives the official web player through its
// own internal APIs (found by reverse engineering) and reports back to coff-fi.
// Spotify keeps playing its own (DRM-protected) audio; nothing here touches the audio stream or
// DRM. Ad blocking lives in adblock.js and only starts when coff-fi sends the `adblock` op.
//
// Rust → JS: window.__coffi.cmd({ id?, op, args })
// JS → Rust: invoke("spotify_event", { payload: { kind, data } })
(function () {
  "use strict";
  if (window.top !== window || window.__coffi) return;

  const send = (kind, data) => {
    try {
      window.__TAURI_INTERNALS__.invoke("spotify_event", { payload: { kind, data } });
    } catch (e) {
      /* IPC not ready yet */
    }
  };

  // ---------- media keys ----------
  //
  // The web player plays the audio, so macOS (and iOS) send media keys and Now Playing commands to
  // it rather than to coff-fi. Its own Media Session handlers would act on Spotify's queue ("next"
  // jumps to a Spotify song coff-fi never asked for, which looks like Listen Along). Every handler
  // forwards to coff-fi instead, and the page can't install its own.
  (function hookMediaSession() {
    const ms = navigator.mediaSession;
    if (!ms || typeof ms.setActionHandler !== "function") return;
    const own = ms.setActionHandler.bind(ms);
    const FORWARD = { play: "play", pause: "pause", stop: "pause", nexttrack: "next", previoustrack: "prev", seekto: "seek" };
    for (const [action, op] of Object.entries(FORWARD)) {
      try {
        own(action, (d) => send("media", { op, position: d && typeof d.seekTime === "number" ? d.seekTime : null }));
      } catch (e) {
        /* action not supported here */
      }
    }
    for (const action of ["seekbackward", "seekforward", "skipad"]) {
      try {
        own(action, null);
      } catch (e) {}
    }
    const noop = () => {};
    for (const target of [ms, window.MediaSession && window.MediaSession.prototype]) {
      if (!target) continue;
      try {
        Object.defineProperty(target, "setActionHandler", { configurable: true, writable: true, value: noop });
      } catch (e) {}
    }
  })();

  // Persisted GraphQL queries. Hashes rotate when Spotify ships; they're re-read from the loaded
  // bundle at startup and these are only the fallback.
  const QUERIES = {
    assistedCurationSearch: "f78953bf9207d73493c27284103f5aeb6e728876d5793851bf79bc706127ff70",
    decorateContextTracks: "383de00240775c39a6afe0b1055dc562b2a3930894201f9762f3fc32a74971c7",
    // Track URIs of an album / an artist's top tracks and releases (the "add to playlist" search).
    assistedCurationSearchAlbum: "e33489c81fdab1986d8b785fb9bf13993a2d5ff171190c575963f97e525870fe",
    assistedCurationSearchArtist: "a562324cea8976b4d51f08cee971bb180ce9279c947d27e0814675220b160cf7",
    // Name and images of any albums, artists or tracks by URI.
    fetchEntitiesForRecentlyPlayed: "cf5d2e94ffd82788470788ae1f6090cc3e9e774fb8fd383580634c6e6f50f7be",
  };

  let platform = null;
  const api = {};

  // ---------- discovery ----------

  /** Finds the Platform object handed to React as the `platform` prop of the app root. */
  function findPlatform() {
    const root = document.getElementById("main") || document.body;
    if (!root) return null;
    const nodes = [root, ...root.querySelectorAll("div")].slice(0, 400);
    for (const el of nodes) {
      const key = Object.keys(el).find((k) => k.startsWith("__reactFiber$") || k.startsWith("__reactContainer$"));
      if (!key) continue;
      let f = el[key];
      while (f && f.return) f = f.return;
      const stack = f ? [f] : [];
      let n = 0;
      while (stack.length && n++ < 50000) {
        const x = stack.pop();
        const p = x.memoizedProps;
        if (p && p.platform && typeof p.platform.getRegistry === "function") return p.platform;
        if (x.sibling) stack.push(x.sibling);
        if (x.child) stack.push(x.child);
      }
      return null;
    }
    return null;
  }

  function resolve(name) {
    const reg = platform.getRegistry();
    // Registry keys are Symbol.for(name) in current builds; scanning is the fallback.
    try {
      const v = reg.resolve(Symbol.for(name));
      if (v) return v;
    } catch (e) {}
    for (const k of reg._map.keys()) {
      if (String(k && (k.description || k.name || k)) === name) return reg.resolve(k);
    }
    throw new Error(name + " not found");
  }

  async function refreshQueryHashes() {
    const urls = performance
      .getEntriesByType("resource")
      .map((e) => e.name)
      .filter((u) => /spotifycdn\.com\/.*web-player.*\.js$/.test(u));
    for (const u of urls) {
      try {
        const text = await (await fetch(u)).text();
        for (const name of Object.keys(QUERIES)) {
          const m = text.match(new RegExp('"' + name + '","query","([0-9a-f]{64})"'));
          if (m) QUERIES[name] = m[1];
        }
      } catch (e) {
        /* keep fallbacks */
      }
    }
  }

  function init() {
    platform = findPlatform();
    if (!platform) return false;
    try {
      api.player = resolve("PlayerAPI");
      api.playback = resolve("PlaybackAPI");
      api.library = resolve("LibraryAPI");
      api.rootlist = resolve("RootlistAPI");
      api.playlist = resolve("PlaylistAPI");
      api.gql = resolve("GraphQLLoader");
    } catch (e) {
      send("error", "bridge init: " + e.message);
      return false;
    }
    refreshQueryHashes();
    send("ready", { loggedIn: !!platform.username, version: platform.version || null });
    setInterval(poll, 500);
    return true;
  }

  // ---------- normalization ----------

  const pickImage = (imgs) => {
    if (!imgs || !imgs.length) return null;
    const withW = imgs.filter((i) => i && i.url);
    const sorted = withW.slice().sort((a, b) => Math.abs((a.width || 300) - 640) - Math.abs((b.width || 300) - 640));
    return (sorted[0] || {}).url || null;
  };

  /** Track from LibraryAPI / PlaylistAPI items. */
  const fromItem = (t) => ({
    uri: t.uri,
    title: t.name || "",
    artists: (t.artists || []).map((a) => a.name).filter(Boolean),
    album: (t.album && t.album.name) || "",
    album_uri: (t.album && t.album.uri) || null,
    duration_ms: (t.duration && t.duration.milliseconds) || 0,
    art: pickImage(t.album && t.album.images),
    playable: t.isPlayable !== false,
  });

  /** Track from the decorateContextTracks GraphQL query. */
  const fromGql = (t) => ({
    uri: t.uri,
    title: t.name || "",
    artists: ((t.artists && t.artists.items) || []).map((a) => a.profile && a.profile.name).filter(Boolean),
    album: (t.albumOfTrack && t.albumOfTrack.name) || "",
    album_uri: (t.albumOfTrack && t.albumOfTrack.uri) || null,
    duration_ms: (t.duration && t.duration.totalMilliseconds) || 0,
    art: pickImage(t.albumOfTrack && t.albumOfTrack.coverArt && t.albumOfTrack.coverArt.sources),
    playable: true,
  });

  const query = (name, vars) => api.gql({ name, operation: "query", sha256Hash: QUERIES[name], value: null }, vars);

  // ---------- data ops ----------

  async function search({ query: q, limit = 20 }) {
    const res = await query("assistedCurationSearch", { term: q, limit, numberOfTopResults: limit });
    const items = (res && res.data && res.data.searchV2 && res.data.searchV2.tracksV2 && res.data.searchV2.tracksV2.items) || [];
    const uris = items.map((i) => i.item && i.item.data && i.item.data.uri).filter(Boolean);
    if (!uris.length) return [];
    const dec = await query("decorateContextTracks", { uris });
    const tracks = (dec && dec.data && dec.data.tracks) || [];
    return tracks.filter((t) => t && t.__typename === "Track").map(fromGql);
  }

  // ---------- search with albums and artists, album and artist pages ----------

  const uriOf = (w) => (w && w.data && typeof w.data.uri === "string" ? w.data.uri : null);
  const kindOf = (uri) => (/^spotify:(track|album|artist):/.exec(uri || "") || [])[1] || null;
  const uniq = (list) => [...new Set(list.filter(Boolean))];
  const chunks = (list, n) => {
    const out = [];
    for (let i = 0; i < list.length; i += n) out.push(list.slice(i, i + n));
    return out;
  };

  /** Album or artist from a GraphQL Album / Artist object (lookup or search item). */
  function fromEntity(d) {
    if (!d || typeof d.uri !== "string") return null;
    const kind = kindOf(d.uri);
    if (kind === "album") {
      const name = d.name || "";
      if (!name) return null;
      return {
        uri: d.uri,
        name,
        artists: ((d.artists && d.artists.items) || []).map((a) => a && a.profile && a.profile.name).filter(Boolean),
        image: pickImage(d.coverArt && d.coverArt.sources),
        year: (d.date && d.date.year) || null,
      };
    }
    if (kind === "artist") {
      const name = (d.profile && d.profile.name) || d.name || "";
      if (!name) return null;
      return { uri: d.uri, name, image: pickImage(d.visuals && d.visuals.avatarImage && d.visuals.avatarImage.sources) };
    }
    return null;
  }

  /** Full track details for URIs, in the order given. */
  async function decorateTracks(uris) {
    uris = uniq(uris);
    if (!uris.length) return [];
    const parts = await Promise.all(
      chunks(uris, 50).map(async (part) => {
        const dec = await query("decorateContextTracks", { uris: part });
        return ((dec && dec.data && dec.data.tracks) || []).filter((t) => t && t.__typename === "Track").map(fromGql);
      }),
    );
    const all = parts.flat();
    const byUri = new Map(all.map((t) => [t.uri, t]));
    // Relinked tracks can come back under another URI: keep those in their returned place.
    return uris.every((u) => byUri.has(u)) ? uris.map((u) => byUri.get(u)) : all;
  }

  /** Albums and artists by URI (uri → album/artist). Missing ones are left out. */
  async function lookup(uris) {
    uris = uniq(uris);
    const out = new Map();
    await Promise.all(
      chunks(uris, 25).map(async (part) => {
        try {
          const r = await query("fetchEntitiesForRecentlyPlayed", { uris: part });
          for (const w of (r && r.data && r.data.lookup) || []) {
            const e = fromEntity(w && w.data);
            if (e) out.set(e.uri, e);
          }
        } catch (e) {
          /* the caller falls back to what it already has */
        }
      }),
    );
    return out;
  }

  /** Songs, albums and artists, with Spotify's best match on its own as `top`. */
  async function searchAll({ query: q, limit = 10 }) {
    const res = await query("assistedCurationSearch", { term: q, limit, numberOfTopResults: limit });
    const s = (res && res.data && res.data.searchV2) || {};
    const wrap = (w) => (w && w.item ? w.item : w);
    const inline = new Map();
    const collect = (items) =>
      (items || []).map(wrap).map((w) => {
        const u = uriOf(w);
        if (u && !inline.has(u)) inline.set(u, w.data);
        return u;
      });
    const topUris = collect(s.topResultsV2 && s.topResultsV2.itemsV2).filter((u) => kindOf(u));
    const trackUris = collect(s.tracksV2 && s.tracksV2.items).filter((u) => kindOf(u) === "track");
    const albumUris = collect(s.albumsV2 && s.albumsV2.items).filter((u) => kindOf(u) === "album");
    const artistUris = collect(s.artists && s.artists.items).filter((u) => kindOf(u) === "artist");

    const top = topUris[0] || null;
    const topKind = kindOf(top);
    const [tracks, ents] = await Promise.all([
      decorateTracks(topKind === "track" ? [top, ...trackUris] : trackUris),
      lookup([...(topKind && topKind !== "track" ? [top] : []), ...albumUris, ...artistUris]),
    ]);
    const entity = (u) => ents.get(u) || fromEntity(inline.get(u));
    const albums = albumUris.map(entity).filter(Boolean);
    const artists = artistUris.map(entity).filter(Boolean);

    let best = null;
    if (topKind === "track") {
      const t = tracks.find((x) => x.uri === top);
      if (t) best = { kind: "track", ...t };
    } else if (topKind) {
      const e = entity(top);
      if (e) best = { kind: topKind, ...e };
    }
    const norm = (x) => String(x || "").trim().toLowerCase();
    const want = norm(q);
    // Spotify's pick leans towards songs ("taylor swift" gives a song): an artist named exactly
    // what was typed wins over a song, unless that song is itself an exact match. Album and artist
    // picks are kept ("abbey road" is the album, not a band of that name).
    if (best && best.kind === "track" && norm(best.title) !== want) {
      const ar = artists.find((a) => norm(a.name) === want);
      if (ar) best = { kind: "artist", ...ar };
    }
    if (!best) {
      // No top result from Spotify: an exact name match, else the first song.
      const ar = artists.find((a) => norm(a.name) === want);
      const tr = tracks.find((t) => norm(t.title) === want);
      const al = albums.find((a) => norm(a.name) === want);
      if (ar) best = { kind: "artist", ...ar };
      else if (tr) best = { kind: "track", ...tr };
      else if (al) best = { kind: "album", ...al };
      else if (tracks[0]) best = { kind: "track", ...tracks[0] };
    }
    const not = (x) => !best || x.uri !== best.uri;
    return { top: best, tracks: tracks.filter(not), albums: albums.filter(not), artists: artists.filter(not) };
  }

  async function album({ uri }) {
    const [res, meta] = await Promise.all([query("assistedCurationSearchAlbum", { uris: [uri], offset: 0, limit: 100 }), lookup([uri])]);
    const albums = ((res && res.data && res.data.albums) || []).filter(Boolean);
    const uris = [];
    for (const a of albums) for (const it of (a.tracks && a.tracks.items) || []) uris.push(it && it.track && it.track.uri);
    const tracks = await decorateTracks(uris);
    let info = meta.get(uri) || fromEntity(albums.find((a) => a.uri === uri));
    if (!info) {
      const t = tracks[0];
      if (!t) throw new Error("album not found");
      info = { uri, name: t.album, artists: t.artists.slice(0, 1), image: t.art, year: null };
    }
    return { album: info, tracks };
  }

  async function artist({ uri }) {
    const [res, meta] = await Promise.all([
      query("assistedCurationSearchArtist", { uris: [uri], offset: 0, limit: 100, topTracksLimit: 100 }),
      lookup([uri]),
    ]);
    const a = ((res && res.data && res.data.artists) || []).find((x) => x && x.__typename === "Artist");
    if (!a) throw new Error("artist not found");
    const disc = a.discography || {};
    const topUris = ((disc.topTracks && disc.topTracks.items) || []).map((i) => i && i.track && i.track.uri);
    const releases = (list) =>
      ((list && list.items) || []).map((r) => r && r.releases && r.releases.items && r.releases.items[0]).filter((r) => r && r.uri);
    const albumRel = releases(disc.albums);
    const singleRel = releases(disc.singles);
    const [tracks, ents] = await Promise.all([
      decorateTracks(topUris.slice(0, 20)),
      lookup([...albumRel, ...singleRel].slice(0, 80).map((r) => r.uri)),
    ]);
    const entity = (r) => ents.get(r.uri) || fromEntity(r);
    const info = meta.get(uri) || fromEntity(a) || { uri, name: (tracks[0] && tracks[0].artists[0]) || "", image: null };
    return {
      artist: info,
      tracks,
      albums: albumRel.map(entity).filter(Boolean),
      singles: singleRel.map(entity).filter(Boolean),
    };
  }

  async function liked({ offset = 0, limit = 50 }) {
    const r = await api.library.getTracks({ offset, limit });
    return { items: (r.items || []).filter((t) => t.type === "track").map(fromItem), total: r.totalLength || 0 };
  }

  async function playlists() {
    const root = await api.rootlist.getContents();
    const out = [];
    const walk = (node) => {
      for (const it of node.items || []) {
        if (it.type === "folder") walk(it);
        else if (it.type === "playlist")
          out.push({ uri: it.uri, name: it.name, image: pickImage(it.images), count: it.totalLength || 0, owner: (it.owner && it.owner.displayName) || null });
      }
    };
    walk(root);
    return out;
  }

  async function playlist({ uri, offset = 0, limit = 100 }) {
    const r = await api.playlist.getContents(uri, { offset, limit });
    return { items: (r.items || []).filter((t) => t.type === "track").map(fromItem), total: r.totalLength || 0 };
  }

  // ---------- playback ----------

  // The one track coff-fi asked for. Spotify's own context/autoplay is never allowed to move
  // past it: when it ends coff-fi's queue decides what's next.
  let target = null; // { uri, seen, pending: {start} | null }
  let last = "";
  let lastSent = 0;
  let lastAd = false;

  const isAd = (s) =>
    !!(s && (s.adBreakContext || (s.item && (s.item.type === "ad" || String(s.item.uri || "").startsWith("spotify:ad:")))));
  const matches = (s, uri) =>
    !!(s && s.item && (s.item.uri === uri || (s.item.metadata && s.item.metadata.requested_uri === uri)));
  const posOf = (s) => (s.positionAsOfTimestamp + (s.isPaused ? 0 : Date.now() - s.timestamp)) / 1000;

  async function startTarget(start) {
    const uri = target.uri;
    target.pending = null;
    target.seen = false;
    target.t0 = Date.now();
    // Repeat must be off so Spotify never loops our one track. Setting it is a server round trip,
    // so only when needed and without waiting for it before starting playback.
    try {
      const cur = api.player.getState();
      if (api.player.setRepeat && (!cur || cur.repeat !== 0)) Promise.resolve(api.player.setRepeat(0)).catch(() => {});
    } catch (e) {}
    await api.player.play({ uri }, {});
    if (start > 0.5) {
      // Seek once the new track is actually loaded.
      for (let i = 0; i < 20; i++) {
        await new Promise((r) => setTimeout(r, 150));
        if (target && target.uri === uri && matches(api.player.getState(), uri)) break;
      }
      if (target && target.uri === uri) await api.player.seekTo(Math.round(start * 1000));
    }
  }

  async function play({ uri, start = 0, play = true }) {
    target = { uri, seen: false, pending: null };
    if (!play) {
      // Loaded paused (e.g. session restore): start only when resumed.
      target.pending = { start };
      const s = api.player.getState();
      if (s && !s.isPaused) await api.player.pause();
      return;
    }
    await startTarget(start);
  }

  async function resume() {
    if (target && target.pending) return startTarget(target.pending.start);
    return api.player.resume();
  }

  async function seek({ position }) {
    if (target && target.pending) {
      target.pending.start = position;
      return;
    }
    return api.player.seekTo(Math.round(position * 1000));
  }

  function poll() {
    let s;
    try {
      s = api.player.getState();
    } catch (e) {
      return;
    }
    if (!s) return;
    const ad = isAd(s);
    if (target && !target.pending && !ad) {
      if (matches(s, target.uri)) {
        if (target.t0 && !s.isPaused && !s.isBuffering) {
          send("timing", { uri: target.uri, startMs: Date.now() - target.t0 });
          target.t0 = 0;
        }
        target.seen = true;
        // Paused at the very end (no autoplay): finished.
        if (s.isPaused && s.duration > 0 && posOf(s) * 1000 >= s.duration - 1200) return ended();
      } else if (target.seen && s.item) {
        // Spotify moved on by itself (autoplay / context): the track finished.
        return ended();
      }
    }
    const state = {
      uri: target ? target.uri : (s.item && s.item.uri) || null,
      playing: !s.isPaused,
      position: target && matches(s, target.uri) ? posOf(s) : 0,
      duration: (s.duration || 0) / 1000,
      ad,
      ours: !!(target && (matches(s, target.uri) || ad)),
    };
    if (ad !== lastAd) {
      lastAd = ad;
      try {
        window.__coffiAdblock && window.__coffiAdblock.onAd(ad);
      } catch (e) {}
    }
    const sig = [state.uri, state.playing, state.ad, state.ours].join("|");
    const now = Date.now();
    if (sig !== last || (state.playing && now - lastSent > 2000)) {
      last = sig;
      lastSent = now;
      send("state", state);
    }
  }

  function ended() {
    const uri = target.uri;
    target = null;
    api.player.pause().catch(() => {});
    send("ended", { uri });
  }

  // ---------- command dispatch ----------

  const OPS = {
    play,
    pause: () => {
      if (target && target.pending) return;
      return api.player.pause();
    },
    resume,
    seek,
    volume: ({ volume }) => api.playback.setVolume(Math.max(0, Math.min(1, volume))),
    search,
    searchAll,
    album,
    artist,
    liked,
    playlists,
    playlist,
    status: () => ({ loggedIn: !!(platform && platform.username) }),
    adblock: (opts) => {
      if (!window.__coffiAdblock) throw new Error("adblock.js isn't loaded");
      const r = window.__coffiAdblock.start(platform, resolve, send, opts);
      // An ad already playing when blocking starts is silenced right away.
      if (lastAd) window.__coffiAdblock.onAd(true);
      return r;
    },
  };

  window.__coffi = {
    cmd(msg) {
      const { id, op, args } = msg || {};
      const reply = (ok, data) => {
        if (id != null) send("reply", { id, ok, data });
      };
      if (!platform && !init()) return reply(false, "Spotify isn't ready yet");
      const fn = OPS[op];
      if (!fn) return reply(false, "unknown op " + op);
      Promise.resolve()
        .then(() => fn(args || {}))
        .then((d) => reply(true, d === undefined ? null : d))
        .catch((e) => reply(false, String((e && e.message) || e)));
    },
  };

  // Wait for the app to mount; logged-out sessions stay on the login prompt and report that.
  let tries = 0;
  const boot = setInterval(() => {
    if (init()) return clearInterval(boot);
    if (++tries === 40) send("ready", { loggedIn: false, version: null });
  }, 500);
})();
