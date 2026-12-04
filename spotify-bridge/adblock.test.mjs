// Tests for adblock.js, run with `node --test spotify-bridge/`.
//
// The script runs in a small fake browser (window, XHR, WebSocket, media elements) and is fed
// state machines shaped like the web player's track-playback messages.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";

const SRC = readFileSync(new URL("./adblock.js", import.meta.url), "utf8");

function browser() {
  class XHR {
    open() {}
  }
  Object.defineProperty(XHR.prototype, "response", { configurable: true, get() { return this._r; } });
  Object.defineProperty(XHR.prototype, "responseText", { configurable: true, get() { return this._t; } });
  class WS {
    constructor() {
      this.listeners = [];
    }
    addEventListener(type, fn) {
      if (type === "message") this.listeners.push(fn);
    }
    removeEventListener() {}
    deliver(data) {
      const ev = new MessageEvent("message", { data });
      for (const l of this.listeners) l.call(this, ev);
    }
  }
  class Media {
    constructor() {
      this.volume = 0.7;
      this.muted = false;
    }
    play() {
      return Promise.resolve();
    }
  }
  const responses = [];
  const win = {
    XMLHttpRequest: XHR,
    WebSocket: WS,
    HTMLMediaElement: Media,
    MessageEvent,
    Blob,
    Response,
    URL,
    atob,
    btoa,
    document: { querySelectorAll: () => [], createElement: () => ({}), head: { appendChild() {} } },
    fetch: async () => responses.shift(),
    setTimeout: () => 0,
  };
  win.window = win;
  win.top = win;
  vm.createContext(win);
  vm.runInContext(SRC, win);
  const logs = [];
  const ab = win.__coffiAdblock;
  ab.start({}, () => null, (kind, data) => logs.push([kind, data]), {});
  return { win, ab, logs, responses };
}

/** A state machine: song 0 → ad → song 1, plus the refs a PUT response carries. */
function machine(adTrack) {
  return {
    state_machine: {
      tracks: [
        { content_type: "TRACK", metadata: { uri: "spotify:track:a" } },
        adTrack,
        { content_type: "TRACK", metadata: { uri: "spotify:track:b" } },
      ],
      states: [
        { track: 0, transitions: { advance: { state_index: 1 }, skip_next: { state_index: 1 } } },
        { track: 1, ad_break_context: {}, transitions: { advance: { state_index: 2 } } },
        { track: 2, transitions: { skip_prev: { state_index: 1 } } },
      ],
    },
    updated_state_ref: { state_index: 1 },
  };
}

const AD = { content_type: "AD", metadata: { uri: "spotify:ad:123" } };
const INTERRUPTION = { metadata: { uri: "spotify:interruption:9" }, manifest: { file_urls_mp3: [] } };

for (const [name, ad] of [["ad", AD], ["interruption", INTERRUPTION]]) {
  test(`fetch: transitions jump over an ${name}`, async () => {
    const { win, responses } = browser();
    responses.push(new Response(JSON.stringify(machine(ad)), { headers: { "content-type": "application/json" } }));
    const res = await win.fetch(new URL("https://gew1-spclient.spotify.com/track-playback/v1/devices/x/state"));
    const out = await res.json();
    const st = out.state_machine.states;
    assert.equal(st[0].transitions.advance.state_index, 2);
    assert.equal(st[0].transitions.skip_next.state_index, 2);
    // The state right before the ad is where the player is told to go next.
    assert.equal(out.updated_state_ref.state_index, 2);
    // Going back from song 1 must not land on the ad either (no backward link past it).
    assert.equal(st[2].transitions.skip_prev, undefined);
  });
}

test("songs are never mistaken for ads", () => {
  const { ab } = browser();
  assert.equal(ab.isAdTrack({ content_type: "TRACK", metadata: { uri: "spotify:track:a" } }, { ad_break_context: {} }), false);
  assert.equal(ab.isAdTrack(AD), true);
  assert.equal(ab.isAdTrack(INTERRUPTION), true);
});

test("dealer: text frames with JSON payloads are rewritten", () => {
  const { win } = browser();
  const ws = new win.WebSocket();
  let got;
  ws.addEventListener("message", (ev) => (got = JSON.parse(ev.data)));
  ws.deliver(JSON.stringify({ uri: "hm://track-playback/v1/command", payloads: [{ type: "replace_state", ...machine(AD) }] }));
  assert.equal(got.payloads[0].state_machine.states[0].transitions.advance.state_index, 2);
});

test("dealer: Blob frames are rewritten and keep their order", async () => {
  const { win } = browser();
  const ws = new win.WebSocket();
  const got = [];
  ws.addEventListener("message", (ev) => got.push(ev.data));
  ws.deliver(new Blob([JSON.stringify({ payloads: [machine(AD)] })]));
  ws.deliver("after");
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(got.length, 2);
  assert.equal(JSON.parse(got[0]).payloads[0].state_machine.states[0].transitions.advance.state_index, 2);
  assert.equal(got[1], "after");
});

test("mute fallback uses volume and restores it, never leaving `muted` set", () => {
  const { win, ab } = browser();
  const el = new win.HTMLMediaElement();
  el.play();
  ab.onAd(true);
  assert.equal(el.volume, 0);
  assert.equal(el.muted, false);
  ab.onAd(false);
  assert.equal(el.volume, 0.7);
});

test("unrelated XHR responses pass through, even on a reused request", () => {
  const { win } = browser();
  const x = new win.XMLHttpRequest();
  x.open("PUT", "https://spclient/track-playback/v1/devices/x/state");
  x.open("GET", "https://spclient/other");
  x._t = "plain";
  x.readyState = 4;
  assert.equal(x.responseText, "plain");
});

test("a playing ad is run to its end, then the element is put back to normal", () => {
  const { win, ab } = browser();
  const el = new win.HTMLMediaElement();
  el.paused = false;
  el.duration = 30;
  el.currentTime = 2;
  el.playbackRate = 1;
  el.play();
  ab.onAd(true);
  assert.ok(el.currentTime > 29);
  ab.onAd(false);
  assert.equal(el.playbackRate, 1);
  assert.equal(el.volume, 0.7);
});
