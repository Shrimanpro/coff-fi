//! Spotify through the official web player.
//!
//! open.spotify.com runs in its own (normally hidden) webview window and plays its own
//! DRM-protected audio; coff-fi never sees that audio. An injected bridge script
//! (`spotify-bridge/bridge.js`) drives the player and reads search/library data through the web
//! player's internal APIs, and reports back through the `spotify_event` command, the only command
//! that window is allowed to call (see `capabilities/spotify.json`).
//!
//! With the `spotify_adblock` setting on, the bridge also starts `spotify-bridge/adblock.js`
//! (injected alongside it), which rewrites the track-playback state machine so playback skips
//! ad states, and mutes any ad that still plays.
//!
//! Spotify tracks join the active library database as rows whose path is the track URI
//! (`spotify:track:…`), so the queue, history and UI treat them like any other track. The audio
//! engine recognises those paths and plays them in "external" mode (see `audio::ExtCmd`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{mpsc, LazyLock, OnceLock};
use std::time::Duration;

use anyhow::{bail, Result};
use parking_lot::Mutex;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder};

use crate::audio::{Cmd, ExtCmd};
use crate::library::db;
use crate::{err, AppState, Res};

/// Track paths of Spotify rows.
pub const PREFIX: &str = "spotify:";
/// `covers.path` of Spotify album art: the image URL follows.
pub const COVER_PREFIX: &str = "spotify-img:";

pub const LABEL: &str = "spotify";
const HOME: &str = "https://open.spotify.com/";
/// WKWebView's default UA has no `Version/… Safari/…` suffix, so Spotify doesn't recognise it
/// as Safari and won't offer FairPlay playback. Present a Safari UA instead.
const UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/27.3 Safari/605.1.15";
/// The ad blocker defines `window.__coffiAdblock` and waits; the bridge starts it on request.
const BRIDGE: &str = concat!(include_str!("../../spotify-bridge/adblock.js"), "\n", include_str!("../../spotify-bridge/bridge.js"));
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a request waits for a just-started (or reloading) web player to report in.
const READY_WAIT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SpTrack {
    pub uri: String,
    pub title: String,
    pub artists: Vec<String>,
    pub album: String,
    pub album_uri: Option<String>,
    pub duration_ms: u64,
    pub art: Option<String>,
    #[serde(default = "yes")]
    pub playable: bool,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SpPage {
    pub items: Vec<SpTrack>,
    pub total: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SpPlaylist {
    pub uri: String,
    pub name: String,
    pub image: Option<String>,
    pub count: u64,
    pub owner: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SpAlbum {
    pub uri: String,
    pub name: String,
    #[serde(default)]
    pub artists: Vec<String>,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub year: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SpArtist {
    pub uri: String,
    pub name: String,
    #[serde(default)]
    pub image: Option<String>,
}

/// Spotify's best match for a search, whatever its kind.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum SpTop {
    Track(SpTrack),
    Album(SpAlbum),
    Artist(SpArtist),
}

/// Search results: the best match, then songs, albums and artists (the best match isn't repeated).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SpSearch {
    #[serde(default)]
    pub top: Option<SpTop>,
    #[serde(default)]
    pub tracks: Vec<SpTrack>,
    #[serde(default)]
    pub albums: Vec<SpAlbum>,
    #[serde(default)]
    pub artists: Vec<SpArtist>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SpAlbumPage {
    pub album: SpAlbum,
    #[serde(default)]
    pub tracks: Vec<SpTrack>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SpArtistPage {
    pub artist: SpArtist,
    /// Top tracks.
    #[serde(default)]
    pub tracks: Vec<SpTrack>,
    #[serde(default)]
    pub albums: Vec<SpAlbum>,
    #[serde(default)]
    pub singles: Vec<SpAlbum>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct SpStatus {
    /// The bridge found the web player's internals.
    pub ready: bool,
    pub logged_in: bool,
    /// Spotify is playing an ad (free tier).
    pub ad: bool,
    /// Set while something outside coff-fi plays on the Spotify account (see [`Away`]).
    pub away: Option<Away>,
}

/// What plays on the Spotify account while coff-fi has stepped aside: a Discord "Listen Along"
/// or Web API play on this same account, or Spotify Connect moving playback to another device.
/// Shown (and sent to Discord / the OS) in place of coff-fi's own paused song.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Away {
    /// "external", or the name of the device that took over.
    pub by: String,
    pub uri: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub image: Option<String>,
    pub duration: f64,
    pub position: f64,
    pub playing: bool,
    /// Its library row (added like any Spotify song coff-fi plays), so the UI can show it with
    /// cover, lyrics and favourite like its own songs. `None` for podcasts.
    #[serde(skip_deserializing)]
    pub track: Option<db::Track>,
}

static AWAY: Mutex<Option<Away>> = Mutex::new(None);

fn set_away(app: &AppHandle, mut next: Option<Away>) {
    if let Some(a) = next.as_mut() {
        let prev = AWAY.lock().as_ref().filter(|p| p.uri == a.uri).and_then(|p| p.track.clone());
        a.track = prev.or_else(|| away_row(app, a));
    }
    let was = std::mem::replace(&mut *AWAY.lock(), next.clone()).is_some();
    if !was && next.is_none() {
        return;
    }
    let _ = app.emit("spotify://status", status());
    let now = next.map(|a| crate::integrations::AwayNow {
        np: crate::integrations::NowPlaying { id: a.track.as_ref().map_or(-1, |t| t.id), title: a.title, artist: a.artist, album: a.album, duration: a.duration, cover: None },
        art: a.image,
        playing: a.playing,
        position: a.position,
    });
    app.state::<AppState>().integrations.send(crate::integrations::Msg::Away(now));
}

fn away_row(app: &AppHandle, a: &Away) -> Option<db::Track> {
    if !a.uri.starts_with("spotify:track:") {
        return None;
    }
    let sp = SpTrack {
        uri: a.uri.clone(),
        title: a.title.clone(),
        artists: a.artist.split(", ").filter(|s| !s.is_empty()).map(String::from).collect(),
        album: a.album.clone(),
        album_uri: None,
        duration_ms: (a.duration * 1000.0) as u64,
        art: a.image.clone(),
        playable: true,
    };
    let st = app.state::<AppState>();
    let mut conn = st.db.lock();
    let id = *ensure_rows(&mut conn, &[sp]).ok()?.first()?;
    db::track(&conn, id).ok().flatten()
}

/// Play/pause/seek go to the outside playback while coff-fi has stepped aside. Returns false
/// when not away (the command is coff-fi's own).
pub fn away_control(app: &AppHandle, cmd: &str, value: Option<f64>) -> bool {
    let Some(playing) = AWAY.lock().as_ref().map(|a| a.playing) else { return false };
    let action = match cmd {
        "toggle" if playing => "pause",
        "toggle" | "play" => "resume",
        "pause" => "pause",
        "seek" => "seek",
        _ => return false,
    };
    send(app, "away", json!({ "action": action, "position": value }));
    true
}

/// Current position of the outside playback (for relative seeks from media keys).
pub fn away_position() -> Option<f64> {
    AWAY.lock().as_ref().map(|a| a.position)
}

/// Where the web player is: not loaded yet (or reloading), loaded but signed out, or usable.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Phase {
    Loading,
    SignedOut,
    Ready,
}

#[derive(Default)]
struct Ctl {
    pending: Mutex<HashMap<u64, mpsc::Sender<Result<Value, String>>>>,
    next_id: AtomicU64,
    phase: AtomicU8,
    ad: AtomicBool,
}

impl Ctl {
    fn phase(&self) -> Phase {
        match self.phase.load(Ordering::Acquire) {
            2 => Phase::Ready,
            1 => Phase::SignedOut,
            _ => Phase::Loading,
        }
    }
    fn set_phase(&self, p: Phase) {
        self.phase.store(p as u8, Ordering::Release);
    }
}

static CTL: LazyLock<Ctl> = LazyLock::new(Ctl::default);

fn status() -> SpStatus {
    let ready = CTL.phase() == Phase::Ready;
    SpStatus { ready, logged_in: ready, ad: CTL.ad.load(Ordering::Acquire), away: AWAY.lock().clone() }
}

// ---------- window ----------

#[cfg(mobile)]
pub fn open_window(_app: &AppHandle, _visible: bool) -> tauri::Result<()> {
    Ok(())
}

#[cfg(desktop)]
pub fn open_window(app: &AppHandle, visible: bool) -> tauri::Result<()> {
    if let Some(w) = app.get_webview_window(LABEL) {
        if visible {
            w.show()?;
            w.set_focus()?;
        }
        return Ok(());
    }
    let b = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::External(HOME.parse().expect("valid url")))
        .title("Spotify — Coff-fi")
        .inner_size(1100.0, 760.0)
        .visible(visible)
        .user_agent(UA)
        .initialization_script(BRIDGE);
    #[cfg(windows)]
    let b = b.additional_browser_args(crate::WEBVIEW_ARGS);
    let w = b.build()?;
    #[cfg(target_os = "macos")]
    keep_running(&w);
    // Closing only hides it: the player has to keep running for playback to continue.
    let w2 = w.clone();
    w.on_window_event(move |e| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = e {
            api.prevent_close();
            let _ = w2.hide();
        }
    });
    Ok(())
}

/// Settings key, set once the web player has been signed in: it then starts at launch.
const SIGNED_IN_BEFORE: &str = "spotify_signed_in";

/// At launch, starts the web player for someone who has signed in to it before: it has to run to
/// notice Listen Along or another device taking over. It's a whole second browser, so everyone
/// else starts it by using Spotify (see [`ensure_window`]).
#[cfg(desktop)]
pub fn init(app: &AppHandle) {
    let visible = std::env::var("COFFI_SPOTIFY_VISIBLE").is_ok();
    let signed_in = db::get_setting(&app.state::<AppState>().cfg_db.lock(), SIGNED_IN_BEFORE).ok().flatten().as_deref() == Some("1");
    if visible || signed_in {
        if let Err(e) = open_window(app, visible) {
            eprintln!("[spotify] couldn't open web player window: {e}");
        }
    }
}

/// Opens the (hidden) web player if it isn't running yet. Returns true when it had to open it.
#[cfg(desktop)]
pub fn ensure_window(app: &AppHandle) -> bool {
    if app.get_webview_window(LABEL).is_some() {
        return false;
    }
    match open_window(app, false) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("[spotify] couldn't open web player window: {e}");
            false
        }
    }
}

#[cfg(mobile)]
pub fn ensure_window(_app: &AppHandle) -> bool {
    false
}

/// WebKit suspends pages in hidden windows (timers, and with them the bridge and the end-of-track
/// detection), so the hidden player must be told to keep running.
#[cfg(target_os = "macos")]
fn keep_running(w: &tauri::WebviewWindow) {
    use objc2::runtime::{AnyObject, Bool, Sel};
    use objc2::{msg_send, sel};

    let res = w.with_webview(|pv| unsafe {
        let wk = pv.inner() as *mut AnyObject;
        if wk.is_null() {
            return;
        }
        let responds = |obj: *mut AnyObject, s: Sel| -> bool {
            let r: Bool = msg_send![obj, respondsToSelector: s];
            r.as_bool()
        };
        let cfg: *mut AnyObject = msg_send![wk, configuration];
        let prefs: *mut AnyObject = msg_send![cfg, preferences];
        // Public (macOS 14+): WKInactiveSchedulingPolicyNone = 2. The default suspends the page.
        if responds(prefs, sel!(setInactiveSchedulingPolicy:)) {
            let _: () = msg_send![prefs, setInactiveSchedulingPolicy: 2isize];
        }
        // Private switches for the same throttling, guarded since WebKit may drop them.
        if responds(prefs, sel!(_setHiddenPageDOMTimerThrottlingEnabled:)) {
            let _: () = msg_send![prefs, _setHiddenPageDOMTimerThrottlingEnabled: Bool::NO];
        }
        if responds(prefs, sel!(_setPageVisibilityBasedProcessSuppressionEnabled:)) {
            let _: () = msg_send![prefs, _setPageVisibilityBasedProcessSuppressionEnabled: Bool::NO];
        }
        if responds(wk, sel!(_setWindowOcclusionDetectionEnabled:)) {
            let _: () = msg_send![wk, _setWindowOcclusionDetectionEnabled: Bool::NO];
        }
    });
    if let Err(e) = res {
        eprintln!("[spotify] couldn't adjust web view scheduling: {e}");
    }
}

fn eval(app: &AppHandle, msg: &Value) -> Result<()> {
    let Some(w) = app.get_webview_window(LABEL) else { bail!("the Spotify window isn't open") };
    w.eval(format!("window.__coffi && window.__coffi.cmd({msg})"))?;
    Ok(())
}

/// Fire-and-forget command to the bridge.
fn send(app: &AppHandle, op: &str, args: Value) {
    if let Err(e) = eval(app, &json!({ "op": op, "args": args })) {
        eprintln!("[spotify] {op}: {e}");
    }
}

/// A command whose result we wait for (runs off the main thread: the eval needs it).
async fn request(app: &AppHandle, op: &str, args: Value) -> Res<Value> {
    // First use: start the web player and give it a moment to load and report in. Once it has
    // reported, a signed-out player fails at once instead of waiting.
    ensure_window(app);
    if cfg!(desktop) && CTL.phase() == Phase::Loading {
        let _ = tauri::async_runtime::spawn_blocking(|| {
            let until = std::time::Instant::now() + READY_WAIT;
            while CTL.phase() == Phase::Loading && std::time::Instant::now() < until {
                std::thread::sleep(Duration::from_millis(100));
            }
        })
        .await;
    }
    if CTL.phase() != Phase::Ready {
        return Err("Spotify isn't ready. Open the Spotify window from Settings and sign in.".into());
    }
    let id = CTL.next_id.fetch_add(1, Ordering::Relaxed);
    let (tx, rx) = mpsc::channel();
    CTL.pending.lock().insert(id, tx);
    if let Err(e) = eval(app, &json!({ "id": id, "op": op, "args": args })) {
        CTL.pending.lock().remove(&id);
        return Err(err(e));
    }
    let res = tauri::async_runtime::spawn_blocking(move || rx.recv_timeout(REQUEST_TIMEOUT)).await.map_err(err)?;
    CTL.pending.lock().remove(&id);
    match res {
        Ok(r) => r,
        Err(_) => Err(format!("Spotify didn't answer ({op})")),
    }
}

/// Engine → web player.
pub fn command(app: &AppHandle, c: ExtCmd) {
    // Not running yet: start it. Once loaded, `on_ready` plays the current Spotify track.
    if ensure_window(app) {
        return;
    }
    match c {
        ExtCmd::Play { uri, start, play } => send(app, "play", json!({ "uri": uri, "start": start, "play": play })),
        ExtCmd::Pause => send(app, "pause", Value::Null),
        ExtCmd::Resume => send(app, "resume", Value::Null),
        ExtCmd::Seek(s) => send(app, "seek", json!({ "position": s })),
        ExtCmd::Volume(v) => send(app, "volume", json!({ "volume": v })),
    }
}

// ---------- events from the bridge ----------

#[derive(Deserialize)]
struct BridgeState {
    uri: Option<String>,
    playing: bool,
    position: f64,
    duration: f64,
    ad: bool,
    ours: bool,
}

#[tauri::command]
pub fn spotify_event(app: AppHandle, payload: Value) {
    let kind = payload.get("kind").and_then(Value::as_str).unwrap_or_default();
    let data = payload.get("data").cloned().unwrap_or(Value::Null);
    match kind {
        "ready" => {
            let logged_in = data.get("loggedIn").and_then(Value::as_bool).unwrap_or(false);
            CTL.set_phase(if logged_in { Phase::Ready } else { Phase::SignedOut });
            if logged_in {
                let _ = db::set_setting(&app.state::<AppState>().cfg_db.lock(), SIGNED_IN_BEFORE, "1");
            }
            // A (re)loaded web player starts fresh: nothing outside plays through it yet.
            set_away(&app, None);
            let _ = app.emit("spotify://status", status());
            on_ready(&app);
        }
        "reply" => {
            let id = data.get("id").and_then(Value::as_u64);
            let tx = id.and_then(|id| CTL.pending.lock().remove(&id));
            if let Some(tx) = tx {
                let ok = data.get("ok").and_then(Value::as_bool).unwrap_or(false);
                let body = data.get("data").cloned().unwrap_or(Value::Null);
                let _ = tx.send(if ok { Ok(body) } else { Err(body.as_str().unwrap_or("Spotify error").to_string()) });
            }
        }
        "state" => {
            let Ok(s) = serde_json::from_value::<BridgeState>(data) else { return };
            if CTL.ad.swap(s.ad, Ordering::AcqRel) != s.ad {
                let _ = app.emit("spotify://status", status());
            }
            if let (Some(uri), true, false) = (s.uri, s.ours, s.ad) {
                let st = app.state::<AppState>();
                st.player.send(Cmd::ExtState { uri, position: s.position, duration: s.duration, playing: s.playing });
            }
        }
        "ended" => {
            if let Some(uri) = data.get("uri").and_then(Value::as_str) {
                app.state::<AppState>().player.send(Cmd::ExtEnded(uri.to_string()));
            }
        }
        "error" => eprintln!("[spotify] bridge: {data}"),
        "adblock" => eprintln!("[spotify] adblock: {data}"),
        "timing" => eprintln!("[spotify] playback started: {data}"),
        // A media key or Now Playing command that the system sent to the web player.
        "media" => {
            use crate::integrations::Control;
            let c = match data.get("op").and_then(Value::as_str) {
                Some("play") => Control::Play,
                Some("pause") => Control::Pause,
                Some("next") => Control::Next,
                Some("prev") => Control::Prev,
                Some("seek") => match data.get("position").and_then(Value::as_f64) {
                    Some(p) => Control::SeekTo(p),
                    None => return,
                },
                _ => return,
            };
            crate::on_control(&app, c);
        }
        "away" => {
            let active = data.get("active").and_then(Value::as_bool) == Some(true);
            set_away(&app, if active { serde_json::from_value::<Away>(data).ok() } else { None });
        }
        "diag" => eprintln!("[spotify] diag: {data}"),
        "remote" => eprintln!("[spotify] playback taken over from outside coff-fi, pausing: {data}"),
        #[cfg(debug_assertions)]
        "repl" => eprintln!("[spotify] {payload}"),
        _ => {}
    }
}

/// The web player (re)loaded: if one of its tracks should be playing, start it again there.
fn on_ready(app: &AppHandle) {
    let st = app.state::<AppState>();
    let (volume, adblock) = {
        let s = st.settings.read();
        (s.volume, s.spotify_adblock)
    };
    send(app, "volume", json!({ "volume": volume }));
    if adblock {
        start_adblock(app);
    }
    let status = st.player.status.read().clone();
    let Some(id) = status.track_id else { return };
    let Some(t) = db::track(&st.db.lock(), id).ok().flatten() else { return };
    if t.path.starts_with(PREFIX) {
        command(app, ExtCmd::Play { uri: t.path, start: status.position, play: status.playing });
    }
}

fn start_adblock(app: &AppHandle) {
    send(app, "adblock", Value::Null);
}

/// The ad blocker setting changed. Turning it on starts it in the running player; turning it off
/// reloads the player, since the changes it made live in the page.
#[cfg(desktop)]
pub fn set_adblock(app: &AppHandle, on: bool) {
    if on {
        if CTL.phase() == Phase::Ready {
            start_adblock(app);
        }
    } else if let Some(w) = app.get_webview_window(LABEL) {
        match HOME.parse() {
            Ok(url) => {
                if let Err(e) = w.navigate(url) {
                    eprintln!("[spotify] reload: {e}");
                }
                CTL.set_phase(Phase::Loading);
                let _ = app.emit("spotify://status", status());
            }
            Err(e) => eprintln!("[spotify] reload: {e}"),
        }
    }
}

// ---------- library rows ----------

fn cover_hash(url: &str) -> String {
    format!("sp{:016x}", xxhash_rust::xxh3::xxh3_64(url.as_bytes()))
}

/// Adds (or refreshes) rows for Spotify tracks in the active database; returns their ids in order.
pub fn ensure_rows(conn: &mut Connection, tracks: &[SpTrack]) -> Result<Vec<i64>> {
    let tx = conn.transaction()?;
    let mut ids = Vec::with_capacity(tracks.len());
    {
        let mut up = tx.prepare(
            "INSERT INTO tracks(path, dir, mtime, title, artist, album, album_artist, duration, codec, cover, added_at)
             VALUES(?1, 'Spotify', 0, ?2, ?3, ?4, ?5, ?6, 'spotify', ?7, ?8)
             ON CONFLICT(path) DO UPDATE SET title = excluded.title, artist = excluded.artist, album = excluded.album,
               album_artist = excluded.album_artist, duration = excluded.duration, cover = excluded.cover
             RETURNING id",
        )?;
        let mut cover = tx.prepare("INSERT OR IGNORE INTO covers(hash, path, embedded) VALUES(?1, ?2, 0)")?;
        let now = db::now();
        for t in tracks {
            if !t.uri.starts_with("spotify:track:") {
                continue;
            }
            let hash = t.art.as_deref().map(|u| {
                let h = cover_hash(u);
                let _ = cover.execute(params![h, format!("{COVER_PREFIX}{u}")]);
                h
            });
            let artist = if t.artists.is_empty() { "Unknown Artist".to_string() } else { t.artists.join(", ") };
            let album_artist = t.artists.first().cloned().unwrap_or_else(|| artist.clone());
            let album = if t.album.is_empty() { "Unknown Album".to_string() } else { t.album.clone() };
            let id: i64 = up.query_row(params![t.uri, t.title, artist, album, album_artist, t.duration_ms as f64 / 1000.0, hash, now], |r| r.get(0))?;
            ids.push(id);
        }
    }
    tx.commit()?;
    Ok(ids)
}

/// Album art for a Spotify cover row. Only Spotify's image CDN is fetched.
pub fn cover_bytes(url: &str) -> Result<Vec<u8>> {
    static C: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    let host = reqwest::Url::parse(url)?.host_str().unwrap_or_default().to_string();
    if !(host.ends_with(".scdn.co") || host.ends_with(".spotifycdn.com")) {
        bail!("not a Spotify image: {host}");
    }
    let c = C.get_or_init(|| reqwest::blocking::Client::builder().timeout(Duration::from_secs(20)).build().expect("http client"));
    Ok(c.get(url).send()?.error_for_status()?.bytes()?.to_vec())
}

// ---------- commands for the app UI ----------

/// "Back to coff-fi": resume coff-fi's own song, taking Spotify playback back from whatever
/// outside playback it stepped aside for.
#[tauri::command]
pub fn spotify_back(st: State<AppState>) {
    st.player.send(Cmd::SetPlaying(true));
}

#[tauri::command]
pub fn spotify_status() -> SpStatus {
    status()
}

/// Starts the web player if needed. The Spotify view and its Settings tab call this so sign-in
/// status shows up.
/// Async: building a window inside a synchronous command deadlocks on Windows.
#[tauri::command]
pub async fn spotify_connect(app: AppHandle) {
    ensure_window(&app);
}

#[tauri::command]
pub async fn spotify_show(app: AppHandle) -> Res<()> {
    open_window(&app, true).map_err(err)
}

/// Signs out by clearing the web player's cookies/storage, then reloads it.
#[tauri::command]
pub fn spotify_reset(app: AppHandle) -> Res<()> {
    if let Some(w) = app.get_webview_window(LABEL) {
        w.clear_all_browsing_data().map_err(err)?;
        w.navigate(HOME.parse().map_err(err)?).map_err(err)?;
    }
    let _ = db::set_setting(&app.state::<AppState>().cfg_db.lock(), SIGNED_IN_BEFORE, "0");
    CTL.set_phase(Phase::Loading);
    let _ = app.emit("spotify://status", status());
    Ok(())
}

#[tauri::command]
pub async fn spotify_search(app: AppHandle, query: String, limit: Option<u32>) -> Res<Vec<SpTrack>> {
    let v = request(&app, "search", json!({ "query": query, "limit": limit.unwrap_or(20) })).await?;
    serde_json::from_value(v).map_err(err)
}

/// Search with albums and artists, and Spotify's best match first.
#[tauri::command]
pub async fn spotify_search_all(app: AppHandle, query: String, limit: Option<u32>) -> Res<SpSearch> {
    let v = request(&app, "searchAll", json!({ "query": query, "limit": limit.unwrap_or(10) })).await?;
    serde_json::from_value(v).map_err(err)
}

#[tauri::command]
pub async fn spotify_album(app: AppHandle, uri: String) -> Res<SpAlbumPage> {
    let v = request(&app, "album", json!({ "uri": uri })).await?;
    serde_json::from_value(v).map_err(err)
}

#[tauri::command]
pub async fn spotify_artist(app: AppHandle, uri: String) -> Res<SpArtistPage> {
    let v = request(&app, "artist", json!({ "uri": uri })).await?;
    serde_json::from_value(v).map_err(err)
}

#[tauri::command]
pub async fn spotify_liked(app: AppHandle, offset: u32, limit: u32) -> Res<SpPage> {
    let v = request(&app, "liked", json!({ "offset": offset, "limit": limit })).await?;
    serde_json::from_value(v).map_err(err)
}

#[tauri::command]
pub async fn spotify_playlists(app: AppHandle) -> Res<Vec<SpPlaylist>> {
    let v = request(&app, "playlists", Value::Null).await?;
    serde_json::from_value(v).map_err(err)
}

#[tauri::command]
pub async fn spotify_playlist(app: AppHandle, uri: String, offset: u32, limit: u32) -> Res<SpPage> {
    let v = request(&app, "playlist", json!({ "uri": uri, "offset": offset, "limit": limit })).await?;
    serde_json::from_value(v).map_err(err)
}

/// Plays or enqueues Spotify tracks through coff-fi's queue. `mode`: "play" | "next" | "queue".
#[tauri::command]
pub fn spotify_play(app: AppHandle, st: State<AppState>, tracks: Vec<SpTrack>, start: usize, name: String, mode: String) -> Res<()> {
    let tracks: Vec<SpTrack> = tracks.into_iter().filter(|t| t.playable).collect();
    let ids = ensure_rows(&mut st.db.lock(), &tracks).map_err(err)?;
    let _ = app.emit("library://changed", ());
    match mode.as_str() {
        "play" => crate::play_tracks(app, st, ids, start.min(tracks.len().saturating_sub(1)), name),
        m => crate::enqueue(app, st, ids, m == "next"),
    }
}

/// Debug builds only: evaluates `$COFFI_REPL` (a file path) in the Spotify window whenever the
/// file changes. The script reports back through `spotify_event` (kind "repl"). Used for
/// reverse engineering the web player.
#[cfg(debug_assertions)]
pub fn dev_repl(app: &AppHandle) {
    let Ok(path) = std::env::var("COFFI_REPL") else { return };
    let app = app.clone();
    std::thread::spawn(move || {
        let mut last = None;
        loop {
            std::thread::sleep(Duration::from_millis(700));
            let Ok(m) = std::fs::metadata(&path).and_then(|m| m.modified()) else { continue };
            if last == Some(m) {
                continue;
            }
            last = Some(m);
            let Ok(js) = std::fs::read_to_string(&path) else { continue };
            // A first line of `//@main` runs the snippet in coff-fi's own window instead
            // (it reports through the same channel, which that window may also call).
            let label = if js.starts_with("//@main") { "main" } else { LABEL };
            if let Some(w) = app.get_webview_window(label) {
                let wrapped = format!(
                    "(async()=>{{const out=(d)=>window.__TAURI_INTERNALS__.invoke('spotify_event',{{payload:{{kind:'repl',data:d}}}});try{{out(await (async()=>{{{js}\n}})())}}catch(e){{out('ERR '+e+' '+(e&&e.stack))}}}})()"
                );
                let _ = w.eval(&wrapped);
            }
        }
    });
}
