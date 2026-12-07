pub(crate) mod decoder;
pub mod eq;
pub mod limiter;
pub mod output;

use std::collections::VecDeque;
use std::f32::consts::FRAC_PI_2;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use crossbeam_channel::{unbounded, Receiver, RecvTimeoutError, Sender};
use parking_lot::{Mutex, RwLock};
use rubato::{Resampler as _, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction};
use serde::Serialize;

use crate::library::db;
use crate::queue::Queue;
use crate::settings::{self, ReplayGain};
use decoder::Decoder;
use eq::Equalizer;
use limiter::Limiter;
use output::Output;

/// Extra loudness on top of full scale, kept clean by [`Limiter`]. Only on iPhone, where the
/// phone's own volume curve leaves full-volume playback quieter than other apps.
const MAKEUP_DB: f32 = if cfg!(target_os = "ios") { 6.0 } else { 0.0 };

#[derive(Clone, Debug, PartialEq)]
pub struct PlaybackCfg {
    pub gapless: bool,
    pub crossfade: f32,
    pub replaygain: ReplayGain,
    pub rg_preamp: f32,
    pub speed: f32,
}

impl From<&settings::Settings> for PlaybackCfg {
    fn from(s: &settings::Settings) -> Self {
        Self { gapless: s.gapless, crossfade: s.crossfade, replaygain: s.replaygain, rg_preamp: s.rg_preamp, speed: s.speed }
    }
}

pub enum Cmd {
    Load { id: i64, start: f64, play: bool },
    SetPlaying(bool),
    Toggle,
    Seek(f64),
    Next,
    Prev,
    Stop,
    Volume(f32),
    Eq(settings::Eq),
    Config(PlaybackCfg),
    Device(Option<String>),
    QueueChanged,
    /// Switch to another library database (local ↔ Navidrome). Stops playback.
    Database(PathBuf),
    /// Sleep timer: pause when the current song ends (instead of moving on).
    StopAfterCurrent(bool),
    /// The app went to the background (true) or came back (false): buffer further ahead and
    /// wake up less often while nobody is looking.
    Background(bool),
    /// Progress reported by the external (Spotify) player for `uri`.
    ExtState { uri: String, position: f64, duration: f64, playing: bool },
    /// The external player finished `uri`.
    ExtEnded(String),
    /// The system's default output changed (desktop). Matters when no device is picked: the
    /// stream is bound to the device it was opened on, so it's reopened on the new default.
    #[cfg_attr(mobile, allow(dead_code))]
    DefaultOutputChanged,
    /// Rebuild the output stream (iOS: after an audio interruption, a route change or a media
    /// services reset, the system stops our stream without telling cpal). `resume` sets the
    /// play state afterwards; None keeps it.
    #[cfg_attr(desktop, allow(dead_code))]
    RestartOutput { resume: Option<bool> },
    /// After a relaunch: the first Play of track `id` starts at `position` instead of 0:00.
    ResumeAt { id: i64, position: f64 },
}

/// What the external (Spotify web) player should do. The engine stays the single owner of the
/// queue; the external player only ever plays the one track it is told to.
#[derive(Clone, Debug, PartialEq)]
pub enum ExtCmd {
    Play { uri: String, start: f64, play: bool },
    Pause,
    Resume,
    Seek(f64),
    Volume(f32),
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Status {
    pub track_id: Option<i64>,
    pub playing: bool,
    pub position: f64,
    pub duration: f64,
}

pub enum Event {
    State(Status),
    Track(Option<i64>),
    /// Fired once per listen when the play counts (30 s or half the track).
    Played(i64),
    Error(String),
    /// The "stop after this song" sleep timer fired.
    Slept,
    /// A command for the external (Spotify) player.
    External(ExtCmd),
}

#[derive(Clone)]
pub struct Player {
    tx: Sender<Cmd>,
    pub queue: Arc<Mutex<Queue>>,
    pub status: Arc<RwLock<Status>>,
}

impl Player {
    pub fn spawn(db_path: PathBuf, s: &settings::Settings, queue: Queue, on_event: impl Fn(Event) + Send + 'static) -> Self {
        let (tx, rx) = unbounded();
        let queue = Arc::new(Mutex::new(queue));
        let status = Arc::new(RwLock::new(Status::default()));
        let init = Init { eq: s.eq.clone(), volume: s.volume, device: s.output_device.clone(), cfg: s.into() };
        let (q, st) = (queue.clone(), status.clone());
        std::thread::Builder::new()
            .name("player".into())
            .spawn(move || {
                let conn = db::open(&db_path).expect("open database");
                Engine::new(conn, rx, q, st, init, Box::new(on_event)).run();
            })
            .expect("spawn player thread");
        #[cfg(desktop)]
        watch_default_output(tx.clone());
        Self { tx, queue, status }
    }

    pub fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }
}

/// Polls the system's default output and tells the engine when it changes (switching to AirPlay
/// in Control Center, plugging in headphones…). CoreAudio and friends don't move an open stream.
#[cfg(desktop)]
fn watch_default_output(tx: Sender<Cmd>) {
    std::thread::Builder::new()
        .name("default-output".into())
        .spawn(move || {
            let mut last = output::default_device_name();
            loop {
                std::thread::sleep(Duration::from_millis(1500));
                let now = output::default_device_name();
                if now.is_some() && now != last {
                    last = now;
                    if tx.send(Cmd::DefaultOutputChanged).is_err() {
                        return;
                    }
                }
            }
        })
        .expect("spawn default-output watcher");
}

struct Init {
    eq: settings::Eq,
    volume: f32,
    device: Option<String>,
    cfg: PlaybackCfg,
}

/// Sinc resampler fed with interleaved stereo.
struct Rs {
    r: SincFixedIn<f32>,
    inp: [Vec<f32>; 2],
}

impl Rs {
    fn new(ratio: f64) -> Result<Self> {
        // iPhone: half the taps (still well above audible quality for 44.1 ↔ 48 kHz) to save
        // battery; usually not needed at all since the session asks for 44.1 kHz hardware.
        let taps = if cfg!(target_os = "ios") { 64 } else { 128 };
        let p = SincInterpolationParameters {
            sinc_len: taps,
            f_cutoff: 0.95,
            interpolation: SincInterpolationType::Linear,
            oversampling_factor: taps,
            window: WindowFunction::BlackmanHarris2,
        };
        Ok(Self { r: SincFixedIn::new(ratio, 1.0, p, 1024, 2)?, inp: [Vec::new(), Vec::new()] })
    }

    fn push(&mut self, data: &[f32], out: &mut Vec<f32>, last: bool) -> Result<()> {
        for f in data.chunks_exact(2) {
            self.inp[0].push(f[0]);
            self.inp[1].push(f[1]);
        }
        loop {
            let need = self.r.input_frames_next();
            if self.inp[0].len() < need {
                break;
            }
            let res = self.r.process(&[&self.inp[0][..need], &self.inp[1][..need]], None)?;
            interleave(&res, out);
            self.inp.iter_mut().for_each(|c| {
                c.drain(..need);
            });
        }
        if last && !self.inp[0].is_empty() {
            let res = self.r.process_partial(Some(&[&self.inp[0][..], &self.inp[1][..]]), None)?;
            interleave(&res, out);
            self.inp.iter_mut().for_each(Vec::clear);
        }
        Ok(())
    }
}

fn interleave(ch: &[Vec<f32>], out: &mut Vec<f32>) {
    out.reserve(ch[0].len() * 2);
    for (l, r) in ch[0].iter().zip(&ch[1]) {
        out.extend_from_slice(&[*l, *r]);
    }
}

/// One track being decoded into the output's sample rate.
struct Src {
    id: i64,
    dec: Decoder,
    rs: Option<Rs>,
    gain: f32,
    pending: Vec<f32>,
    scratch: Vec<f32>,
    eof: bool,
    out_frames: u64,
    total_frames: u64,
}

impl Src {
    fn open(path: &Path, id: i64, start: f64, duration: f64, rate: u32, speed: f32, gain: f32) -> Result<(Self, f64)> {
        let mut dec = Decoder::open(path)?;
        let actual = if start > 0.05 { dec.seek(start).unwrap_or(0.0) } else { 0.0 };
        let ratio = rate as f64 / (dec.sample_rate as f64 * speed as f64);
        let rs = if (ratio - 1.0).abs() < 1e-9 { None } else { Some(Rs::new(ratio)?) };
        let total_frames = ((duration - actual).max(0.0) * rate as f64 / speed as f64) as u64;
        Ok((Self { id, dec, rs, gain, pending: Vec::new(), scratch: Vec::new(), eof: false, out_frames: 0, total_frames }, actual))
    }

    fn remaining(&self) -> u64 {
        self.total_frames.saturating_sub(self.out_frames)
    }

    fn exhausted(&self) -> bool {
        self.eof && self.pending.is_empty()
    }

    /// Appends up to `n` frames to `out`; fewer only at end of stream.
    fn take(&mut self, n: usize, out: &mut Vec<f32>) -> usize {
        while self.pending.len() < n * 2 && !self.eof {
            self.scratch.clear();
            let more = self.dec.next_chunk(&mut self.scratch).unwrap_or(false);
            if self.gain != 1.0 {
                self.scratch.iter_mut().for_each(|s| *s *= self.gain);
            }
            match &mut self.rs {
                Some(rs) => {
                    if rs.push(&self.scratch, &mut self.pending, !more).is_err() {
                        self.eof = true;
                    }
                }
                None => self.pending.extend_from_slice(&self.scratch),
            }
            self.eof |= !more;
        }
        let k = (n * 2).min(self.pending.len());
        out.extend(self.pending.drain(..k));
        self.out_frames += (k / 2) as u64;
        k / 2
    }
}

/// Boundary id: the decoded audio ends here and the queue moves on to an external track.
const EXT_NEXT: i64 = -2;
/// How long the external player's state reports are ignored after commanding it.
const EXT_SETTLE: Duration = Duration::from_millis(1500);
/// How far (seconds) a report held during [`EXT_SETTLE`] may be from our own position and still
/// be taken as the position.
const HELD_POSITION_SLACK: f64 = 3.0;

/// A track that's playing in the external (Spotify) player rather than through our output.
struct Ext {
    id: i64,
    uri: String,
    duration: f64,
    /// Position at `at`, extrapolated while playing.
    position: f64,
    at: Instant,
    /// When we last commanded the external player; its reports lag behind for a moment.
    cmd_at: Instant,
    /// The latest report that arrived while settling; applied once the settle time is over, so a
    /// pause made in Spotify right after a command isn't lost.
    held: Option<(f64, f64, bool)>,
}

struct Boundary {
    at: u64,
    id: i64,
    start: f64,
    duration: f64,
}

struct Engine {
    conn: rusqlite::Connection,
    rx: Receiver<Cmd>,
    queue: Arc<Mutex<Queue>>,
    status: Arc<RwLock<Status>>,
    emit: Box<dyn Fn(Event) + Send>,
    out: Option<Output>,
    device: Option<String>,
    volume: f32,
    eq_cfg: settings::Eq,
    eq: Option<Equalizer>,
    cfg: PlaybackCfg,
    cur: Option<Src>,
    xf: Option<Src>,
    xf_len: u64,
    xf_pos: u64,
    gap: u64,
    written: u64,
    bounds: VecDeque<Boundary>,
    ended: bool,
    playing: bool,
    counted: bool,
    stop_after: bool,
    last_emit: Instant,
    last_status: Status,
    mix: Vec<f32>,
    xbuf: Vec<f32>,
    background: bool,
    ext: Option<Ext>,
    limiter: Option<Limiter>,
    /// Output watchdog: last callback count seen, and when it last moved.
    wd_seen: u64,
    wd_at: Instant,
    last_reopen: Option<Instant>,
    resume: Option<(i64, f64)>,
}

/// How far ahead of the device the engine decodes, in seconds.
const LEAD_FOREGROUND: f64 = 0.3;
const LEAD_BACKGROUND: f64 = 3.0;
/// No device callback for this long while we expect sound means the stream died under us.
const STALLED_OUTPUT: Duration = Duration::from_millis(1200);
/// While playing, a state event is sent at least this often (the UI interpolates in between).
const HEARTBEAT: Duration = Duration::from_secs(5);

impl Engine {
    fn new(conn: rusqlite::Connection, rx: Receiver<Cmd>, queue: Arc<Mutex<Queue>>, status: Arc<RwLock<Status>>, i: Init, emit: Box<dyn Fn(Event) + Send>) -> Self {
        Self {
            conn,
            rx,
            queue,
            status,
            emit,
            out: None,
            device: i.device,
            volume: i.volume,
            eq_cfg: i.eq,
            eq: None,
            cfg: i.cfg,
            cur: None,
            xf: None,
            xf_len: 0,
            xf_pos: 0,
            gap: 0,
            written: 0,
            bounds: VecDeque::new(),
            ended: false,
            playing: false,
            counted: false,
            stop_after: false,
            last_emit: Instant::now(),
            last_status: Status::default(),
            mix: Vec::new(),
            xbuf: Vec::new(),
            background: false,
            ext: None,
            limiter: None,
            wd_seen: 0,
            wd_at: Instant::now(),
            last_reopen: None,
            resume: None,
        }
    }

    fn run(mut self) {
        loop {
            match self.rx.recv_timeout(self.wait()) {
                Ok(c) => self.handle(c),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            while let Ok(c) = self.rx.try_recv() {
                self.handle(c);
            }
            self.apply_held_ext();
            if self.playing {
                if self.ext.is_none() {
                    self.fill();
                }
                self.track_position();
            }
            self.watchdog();
            if let Some(o) = &mut self.out {
                o.idle();
            }
            self.publish(false);
        }
    }

    /// Frames to keep decoded ahead of the device.
    fn target(&self) -> u64 {
        let lead = if self.background { LEAD_BACKGROUND } else { LEAD_FOREGROUND };
        (self.rate() as f64 * lead) as u64
    }

    /// How long the player thread can sleep before it has something to do: refill the buffer
    /// once it is half drained, notice a track boundary, or count a play. Commands still wake
    /// it immediately through the channel.
    fn wait(&self) -> Duration {
        if let Some(e) = &self.ext {
            return Duration::from_millis(if self.playing || e.held.is_some() { 250 } else { 5000 });
        }
        let Some(o) = &self.out else { return IDLE_WAIT };
        if !self.playing {
            // Paused: only the fade-out has to finish (then the stream is stopped); after that
            // there's nothing to do until a command arrives.
            return if o.running() { Duration::from_millis(50) } else { IDLE_WAIT };
        }
        if !o.flushed() {
            return Duration::from_millis(20);
        }
        let rate = o.rate as f64;
        let played = o.played();
        let buffered = self.written.saturating_sub(played);
        let mut secs = buffered.saturating_sub(self.target() / 2) as f64 / rate;
        if let Some(b) = self.bounds.get(1) {
            secs = secs.min(b.at.saturating_sub(played) as f64 / rate);
        }
        if !self.counted {
            if let Some(b) = self.bounds.front().filter(|b| b.duration > 0.0) {
                let need = (b.duration * 0.5).min(30.0);
                secs = secs.min((need - self.position()).max(0.0) / self.cfg.speed.max(0.1) as f64);
            }
        }
        wait_clamp(secs)
    }

    fn rate(&self) -> u32 {
        self.out.as_ref().map_or(48000, |o| o.rate)
    }

    /// Drops the output stream and reopens it (on `self.device`, or the current default),
    /// resuming the audible song where it was.
    fn reopen_output(&mut self) {
        self.last_reopen = Some(Instant::now());
        if self.ext.is_some() {
            // Spotify has its own output; ours is reopened on the next local track.
            self.out = None;
            self.publish(true);
            return;
        }
        let pos = self.position();
        let id = self.audible();
        let playing = self.playing;
        self.out = None;
        if let Some(id) = id {
            if let Err(e) = self.load(id, pos, playing) {
                // No usable output right now: stop claiming to play.
                (self.emit)(Event::Error(format!("{e:#}")));
                self.playing = false;
            }
        }
    }

    /// Notices an output stream that died without telling us (iOS stops the audio unit on an
    /// interruption; a device can vanish) and rebuilds it, instead of sitting "playing" in
    /// silence with the position frozen.
    fn watchdog(&mut self) {
        let Some(o) = &self.out else { return };
        let expect_sound = o.running() && (self.playing || !o.flushed());
        let seen = o.callbacks();
        if o.failed() || !expect_sound || seen != self.wd_seen {
            let failed = o.failed();
            self.wd_seen = seen;
            self.wd_at = Instant::now();
            if !failed {
                return;
            }
        } else if self.wd_at.elapsed() < STALLED_OUTPUT {
            return;
        }
        if self.last_reopen.is_some_and(|t| t.elapsed() < Duration::from_secs(3)) {
            return;
        }
        eprintln!("audio: output stopped responding, reopening it");
        self.reopen_output();
        self.wd_at = Instant::now();
        self.publish(true);
    }

    /// Applies an external-player report that came in while it was settling.
    fn apply_held_ext(&mut self) {
        let expected = self.position();
        let Some(e) = self.ext.as_mut() else { return };
        if e.cmd_at.elapsed() <= EXT_SETTLE {
            return;
        }
        if let Some((position, duration, playing)) = e.held.take() {
            // This report came in while the last command was settling, so it may predate it:
            // Spotify keeps reporting the old position for a moment after a seek. Its position
            // only counts if it agrees with ours (the next report, after settling, applies as is);
            // its play/pause state always does.
            e.position = if (position - expected).abs() <= HELD_POSITION_SLACK { position } else { expected };
            e.at = Instant::now();
            if duration > 0.0 {
                e.duration = duration;
            }
            self.playing = playing;
        }
    }

    fn ensure_output(&mut self) -> Result<()> {
        if self.out.is_none() {
            let o = Output::open(self.device.as_deref(), self.volume)?;
            self.eq = Some(Equalizer::new(&self.eq_cfg, o.rate));
            self.limiter = (MAKEUP_DB > 0.0).then(|| Limiter::new(MAKEUP_DB, o.rate));
            self.wd_seen = o.callbacks();
            self.wd_at = Instant::now();
            self.written = o.played();
            self.out = Some(o);
        }
        Ok(())
    }

    fn handle(&mut self, c: Cmd) {
        match c {
            Cmd::Load { id, start, play } => {
                if let Err(e) = self.load(id, start, play) {
                    (self.emit)(Event::Error(format!("{e:#}")));
                    // Without an output device every track would fail; only skip genuinely broken files.
                    if self.out.is_some() {
                        self.skip_broken(id);
                    }
                }
            }
            Cmd::SetPlaying(on) => self.set_playing(on),
            Cmd::ResumeAt { id, position } => {
                self.resume = Some((id, position));
                // Show the remembered spot until something is loaded.
                if self.bounds.is_empty() && self.ext.is_none() {
                    let st = Status { track_id: Some(id), playing: false, position, duration: 0.0 };
                    *self.status.write() = st;
                }
            }
            Cmd::Toggle => self.set_playing(!self.playing),
            Cmd::Seek(s) => self.seek(s),
            Cmd::Next => {
                let next = self.queue.lock().skip_next();
                self.load_or_stop(next);
            }
            Cmd::Prev => {
                if self.position() > 3.0 {
                    self.seek(0.0);
                } else {
                    let prev = self.queue.lock().skip_prev();
                    self.load_or_stop(prev);
                }
            }
            Cmd::Stop => self.stop(),
            Cmd::Database(path) => {
                self.stop();
                match db::open(&path) {
                    Ok(c) => self.conn = c,
                    Err(e) => (self.emit)(Event::Error(format!("Couldn't open library: {e:#}"))),
                }
            }
            Cmd::Volume(v) => {
                self.volume = v;
                (self.emit)(Event::External(ExtCmd::Volume(v)));
                if let Some(o) = &self.out {
                    o.set_volume(v);
                }
            }
            Cmd::Eq(e) => {
                self.eq = Some(Equalizer::new(&e, self.rate()));
                self.eq_cfg = e;
            }
            Cmd::Config(c) => {
                let rebuild = c.speed != self.cfg.speed;
                let regain = c.replaygain != self.cfg.replaygain || c.rg_preamp != self.cfg.rg_preamp;
                self.cfg = c;
                if regain {
                    // Both songs of a crossfade.
                    for src in [&mut self.cur, &mut self.xf].into_iter().flatten() {
                        src.gain = rg_gain(&self.conn, src.id, &self.cfg);
                    }
                }
                if rebuild {
                    self.rebuild();
                }
            }
            Cmd::DefaultOutputChanged => {
                if self.device.is_none() {
                    self.reopen_output();
                }
            }
            Cmd::Device(d) => {
                self.device = d;
                self.reopen_output();
            }
            Cmd::RestartOutput { resume } => {
                if self.ext.is_none() && self.out.is_some() {
                    self.reopen_output();
                }
                if let Some(on) = resume {
                    self.set_playing(on);
                }
            }
            Cmd::StopAfterCurrent(on) => {
                self.stop_after = on;
                // A pre-buffered next song (gapless/crossfade) has to go, or come back.
                if self.bounds.len() > 1 || self.xf.is_some() || self.cur.as_ref().is_some_and(|c| Some(c.id) != self.audible()) || !on {
                    self.rebuild();
                }
            }
            Cmd::Background(on) => self.background = on,
            Cmd::ExtState { uri, position, duration, playing } => {
                if let Some(e) = self.ext.as_mut().filter(|e| e.uri == uri) {
                    // Reports right after a command may still describe the old state; keep the
                    // newest one and apply it once things have settled.
                    e.held = Some((position, duration, playing));
                    self.apply_held_ext();
                }
            }
            Cmd::ExtEnded(uri) => {
                if self.ext.as_ref().is_some_and(|e| e.uri == uri) {
                    self.ext_ended();
                }
            }
            Cmd::QueueChanged => {
                // If the next track was already pre-buffered, make sure it is still the right one.
                let expected = self.queue.lock().peek_next();
                let buffered = self.bounds.get(1).map(|b| b.id).or_else(|| self.xf.as_ref().map(|x| x.id));
                let prefetched_next = self.cur.as_ref().is_some_and(|c| Some(c.id) != self.audible());
                if (buffered.is_some() || prefetched_next) && buffered != expected {
                    self.rebuild();
                }
            }
        }
        self.publish(true);
    }

    fn load_or_stop(&mut self, id: Option<i64>) {
        match id {
            Some(id) => self.handle(Cmd::Load { id, start: 0.0, play: true }),
            None => self.stop(),
        }
    }

    /// A file failed to open: move past it rather than stalling.
    fn skip_broken(&mut self, id: i64) {
        let next = {
            let mut q = self.queue.lock();
            if q.current() == Some(id) && q.pos + 1 < q.items.len() { q.skip_next() } else { None }
        };
        match next {
            Some(n) if n != id => self.handle(Cmd::Load { id: n, start: 0.0, play: true }),
            _ => self.stop(),
        }
    }

    fn open_src(&self, id: i64, start: f64) -> Result<(Src, f64, f64)> {
        let t = db::track(&self.conn, id)?.ok_or_else(|| anyhow!("track {id} is no longer in the library"))?;
        let gain = rg_gain(&self.conn, id, &self.cfg);
        let (src, actual) = Src::open(Path::new(&t.path), id, start, t.duration, self.rate(), self.cfg.speed, gain)
            .map_err(|e| anyhow!("can't play \"{}\": {e}", t.title))?;
        Ok((src, actual, t.duration))
    }

    fn load(&mut self, id: i64, start: f64, play: bool) -> Result<()> {
        self.resume = None;
        let t = db::track(&self.conn, id)?.ok_or_else(|| anyhow!("track {id} is no longer in the library"))?;
        if t.path.starts_with(crate::spotify::PREFIX) {
            return Ok(self.load_ext(id, t.path, t.duration, start, play));
        }
        if self.ext.take().is_some() {
            (self.emit)(Event::External(ExtCmd::Pause));
        }
        self.ensure_output()?;
        let (src, actual, duration) = self.open_src(id, start)?;
        if let Some(o) = &mut self.out {
            o.flush();
        }
        let changed = self.audible() != Some(id);
        self.cur = Some(src);
        self.xf = None;
        self.gap = 0;
        self.ended = false;
        self.bounds.clear();
        self.bounds.push_back(Boundary { at: self.written, id, start: actual, duration });
        if changed || start < 0.05 {
            self.counted = false;
        }
        if changed {
            (self.emit)(Event::Track(Some(id)));
        }
        self.set_playing(play);
        Ok(())
    }

    /// Hands playback to the external (Spotify) player: our own output goes quiet.
    fn load_ext(&mut self, id: i64, uri: String, duration: f64, start: f64, play: bool) {
        if let Some(o) = &mut self.out {
            o.set_playing(false);
            o.flush();
        }
        let changed = self.current() != Some(id);
        self.cur = None;
        self.xf = None;
        self.gap = 0;
        self.ended = false;
        self.bounds.clear();
        let same = self.ext.as_ref().is_some_and(|e| e.id == id);
        self.ext = Some(Ext { id, uri: uri.clone(), duration, position: start, at: Instant::now(), cmd_at: Instant::now(), held: None });
        if changed || start < 0.05 {
            self.counted = false;
        }
        if changed {
            (self.emit)(Event::Track(Some(id)));
        }
        let cmd = if same && start > 0.05 { ExtCmd::Seek(start) } else { ExtCmd::Play { uri, start, play } };
        (self.emit)(Event::External(cmd));
        if same && start > 0.05 {
            (self.emit)(Event::External(if play { ExtCmd::Resume } else { ExtCmd::Pause }));
        }
        self.playing = play;
    }

    /// The external track finished: move on like a decoded track reaching its end.
    fn ext_ended(&mut self) {
        if std::mem::take(&mut self.stop_after) {
            let next = self.queue.lock().advance();
            match next {
                Some(n) => self.handle(Cmd::Load { id: n, start: 0.0, play: false }),
                None => self.stop(),
            }
            (self.emit)(Event::Slept);
            return;
        }
        let next = self.queue.lock().advance();
        self.load_or_stop(next);
    }

    /// Re-decodes from the current position (used when buffered audio is stale).
    fn rebuild(&mut self) {
        if self.ext.is_some() {
            return;
        }
        if let Some(id) = self.audible() {
            let pos = self.position();
            if let Err(e) = self.load(id, pos, self.playing) {
                (self.emit)(Event::Error(format!("{e:#}")));
            }
        }
    }

    fn seek(&mut self, s: f64) {
        if let Some(e) = &mut self.ext {
            let s = s.clamp(0.0, (e.duration - 0.5).max(0.0));
            e.position = s;
            e.at = Instant::now();
            e.cmd_at = Instant::now();
            e.held = None;
            (self.emit)(Event::External(ExtCmd::Seek(s)));
            return;
        }
        let Some(id) = self.audible() else { return };
        let dur = self.bounds.front().map_or(0.0, |b| b.duration);
        let s = s.clamp(0.0, (dur - 0.25).max(0.0));
        if let Err(e) = self.load(id, s, self.playing) {
            (self.emit)(Event::Error(format!("{e:#}")));
        }
    }

    fn set_playing(&mut self, on: bool) {
        if let Some(e) = &mut self.ext {
            if on != self.playing {
                // Freeze or restart the extrapolated position.
                e.position = Self::ext_pos(e, self.playing);
                e.at = Instant::now();
                e.cmd_at = Instant::now();
                e.held = None;
                (self.emit)(Event::External(if on { ExtCmd::Resume } else { ExtCmd::Pause }));
            }
            self.playing = on;
            return;
        }
        if on && self.bounds.is_empty() {
            let id = self.queue.lock().current();
            if let Some(id) = id {
                let start = self.resume.filter(|(r, _)| *r == id).map_or(0.0, |(_, p)| p);
                self.handle(Cmd::Load { id, start, play: true });
            }
            return;
        }
        self.playing = on && !self.bounds.is_empty();
        #[cfg(target_os = "ios")]
        if self.playing {
            crate::native::activate_audio();
        }
        if let Some(o) = &mut self.out {
            o.set_playing(self.playing);
        }
    }

    fn stop(&mut self) {
        if self.ext.take().is_some() {
            (self.emit)(Event::External(ExtCmd::Pause));
        }
        if let Some(o) = &mut self.out {
            o.set_playing(false);
            o.flush();
        }
        self.playing = false;
        self.cur = None;
        self.xf = None;
        self.bounds.clear();
        self.ended = false;
        (self.emit)(Event::Track(None));
    }

    fn audible(&self) -> Option<i64> {
        self.bounds.front().map(|b| b.id)
    }

    /// The track being heard, whichever player is producing it.
    fn current(&self) -> Option<i64> {
        self.ext.as_ref().map(|e| e.id).or_else(|| self.audible())
    }

    fn ext_pos(e: &Ext, playing: bool) -> f64 {
        let p = e.position + if playing { e.at.elapsed().as_secs_f64() } else { 0.0 };
        if e.duration > 0.0 { p.min(e.duration) } else { p }
    }

    fn position(&self) -> f64 {
        if let Some(e) = &self.ext {
            return Self::ext_pos(e, self.playing);
        }
        let (Some(b), Some(o)) = (self.bounds.front(), &self.out) else { return 0.0 };
        let played = o.played().saturating_sub(b.at);
        (b.start + played as f64 / o.rate as f64 * self.cfg.speed as f64).min(b.duration)
    }

    fn next_src(&mut self) -> Option<(Src, f64, f64)> {
        if self.stop_after {
            return None;
        }
        let next = self.queue.lock().peek_next()?;
        if self.is_ext(next) {
            return None;
        }
        match self.open_src(next, 0.0) {
            Ok(s) => Some(s),
            Err(e) => {
                (self.emit)(Event::Error(format!("{e:#}")));
                None
            }
        }
    }

    fn is_ext(&self, id: i64) -> bool {
        db::track(&self.conn, id).ok().flatten().is_some_and(|t| t.path.starts_with(crate::spotify::PREFIX))
    }

    fn fill(&mut self) {
        let Some(out) = &self.out else { return };
        if !out.flushed() {
            return;
        }
        let rate = out.rate;
        let target = self.target();
        loop {
            let space = self.out.as_ref().map_or(0, |o| {
                let buffered = self.written.saturating_sub(o.played());
                (o.prod.slots() / 2).min(target.saturating_sub(buffered) as usize)
            });
            if space < 256 || (self.cur.is_none() && self.gap == 0) {
                break;
            }
            let n = space.min(4096);
            self.mix.clear();

            if self.gap > 0 {
                let g = (self.gap as usize).min(n);
                self.mix.resize(g * 2, 0.0);
                self.gap -= g as u64;
            } else if let Some(cur) = &mut self.cur {
                // Start a crossfade when the current track is close to its end.
                let xf_frames = (self.cfg.crossfade.max(0.0) as f64 * rate as f64 / self.cfg.speed as f64) as u64;
                let start_xf = self.xf.is_none() && xf_frames > 0 && cur.remaining() <= xf_frames && !cur.exhausted();
                let remaining = cur.remaining();
                if start_xf {
                    if let Some((src, start, dur)) = self.next_src() {
                        self.bounds.push_back(Boundary { at: self.written, id: src.id, start, duration: dur });
                        self.xf_len = remaining.max(1);
                        self.xf_pos = 0;
                        self.xf = Some(src);
                    }
                }
                let cur = self.cur.as_mut().expect("checked above");
                let got = cur.take(n, &mut self.mix);
                if let Some(x) = &mut self.xf {
                    self.xbuf.clear();
                    let gx = x.take(n, &mut self.xbuf);
                    let len = got.max(gx);
                    self.mix.resize(len * 2, 0.0);
                    for i in 0..len {
                        let t = ((self.xf_pos + i as u64) as f32 / self.xf_len as f32).min(1.0);
                        let (a, b) = ((t * FRAC_PI_2).cos(), (t * FRAC_PI_2).sin());
                        for c in 0..2 {
                            let xs = self.xbuf.get(i * 2 + c).copied().unwrap_or(0.0);
                            self.mix[i * 2 + c] = self.mix[i * 2 + c] * a + xs * b;
                        }
                    }
                    self.xf_pos += len as u64;
                    if self.cur.as_ref().is_some_and(Src::exhausted) {
                        self.cur = self.xf.take();
                    }
                } else if got < n && cur.exhausted() {
                    // Gapless hand-over to the next track.
                    let at = self.written + got as u64;
                    match self.next_src() {
                        Some((src, start, dur)) => {
                            self.bounds.push_back(Boundary { at: at + self.gap_len(rate), id: src.id, start, duration: dur });
                            self.gap = self.gap_len(rate);
                            self.cur = Some(src);
                        }
                        None => {
                            self.cur = None;
                            self.ended = true;
                            let ext_next = !self.stop_after && self.queue.lock().peek_next().is_some_and(|n| self.is_ext(n));
                            let id = if ext_next { EXT_NEXT } else { -1 };
                            self.bounds.push_back(Boundary { at, id, start: 0.0, duration: 0.0 });
                        }
                    }
                }
            }

            if self.mix.is_empty() {
                break;
            }
            if let Some(eq) = &mut self.eq {
                eq.process(&mut self.mix);
            }
            if let Some(l) = &mut self.limiter {
                l.process(&mut self.mix);
            }
            let o = self.out.as_mut().expect("output exists");
            if let Ok(chunk) = o.prod.write_chunk_uninit(self.mix.len()) {
                chunk.fill_from_iter(self.mix.iter().copied());
                self.written += (self.mix.len() / 2) as u64;
            }
        }
    }

    fn gap_len(&self, rate: u32) -> u64 {
        if self.cfg.gapless { 0 } else { rate as u64 / 2 }
    }

    /// Advances the audible track as the device plays past buffered boundaries.
    fn track_position(&mut self) {
        if let Some(e) = &self.ext {
            let (id, dur) = (e.id, e.duration);
            if !self.counted && dur > 0.0 && self.position() >= (dur * 0.5).min(30.0) {
                self.counted = true;
                (self.emit)(Event::Played(id));
            }
            return;
        }
        let Some(o) = &self.out else { return };
        let played = o.played();
        while self.bounds.len() > 1 && played >= self.bounds[1].at {
            self.bounds.pop_front();
            let id = self.bounds[0].id;
            self.counted = false;
            if id == EXT_NEXT {
                // Our audio has drained; the next song plays in Spotify.
                self.ended = false;
                let next = self.queue.lock().advance();
                self.load_or_stop(next);
                return;
            }
            if id < 0 {
                if std::mem::take(&mut self.stop_after) {
                    // Sleep timer: park on the next song, paused, instead of unloading.
                    self.ended = false;
                    let next = self.queue.lock().advance();
                    match next {
                        Some(n) => self.handle(Cmd::Load { id: n, start: 0.0, play: false }),
                        None => self.stop(),
                    }
                    (self.emit)(Event::Slept);
                    return;
                }
                self.stop();
                return;
            }
            self.queue.lock().advance();
            (self.emit)(Event::Track(Some(id)));
        }
        if !self.counted {
            if let Some(b) = self.bounds.front() {
                let need = (b.duration * 0.5).min(30.0);
                if b.duration > 0.0 && self.position() >= need {
                    self.counted = true;
                    (self.emit)(Event::Played(b.id));
                }
            }
        }
    }

    fn publish(&mut self, force: bool) {
        let st = Status {
            track_id: self.current().filter(|&i| i >= 0),
            playing: self.playing,
            position: self.position(),
            duration: self.ext.as_ref().map_or_else(|| self.bounds.front().map_or(0.0, |b| b.duration), |e| e.duration),
        };
        *self.status.write() = st.clone();
        let due = self.playing && self.last_emit.elapsed() >= HEARTBEAT;
        let changed = st.playing != self.last_status.playing || st.track_id != self.last_status.track_id;
        if force || due || changed {
            self.last_emit = Instant::now();
            self.last_status = st.clone();
            (self.emit)(Event::State(st));
        }
    }
}

/// How long the player thread sleeps when nothing is playing (commands still wake it at once).
const IDLE_WAIT: Duration = Duration::from_secs(30);

fn wait_clamp(secs: f64) -> Duration {
    Duration::from_secs_f64(secs.clamp(0.005, 2.0))
}

fn rg_gain(conn: &rusqlite::Connection, id: i64, cfg: &PlaybackCfg) -> f32 {
    let (t, a) = db::replaygain(conn, id).unwrap_or((None, None));
    let g = match cfg.replaygain {
        ReplayGain::Off => return 1.0,
        ReplayGain::Track => t.or(a),
        ReplayGain::Album => a.or(t),
    };
    // Untagged files get only the preamp; boosts are capped to limit clipping.
    10f32.powf((g.unwrap_or(0.0) + cfg.rg_preamp) / 20.0).min(4.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_is_clamped() {
        assert_eq!(wait_clamp(0.0), Duration::from_millis(5));
        assert_eq!(wait_clamp(-3.0), Duration::from_millis(5));
        assert_eq!(wait_clamp(0.15), Duration::from_secs_f64(0.15));
        assert_eq!(wait_clamp(9.0), Duration::from_secs(2));
    }
}
