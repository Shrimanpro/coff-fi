//! Moving the window by its top bar on macOS.
//!
//! The window uses an overlay title bar, so the web page covers the whole window and the page
//! has to ask for the move (`startDragging`). On macOS that request reaches AppKit only after the
//! click has already been handled, and the move ends at once ("window move completed without
//! beginning"). Instead, the page reports whether the pointer is over an empty part of the top bar
//! (`window_drag_hover`), and a native event monitor starts the move from the real mouse-down.

use std::sync::atomic::{AtomicBool, Ordering};

static HOVER: AtomicBool = AtomicBool::new(false);

/// The pointer entered (`true`) or left (`false`) a part of the top bar that moves the window.
#[tauri::command]
pub fn window_drag_hover(on: bool) {
    HOVER.store(on, Ordering::Release);
}

/// Installs the monitor for the main window. No-op elsewhere than macOS.
#[cfg(not(target_os = "macos"))]
pub fn install(_w: &tauri::WebviewWindow) {}

#[cfg(target_os = "macos")]
pub fn install(w: &tauri::WebviewWindow) {
    use std::sync::atomic::AtomicUsize;

    use block2::RcBlock;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};

    static WINDOW: AtomicUsize = AtomicUsize::new(0);

    let Ok(ns) = w.ns_window() else { return };
    WINDOW.store(ns as usize, Ordering::Release);
    let _ = w.run_on_main_thread(|| unsafe {
        let handler = RcBlock::new(|ev: *mut AnyObject| -> *mut AnyObject {
            if ev.is_null() || !HOVER.load(Ordering::Acquire) {
                return ev;
            }
            let win: *mut AnyObject = msg_send![ev, window];
            if win.is_null() || win as usize != WINDOW.load(Ordering::Acquire) {
                return ev;
            }
            // Double clicks go to the page, which zooms the window.
            let clicks: isize = msg_send![ev, clickCount];
            if clicks != 1 {
                return ev;
            }
            let _: () = msg_send![win, performWindowDragWithEvent: ev];
            // The window server now owns this press; the page never sees it.
            std::ptr::null_mut()
        });
        // NSEventMaskLeftMouseDown. AppKit copies the block and keeps the monitor for the app's
        // lifetime.
        let _: *mut AnyObject = msg_send![class!(NSEvent), addLocalMonitorForEventsMatchingMask: 1u64 << 1, handler: &*handler];
    });
}
