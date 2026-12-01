//! Offline downloads (iOS): Navidrome songs kept on the device so they play without a
//! connection.
//!
//! The user *pins* things: a single song, or a collection (album, artist, folder, Navidrome
//! playlist). Pins live in the Navidrome database (`offline_pins`); the songs they stand for are
//! worked out again whenever pins change or the library syncs, so a downloaded playlist picks up
//! songs added to it on the server. Files are kept in `<app data>/offline` (Application Support:
//! unlike Caches, iOS doesn't purge it):
//! - `songs/<song id>`: the original file, as streamed with `format=raw`.
//! - `covers/<cover id>`: the cover art's original bytes, so artwork shows offline too.
//!
//! Lyrics of downloaded songs are fetched as well (they're cached in the database).
//!
//! The player prefers a downloaded file over the network and the queue cache (`audio::decoder`),
//! and the queue cache skips songs that are downloaded.
//!
//! "Offline" (Navidrome unreachable) is tracked here too: in that state the app stays in
//! Navidrome mode on the synced library instead of falling back to local files.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use anyhow::Result;
use parking_lot::Mutex;
use rusqlite::{params, Connection};
use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::library::{self, db};

const PARALLEL: usize = 2;
/// Collection kinds that can be pinned (smart playlists change all the time, so they can't).
const KINDS: [&str; 4] = ["album", "artist", "folder", "playlist"];

static DIR: OnceLock<PathBuf> = OnceLock::new();
static DB: OnceLock<PathBuf> = OnceLock::new();
static APP: OnceLock<AppHandle> = OnceLock::new();
static OFFLINE: AtomicBool = AtomicBool::new(false);
static STATE: Mutex<State> = Mutex::new(State::new());

#[derive(Clone)]
struct Want {
    song: String,
    cover: Option<String>,
    track: Option<db::Track>,
}

struct State {
    /// Songs the pins stand for, in pin order.
    wanted: Vec<Want>,
    inflight: Vec<String>,
    /// Songs whose last download failed (retried on the next reconcile).
    failed: Vec<String>,
    last_emit: Option<Instant>,
}

impl State {
    const fn new() -> Self {
        Self { wanted: Vec::new(), inflight: Vec::new(), failed: Vec::new(), last_emit: None }
    }
}

#[derive(Clone, Debug, Serialize, Default)]
pub struct Pin {
    pub kind: String,
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Default)]
pub struct Status {
    /// Downloads are available (iOS).
    pub enabled: bool,
    /// Navidrome can't be reached; only downloaded songs play.
    pub offline: bool,
    pub pins: Vec<Pin>,
    /// Songs the pins stand for, and how many of them are on the device.
    pub total: usize,
    pub done: usize,
    pub failed: usize,
    /// Titles of the songs downloading now.
    pub downloading: Vec<String>,
    /// Disk space used by downloads, in bytes.
    pub bytes: u64,
    /// Library track ids (in the Navidrome database) of downloaded songs.
    pub track_ids: Vec<i64>,
}

fn like_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}

fn safe(id: &str) -> String {
    id.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_', "_")
}

/// Enables downloads. `data`: app data dir; `db_path`: the Navidrome database.
#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
pub fn init(app: &AppHandle, data: &Path, db_path: &Path) {
    let dir = data.join("offline");
    for sub in ["songs", "covers"] {
        let _ = std::fs::create_dir_all(dir.join(sub));
    }
    // Half-finished downloads from the last run.
    if let Ok(rd) = std::fs::read_dir(dir.join("songs")) {
        for e in rd.flatten() {
            if e.path().extension().is_some_and(|x| x == "dl") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let _ = DIR.set(dir);
    let _ = DB.set(db_path.to_path_buf());
    let _ = APP.set(app.clone());
    reconcile();
}

pub fn enabled() -> bool {
    DIR.get().is_some()
}

fn song_path(id: &str) -> Option<PathBuf> {
    DIR.get().map(|d| d.join("songs").join(safe(id)))
}

fn cover_path(id: &str) -> Option<PathBuf> {
    DIR.get().map(|d| d.join("covers").join(safe(id)))
}

/// The downloaded file of a Navidrome song.
pub fn file(song_id: &str) -> Option<PathBuf> {
    song_path(song_id).filter(|p| p.is_file())
}

/// Saved cover art (original bytes) for a Navidrome cover id.
pub fn cover(cover_id: &str) -> Option<Vec<u8>> {
    cover_path(cover_id).and_then(|p| std::fs::read(p).ok())
}

// ---------- offline state ----------

pub fn is_offline() -> bool {
    OFFLINE.load(Ordering::Acquire)
}

/// The library sync reached Navidrome (`false`) or couldn't (`true`).
pub fn set_offline(on: bool) {
    if OFFLINE.swap(on, Ordering::AcqRel) != on {
        emit(true);
        // Back online: retry anything that failed.
        if !on {
            STATE.lock().failed.clear();
            pump();
            crate::cache::retry_failed();
        }
    }
}

// ---------- pins ----------

fn open() -> Result<Connection> {
    let path = DB.get().ok_or_else(|| anyhow::anyhow!("downloads aren't available here"))?;
    db::open(path)
}

fn pins(conn: &Connection) -> Result<Vec<Pin>> {
    let mut st = conn.prepare("SELECT kind, key, name FROM offline_pins ORDER BY added_at")?;
    let rows = st.query_map([], |r| Ok(Pin { kind: r.get(0)?, id: r.get(1)?, name: r.get(2)? }))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Pins or unpins a song (`kind` "song", `id` = library track id) or a collection.
pub fn set_pin(kind: &str, id: &str, name: &str, on: bool) -> Result<()> {
    let conn = open()?;
    let (kind, key) = if kind == "song" {
        let tid: i64 = id.parse()?;
        let t = db::track(&conn, tid)?.ok_or_else(|| anyhow::anyhow!("unknown song"))?;
        let sid = crate::navidrome::song_id(&t.path).ok_or_else(|| anyhow::anyhow!("only Navidrome songs can be downloaded"))?;
        ("song", sid.to_string())
    } else if KINDS.contains(&kind) {
        if kind == "playlist" && !id.starts_with("nd:") {
            anyhow::bail!("smart playlists can't be downloaded");
        }
        (kind, id.to_string())
    } else {
        anyhow::bail!("can't download a {kind}");
    };
    if on {
        conn.execute(
            "INSERT OR IGNORE INTO offline_pins(kind, key, name, added_at) VALUES(?1, ?2, ?3, ?4)",
            params![kind, key, name, db::now()],
        )?;
    } else {
        conn.execute("DELETE FROM offline_pins WHERE kind = ?1 AND key = ?2", params![kind, key])?;
    }
    reconcile();
    Ok(())
}

pub fn clear_all() -> Result<()> {
    open()?.execute("DELETE FROM offline_pins", [])?;
    reconcile();
    Ok(())
}

/// The songs all pins stand for (deduplicated, in pin order).
fn resolve(conn: &Connection) -> Result<Vec<Want>> {
    let covers: HashMap<String, String> = {
        let mut st = conn.prepare("SELECT hash, path FROM covers")?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        rows.filter_map(|r| r.ok()).collect()
    };
    let mut out: Vec<Want> = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |t: Option<db::Track>, song: String| {
        if !seen.insert(song.clone()) {
            return;
        }
        let cover = t
            .as_ref()
            .and_then(|t| t.cover.as_ref())
            .and_then(|h| covers.get(h))
            .and_then(|p| crate::navidrome::cover_id(p))
            .map(String::from);
        out.push(Want { song, cover, track: t });
    };
    for p in pins(conn)? {
        if p.kind == "song" {
            // Song paths are `navidrome://<id>` plus the file extension.
            use rusqlite::OptionalExtension;
            let exact = format!("{}{}", crate::navidrome::PREFIX, p.id);
            let tid: Option<i64> = conn
                .query_row("SELECT id FROM tracks WHERE path = ?1 OR path LIKE ?2 ESCAPE '\\' LIMIT 1", params![exact, format!("{}.%", like_escape(&exact))], |r| r.get(0))
                .optional()?;
            let t = match tid {
                Some(id) => db::track(conn, id)?,
                None => None,
            };
            add(t, p.id.clone());
            continue;
        }
        let Ok(c) = library::collection(conn, &p.kind, &p.id, &[]) else { continue };
        for t in c.tracks {
            if let Some(sid) = crate::navidrome::song_id(&t.path).map(String::from) {
                add(Some(t), sid);
            }
        }
    }
    Ok(out)
}

/// Works out the wanted songs again, deletes files nothing stands for and starts missing
/// downloads. Runs off the calling thread.
pub fn reconcile() {
    if !enabled() {
        return;
    }
    std::thread::Builder::new()
        .name("offline".into())
        .spawn(|| {
            let wanted = match open().and_then(|c| resolve(&c)) {
                Ok(w) => w,
                Err(e) => {
                    eprintln!("offline: {e:#}");
                    return;
                }
            };
            let songs: HashSet<String> = wanted.iter().map(|w| safe(&w.song)).collect();
            let covers: HashSet<String> = wanted.iter().filter_map(|w| w.cover.as_deref()).map(safe).collect();
            STATE.lock().wanted = wanted;
            let dir = DIR.get().expect("enabled");
            prune(&dir.join("songs"), &songs);
            prune(&dir.join("covers"), &covers);
            emit(true);
            pump();
        })
        .ok();
}

fn prune(dir: &Path, keep: &HashSet<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        // In-flight downloads clean themselves up when they notice they're unwanted.
        if !name.ends_with(".dl") && !keep.contains(&name) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

fn is_wanted(id: &str) -> bool {
    STATE.lock().wanted.iter().any(|w| w.song == id)
}

// ---------- downloading ----------

fn pump() {
    if is_offline() {
        return;
    }
    let mut st = STATE.lock();
    while st.inflight.len() < PARALLEL {
        let next = st.wanted.iter().find(|w| !st.inflight.contains(&w.song) && !st.failed.contains(&w.song) && file(&w.song).is_none()).cloned();
        let Some(w) = next else { break };
        st.inflight.push(w.song.clone());
        let spawned = std::thread::Builder::new().name("offline-dl".into()).spawn({
            let w = w.clone();
            move || {
                let res = fetch(&w);
                {
                    let mut st = STATE.lock();
                    st.inflight.retain(|i| *i != w.song);
                    if let Err(e) = &res {
                        eprintln!("offline {}: {e:#}", w.song);
                        if !st.failed.contains(&w.song) {
                            st.failed.push(w.song.clone());
                        }
                    }
                }
                emit(true);
                pump();
            }
        });
        if spawned.is_err() {
            st.inflight.retain(|i| *i != w.song);
            break;
        }
    }
    drop(st);
    emit(false);
}

fn fetch(w: &Want) -> Result<()> {
    let dest = song_path(&w.song).ok_or_else(|| anyhow::anyhow!("downloads disabled"))?;
    // The queue cache may already hold the whole song: copy it instead of downloading again.
    if let Some(c) = crate::cache::cached(&w.song) {
        let tmp = dest.with_extension("dl");
        std::fs::copy(&c, &tmp)?;
        std::fs::rename(&tmp, &dest)?;
    } else {
        let tmp = dest.with_extension("dl");
        match crate::navidrome::download(&w.song, &tmp, || is_wanted(&w.song) && !is_offline()) {
            Ok(true) if is_wanted(&w.song) => std::fs::rename(&tmp, &dest)?,
            Ok(_) => {
                let _ = std::fs::remove_file(&tmp);
                return Ok(());
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        }
    }
    if let Some(cid) = &w.cover {
        if let Some(p) = cover_path(cid).filter(|p| !p.is_file()) {
            match crate::navidrome::cover_bytes(cid) {
                Ok(bytes) => {
                    let _ = std::fs::write(p, bytes);
                }
                Err(e) => eprintln!("offline cover {cid}: {e:#}"),
            }
        }
    }
    // Lyrics are cached in the database once fetched; a miss is fine.
    if let Some(t) = &w.track {
        if let Ok(conn) = open() {
            let _ = crate::lyrics::get(&conn, t, false);
        }
    }
    Ok(())
}

// ---------- status ----------

fn dir_size(dir: &Path) -> u64 {
    std::fs::read_dir(dir).map(|rd| rd.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()).unwrap_or(0)
}

pub fn status() -> Status {
    if !enabled() {
        return Status::default();
    }
    let (wanted, inflight, failed) = {
        let st = STATE.lock();
        (st.wanted.clone(), st.inflight.clone(), st.failed.len())
    };
    let done: Vec<&Want> = wanted.iter().filter(|w| file(&w.song).is_some()).collect();
    let dir = DIR.get().expect("enabled");
    Status {
        enabled: true,
        offline: is_offline(),
        pins: open().and_then(|c| pins(&c)).unwrap_or_default(),
        total: wanted.len(),
        done: done.len(),
        failed,
        downloading: wanted.iter().filter(|w| inflight.contains(&w.song)).map(|w| w.track.as_ref().map_or_else(|| w.song.clone(), |t| t.title.clone())).collect(),
        bytes: dir_size(&dir.join("songs")) + dir_size(&dir.join("covers")),
        track_ids: done.iter().filter_map(|w| w.track.as_ref().map(|t| t.id)).collect(),
    }
}

/// Sends the current download status to the UI (after it was skipped in the background).
pub fn refresh() {
    emit(true);
}

/// Tells the UI. `force`: always; otherwise at most twice a second (progress).
fn emit(force: bool) {
    let Some(app) = APP.get() else { return };
    // Building the status checks every downloaded file; nobody sees it in the background.
    if crate::in_background() {
        return;
    }
    {
        let mut st = STATE.lock();
        if !force && st.last_emit.is_some_and(|t| t.elapsed() < Duration::from_millis(500)) {
            return;
        }
        st.last_emit = Some(Instant::now());
    }
    let _ = app.emit("offline://changed", status());
}

// ---------- commands ----------

#[tauri::command]
pub fn offline_status() -> Status {
    status()
}

#[tauri::command]
pub async fn offline_pin(kind: String, id: String, name: String, on: bool) -> crate::Res<Status> {
    tauri::async_runtime::spawn_blocking(move || set_pin(&kind, &id, &name, on).map(|_| status()))
        .await
        .map_err(crate::err)?
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub async fn offline_clear() -> crate::Res<Status> {
    tauri::async_runtime::spawn_blocking(|| clear_all().map(|_| status())).await.map_err(crate::err)?.map_err(|e| format!("{e:#}"))
}

/// Downloaded songs as library tracks (the Downloads page).
#[tauri::command]
pub async fn offline_tracks() -> crate::Res<Vec<db::Track>> {
    tauri::async_runtime::spawn_blocking(|| {
        let ids = status().track_ids;
        let conn = open()?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(t) = db::track(&conn, id)? {
                out.push(t);
            }
        }
        Ok::<_, anyhow::Error>(out)
    })
    .await
    .map_err(crate::err)?
    .map_err(|e| format!("{e:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library() -> (Connection, PathBuf) {
        let path = std::env::temp_dir().join(format!("coffi-offline-test-{}-{:?}.db", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_file(&path);
        let conn = db::open(&path).unwrap();
        let songs = [
            ("navidrome://a1.flac", "One", "Album A", "Artist", Some("ca")),
            ("navidrome://a2.mp3", "Two", "Album A", "Artist", Some("ca")),
            ("navidrome://b1.flac", "Three", "Album B", "Other", None),
            ("navidrome://a1x.flac", "Lookalike", "Album C", "Other", None),
        ];
        for (path, title, album, artist, cover) in songs {
            conn.execute(
                "INSERT INTO tracks(path, dir, mtime, title, artist, album, album_artist, duration, codec, cover, added_at) VALUES(?1, 'Navidrome', 0, ?2, ?3, ?4, ?3, 60, 'flac', ?5, 0)",
                params![path, title, artist, album, cover],
            )
            .unwrap();
        }
        conn.execute("INSERT INTO covers(hash, path, embedded) VALUES('ca', 'navidrome:al-1', 0)", []).unwrap();
        (conn, path)
    }

    fn pin(conn: &Connection, kind: &str, key: &str) {
        conn.execute("INSERT INTO offline_pins(kind, key, name, added_at) VALUES(?1, ?2, '', ?3)", params![kind, key, db::now()]).unwrap();
    }

    #[test]
    fn album_and_song_pins_resolve_to_unique_songs() {
        let (conn, path) = library();
        pin(&conn, "album", "Artist\u{1f}Album A");
        pin(&conn, "song", "a1"); // already part of the album
        pin(&conn, "song", "b1");
        let w = resolve(&conn).unwrap();
        let ids: Vec<&str> = w.iter().map(|w| w.song.as_str()).collect();
        assert_eq!(ids, ["a1", "a2", "b1"]);
        // Album art comes along, by Navidrome cover id.
        assert_eq!(w[0].cover.as_deref(), Some("al-1"));
        assert_eq!(w[2].cover, None);
        // A song pin finds its track despite the file extension, and not a lookalike id.
        assert_eq!(w[2].track.as_ref().map(|t| t.title.as_str()), Some("Three"));
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn song_pin_ignores_lookalike_ids() {
        let (conn, path) = library();
        pin(&conn, "song", "a1");
        let w = resolve(&conn).unwrap();
        assert_eq!(w.len(), 1);
        assert_eq!(w[0].track.as_ref().map(|t| t.title.as_str()), Some("One"));
        drop(conn);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn like_patterns_are_escaped() {
        assert_eq!(like_escape("a_b%c\\d"), "a\\_b\\%c\\\\d");
    }
}
