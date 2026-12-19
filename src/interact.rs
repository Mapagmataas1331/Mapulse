//! Interactive regions: parts of the window that stay clickable while
//! click-through is on (an extension's Connect button, for example). Everything
//! else lets clicks, scrolls and drags through to the desktop and apps below.
//!
//! Usage from any UI code, every frame the element is shown:
//!
//! ```ignore
//! let resp = ui.button("Connect");
//! crate::interact::register(&resp);          // or register_rect(ctx, rect)
//! if resp.clicked() { /* works even in click-through mode */ }
//! ```
//!
//! Regions are collected during a frame and handed to the window when the
//! frame ends, so a region that is not registered again disappears with the
//! next frame. Holding Ctrl+Alt over the window makes all of it interactive
//! for as long as the keys are down.
//!
//! Windows: a 5-15 Hz timer clears `WS_EX_TRANSPARENT` while the cursor is
//! over a region (see `win::set_click_through`). Linux: click-through is
//! whole-window (the compositor input region), regions are ignored there.

use std::cell::RefCell;

thread_local! {
    static PENDING: RefCell<Vec<[i32; 4]>> = const { RefCell::new(Vec::new()) };
}

/// Keep `rect` (egui points) clickable in click-through mode this frame.
pub fn register_rect(ctx: &egui::Context, rect: egui::Rect) {
    let k = ctx.pixels_per_point();
    let r = [
        (rect.min.x * k).floor() as i32,
        (rect.min.y * k).floor() as i32,
        (rect.max.x * k).ceil() as i32,
        (rect.max.y * k).ceil() as i32,
    ];
    PENDING.with(|p| p.borrow_mut().push(r));
}

#[allow(dead_code)] // API for extension UI in Settings-like windows
/// Keep a widget clickable in click-through mode this frame.
pub fn register(resp: &egui::Response) {
    register_rect(&resp.ctx, resp.interact_rect);
}

/// Start of a frame of the main window.
pub(crate) fn begin_frame() {
    PENDING.with(|p| p.borrow_mut().clear());
}

#[cfg(test)]
pub(crate) fn pending_rects() -> Vec<[i32; 4]> {
    PENDING.with(|p| p.borrow().clone())
}

/// End of a frame of the main window: publish this frame's regions.
pub(crate) fn end_frame() {
    #[cfg(windows)]
    PENDING.with(|p| {
        let mut p = p.borrow_mut();
        if let Some(r) = test_region() {
            p.push(r);
        }
        crate::win::set_interactive_regions(&p);
    });
}

/// MAPULSE_INTERACT_TEST=x,y,w,h (client pixels): a fixed region for tests.
#[cfg(windows)]
fn test_region() -> Option<[i32; 4]> {
    static R: std::sync::OnceLock<Option<[i32; 4]>> = std::sync::OnceLock::new();
    *R.get_or_init(|| {
        let v: Vec<i32> = std::env::var("MAPULSE_INTERACT_TEST")
            .ok()?
            .split(',')
            .filter_map(|s| s.trim().parse().ok())
            .collect();
        (v.len() == 4).then(|| [v[0], v[1], v[0] + v[2], v[1] + v[3]])
    })
}
