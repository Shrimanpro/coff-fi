//! OS media controls (MPRIS / SMTC / Now Playing), Discord Rich Presence and Last.fm,
//! all driven from one background thread so network or IPC hiccups never touch playback.

#[cfg(not(target_os = "ios"))]
pub mod discord;
pub mod lastfm;

use std::collections::HashMap;
use std::path::PathBuf;
#[cfg(not(target_os = "ios"))]
use std::time::Duration;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crossbeam_channel::{unbounded, Sender};
use serde_json::Value;
#[cfg(not(target_os = "ios"))]
use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig, SeekDirection};

/// On iOS the lock screen / Dynamic Island controls live in the native Swift layer, and
/// there's no Discord client to talk to.
#[cfg(target_os = "ios")]
type MediaControls = crate::native::MediaControls;

use crate::library::db::now;
use crate::settings::Settings;

/// Coff-fi's own Discord application, so users only need to flip the toggle.
#[cfg(not(target_os = "ios"))]
const DISCORD_APP_ID: &str = "1567060675333722172";

#[derive(Clone, Debug)]
pub struct NowPlaying {
    /// Library id of the track, to match the cover that follows.
    pub id: i64,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: f64,
    pub cover: Option<PathBuf>,
}

/// Something outside coff-fi playing on its Spotify account (see `spotify::Away`): shown to the
/// OS and Discord instead of coff-fi's own paused track until coff-fi takes playback back.
#[derive(Clone, Debug)]
pub struct AwayNow {
    pub np: NowPlaying,
    /// Spotify's own cover URL, usable by Discord as is.
    pub art: Option<String>,
    pub playing: bool,
    pub position: f64,
}

pub enum Msg {
    /// `Some` while something outside coff-fi plays (Listen Along etc.), `None` when it ends.
    Away(Option<AwayNow>),
    /// Sent straight from the player event (no cover yet), so it can't arrive out of order.
    Track(Option<NowPlaying>),
    /// The cover thumbnail for track `id`, made on another thread; ignored if that's no longer
    /// the current track.
    Cover(i64, Option<PathBuf>),
    Playback { playing: bool, position: f64 },
    Played,
    Config(Box<Settings>),
    /// Result of a background cover-art lookup for Discord (keyed by `art_key`).
    #[cfg_attr(target_os = "ios", allow(dead_code))]
    Art(String, Option<String>),
}

/// Discord can only show artwork from a public URL, so local covers are matched
/// against the iTunes catalogue (keyless) and cached per album for the session.
#[cfg_attr(target_os = "ios", allow(dead_code))]
pub(crate) fn art_key(t: &NowPlaying) -> String {
    let what = if t.album.is_empty() { &t.title } else { &t.album };
    format!("{}\u{1f}{}", t.artist, what).to_lowercase()
}

#[cfg_attr(target_os = "ios", allow(dead_code))]
fn lookup_art(t: &NowPlaying) -> Option<String> {
    let (term, entity) = if t.album.is_empty() { (&t.title, "song") } else { (&t.album, "album") };
    let url = format!(
        "https://itunes.apple.com/search?term={}&entity={entity}&limit=1",
        urlencoding::encode(&format!("{} {term}", t.artist))
    );
    let v: Value = crate::lyrics::http().get(url).send().ok()?.json().ok()?;
    let art = v.pointer("/results/0/artworkUrl100")?.as_str()?;
    Some(art.replace("100x100bb", "512x512bb"))
}

#[cfg_attr(target_os = "ios", allow(dead_code))]
fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Remote-control requests coming from the OS.
#[derive(Clone, Copy, Debug)]
pub enum Control {
    Play,
    Pause,
    Toggle,
    Next,
    Prev,
    Stop,
    SeekTo(f64),
    SeekBy(f64),
}

/// The playback position as last reported, extrapolated while playing. Used to tell a real
/// change (pause, seek) from a heartbeat that just confirms what we already know.
#[derive(Default)]
struct Clock {
    playing: bool,
    position: f64,
    at: Option<Instant>,
}

impl Clock {
    fn set(&mut self, playing: bool, position: f64) {
        self.playing = playing;
        self.position = position;
        self.at = Some(Instant::now());
    }

    fn expected(&self, speed: f32) -> f64 {
        match (self.playing, self.at) {
            (true, Some(at)) => self.position + at.elapsed().as_secs_f64() * speed.max(0.05) as f64,
            _ => self.position,
        }
    }
}

fn push_track(controls: &mut Option<MediaControls>, t: Option<&NowPlaying>, playing: bool, position: f64, speed: f32) {
    let Some(c) = controls else { return };
    #[cfg(target_os = "ios")]
    {
        c.set_track(t, speed);
        // Setting the track resets the lock screen's clock; put the real state back.
        c.set_playback(t.is_some(), playing, position, speed);
    }
    #[cfg(not(target_os = "ios"))]
    {
        match t {
            Some(t) => {
                let cover = t.cover.as_ref().map(|p| format!("file://{}", p.display()));
                let _ = c.set_metadata(MediaMetadata {
                    title: Some(&t.title),
                    artist: Some(&t.artist),
                    album: Some(&t.album),
                    cover_url: cover.as_deref(),
                    duration: Some(Duration::from_secs_f64(t.duration.max(0.0))),
                });
            }
            None => {
                let _ = c.set_playback(MediaPlayback::Stopped);
            }
        }
        if t.is_some() {
            push_playback(controls, true, playing, position, speed);
        }
    }
}

fn push_playback(controls: &mut Option<MediaControls>, has_track: bool, playing: bool, position: f64, speed: f32) {
    let Some(c) = controls else { return };
    #[cfg(target_os = "ios")]
    c.set_playback(has_track, playing, position, speed);
    #[cfg(not(target_os = "ios"))]
    {
        let _ = speed;
        let progress = Some(MediaPosition(Duration::from_secs_f64(position.max(0.0))));
        let _ = c.set_playback(if !has_track {
            MediaPlayback::Stopped
        } else if playing {
            MediaPlayback::Playing { progress }
        } else {
            MediaPlayback::Paused { progress }
        });
    }
}

enum LastfmJob {
    NowPlaying(crate::settings::LastFm, NowPlaying),
    Scrobble(crate::settings::LastFm, NowPlaying, i64),
}

/// Last.fm calls are slow HTTP requests (up to 12 s when offline); they run on their own thread
/// so they never hold up the lock screen or Discord.
fn lastfm_worker() -> Sender<LastfmJob> {
    let (tx, rx) = unbounded::<LastfmJob>();
    std::thread::Builder::new()
        .name("lastfm".into())
        .spawn(move || {
            for job in rx {
                let r = match &job {
                    LastfmJob::NowPlaying(cfg, t) => {
                        lastfm::now_playing(cfg, &lastfm::Scrobble { artist: &t.artist, title: &t.title, album: &t.album, duration: t.duration })
                    }
                    LastfmJob::Scrobble(cfg, t, started) => {
                        lastfm::scrobble(cfg, &lastfm::Scrobble { artist: &t.artist, title: &t.title, album: &t.album, duration: t.duration }, *started)
                    }
                };
                if let Err(e) = r {
                    eprintln!("{e:#}");
                }
            }
        })
        .expect("spawn lastfm thread");
    tx
}

#[derive(Clone)]
pub struct Integrations(Sender<Msg>);

impl Integrations {
    pub fn send(&self, m: Msg) {
        let _ = self.0.send(m);
    }
}

pub fn spawn(settings: Settings, hwnd: Option<isize>, on_control: impl Fn(Control) + Send + Sync + 'static) -> Integrations {
    let (tx, rx) = unbounded::<Msg>();
    let art_tx = tx.clone();
    std::thread::Builder::new()
        .name("integrations".into())
        .spawn(move || {
            let on_control = std::sync::Arc::new(on_control);
            let mut cfg = settings;
            let mut track: Option<NowPlaying> = None;
            let mut started = now();
            let mut clock = Clock::default();
            let mut art: HashMap<String, Option<String>> = HashMap::new();

            #[cfg(target_os = "ios")]
            let _ = hwnd;
            #[cfg(target_os = "ios")]
            let make_controls = |cfg: &Settings| -> Option<MediaControls> {
                cfg.media_controls.then(|| MediaControls::new(on_control.clone()))
            };
            #[cfg(not(target_os = "ios"))]
            let make_controls = |cfg: &Settings| -> Option<MediaControls> {
                if !cfg.media_controls {
                    return None;
                }
                let platform = PlatformConfig {
                    dbus_name: "coffi",
                    display_name: "Coff-fi",
                    hwnd: hwnd.map(|h| h as *mut std::ffi::c_void),
                };
                let mut c = MediaControls::new(platform).ok()?;
                let cb = on_control.clone();
                c.attach(move |e| {
                    let cmd = match e {
                        MediaControlEvent::Play => Control::Play,
                        MediaControlEvent::Pause => Control::Pause,
                        MediaControlEvent::Toggle => Control::Toggle,
                        MediaControlEvent::Next => Control::Next,
                        MediaControlEvent::Previous => Control::Prev,
                        MediaControlEvent::Stop => Control::Stop,
                        MediaControlEvent::SetPosition(MediaPosition(d)) => Control::SeekTo(d.as_secs_f64()),
                        MediaControlEvent::Seek(dir) => Control::SeekBy(if dir == SeekDirection::Forward { 10.0 } else { -10.0 }),
                        MediaControlEvent::SeekBy(dir, d) => {
                            Control::SeekBy(if dir == SeekDirection::Forward { d.as_secs_f64() } else { -d.as_secs_f64() })
                        }
                        _ => return,
                    };
                    cb(cmd);
                })
                .ok()?;
                Some(c)
            };
            let mut controls = make_controls(&cfg);

            #[cfg(not(target_os = "ios"))]
            let discord = discord::spawn(DISCORD_APP_ID, cfg.discord.enabled);
            let lastfm = lastfm_worker();
            let lastfm_on = |cfg: &Settings| cfg.lastfm.enabled && !cfg.lastfm.session_key.is_empty();

            // Coff-fi's own track and clock, set aside while something outside plays.
            let mut saved: Option<(Option<NowPlaying>, Clock)> = None;

            while let Ok(msg) = rx.recv() {
                // While away, coff-fi's own (paused) player only updates what's set aside.
                if let Some((t, c)) = saved.as_mut() {
                    match &msg {
                        Msg::Track(np) => {
                            *t = np.clone();
                            c.set(c.playing, 0.0);
                            continue;
                        }
                        Msg::Cover(id, cover) => {
                            if let Some(t) = t.as_mut().filter(|t| t.id == *id) {
                                t.cover = cover.clone();
                            }
                            continue;
                        }
                        Msg::Playback { playing, position } => {
                            c.set(*playing, *position);
                            continue;
                        }
                        Msg::Played => continue,
                        _ => {}
                    }
                }
                match msg {
                    Msg::Away(Some(a)) => {
                        if saved.is_none() {
                            saved = Some((track.take(), std::mem::take(&mut clock)));
                        }
                        if let Some(u) = a.art {
                            art.insert(art_key(&a.np), Some(u));
                        }
                        let same = track.as_ref().is_some_and(|t| t.title == a.np.title && t.artist == a.np.artist);
                        let changed = !same || a.playing != clock.playing || (a.position - clock.expected(cfg.speed)).abs() > 2.0;
                        clock.set(a.playing, a.position);
                        if !changed {
                            continue;
                        }
                        if same {
                            push_playback(&mut controls, true, a.playing, a.position, cfg.speed);
                        } else {
                            track = Some(a.np);
                            push_track(&mut controls, track.as_ref(), a.playing, a.position, cfg.speed);
                        }
                    }
                    Msg::Away(None) => {
                        let Some((t, c)) = saved.take() else { continue };
                        track = t;
                        clock = c;
                        push_track(&mut controls, track.as_ref(), clock.playing, clock.expected(cfg.speed), cfg.speed);
                    }
                    Msg::Track(np) => {
                        track = np;
                        started = now();
                        // The position now belongs to the new track.
                        clock.set(clock.playing, 0.0);
                        push_track(&mut controls, track.as_ref(), clock.playing, 0.0, cfg.speed);
                        if let (Some(t), true) = (&track, lastfm_on(&cfg)) {
                            let _ = lastfm.send(LastfmJob::NowPlaying(cfg.lastfm.clone(), t.clone()));
                        }
                    }
                    Msg::Cover(id, cover) => {
                        let Some(t) = track.as_mut().filter(|t| t.id == id) else { continue };
                        t.cover = cover;
                        push_track(&mut controls, track.as_ref(), clock.playing, clock.expected(cfg.speed), cfg.speed);
                        continue;
                    }
                    Msg::Playback { playing: p, position: pos } => {
                        // Heartbeats that just confirm the expected position change nothing.
                        let changed = p != clock.playing || (pos - clock.expected(cfg.speed)).abs() > 2.0;
                        clock.set(p, pos);
                        if !changed {
                            continue;
                        }
                        push_playback(&mut controls, track.is_some(), p, pos, cfg.speed);
                    }
                    Msg::Played => {
                        if let (Some(t), true) = (&track, lastfm_on(&cfg)) {
                            let _ = lastfm.send(LastfmJob::Scrobble(cfg.lastfm.clone(), t.clone(), started));
                        }
                        continue;
                    }
                    Msg::Config(s) => {
                        if s.media_controls != cfg.media_controls {
                            controls = if s.media_controls { make_controls(&s) } else { None };
                            push_track(&mut controls, track.as_ref(), clock.playing, clock.expected(s.speed), s.speed);
                        }
                        #[cfg(not(target_os = "ios"))]
                        if s.discord != cfg.discord {
                            let _ = discord.send(discord::DiscordMsg::Enabled(s.discord.enabled));
                        }
                        cfg = *s;
                    }
                    Msg::Art(key, url) => {
                        let current = track.as_ref().is_some_and(|t| art_key(t) == key);
                        art.insert(key, url);
                        if !current {
                            continue;
                        }
                    }
                }
                #[cfg(target_os = "ios")]
                let _ = (&art_tx, &mut art);
                #[cfg(not(target_os = "ios"))]
                {
                    let url = match &track {
                        Some(t) if clock.playing && cfg.discord.enabled => {
                            let key = art_key(t);
                            match art.get(&key) {
                                Some(u) => u.clone(),
                                None => {
                                    // Mark as pending so each album is only looked up once.
                                    art.insert(key.clone(), None);
                                    let (t, tx) = (t.clone(), art_tx.clone());
                                    std::thread::spawn(move || {
                                        let _ = tx.send(Msg::Art(key, lookup_art(&t)));
                                    });
                                    None
                                }
                            }
                        }
                        _ => None,
                    };
                    let p = discord::desired(track.as_ref(), clock.playing, clock.expected(cfg.speed), cfg.speed, url.as_deref(), now_ms());
                    let _ = discord.send(discord::DiscordMsg::Want(p));
                }
            }
        })
        .expect("spawn integrations thread");
    Integrations(tx)
}
