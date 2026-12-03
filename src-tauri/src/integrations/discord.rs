//! Discord Rich Presence, on its own thread.
//!
//! The integrations thread decides *what* should be shown ([`desired`]) and hands it over; the
//! [`Sink`] here decides *when* to tell Discord:
//!   - only when the wanted presence actually changed (not on every playback heartbeat), a
//!     moment after the change ([`COALESCE`]) so a song change and its play state go out as one,
//!   - a cleared presence only after [`CLEAR_GRACE`]: between two songs the player is briefly
//!     "not playing", and clearing then would spend an update and delay the next song,
//!   - within Discord's rate limit, [`BURST`] updates per [`WINDOW`] (beyond that it drops them,
//!     which used to leave a song showing after a pause); the newest wanted state always wins,
//!   - reconnecting every [`RETRY`] while Discord isn't reachable (not running at startup,
//!     restarted, updated), then re-sending the current state,
//!   - re-sending every [`REFRESH`] while something is shown, which also notices a Discord that
//!     went away while nothing changed.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, Receiver, RecvTimeoutError, Sender};

use super::NowPlaying;

pub const COALESCE: Duration = Duration::from_millis(300);
pub const CLEAR_GRACE: Duration = Duration::from_secs(2);
pub const BURST: usize = 5;
pub const WINDOW: Duration = Duration::from_secs(20);
/// Wait before reconnecting after a send failed.
pub const RECONNECT: Duration = Duration::from_secs(4);
pub const RETRY: Duration = Duration::from_secs(15);
pub const REFRESH: Duration = Duration::from_secs(60);
const IDLE: Duration = Duration::from_secs(3600);

/// What Discord should show. Text is already clamped to Discord's limits.
#[derive(Clone, Debug, PartialEq)]
pub struct Presence {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub start_ms: i64,
    pub end_ms: Option<i64>,
    pub image: Option<String>,
}

/// Discord rejects the *whole* activity when a text field is shorter than 2 or longer than 128
/// characters, or an image URL is longer than 256, so a song titled "X" used to show nothing.
pub fn clamp_text(s: &str, fallback: &str) -> String {
    let s = s.trim();
    let s = if s.is_empty() { fallback } else { s };
    let n = s.chars().count();
    if n > 128 {
        let mut t: String = s.chars().take(127).collect();
        t.push('…');
        t
    } else if n < 2 {
        // A braille blank: invisible, but not trimmed away by Discord.
        format!("{s}\u{2800}")
    } else {
        s.to_string()
    }
}

/// The presence for the current state: shown while playing, cleared otherwise. Timestamps let
/// Discord count by itself, so nothing needs re-sending while a song plays normally.
pub fn desired(track: Option<&NowPlaying>, playing: bool, position: f64, speed: f32, art: Option<&str>, now_ms: i64) -> Option<Presence> {
    let t = track.filter(|_| playing)?;
    let speed = if speed > 0.05 { speed as f64 } else { 1.0 };
    // Round to whole seconds so tiny drifts in reported position don't count as changes.
    let start_ms = (now_ms - (position.max(0.0) / speed * 1000.0) as i64) / 1000 * 1000;
    let end_ms = (t.duration > 0.0).then(|| start_ms + (t.duration / speed * 1000.0) as i64);
    Some(Presence {
        title: clamp_text(&t.title, "Unknown song"),
        artist: clamp_text(&t.artist, "Unknown artist"),
        album: clamp_text(&t.album, "Coff-fi"),
        start_ms,
        end_ms,
        image: art.filter(|u| u.len() <= 256 && u.starts_with("https://")).map(str::to_string),
    })
}

/// The connection to Discord, abstracted so the sink's timing can be tested.
pub trait Client {
    /// Tries to connect; false if Discord isn't reachable (yet).
    fn connect(&mut self) -> bool;
    fn set(&mut self, p: &Presence) -> bool;
    fn clear(&mut self) -> bool;
    fn close(&mut self);
}

pub struct Sink<C: Client> {
    client: C,
    enabled: bool,
    connected: bool,
    desired: Option<Presence>,
    /// When `desired` last changed.
    changed_at: Option<Instant>,
    /// What Discord was last told: None = unknown (forces a send), Some(None) = cleared.
    sent: Option<Option<Presence>>,
    /// Sends within the last [`WINDOW`], oldest first.
    sends: VecDeque<Instant>,
    retry_at: Option<Instant>,
}

impl<C: Client> Sink<C> {
    pub fn new(client: C, enabled: bool) -> Self {
        Self { client, enabled, connected: false, desired: None, changed_at: None, sent: None, sends: VecDeque::new(), retry_at: None }
    }

    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
        self.retry_at = None;
    }

    pub fn want(&mut self, p: Option<Presence>, now: Instant) {
        if p != self.desired {
            self.desired = p;
            self.changed_at = Some(now);
        }
    }

    #[cfg(test)]
    fn client(&self) -> &C {
        &self.client
    }

    /// Does whatever is due and returns how long until it should be called again.
    pub fn poll(&mut self, now: Instant) -> Duration {
        if !self.enabled {
            if self.connected {
                self.client.clear();
                self.client.close();
                self.connected = false;
            }
            self.sent = None;
            return IDLE;
        }
        if !self.connected {
            if let Some(at) = self.retry_at.filter(|&at| now < at) {
                return at - now;
            }
            if !self.client.connect() {
                self.retry_at = Some(now + RETRY);
                return RETRY;
            }
            eprintln!("discord: connected");
            self.connected = true;
            self.sent = None;
        }
        let since = self.sends.back().map(|&t| now.saturating_duration_since(t));
        let stale = self.sent.as_ref() != Some(&self.desired);
        let refresh = self.desired.is_some() && since.is_none_or(|s| s >= REFRESH);
        if stale || refresh {
            if stale {
                let showing = matches!(self.sent, Some(Some(_)));
                let settle = if self.desired.is_none() && showing { CLEAR_GRACE } else { COALESCE };
                if let Some(due) = self.changed_at.map(|t| t + settle).filter(|&due| now < due) {
                    return due - now;
                }
            }
            while self.sends.front().is_some_and(|&t| now.saturating_duration_since(t) >= WINDOW) {
                self.sends.pop_front();
            }
            if self.sends.len() >= BURST {
                return self.sends[0] + WINDOW - now;
            }
            let ok = match &self.desired {
                Some(p) => self.client.set(p),
                None => self.client.clear(),
            };
            self.sends.push_back(now);
            if !ok {
                // Discord went away: reconnect soon and send the current state again.
                eprintln!("discord: connection lost, reconnecting");
                self.client.close();
                self.connected = false;
                self.sent = None;
                self.retry_at = Some(now + RECONNECT);
                return RECONNECT;
            }
            self.sent = Some(self.desired.clone());
        }
        if self.desired.is_some() {
            REFRESH
        } else {
            IDLE
        }
    }
}

pub enum DiscordMsg {
    Want(Option<Presence>),
    Enabled(bool),
}

/// Starts the Discord thread.
pub fn spawn(app_id: &'static str, enabled: bool) -> Sender<DiscordMsg> {
    let (tx, rx) = crossbeam_channel::unbounded::<DiscordMsg>();
    std::thread::Builder::new()
        .name("discord".into())
        .spawn(move || {
            let mut sink = Sink::new(Ipc::new(app_id), enabled);
            let mut wait = Duration::ZERO;
            loop {
                match rx.recv_timeout(wait) {
                    Ok(m) => {
                        apply(&mut sink, m);
                        // Take everything queued, so only the newest state counts.
                        while let Ok(m) = rx.try_recv() {
                            apply(&mut sink, m);
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {
                        sink.set_enabled(false);
                        sink.poll(Instant::now());
                        return;
                    }
                }
                wait = sink.poll(Instant::now());
            }
        })
        .expect("spawn discord thread");
    tx
}

fn apply<C: Client>(sink: &mut Sink<C>, m: DiscordMsg) {
    match m {
        DiscordMsg::Want(p) => sink.want(p, Instant::now()),
        DiscordMsg::Enabled(on) => sink.set_enabled(on),
    }
}

// ---------- the real IPC client ----------

use discord_rich_presence::activity::{Activity, ActivityType, Assets, StatusDisplayType, Timestamps};
use discord_rich_presence::{DiscordIpc, DiscordIpcClient};

/// How long a connection attempt may take. Connecting waits for Discord's handshake reply with
/// a blocking read, so it runs on a helper thread; one that hangs is left to finish on its own.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

struct Ipc {
    app_id: &'static str,
    client: Option<DiscordIpcClient>,
    pending: Option<Receiver<Option<DiscordIpcClient>>>,
}

impl Ipc {
    fn new(app_id: &'static str) -> Self {
        Self { app_id, client: None, pending: None }
    }

    /// Sends a command, then reads Discord's reply so replies don't pile up in the socket and
    /// rejected updates are at least logged.
    fn command(&mut self, f: impl FnOnce(&mut DiscordIpcClient) -> Result<(), discord_rich_presence::error::Error>) -> bool {
        let Some(c) = self.client.as_mut() else { return false };
        if f(c).is_err() {
            return false;
        }
        match c.recv() {
            Ok((_, v)) => {
                if v.get("evt").and_then(|e| e.as_str()) == Some("ERROR") {
                    eprintln!("discord: update rejected: {}", v.pointer("/data/message").and_then(|m| m.as_str()).unwrap_or("?"));
                }
                true
            }
            Err(_) => false,
        }
    }
}

impl Client for Ipc {
    fn connect(&mut self) -> bool {
        let rx = match self.pending.take() {
            Some(rx) => rx,
            None => {
                let (tx, rx) = bounded(1);
                let id = self.app_id;
                let spawned = std::thread::Builder::new().name("discord-connect".into()).spawn(move || {
                    let mut c = DiscordIpcClient::new(id);
                    let _ = tx.send(c.connect().ok().map(|_| c));
                });
                if spawned.is_err() {
                    return false;
                }
                rx
            }
        };
        match rx.recv_timeout(CONNECT_TIMEOUT) {
            Ok(Some(c)) => {
                self.client = Some(c);
                true
            }
            Ok(None) | Err(RecvTimeoutError::Disconnected) => false,
            Err(RecvTimeoutError::Timeout) => {
                // Still waiting on Discord; check on it next time instead of starting another.
                self.pending = Some(rx);
                false
            }
        }
    }

    fn set(&mut self, p: &Presence) -> bool {
        let mut times = Timestamps::new().start(p.start_ms);
        if let Some(end) = p.end_ms {
            times = times.end(end);
        }
        let mut assets = Assets::new().large_text(p.album.as_str()).small_text("Coff-fi");
        if let Some(url) = &p.image {
            assets = assets.large_image(url.as_str());
        }
        let activity = Activity::new()
            .activity_type(ActivityType::Listening)
            .name("Coff-fi")
            .status_display_type(StatusDisplayType::Name)
            .details(p.title.as_str())
            .state(p.artist.as_str())
            .timestamps(times)
            .assets(assets);
        self.command(|c| c.set_activity(activity))
    }

    fn clear(&mut self) -> bool {
        self.command(|c| c.clear_activity())
    }

    fn close(&mut self) {
        if let Some(mut c) = self.client.take() {
            let _ = c.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        up: bool,
        connects: u32,
        log: Vec<Option<String>>,
    }

    impl Client for Fake {
        fn connect(&mut self) -> bool {
            self.connects += 1;
            self.up
        }
        fn set(&mut self, p: &Presence) -> bool {
            self.log.push(Some(p.title.trim_end_matches('\u{2800}').to_string()));
            self.up
        }
        fn clear(&mut self) -> bool {
            self.log.push(None);
            self.up
        }
        fn close(&mut self) {}
    }

    fn np(title: &str) -> NowPlaying {
        NowPlaying { id: 1, title: title.into(), artist: "Artist".into(), album: "Album".into(), duration: 200.0, cover: None }
    }

    fn pres(title: &str) -> Option<Presence> {
        desired(Some(&np(title)), true, 10.0, 1.0, None, 1_000_000)
    }

    #[test]
    fn paused_means_cleared() {
        assert!(desired(Some(&np("Song")), false, 10.0, 1.0, None, 0).is_none());
        assert!(desired(None, true, 10.0, 1.0, None, 0).is_none());
    }

    #[test]
    fn timestamps_follow_position_and_speed() {
        let p = desired(Some(&np("Song")), true, 10.0, 2.0, None, 100_000).unwrap();
        assert_eq!(p.start_ms, 95_000);
        assert_eq!(p.end_ms, Some(195_000));
    }

    #[test]
    fn text_is_clamped_to_discord_limits() {
        assert_eq!(clamp_text("X", "?").chars().count(), 2);
        assert_eq!(clamp_text("   ", "Unknown artist"), "Unknown artist");
        let long = "a".repeat(300);
        assert_eq!(clamp_text(&long, "?").chars().count(), 128);
        let p = desired(Some(&np("Song")), true, 0.0, 1.0, Some(&format!("https://x/{}", "a".repeat(300))), 0).unwrap();
        assert!(p.image.is_none());
    }

    #[test]
    fn unchanged_state_is_not_resent() {
        let t0 = Instant::now();
        let mut s = Sink::new(Fake { up: true, ..Default::default() }, true);
        s.want(pres("A"), t0);
        s.poll(t0 + COALESCE);
        for i in 1..10 {
            let t = t0 + Duration::from_secs(i * 5);
            s.want(pres("A"), t);
            s.poll(t + COALESCE);
        }
        assert_eq!(s.client().log, vec![Some("A".into())]);
    }

    #[test]
    fn the_next_song_goes_out_at_once_without_a_clear_in_between() {
        let t0 = Instant::now();
        let mut s = Sink::new(Fake { up: true, ..Default::default() }, true);
        s.want(pres("A"), t0);
        s.poll(t0 + COALESCE);
        // Song A ends: briefly not playing, then song B starts a second later.
        let t1 = t0 + Duration::from_secs(1);
        s.want(None, t1);
        assert!(s.poll(t1 + COALESCE) > Duration::ZERO);
        let t2 = t1 + Duration::from_secs(1);
        s.want(pres("B"), t2);
        s.poll(t2 + COALESCE);
        assert_eq!(s.client().log, vec![Some("A".into()), Some("B".into())]);
    }

    #[test]
    fn a_pause_clears_after_the_grace_period() {
        let t0 = Instant::now();
        let mut s = Sink::new(Fake { up: true, ..Default::default() }, true);
        s.want(pres("A"), t0);
        s.poll(t0 + COALESCE);
        let t1 = t0 + Duration::from_secs(10);
        s.want(None, t1);
        s.poll(t1 + COALESCE);
        assert_eq!(s.client().log.len(), 1);
        s.poll(t1 + CLEAR_GRACE);
        assert_eq!(s.client().log, vec![Some("A".into()), None]);
    }

    #[test]
    fn bursts_stay_within_the_rate_limit_and_the_last_one_wins() {
        let t0 = Instant::now();
        let mut s = Sink::new(Fake { up: true, ..Default::default() }, true);
        // Skipping through songs, one per second.
        for (i, t) in ["A", "B", "C", "D", "E", "F", "G"].iter().enumerate() {
            let at = t0 + Duration::from_secs(i as u64);
            s.want(pres(t), at);
            s.poll(at + COALESCE);
        }
        let log: Vec<_> = s.client().log.iter().flatten().cloned().collect();
        assert_eq!(log, vec!["A", "B", "C", "D", "E"]);
        // Once the window allows it, only the newest song is sent.
        let wait = s.poll(t0 + Duration::from_secs(7));
        assert!(wait <= WINDOW);
        s.poll(t0 + WINDOW + COALESCE);
        assert_eq!(s.client().log.last(), Some(&Some("G".into())));
        assert_eq!(s.client().log.len(), 6);
    }

    #[test]
    fn reconnects_and_resends_after_discord_starts() {
        let t0 = Instant::now();
        let mut s = Sink::new(Fake::default(), true);
        s.want(pres("A"), t0);
        assert_eq!(s.poll(t0), RETRY);
        assert!(s.client().log.is_empty());
        // Not retried before RETRY.
        s.poll(t0 + Duration::from_secs(5));
        assert_eq!(s.client().connects, 1);
        s.client.up = true;
        s.poll(t0 + RETRY);
        assert_eq!(s.client().log, vec![Some("A".into())]);
    }

    #[test]
    fn a_failed_send_reconnects_and_sends_again() {
        let t0 = Instant::now();
        let mut s = Sink::new(Fake { up: true, ..Default::default() }, true);
        s.want(pres("A"), t0);
        s.poll(t0 + COALESCE);
        // Discord restarts; the next change fails.
        s.client.up = false;
        let t1 = t0 + Duration::from_secs(5);
        s.want(None, t1);
        s.poll(t1 + CLEAR_GRACE);
        s.client.up = true;
        s.poll(t1 + CLEAR_GRACE + RECONNECT);
        s.poll(t1 + CLEAR_GRACE + RECONNECT * 2);
        assert_eq!(s.client().log.last(), Some(&None));
    }

    #[test]
    fn shown_presence_is_refreshed() {
        let t0 = Instant::now();
        let mut s = Sink::new(Fake { up: true, ..Default::default() }, true);
        s.want(pres("A"), t0);
        s.poll(t0 + COALESCE);
        s.poll(t0 + COALESCE + REFRESH);
        assert_eq!(s.client().log.len(), 2);
    }

    #[test]
    fn disabling_clears() {
        let t0 = Instant::now();
        let mut s = Sink::new(Fake { up: true, ..Default::default() }, true);
        s.want(pres("A"), t0);
        s.poll(t0 + COALESCE);
        s.set_enabled(false);
        s.poll(t0 + Duration::from_secs(1));
        assert_eq!(s.client().log.last(), Some(&None));
    }
}
