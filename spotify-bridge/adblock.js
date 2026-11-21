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
// So, in order:
//   1. every state machine arriving over XHR, fetch or the dealer websocket is rewritten so its
//      transitions jump over ad states (states are kept, so indices stay valid),
//   2. if an ad still plays anyway, the bridge reports it and every media element is muted
//      until it's over,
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

  /** Rewrites one state machine in place so nothing leads into an ad. Returns ad states skipped. */
  function stripStateMachine(sm, refs) {
    if (!sm || !Array.isArray(sm.states) || !Array.isArray(sm.tracks)) return 0;
    const isAd = (i) => {
      const st = sm.states[i];
      if (!st) return false;
      const tr = sm.tracks[st.track];
      const type = tr && tr.content_type;
      return type === "AD" || (!!st.ad_break_context && type !== "TRACK" && type !== "EPISODE");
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
    if (!obj || typeof obj !== "object" || depth > 6) return 0;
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
          if (typeof p !== "string" || p.indexOf("state_machine") < 0) return p;
          const q = JSON.parse(p);
          const m = stripAll(q);
          n += m;
          return m ? JSON.stringify(q) : p;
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
        if (STATE_URL.test(String(url))) {
          let done = false;
          let cached;
          const fix = (xhr) => {
            if (done) return cached;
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
        url = typeof input === "string" ? input : (input && input.url) || "";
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
    const wrapped = new WeakMap();
    const wrap = (fn) => {
      if (typeof fn !== "function") return fn;
      if (!wrapped.has(fn)) wrapped.set(fn, function (ev) { return fn.call(this, fixEvent(ev)); });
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

  const media = new Set();
  const mutedByUs = new Set();
  try {
    const play = HTMLMediaElement.prototype.play;
    HTMLMediaElement.prototype.play = function () {
      media.add(this);
      return play.apply(this, arguments);
    };
  } catch (e) {
    /* no media hook */
  }

  /** Called by the bridge whenever its ad detection flips. */
  function onAd(ad) {
    if (!active) return;
    if (ad) {
      document.querySelectorAll("audio, video").forEach((el) => media.add(el));
      for (const el of media) {
        if (!el.muted) {
          el.muted = true;
          mutedByUs.add(el);
        }
      }
      stats.muted++;
      log("adblock", { muted_ad: true });
    } else {
      for (const el of mutedByUs) el.muted = false;
      mutedByUs.clear();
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

  window.__coffiAdblock = { start, onAd, stats };
})();
