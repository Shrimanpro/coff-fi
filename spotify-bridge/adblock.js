// coff-fi ad blocker for the Spotify web player.
//
// Injected (before bridge.js) into the hidden open.spotify.com window at document start, so it can
// hook the network before Spotify's scripts run. The hooks pass everything through untouched until
// the bridge calls window.__coffiAdblock.start(...), which it does when the app's
// "Block Spotify ads" setting is on. Turning the setting off reloads the page.
//
// How web-player ads work: the server inserts ads as extra states in the
// track-playback *state machine* (tracks with `content_type: "AD"`, states with
// `ad_break_context`). The esperanto ad services that desktop blockers (adblockify) talk to exist
// in the web bundle but are dead there: their transport calls `window.executeEsperantoCall`,
// which only the desktop client provides.
//
// Verified against the web bundle: the Spicetify ad blockers' levers (AdManagers, slots, product
// state overrides, esperanto) are all dead on the web — the ad managers are only wired up when
// `isDesktop`, and ProductStateAPI on the web is GraphQL-backed (its setValues changes the real
// account: never call it). Audio ads come only from the server, as states in the JSON
// track-playback state machine (PUT .../track-playback/v1/devices/{id}/state over fetch/XHR, and
// `replace_state` commands over the dealer websocket, as text or Blob frames). Ads are
// `spotify:ad:` *and* `spotify:interruption:` items, played as MP3 through a media element
// that Spotify may recreate between tracks (copying `muted`, but not `volume`, from the old one).
//
// So, in order:
//   1. every state machine arriving over XHR, fetch or the dealer websocket is rewritten so its
//      transitions jump over ad states (states are kept, so indices stay valid),
//   2. if an ad still plays anyway, the bridge reports it and every media element is silenced
//      (volume 0, not `muted`, which would leak into the next song's element) until it's over,
//   3. remote-config flags hide the upgrade button and in-app messages,
//   4. CSS hides leftover ad / upsell UI (only visible when the window is shown).
// Every step fails on its own and only logs; a Spotify update breaks the step it touches, never
// playback.
(function () {
  "use strict";
  if (window.top !== window || window.__coffiAdblock) return;

  const FLAGS = {
    hideUpgradeCTA: true,
    enableInAppMessaging: false,
    enablePremiumUserForMiniPlayer: true,
  };
  const STATE_URL = /track-playback\//;
  const CSS = [
    '[data-testid="upgrade-button"]',
    'a[href*="spotify.com/premium"]',
    'a[href^="/premium"]',
    "#leaderboard-ad-element",
    '[data-testid="leaderboard-ad-element"]',
    '[data-testid="scroll-card-ad"]',
    '[data-testid="home-ad-card"]',
    '[data-testid="hpto"]',
    '[data-testid="billboard"]',
    '[data-testid="embedded-ad"]',
    '[data-testid="sponsored-playlist"]',
    '[data-testid="in-app-message"]',
    '[data-testid="context-item-info-ad-title"]',
    '[data-testid="context-item-info-ad-subtitle"]',
    '[data-testid="ad-countdown-timer"]',
    '[data-testid="signup-bar"]',
  ];

  let active = false;
  let log = () => {};
  const warn = (step, e) => log("error", "adblock: " + step + ": " + String((e && e.message) || e));
  const stats = { stripped: 0, muted: 0 };

  // ---------- 1. state machine rewriting ----------

  const TRANSITIONS = ["advance", "skip_next", "skip_prev", "show_next", "show_prev"];

  const AD_URI = /^spotify:(ad|interruption):/;
  const AD_MANIFEST = ["file_urls_mp3", "file_ids_mp3", "manifest_urls_audio_ad", "manifest_urls_video_ad"];

  /** Whether a state-machine track (with its state) is an ad. Exported for the tests. */
  function isAdTrack(tr, st) {
    if (!tr) return false;
    const type = tr.content_type;
    if (type === "AD") return true;
    const uri = String((tr.metadata && tr.metadata.uri) || tr.uri || "");
    if (AD_URI.test(uri)) return true;
    if (type === "TRACK" || type === "EPISODE") return false;
    const m = tr.manifest;
    if (m && AD_MANIFEST.some((k) => m[k] != null)) return true;
    return !!(st && st.ad_break_context);
  }

  /** Rewrites one state machine in place so nothing leads into an ad. Returns ad states skipped. */
  function stripStateMachine(sm, refs) {
    if (!sm || !Array.isArray(sm.states) || !Array.isArray(sm.tracks)) return 0;
    const isAd = (i) => {
      const st = sm.states[i];
      if (!st) return false;
      return isAdTrack(sm.tracks[st.track], st);
    };
    const ads = sm.states.map((_, i) => isAd(i));
    const count = ads.filter(Boolean).length;
    if (!count || count === sm.states.length) return 0;

    // Follows `kind` from an ad state to the first non-ad state. Forward kinds fall back to
    // `advance`; backward ones (`*_prev`) only follow backward links.
    const past = (i, kind) => {
      const seen = new Set();
      const backward = /_prev$/.test(kind);
      while (i != null && ads[i]) {
        if (seen.has(i)) return null;
        seen.add(i);
        const tr = sm.states[i].transitions || {};
        const next = tr[kind] || (backward ? null : tr.advance);
        i = next ? next.state_index : null;
      }
      return i;
    };

    sm.states.forEach((st, i) => {
      if (ads[i] || !st.transitions) return;
      for (const kind of TRANSITIONS) {
        const t = st.transitions[kind];
        if (!t || !ads[t.state_index]) continue;
        const to = past(t.state_index, kind);
        if (to == null) delete st.transitions[kind];
        else t.state_index = to;
      }
    });
    for (const ref of refs) {
      if (ref && ads[ref.state_index]) {
        const to = past(ref.state_index, "advance");
        if (to != null) ref.state_index = to;
      }
    }
    return count;
  }

  /** Finds every `{state_machine, state_ref…}` object inside a parsed message and rewrites it. */
  function stripAll(obj, depth = 0) {
    if (!obj || typeof obj !== "object" || depth > 10) return 0;
    let n = 0;
    if (obj.state_machine && typeof obj.state_machine === "object") {
      n += stripStateMachine(obj.state_machine, [obj.state_ref, obj.updated_state_ref]);
    }
    for (const k of Object.keys(obj)) {
      const v = obj[k];
      if (v && typeof v === "object" && k !== "state_machine") n += stripAll(v, depth + 1);
    }
    return n;
  }

  function counted(n, via) {
    if (!n) return;
    stats.stripped += n;
    log("adblock", { skipped_ad_states: n, via });
  }

  /** Text in, text out; unchanged text is returned as is. */
  function rewriteText(text, via) {
    if (!active || typeof text !== "string" || text.indexOf("state_machine") < 0) return text;
    try {
      const obj = JSON.parse(text);
      const n = rewriteObj(obj, via);
      return n ? JSON.stringify(obj) : text;
    } catch (e) {
      return text;
    }
  }

  /** Object in place; also descends into JSON-string payloads (dealer messages). */
  function rewriteObj(obj, via) {
    if (!active || !obj || typeof obj !== "object") return 0;
    let n = 0;
    try {
      n = stripAll(obj);
      if (Array.isArray(obj.payloads)) {
        obj.payloads = obj.payloads.map((p) => {
          // Objects were already handled by stripAll above; JSON strings are parsed here, and
          // base64-encoded JSON (PubSub-style payloads) is decoded first.
          if (typeof p !== "string") return p;
          let text = p;
          let b64 = false;
          if (p.indexOf("state_machine") < 0) {
            if (!/^[A-Za-z0-9+/=\s]{64,}$/.test(p)) return p;
            try {
              text = atob(p);
            } catch (e) {
              return p;
            }
            if (text.indexOf("state_machine") < 0) return p;
            b64 = true;
          }
          const q = JSON.parse(text);
          const m = stripAll(q);
          n += m;
          if (!m) return p;
          const out = JSON.stringify(q);
          return b64 ? btoa(out) : out;
        });
      }
    } catch (e) {
      warn("rewrite (" + via + ")", e);
    }
    counted(n, via);
    return n;
  }

  // XHR (the playback SDK's own transport).
  try {
    const P = XMLHttpRequest.prototype;
    const open = P.open;
    const respDesc = Object.getOwnPropertyDescriptor(P, "response");
    const textDesc = Object.getOwnPropertyDescriptor(P, "responseText");
    P.open = function (method, url) {
      try {
        // A reused request object must not keep the previous request's (cached) getters.
        if (Object.prototype.hasOwnProperty.call(this, "response")) delete this.response;
        if (Object.prototype.hasOwnProperty.call(this, "responseText")) delete this.responseText;
        if (STATE_URL.test(String(url))) {
          let done = false;
          let cached;
          const fix = (xhr) => {
            if (done) return cached;
            // Not blocking (yet): pass through without remembering, so a later read still can.
            if (!active) return respDesc.get.call(xhr);
            const type = xhr.responseType;
            let raw;
            if (type === "json") {
              raw = respDesc.get.call(xhr);
              rewriteObj(raw, "xhr");
              cached = raw;
            } else if (type === "" || type === "text") {
              cached = rewriteText(textDesc.get.call(xhr), "xhr");
            } else {
              cached = respDesc.get.call(xhr);
            }
            done = true;
            return cached;
          };
          Object.defineProperty(this, "response", {
            configurable: true,
            get() {
              return this.readyState === 4 ? fix(this) : respDesc.get.call(this);
            },
          });
          Object.defineProperty(this, "responseText", {
            configurable: true,
            get() {
              if (this.readyState !== 4) return textDesc.get.call(this);
              const r = fix(this);
              return typeof r === "string" ? r : textDesc.get.call(this);
            },
          });
        }
      } catch (e) {
        /* leave this request alone */
      }
      return open.apply(this, arguments);
    };
  } catch (e) {
    /* no XHR hook */
  }

  // fetch.
  try {
    const realFetch = window.fetch;
    window.fetch = function (input, init) {
      const p = realFetch.apply(this, arguments);
      let url = "";
      try {
        url = typeof input === "string" ? input : input instanceof URL ? input.href : (input && input.url) || "";
      } catch (e) {}
      if (!active || !STATE_URL.test(url)) return p;
      return p.then(async (res) => {
        try {
          const type = res.headers.get("content-type") || "";
          if (!/json/.test(type)) return res;
          const text = await res.clone().text();
          const out = rewriteText(text, "fetch");
          if (out === text) return res;
          return new Response(out, { status: res.status, statusText: res.statusText, headers: res.headers });
        } catch (e) {
          return res;
        }
      });
    };
  } catch (e) {
    /* no fetch hook */
  }

  // Dealer websocket: server-pushed commands (play / replace_state) carry state machines.
  try {
    const WS = WebSocket.prototype;
    const fixEvent = (ev) => {
      if (!active || typeof ev.data !== "string" || ev.data.indexOf("state_machine") < 0) return ev;
      const data = rewriteText(ev.data, "websocket");
      if (data === ev.data) return ev;
      return new MessageEvent("message", { data, origin: ev.origin, lastEventId: ev.lastEventId, ports: ev.ports });
    };
    // Binary (Blob) frames have to be read asynchronously. Each listener keeps a chain, so once a
    // Blob is pending every later frame waits behind it and the order never changes.
    const handlerFor = (call) => {
      let chain = null;
      return function (ev) {
        const self = this;
        const blob = active && typeof Blob !== "undefined" && ev.data instanceof Blob;
        if (!blob && !chain) return call(self, fixEvent(ev));
        const step = () => {
          if (!blob) return call(self, fixEvent(ev));
          return ev.data
            .text()
            .then((text) => {
              if (text.indexOf("state_machine") < 0) return call(self, ev);
              const data = rewriteText(text, "websocket-blob");
              if (data === text) return call(self, ev);
              return call(self, new MessageEvent("message", { data, origin: ev.origin, lastEventId: ev.lastEventId, ports: ev.ports }));
            })
            .catch(() => call(self, ev));
        };
        const run = (chain || Promise.resolve()).then(step, step);
        chain = run;
        run.finally(() => {
          if (chain === run) chain = null;
        });
      };
    };
    const wrapped = new WeakMap();
    const wrap = (fn) => {
      if (!fn || (typeof fn !== "function" && typeof fn.handleEvent !== "function")) return fn;
      if (!wrapped.has(fn)) {
        wrapped.set(
          fn,
          handlerFor((self, ev) => (typeof fn === "function" ? fn.call(self, ev) : fn.handleEvent(ev)))
        );
      }
      return wrapped.get(fn);
    };
    const add = WS.addEventListener;
    const remove = WS.removeEventListener;
    WS.addEventListener = function (type, fn, opts) {
      return add.call(this, type, type === "message" ? wrap(fn) : fn, opts);
    };
    WS.removeEventListener = function (type, fn, opts) {
      return remove.call(this, type, type === "message" && wrapped.has(fn) ? wrapped.get(fn) : fn, opts);
    };
    const desc = Object.getOwnPropertyDescriptor(WS, "onmessage");
    if (desc && desc.set) {
      Object.defineProperty(WS, "onmessage", {
        configurable: true,
        get() {
          return this.__coffiOnMessage || null;
        },
        set(fn) {
          this.__coffiOnMessage = fn;
          desc.set.call(this, wrap(fn));
        },
      });
    }
  } catch (e) {
    /* no websocket hook */
  }

  // ---------- 2. mute fallback ----------

  // Silenced through `volume`, never `muted`: Spotify copies `muted` from the ad's element into
  // the next song's new element, which then played silently (the "silent gap").
  //
  // Silence alone still leaves the ad's full length as a gap (the server sends ad-only state
  // machines, with no song to redirect to, once it notices the skipped break). So the ad is
  // also run to its end: seeked to its last moment, or played at the fastest rate WebKit allows
  // when its length isn't known yet. The player then moves on by itself, as after any ad.
  const media = new Set();
  const silenced = new Map(); // element -> volume before the ad
  let inAd = false;
  const fastForward = (el) => {
    try {
      if (el.paused) return;
      if (isFinite(el.duration) && el.duration > 1) {
        if (el.currentTime < el.duration - 0.5) {
          el.currentTime = el.duration - 0.3;
          stats.forwarded = (stats.forwarded || 0) + 1;
          log("adblock", { forwarded_ad: Math.round(el.duration) });
        }
      } else {
        el.playbackRate = 16;
        // Length known later: jump then.
        el.addEventListener("durationchange", () => inAd && fastForward(el), { once: true });
      }
    } catch (e) {
      warn("fast-forward", e);
    }
  };
  const silence = (el) => {
    if (silenced.has(el)) return;
    try {
      silenced.set(el, el.volume);
      el.volume = 0;
    } catch (e) {}
  };
  try {
    const play = HTMLMediaElement.prototype.play;
    HTMLMediaElement.prototype.play = function () {
      media.add(this);
      // An element that starts during an ad is the ad.
      if (active && inAd) {
        silence(this);
        const el = this;
        el.addEventListener("playing", () => inAd && fastForward(el), { once: true });
      }
      return play.apply(this, arguments);
    };
  } catch (e) {
    /* no media hook */
  }

  /** Called by the bridge whenever its ad detection flips. */
  function onAd(ad) {
    if (!active || ad === inAd) return;
    inAd = ad;
    if (ad) {
      document.querySelectorAll("audio, video").forEach((el) => media.add(el));
      for (const el of media) silence(el);
      for (const el of media) fastForward(el);
      stats.muted++;
      log("adblock", { muted_ad: true });
    } else {
      for (const [el, v] of silenced) {
        try {
          if (el.playbackRate !== 1) el.playbackRate = 1;
          if (el.volume === 0) el.volume = v;
          // Undo a `muted` that an earlier version (or Spotify's copy) left behind.
          if (el.muted) el.muted = false;
        } catch (e) {}
      }
      silenced.clear();
    }
  }

  // ---------- 3. remote-config flags ----------

  async function setFlags(resolve) {
    let rc = null;
    try {
      rc = resolve("RemoteConfigDebugAPI");
    } catch (e) {}
    if (!rc || typeof rc.getProperties !== "function") return warn("flags", "RemoteConfigDebugAPI not found");
    const props = (await rc.getProperties()) || [];
    for (const [name, value] of Object.entries(FLAGS)) {
      const ref = props.find((p) => p && p.name === name);
      if (!ref) continue;
      try {
        await rc.setOverride({ ref, value }, {});
      } catch (e) {
        warn("flag " + name, e);
      }
    }
  }

  // ---------- 4. CSS ----------

  function injectCss(platform) {
    const extra = [];
    try {
      const t = platform.getTranslations && platform.getTranslations();
      const tr = (k) => (t && typeof t[k] === "string" ? t[k] : null);
      const q = (s) => s.replace(/["\\]/g, "\\$&");
      const upgrade = tr("upgrade.tooltip.title");
      if (upgrade) extra.push('button[title="' + q(upgrade) + '"]', 'button[aria-label="' + q(upgrade) + '"]');
      const ad = tr("ad-formats.advertisement");
      if (ad) extra.push('section[aria-label="' + q(ad) + '"]');
    } catch (e) {}
    const el = document.createElement("style");
    el.className = "coffi-adblock";
    el.textContent = CSS.concat(extra).join(",\n") + " { display: none !important; }";
    (document.head || document.documentElement).appendChild(el);
  }

  // ---------- entry ----------

  function start(platform, resolve, send, options) {
    log = send || log;
    if (active) return { already: true, stats };
    active = true;
    try {
      injectCss(platform);
    } catch (e) {
      warn("css", e);
    }
    setFlags(resolve).catch((e) => warn("flags", e));
    setTimeout(() => setFlags(resolve).catch(() => {}), 3000);
    const report = { hooks: ["xhr", "fetch", "websocket", "mute"], options: options || {} };
    log("adblock", report);
    return report;
  }

  window.__coffiAdblock = { start, onAd, stats, isAdTrack };
})();
