<script lang="ts">
  import { getVersion } from "@tauri-apps/api/app";
  import { open } from "@tauri-apps/plugin-dialog";
  import { fade, fly, scale } from "svelte/transition";
  import { api } from "../../lib/ipc";
  import { remote } from "../../lib/remote.svelte";
  import { conf, saveSettings, setSource, sp, toast, ui } from "../../lib/state.svelte";
  import Icon from "../Icon.svelte";
  import VSlider from "./VSlider.svelte";

  type Tab = "eq" | "library" | "playback" | "integrations" | "navidrome" | "spotify" | "devices";
  /** iOS: full-screen sheet, native Files picker, AirPlay instead of output devices, no Discord. */
  const ios = ui.platform === "ios";
  const sheet = (node: Element) => (ios ? fly(node, { y: 700, duration: 360, opacity: 1 }) : scale(node, { start: 0.96, duration: 260 }));
  let tab = $state<Tab>((ui.settingsTab as Tab) ?? "eq");
  ui.settingsTab = null;
  let ndBusy = $state(false);
  let ndStatus = $state<{ ok: boolean; text: string } | null>(null);
  let devices = $state<string[]>([]);
  let lfUser = $state("");
  let lfPass = $state("");
  let lfBusy = $state(false);
  let version = $state("");
  // "0.8.0" → "v0.8"; a patch number only shows when it isn't zero.
  getVersion().then((v) => (version = `v${v.replace(/\.0$/, "")}`));

  const s = $derived(conf.s!);
  const FREQS = ["31", "62", "125", "250", "500", "1k", "2k", "4k", "8k", "16k"];
  const PRESETS: Record<string, number[]> = {
    Flat: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
    "Bass Boost": [6, 5, 4, 2, 0, 0, 0, 0, 0, 0],
    Warm: [3, 3, 2, 1, 0, -1, -1, 0, 1, 1],
    "Lo-fi": [4, 3, 1, 0, -1, -2, -3, -4, -6, -8],
    Vocal: [-2, -2, -1, 1, 3, 4, 3, 1, 0, -1],
    Acoustic: [3, 3, 2, 1, 1, 1, 2, 3, 2, 1],
    Classical: [4, 3, 2, 1, -1, -1, 0, 2, 3, 4],
    Rock: [5, 3, -1, -2, -1, 2, 4, 5, 5, 5],
    Treble: [0, 0, 0, 0, 0, 1, 2, 4, 5, 6],
  };

  $effect(() => {
    if (tab === "playback" && !ios) api.listDevices().then((d) => (devices = d));
  });
  // Opening the Spotify tab starts the web player, so its sign-in status is real.
  $effect(() => {
    if (tab === "spotify") api.spotifyConnect().catch(() => {});
  });

  // The Spotify ad blocker is off and hidden. Typing the Konami code on the Spotify tab reveals
  // its switch (remembered on this computer). It also shows if it's already on.
  const KONAMI = ["ArrowUp", "ArrowUp", "ArrowDown", "ArrowDown", "ArrowLeft", "ArrowRight", "ArrowLeft", "ArrowRight", "b", "a"];
  const UNLOCK_KEY = "spAdblockUnlocked";
  let konami = 0;
  let adblockUnlocked = $state(
    (() => {
      try {
        return localStorage.getItem(UNLOCK_KEY) === "1";
      } catch {
        return false;
      }
    })(),
  );
  const showAdblock = $derived(adblockUnlocked || !!s.spotify_adblock);

  function konamiKey(e: KeyboardEvent) {
    if (tab !== "spotify" || adblockUnlocked) return;
    if ((e.target as Element | null)?.closest?.("input, textarea, select")) return;
    const k = e.key.length === 1 ? e.key.toLowerCase() : e.key;
    konami = k === KONAMI[konami] ? konami + 1 : k === KONAMI[0] ? 1 : 0;
    if (konami < KONAMI.length) return;
    konami = 0;
    adblockUnlocked = true;
    try {
      localStorage.setItem(UNLOCK_KEY, "1");
    } catch {}
    toast("Unlocked: Spotify ad blocker");
  }

  // The selected preset keeps its name while you tweak; `modified` tells you the
  // curve no longer matches it. Built-ins only define bands, customs add preamp.
  const mine = $derived(s.eq_presets.find((p) => p.name === s.eq.preset));
  const builtin = $derived(PRESETS[s.eq.preset]);
  const modified = $derived(
    mine ? mine.preamp !== s.eq.preamp || mine.bands.some((b, i) => b !== s.eq.bands[i]) : builtin ? builtin.some((b, i) => b !== s.eq.bands[i]) : true,
  );
  let naming = $state<"new" | "rename" | null>(null);
  let draft = $state("");

  function setBand(i: number, v: number) {
    s.eq.bands[i] = v;
    s.eq.enabled = true;
    saveSettings();
  }

  function preset(name: string) {
    const c = s.eq_presets.find((p) => p.name === name);
    if (c) {
      s.eq.bands = [...c.bands];
      s.eq.preamp = c.preamp;
    } else if (PRESETS[name]) {
      s.eq.bands = [...PRESETS[name]];
    } else return;
    s.eq.preset = name;
    s.eq.enabled = true;
    naming = null;
    saveSettings(0);
  }

  function startNaming(kind: "new" | "rename") {
    naming = naming === kind ? null : kind;
    draft = kind === "rename" ? s.eq.preset : "";
  }

  /** Saving over a custom preset overwrites it; anything else asks for a new name. */
  function savePreset() {
    if (mine) {
      mine.bands = [...s.eq.bands];
      mine.preamp = s.eq.preamp;
      saveSettings(0);
      toast(`Saved “${mine.name}”`);
    } else startNaming("new");
  }

  function commitName() {
    const n = draft.trim();
    const taken = (x: string) => x.toLowerCase() === n.toLowerCase();
    if (!n) return;
    if (Object.keys(PRESETS).some(taken) || s.eq_presets.some((p) => p !== (naming === "rename" ? mine : null) && taken(p.name))) {
      toast(`A preset called “${n}” already exists`);
      return;
    }
    if (naming === "rename" && mine) mine.name = n;
    else s.eq_presets = [...s.eq_presets, { name: n, preamp: s.eq.preamp, bands: [...s.eq.bands] }];
    s.eq.preset = n;
    naming = null;
    saveSettings(0);
    toast(`Saved “${n}”`);
  }

  function deletePreset() {
    if (!mine) return;
    const n = mine.name;
    s.eq_presets = s.eq_presets.filter((p) => p !== mine);
    s.eq.preset = "Flat";
    s.eq.bands = [...PRESETS.Flat];
    s.eq.preamp = 0;
    naming = null;
    saveSettings(0);
    toast(`Deleted “${n}”`);
  }

  async function addFolder(list: "roots" | "excluded") {
    if (ios) {
      // The Files app picker; the chosen folder comes back through the native layer.
      api.nativeRequest(list === "roots" ? "pick_folder" : "pick_exclude").catch((e) => toast(String(e)));
      return;
    }
    const dir = await open({ directory: true, multiple: false, title: list === "roots" ? "Choose a music folder" : "Choose a folder to exclude" });
    if (typeof dir === "string" && !s[list].includes(dir)) {
      s[list] = [...s[list], dir];
      saveSettings(0);
    }
  }

  function removeFolder(list: "roots" | "excluded", dir: string) {
    s[list] = s[list].filter((d) => d !== dir);
    saveSettings(0);
  }

  async function lastfmLogin() {
    lfBusy = true;
    try {
      await api.lastfmLogin(lfUser, lfPass);
      conf.s = await api.getSettings();
      lfPass = "";
      toast("Connected to Last.fm");
    } catch (e) {
      toast(String(e));
    }
    lfBusy = false;
  }

  async function testNavidrome() {
    ndBusy = true;
    ndStatus = null;
    try {
      ndStatus = { ok: true, text: `Connected: ${await api.navidromeTest($state.snapshot(s.navidrome))}` };
    } catch (e) {
      ndStatus = { ok: false, text: String(e) };
    }
    ndBusy = false;
  }

  function close() {
    ui.settingsOpen = false;
  }
</script>

<svelte:window
  onkeydown={(e) => {
    if (e.key === "Escape" && !ui.menu) close();
    else konamiKey(e);
  }}
/>

<div class="scrim" transition:fade={{ duration: 200 }} role="presentation" onclick={close}></div>
<div class="dialog glass" class:ios transition:sheet role="dialog" aria-label="Settings">
  {#if ios}
    <div class="ihead">
      <h2>Settings</h2>
      <button class="done" onclick={close}>Done</button>
    </div>
  {/if}
  <nav>
    <h2>Settings</h2>
    {#each [["eq", "Equalizer"], ["library", "Library"], ["playback", "Playback"], ["integrations", "Integrations"], ["navidrome", "Navidrome"], ...(ios ? [] : [["spotify", "Spotify"]]), ["devices", "Devices"]] as [id, label] (id)}
      <button class:on={tab === id} onclick={() => (tab = id as Tab)}>{label}</button>
    {/each}
    {#if version}<span class="version">Coff-fi {version}</span>{/if}
  </nav>

  <section>
    {#if !ios}<button class="icon-btn x" title="Close" onclick={close}><Icon name="close" /></button>{/if}
    {#if s}
      {#if tab === "eq"}
        <h3>Equalizer</h3>
        <div class="line">
          <label class="switch"><input type="checkbox" bind:checked={s.eq.enabled} onchange={() => saveSettings(0)} /><span></span> Enabled</label>
          <div class="presets">
            <select value={builtin || mine ? s.eq.preset : ""} onchange={(e) => preset(e.currentTarget.value)}>
              {#if !builtin && !mine}<option value="" disabled>Custom</option>{/if}
              <optgroup label="Built-in">
                {#each Object.keys(PRESETS) as p (p)}<option value={p}>{p}</option>{/each}
              </optgroup>
              {#if s.eq_presets.length}
                <optgroup label="My presets">
                  {#each s.eq_presets as p (p.name)}<option value={p.name}>{p.name}</option>{/each}
                </optgroup>
              {/if}
            </select>
            {#if modified && (builtin || mine)}<span class="mod">Modified</span>{/if}
            <button class="icon-btn" title={mine ? `Save changes to “${mine.name}”` : "Save as a new preset"} disabled={!modified} onclick={savePreset}><Icon name="save" size={16} /></button>
            {#if mine}
              <button class="icon-btn" class:on={naming === "new"} title="Save as a new preset" onclick={() => startNaming("new")}><Icon name="plus" size={16} /></button>
              <button class="icon-btn" class:on={naming === "rename"} title="Rename preset" onclick={() => startNaming("rename")}><Icon name="pencil" size={15} /></button>
              <button class="icon-btn" title="Delete preset" onclick={deletePreset}><Icon name="trash" size={15} /></button>
            {/if}
          </div>
        </div>
        {#if naming}
          <form class="name-form" onsubmit={(e) => (e.preventDefault(), commitName())}>
            <!-- svelte-ignore a11y_autofocus -->
            <input class="text" placeholder={naming === "rename" ? "New name" : "Name this preset"} maxlength="40" bind:value={draft} autofocus onkeydown={(e) => e.key === "Escape" && (e.stopPropagation(), (naming = null))} />
            <button class="pill-btn" type="submit" disabled={!draft.trim()}>{naming === "rename" ? "Rename" : "Save"}</button>
            <button class="pill-btn ghost" type="button" onclick={() => (naming = null)}>Cancel</button>
          </form>
        {/if}
        <div class="eq" class:off={!s.eq.enabled}>
          <VSlider
            label="Pre"
            value={s.eq.preamp}
            onchange={(v) => {
              s.eq.preamp = v;
              saveSettings();
            }}
          />
          <span class="eq-sep"></span>
          {#each FREQS as f, i (f)}
            <VSlider label={f} value={s.eq.bands[i]} onchange={(v) => setBand(i, v)} />
          {/each}
        </div>
        <p class="help">Drag a band to shape the sound{ios ? "" : "; double-click resets it"}. Changes apply instantly. Save a curve to keep it as your own preset.</p>
      {:else if tab === "library"}
        <h3>Music folders</h3>
        <ul class="dirs">
          {#each s.roots as d (d)}
            <li><Icon name="folder" size={15} /><span class="ellipsis">{d}</span><button class="icon-btn" title="Remove" onclick={() => removeFolder("roots", d)}><Icon name="close" size={14} /></button></li>
          {/each}
        </ul>
        <button class="pill-btn ghost" onclick={() => addFolder("roots")}><Icon name="plus" size={15} /> Add folder</button>

        <h3>Excluded folders</h3>
        <ul class="dirs">
          {#each s.excluded as d (d)}
            <li><Icon name="folder" size={15} /><span class="ellipsis">{d}</span><button class="icon-btn" title="Remove" onclick={() => removeFolder("excluded", d)}><Icon name="close" size={14} /></button></li>
          {:else}
            <li class="none">None</li>
          {/each}
        </ul>
        <button class="pill-btn ghost" onclick={() => addFolder("excluded")}><Icon name="plus" size={15} /> Exclude folder</button>

        <h3>Scanning</h3>
        {#if ios}
          <p class="help">Coff-fi rescans whenever you open the app. Copy music into Files › On My iPhone › Coff-fi › Music, or add any folder from Files.</p>
        {:else}
          <label class="switch"><input type="checkbox" bind:checked={s.watch} onchange={() => saveSettings(0)} /><span></span> Watch folders for changes</label>
        {/if}
        <div class="line">
          <button class="pill-btn" disabled={ui.scanning} onclick={() => api.rescan()}><Icon name="refresh" size={15} /> {ui.scanning ? "Scanning…" : "Rescan now"}</button>
        </div>
      {:else if tab === "playback"}
        <h3>Output</h3>
        {#if ios}
          <button class="pill-btn ghost" onclick={() => api.nativeRequest("airplay").catch((e) => toast(String(e)))}><Icon name="airplay" size={16} /> AirPlay & audio output</button>
        {:else}
        <select
          value={s.output_device ?? ""}
          onchange={(e) => {
            s.output_device = e.currentTarget.value || null;
            saveSettings(0);
          }}
        >
          <option value="">System default</option>
          {#each devices as d (d)}<option value={d}>{d}</option>{/each}
        </select>
        {/if}

        <h3>Transitions</h3>
        <label class="switch"><input type="checkbox" bind:checked={s.gapless} onchange={() => saveSettings(0)} /><span></span> Gapless playback</label>
        <div class="range">
          <span>Crossfade</span>
          <input type="range" min="0" max="12" step="0.5" bind:value={s.crossfade} oninput={() => saveSettings(300)} />
          <span class="v">{s.crossfade ? `${s.crossfade}s` : "Off"}</span>
        </div>

        <h3>Volume normalization</h3>
        <div class="seg">
          {#each [["off", "Off"], ["track", "Track"], ["album", "Album"]] as [v, l] (v)}
            <button class:on={s.replaygain === v} onclick={() => ((s.replaygain = v as typeof s.replaygain), saveSettings(0))}>{l}</button>
          {/each}
        </div>
        <div class="range">
          <span>Preamp</span>
          <input type="range" min="-12" max="12" step="0.5" bind:value={s.rg_preamp} oninput={() => saveSettings(300)} />
          <span class="v">{s.rg_preamp > 0 ? "+" : ""}{s.rg_preamp} dB</span>
        </div>
        <p class="help">Uses ReplayGain tags in your files.</p>

        <h3>Speed</h3>
        <div class="range">
          <span>Speed</span>
          <input type="range" min="0.5" max="2" step="0.05" bind:value={s.speed} oninput={() => saveSettings(400)} />
          <span class="v">{s.speed.toFixed(2)}×</span>
        </div>
        <p class="help">Vinyl-style: pitch follows speed, like a turntable.</p>

        {#if ios}
          <h3>Nightstand mode</h3>
          <label class="switch"><input type="checkbox" bind:checked={s.nightstand} onchange={() => saveSettings(0)} /><span></span> Turn Now Playing sideways for full-screen lyrics</label>
          <label class="switch" class:dim={!s.nightstand}><input type="checkbox" bind:checked={s.nightstand_awake} disabled={!s.nightstand} onchange={() => saveSettings(0)} /><span></span> Keep the screen awake in Nightstand mode</label>
          <p class="help">
            With Now Playing open, rotate your iPhone sideways to get the full-screen player with synced lyrics, like Coff-fi's desktop full screen.
            Rotate back to return. Portrait Orientation Lock in Control Center stops the rotation.
          </p>
          <h3>TV</h3>
          <label class="switch"><input type="checkbox" bind:checked={s.tv_display} onchange={() => saveSettings(0)} /><span></span> Show Now Playing on the TV while Screen Mirroring</label>
          <p class="help">
            Mirror to an Apple TV from Control Center → Screen Mirroring and the TV shows the full-screen player with artwork and synced
            lyrics, while your iPhone keeps the controls. Sound goes to the TV too. Turn this off to mirror the iPhone screen instead.
          </p>
        {/if}
      {:else if tab === "integrations"}
        <h3>System media controls</h3>
        <label class="switch"><input type="checkbox" bind:checked={s.media_controls} onchange={() => saveSettings(0)} /><span></span> {ios ? "Lock Screen, Control Center & Dynamic Island" : "Media keys & now-playing widget"}</label>

        {#if !ios}
        <h3>Discord Rich Presence</h3>
        <label class="switch"><input type="checkbox" bind:checked={s.discord.enabled} onchange={() => saveSettings(0)} /><span></span> Show what I'm listening to</label>
        <p class="help">Shows the song you're playing on your Discord profile while the Discord app is open.</p>
        {/if}

        <h3>Last.fm scrobbling</h3>
        <label class="switch"><input type="checkbox" bind:checked={s.lastfm.enabled} onchange={() => saveSettings(0)} /><span></span> Scrobble plays</label>
        <div class="grid2">
          <input class="text" placeholder="API key" bind:value={s.lastfm.api_key} onchange={() => saveSettings(0)} />
          <input class="text" placeholder="API secret" type="password" bind:value={s.lastfm.api_secret} onchange={() => saveSettings(0)} />
          <input class="text" placeholder="Username" bind:value={lfUser} />
          <input class="text" placeholder="Password" type="password" bind:value={lfPass} />
        </div>
        <div class="line">
          <button class="pill-btn" disabled={lfBusy || !lfUser || !lfPass || !s.lastfm.api_key} onclick={lastfmLogin}>{lfBusy ? "Connecting…" : "Connect"}</button>
          {#if s.lastfm.session_key}<span class="ok">Connected as {s.lastfm.username}</span>{/if}
        </div>
        <p class="help">Get an API key at last.fm/api/account/create. Your password is only used once to get a session.</p>
      {:else if tab === "devices"}
        <h3>Control from other devices</h3>
        <label class="switch"><input type="checkbox" bind:checked={s.remote.allow} onchange={() => saveSettings(0)} /><span></span> Let other devices on this Wi-Fi control playback here</label>
        <p class="help">
          Coff-fi on your other {ios ? "devices" : "Mac or iPhone"} can then see this one under “Play on” and play, pause, skip, browse this library and change the queue.
          {#if ios}An iPhone can only be controlled while Coff-fi is open or playing.{/if}
        </p>
        <h3>Device name</h3>
        <input class="text" placeholder={remote.name || "Name shown to other devices"} bind:value={s.remote.name} onchange={() => saveSettings(0)} />
        <p class="help">What other devices call this one. Leave empty to use the {ios ? "iPhone's" : "computer's"} name.</p>
        {#if s.remote.allow}
          <h3>Controlling this device now</h3>
          {#if remote.controllers.length}
            {#each remote.controllers as name, i (i)}<p class="ok">{name}</p>{/each}
          {:else}
            <p class="help">No one.</p>
          {/if}
        {/if}
      {:else if tab === "spotify"}
        <h3>Spotify web player</h3>
        <p class="line">
          {#if sp.ready}<span class="ok">Signed in — Spotify is ready</span>
          {:else}<span class="bad">Not connected — open the Spotify window and sign in</span>{/if}
        </p>
        <div class="line">
          <button class="pill-btn" onclick={() => api.spotifyShow().catch((e) => toast(String(e)))}>Show Spotify window</button>
          <button
            class="pill-btn ghost"
            onclick={() => {
              if (confirm("Sign out of Spotify in Coff-fi? This clears the Spotify window's cookies and storage.")) api.spotifyReset().catch((e) => toast(String(e)));
            }}>Sign out / reset</button
          >
        </div>
        {#if showAdblock}
          <div in:fade={{ duration: 300 }}>
            <h3>Ads</h3>
            <label class="switch"><input type="checkbox" bind:checked={s.spotify_adblock} onchange={() => saveSettings(0)} /><span></span> Block Spotify ads</label>
            <p class="help">
              Skips the ads Spotify inserts on free accounts and hides upgrade prompts. If an ad still gets through it's muted and shows
              as “Ad” in the player. Using this breaks Spotify's terms and could get the account banned. Turning it off reloads the
              Spotify player.
            </p>
          </div>
        {/if}
        <h3>About</h3>
        <p class="help">
          Coff-fi plays Spotify through Spotify's own web player, running in a hidden window with its own audio. Spotify songs join your
          normal queue next to local and Navidrome songs; play, pause, seek, skip and volume all work from here. The equalizer, ReplayGain and crossfade only apply to local and Navidrome songs.
          Closing the Spotify window just hides it.
        </p>
      {:else if tab === "navidrome"}
        <h3>Server</h3>
        <input class="text" placeholder="Server address, e.g. https://music.example.com" bind:value={s.navidrome.url} onchange={() => saveSettings(0)} />
        <div class="grid2">
          <input class="text" placeholder="Username" autocomplete="off" bind:value={s.navidrome.username} onchange={() => saveSettings(0)} />
          <input class="text" placeholder="Password" type="password" autocomplete="off" bind:value={s.navidrome.password} onchange={() => saveSettings(0)} />
        </div>
        <div class="line">
          <button class="pill-btn ghost" disabled={ndBusy || !s.navidrome.url || !s.navidrome.username} onclick={testNavidrome}>{ndBusy ? "Testing…" : "Test connection"}</button>
          {#if ndStatus}<span class:ok={ndStatus.ok} class:bad={!ndStatus.ok}>{ndStatus.text}</span>{/if}
        </div>

        <h3>Navidrome mode</h3>
        <label class="switch">
          <input type="checkbox" checked={s.navidrome.active} disabled={ui.switching} onchange={(e) => {
            const want = e.currentTarget.checked;
            e.currentTarget.checked = s.navidrome.active;
            setSource(want);
          }} /><span></span>
          {ui.switching ? "Connecting…" : "Browse and play from the server"}
        </label>
        {#if s.navidrome.active}
          <div class="line">
            <button class="pill-btn" disabled={ui.scanning} onclick={() => api.rescan()}><Icon name="refresh" size={15} /> {ui.scanning ? "Syncing…" : "Sync library now"}</button>
          </div>
        {/if}
        {#if ios}
        <p class="help">
          Also switchable from the Local / Navidrome button on Home. The server's library is mirrored on your iPhone so browsing stays instant; songs
          stream in their original quality, and the current song plus the next 8 in your queue are kept downloaded so playback survives a patchy
          connection. Play counts, stars and scrobbles sync with the server. The password is stored on this iPhone in the app's settings.
        </p>
        {#if version}<p class="help">Coff-fi {version}</p>{/if}
        {:else}
        <p class="help">
          Also switchable from the top-right toggle. The server's library is mirrored locally so browsing stays instant; songs stream in their
          original quality. Play counts, stars and scrobbles sync with the server. The password is stored on this computer in the app's settings.
        </p>
        {/if}
      {/if}
    {/if}
  </section>
</div>

<style>
  .scrim {
    position: fixed;
    inset: 0;
    z-index: 80;
    background: rgba(10, 6, 3, 0.35);
  }
  .dialog {
    position: fixed;
    z-index: 81;
    left: 50%;
    top: 50%;
    translate: -50% -50%;
    width: min(860px, calc(100vw - 48px));
    height: min(600px, calc(100vh - 80px));
    display: grid;
    grid-template-columns: 200px 1fr;
    border-radius: 26px;
    background: var(--glass-strong);
    overflow: hidden;
  }
  nav {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 26px 14px;
    border-right: 1px solid var(--rule);
  }
  nav h2 {
    font-size: 30px;
    padding: 0 10px 14px;
  }
  nav button {
    text-align: left;
    padding: 9px 12px;
    border-radius: 10px;
    color: var(--text-2);
    font-weight: 550;
  }
  nav button:hover {
    background: var(--hover);
  }
  .version {
    margin-top: auto;
    padding: 0 12px;
    font-size: 12px;
    color: var(--text-3);
  }
  nav button.on {
    background: var(--active);
    color: var(--text);
  }
  section {
    position: relative;
    padding: 26px 30px 30px;
    overflow-y: auto;
  }
  .x {
    position: absolute;
    top: 18px;
    right: 18px;
  }
  h3 {
    font-size: 21px;
    margin: 22px 0 12px;
  }
  h3:first-of-type {
    margin-top: 4px;
  }
  .line {
    display: flex;
    align-items: center;
    gap: 16px;
    margin: 12px 0;
  }
  select,
  .text {
    height: 36px;
    padding: 0 12px;
    border-radius: 10px;
    border: 1px solid var(--glass-border);
    background: var(--hover);
    outline: none;
    min-width: 220px;
  }
  select option {
    background: var(--bg);
  }
  .presets {
    display: flex;
    align-items: center;
    gap: 2px;
  }
  .presets select {
    margin-right: 6px;
  }
  .mod {
    font-size: 12px;
    color: var(--text-3);
    margin-right: 6px;
  }
  .name-form {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 4px 0 8px;
  }
  .name-form .text {
    flex: 1;
    max-width: 280px;
  }
  .eq {
    display: flex;
    justify-content: space-between;
    align-items: flex-end;
    padding: 18px 8px 6px;
    transition: opacity 0.3s;
  }
  .eq.off {
    opacity: 0.45;
  }
  .eq-sep {
    width: 1px;
    align-self: stretch;
    background: var(--rule);
  }
  .help {
    font-size: 12.5px;
    color: var(--text-3);
    margin: 8px 0 0;
  }
  .dirs {
    list-style: none;
    padding: 0;
    margin: 0 0 10px;
  }
  .dirs li {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 4px 4px 4px 10px;
    border-radius: 10px;
    background: var(--hover);
    margin-bottom: 6px;
    color: var(--text-2);
  }
  .dirs li span {
    flex: 1;
    min-width: 0;
  }
  .dirs .none {
    background: none;
    color: var(--text-3);
    padding-left: 0;
  }
  .switch {
    display: flex;
    align-items: center;
    gap: 10px;
    cursor: pointer;
    margin: 8px 0;
  }
  .switch input {
    display: none;
  }
  .switch span {
    position: relative;
    width: 38px;
    height: 22px;
    border-radius: 999px;
    background: color-mix(in srgb, var(--text) 18%, transparent);
    transition: background-color 0.25s;
    flex: none;
  }
  .switch span::after {
    content: "";
    position: absolute;
    top: 3px;
    left: 3px;
    width: 16px;
    height: 16px;
    border-radius: 50%;
    background: #fff;
    box-shadow: 0 1px 3px rgba(0, 0, 0, 0.3);
    transition: transform 0.3s var(--spring);
  }
  .switch input:checked + span {
    background: var(--accent);
  }
  .switch input:checked + span::after {
    transform: translateX(16px);
  }
  .range {
    display: grid;
    grid-template-columns: 80px 1fr 70px;
    align-items: center;
    gap: 12px;
    margin: 10px 0;
    color: var(--text-2);
  }
  .range input {
    accent-color: var(--accent);
  }
  .range .v {
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  .seg {
    display: inline-flex;
    padding: 3px;
    border-radius: 999px;
    background: var(--hover);
  }
  .seg button {
    padding: 6px 16px;
    border-radius: 999px;
    color: var(--text-2);
  }
  .seg button.on {
    background: var(--accent);
    color: var(--accent-ink);
  }
  .switch.dim {
    opacity: 0.45;
  }
  /* ---------- iOS: full-screen sheet with scrolling tabs ---------- */
  .dialog.ios {
    left: 0;
    top: 0;
    translate: none;
    width: 100vw;
    height: 100%;
    border-radius: 0;
    border: 0;
    display: flex;
    flex-direction: column;
    padding-top: env(safe-area-inset-top);
    background: var(--bg);
    backdrop-filter: none;
  }
  .ihead {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 8px 18px 4px;
  }
  .ihead h2 {
    font-size: 32px;
  }
  .done {
    font-size: 17px;
    font-weight: 600;
    color: var(--accent-2);
  }
  :global([data-theme="light"]) .done {
    color: var(--accent);
  }
  .ios nav {
    flex: none;
    flex-direction: row;
    overflow-x: auto;
    padding: 8px 18px 12px;
    border-right: 0;
    border-bottom: 0.5px solid var(--rule);
    scrollbar-width: none;
  }
  .ios nav::-webkit-scrollbar {
    display: none;
  }
  .ios nav h2,
  .ios nav .version {
    display: none;
  }
  .ios nav button {
    flex: none;
    white-space: nowrap;
    padding: 8px 15px;
    border-radius: 18px;
    background: var(--hover);
  }
  .ios nav button.on {
    background: var(--accent);
    color: var(--accent-ink);
  }
  .ios section {
    flex: 1;
    padding: 6px 18px calc(env(safe-area-inset-bottom) + 30px);
    -webkit-overflow-scrolling: touch;
  }
  .ios .line {
    flex-wrap: wrap;
  }
  .ios .presets {
    flex-wrap: wrap;
  }
  .ios .eq {
    gap: 0;
    justify-content: space-between;
  }
  .ios .text,
  .ios select {
    height: 44px;
    font-size: 16px;
    width: 100%;
  }
  .ios .pill-btn {
    height: 42px;
  }
  .ios .grid2 {
    grid-template-columns: 1fr;
  }
  .ios .range input {
    min-width: 0;
  }
  .grid2 {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 10px;
    margin: 10px 0;
  }
  .grid2 .text {
    min-width: 0;
  }
  .bad {
    color: #d0675a;
  }
  .ok {
    color: var(--accent);
    font-size: 13px;
  }
  button:disabled {
    opacity: 0.5;
    cursor: default;
  }
</style>
