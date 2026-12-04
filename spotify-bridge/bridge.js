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
    return (sorted[0] || withW[0] || {}).url || null;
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
