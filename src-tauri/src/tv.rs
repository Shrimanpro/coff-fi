//! The TV view: full-screen Now Playing (artwork and synced lyrics) on a second display.
//!
//! - **Mac:** AirPlay to an Apple TV with Control Center → Screen Mirroring → "Use As Separate
//!   Display" (or plug in any screen), then turn on "Show on TV" from the player. macOS won't let
//!   an app start AirPlay itself. While it's on, the view follows the display: it opens when one
//!   appears and closes when it goes away.
//! - **iPhone:** while Screen Mirroring to an Apple TV, the TV shows this view instead of a copy
//!   of the phone screen (setting `tv_display`, on by default); the phone keeps its controls.
//!
//! The view is a second webview window (label `tv`) running the same frontend, which mounts
//! `src/tv/TvApp.svelte` for that label. Sound isn't involved here: it follows the system output
//! (the Apple TV once AirPlay is on); see `audio::Cmd::DefaultOutputChanged`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use parking_lot::Mutex;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::{err, Res};

pub const LABEL: &str = "tv";

/// The user wants the TV view whenever a second display is there.
static ARMED: AtomicBool = AtomicBool::new(false);
/// Set while we close the window ourselves (display gone), so that doesn't count as turning off.
static SELF_CLOSE: AtomicBool = AtomicBool::new(false);
static LAST: Mutex<Option<TvState>> = Mutex::new(None);

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct TvState {
    /// "Show on TV" is on.
    pub on: bool,
    /// Name of the second display, if there is one.
    pub display: Option<String>,
    /// The TV view is open on it.
    pub showing: bool,
}

/// A second display, in physical pixels.
#[derive(Clone, Debug, PartialEq)]
struct Display {
    name: String,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
}

// ---------- finding the second display ----------

/// The first display that isn't the one the main window is on.
#[cfg(desktop)]
fn external(app: &AppHandle) -> Option<Display> {
    let main = app.get_webview_window("main")?;
    let home = main.current_monitor().ok().flatten().or_else(|| main.primary_monitor().ok().flatten())?;
    let key = |m: &tauri::Monitor| (*m.position(), *m.size());
    main.available_monitors().ok()?.into_iter().find(|m| key(m) != key(&home)).map(|m| Display {
        name: m.name().cloned().unwrap_or_else(|| "External display".into()),
        x: m.position().x,
        y: m.position().y,
        w: m.size().width,
        h: m.size().height,
    })
}

/// `UIScreen.screens` beyond the device's own: what Screen Mirroring to an Apple TV adds.
#[cfg(target_os = "ios")]
fn external(app: &AppHandle) -> Option<Display> {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = app.run_on_main_thread(move || unsafe {
        let Some(cls) = AnyClass::get(c"UIScreen") else { return };
        let screens: *mut AnyObject = msg_send![cls, screens];
        let n: usize = msg_send![screens, count];
        #[cfg(debug_assertions)]
        {
            static LAST_DBG: Mutex<String> = Mutex::new(String::new());
            let appcls = AnyClass::get(c"UIApplication").unwrap();
            let uiapp: *mut AnyObject = msg_send![appcls, sharedApplication];
            let scenes: *mut AnyObject = msg_send![uiapp, connectedScenes];
            let all: *mut AnyObject = msg_send![scenes, allObjects];
            let sc: usize = msg_send![all, count];
            let mut roles = Vec::new();
            for i in 0..sc {
                let s: *mut AnyObject = msg_send![all, objectAtIndex: i];
                let sess: *mut AnyObject = msg_send![s, session];
                let role: *mut AnyObject = msg_send![sess, role];
                let utf8: *const std::ffi::c_char = msg_send![role, UTF8String];
                roles.push(std::ffi::CStr::from_ptr(utf8).to_string_lossy().into_owned());
            }
            let line = format!("screens={n} scenes={sc} roles={roles:?}");
            let mut last = LAST_DBG.lock();
            if *last != line {
                eprintln!("[tv] {line}");
                *last = line;
            }
        }
        let _ = tx.send(n > 1);
    });
    let present = rx.recv_timeout(Duration::from_secs(2)).unwrap_or(false);
    present.then(|| Display { name: "TV".into(), x: 0, y: 0, w: 0, h: 0 })
}

#[cfg(all(mobile, not(target_os = "ios")))]
fn external(_app: &AppHandle) -> Option<Display> {
    None
}

// ---------- the window ----------

fn open(app: &AppHandle, d: &Display) -> tauri::Result<()> {
    if app.get_webview_window(LABEL).is_some() {
        return Ok(());
    }
    let b = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("index.html".into()));
    #[cfg(desktop)]
    let b = b.title("Coff-fi TV").decorations(false).visible(false).focused(false);
    #[cfg(windows)]
    let b = b.additional_browser_args(crate::WEBVIEW_ARGS);
    let w = b.build()?;
    #[cfg(desktop)]
    {
        use tauri::{PhysicalPosition, PhysicalSize};
        w.set_position(PhysicalPosition::new(d.x, d.y))?;
        w.set_size(PhysicalSize::new(d.w, d.h))?;
        w.set_fullscreen(true)?;
        w.show()?;
        // Closing it some other way than us (⌘W, quitting the window) turns the TV view off.
        w.on_window_event(move |e| {
            if let tauri::WindowEvent::Destroyed = e {
                if !SELF_CLOSE.swap(false, Ordering::AcqRel) {
                    ARMED.store(false, Ordering::Release);
                }
            }
        });
    }
    #[cfg(target_os = "ios")]
    {
        let _ = d;
        move_to_external_screen(app, &w);
    }
    Ok(())
}

/// Puts the TV window's `UIWindow` on the external screen and gives the phone its own window
/// back (a new window starts out on, and as key window of, the device screen).
#[cfg(target_os = "ios")]
fn move_to_external_screen(app: &AppHandle, w: &tauri::WebviewWindow) {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2::{Encode, Encoding};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGSize {
        width: f64,
        height: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }
    unsafe impl Encode for CGPoint {
        const ENCODING: Encoding = Encoding::Struct("CGPoint", &[f64::ENCODING, f64::ENCODING]);
    }
    unsafe impl Encode for CGSize {
        const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
    }
    unsafe impl Encode for CGRect {
        const ENCODING: Encoding = Encoding::Struct("CGRect", &[CGPoint::ENCODING, CGSize::ENCODING]);
    }

    unsafe fn ui_window(wk: *mut AnyObject) -> *mut AnyObject {
        if wk.is_null() {
            return std::ptr::null_mut();
        }
        msg_send![wk, window]
    }

    let main = app.get_webview_window("main");
    let res = w.with_webview(move |pv| unsafe {
        let Some(cls) = AnyClass::get(c"UIScreen") else { return };
        let screens: *mut AnyObject = msg_send![cls, screens];
        let n: usize = msg_send![screens, count];
        if n < 2 {
            return;
        }
        let screen: *mut AnyObject = msg_send![screens, objectAtIndex: n - 1];
        let win = ui_window(pv.inner() as *mut AnyObject);
        if win.is_null() {
            return;
        }
        let _: () = msg_send![win, setScreen: screen];
        let bounds: CGRect = msg_send![screen, bounds];
        let _: () = msg_send![win, setFrame: bounds];
        // UIScreenOverscanCompensationNone: use the whole TV picture.
        let _: () = msg_send![screen, setOverscanCompensation: 2isize];
        let _: () = msg_send![win, setHidden: Bool::NO];
    });
    if let Err(e) = res {
        eprintln!("[tv] couldn't move the window to the TV: {e}");
    }
    if let Some(main) = main {
        let _ = main.with_webview(|pv| unsafe {
            let win = ui_window(pv.inner() as *mut AnyObject);
            if !win.is_null() {
                let _: () = msg_send![win, makeKeyAndVisible];
            }
        });
    }
}

fn close(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(LABEL) {
        SELF_CLOSE.store(true, Ordering::Release);
        if w.destroy().is_err() {
            SELF_CLOSE.store(false, Ordering::Release);
        }
    }
}

// ---------- state ----------

fn publish(app: &AppHandle, display: Option<Display>) -> TvState {
    let s = TvState {
        on: ARMED.load(Ordering::Acquire),
        display: display.map(|d| d.name),
        showing: app.get_webview_window(LABEL).is_some(),
    };
    let mut last = LAST.lock();
    if last.as_ref() != Some(&s) {
        *last = Some(s.clone());
        let _ = app.emit("tv://state", s.clone());
    }
    s
}

/// Opens or closes the view to match the setting and the displays present.
fn sync(app: &AppHandle) -> TvState {
    let d = external(app);
    let showing = app.get_webview_window(LABEL).is_some();
    match (&d, ARMED.load(Ordering::Acquire), showing) {
        (Some(d), true, false) => {
            if let Err(e) = open(app, d) {
                eprintln!("[tv] couldn't open the TV view: {e}");
            }
        }
        (None, _, true) | (_, false, true) => close(app),
        _ => {}
    }
    publish(app, d)
}

/// Watches for displays coming and going. `armed`: initial "Show on TV" state.
///
/// Desktop polls (tao has no display-change event). iOS doesn't: the Swift layer calls
/// [`screens_changed`] on UIScreen / UIScene connect and disconnect notifications, so the
/// phone isn't woken every 1.5 s for the whole session.
pub fn init(app: &AppHandle, armed: bool) {
    ARMED.store(armed, Ordering::Release);
    let app = app.clone();
    #[cfg(desktop)]
    std::thread::Builder::new()
        .name("tv".into())
        .spawn(move || loop {
            sync(&app);
            std::thread::sleep(Duration::from_millis(1500));
        })
        .expect("spawn tv watcher");
    #[cfg(mobile)]
    screens_changed(&app);
}

/// A display was connected or disconnected (iOS). Checks again a moment later too, since the
/// new screen's scene may not be set up yet when the first notification arrives.
#[cfg_attr(desktop, allow(dead_code))]
pub fn screens_changed(app: &AppHandle) {
    let app = app.clone();
    let _ = std::thread::Builder::new().name("tv".into()).spawn(move || {
        sync(&app);
        std::thread::sleep(Duration::from_millis(1500));
        sync(&app);
    });
}

/// iOS: the `tv_display` setting changed.
pub fn set_armed(app: &AppHandle, on: bool) -> TvState {
    ARMED.store(on, Ordering::Release);
    sync(app)
}

#[tauri::command]
pub fn tv_state(app: AppHandle) -> TvState {
    LAST.lock().clone().unwrap_or_else(|| publish(&app, None))
}

/// Turns "Show on TV" on or off (desktop; iOS uses the setting). Async: finding displays waits on
/// the main thread, which a sync command would be blocking.
#[tauri::command]
pub async fn tv_set(app: AppHandle, on: bool) -> Res<TvState> {
    tauri::async_runtime::spawn_blocking(move || set_armed(&app, on)).await.map_err(err)
}

/// macOS: opens System Settings → Displays (where an Apple TV shows up once AirPlay is on).
#[tauri::command]
pub fn tv_open_display_settings(app: AppHandle) -> Res<()> {
    #[cfg(target_os = "macos")]
    {
        use tauri_plugin_opener::OpenerExt;
        app.opener().open_url("x-apple.systempreferences:com.apple.Displays-Settings.extension", None::<&str>).map_err(err)?;
    }
    let _ = app;
    Ok(())
}
