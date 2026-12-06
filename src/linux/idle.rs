//! Idle detection, best source first, all event driven where the desktop
//! allows it:
//! 1. GNOME: Mutter's IdleMonitor over D-Bus (plus the lock state from
//!    org.gnome.ScreenSaver) - the same source GNOME blanks the screen with;
//! 2. other Wayland compositors (KDE, Sway, Hyprland, ...): the
//!    ext-idle-notify-v1 protocol on our own Wayland connection;
//! 3. X11: the MIT-SCREEN-SAVER extension's idle time, checked only as
//!    often as needed (one sleep until the timeout could next be reached).
//! The watcher thread blocks between events; waiting costs no CPU.

use super::dbus::{Bus, Val};
use crate::saver::{IdleEvent, IdleSink};
use std::time::Duration;

const MUTTER: &str = "org.gnome.Mutter.IdleMonitor";
const MUTTER_PATH: &str = "/org/gnome/Mutter/IdleMonitor/Core";
const SAVER: &str = "org.gnome.ScreenSaver";
const SAVER_PATH: &str = "/org/gnome/ScreenSaver";

/// Start the best available watcher in a background thread.
pub fn spawn(idle_ms: u64, send: IdleSink) {
    std::thread::Builder::new()
        .name("mapulse-idle".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            let send = std::rc::Rc::new(send);
            let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
            let gnome = std::env::var("XDG_CURRENT_DESKTOP")
                .map(|d| d.to_ascii_lowercase().contains("gnome"))
                .unwrap_or(false);
            let mut why = Vec::new();
            if gnome || !wayland {
                match gnome_watch(idle_ms, &send) {
                    Ok(()) => return,
                    Err(e) => why.push(format!("GNOME: {e}")),
                }
            }
            if wayland {
                match wayland_watch(idle_ms, &send) {
                    Ok(()) => return,
                    Err(e) => why.push(format!("ext-idle-notify: {e}")),
                }
            }
            if std::env::var_os("DISPLAY").is_some() {
                match x11_watch(idle_ms, &send) {
                    Ok(()) => return,
                    Err(e) => why.push(format!("X11: {e}")),
                }
            }
            if why.is_empty() {
                why.push("no Wayland or X11 session".into());
            }
            send(IdleEvent::Failed(why.join("; ")));
        })
        .expect("idle thread");
}

// ---- GNOME -------------------------------------------------------------------

fn gnome_watch(idle_ms: u64, send: &IdleSink) -> Result<(), String> {
    let e = |x: std::io::Error| x.to_string();
    let mut bus = Bus::session().map_err(e)?;
    // fails right away when Mutter is not running: try the next source
    let idle_now = bus
        .call(MUTTER, MUTTER_PATH, MUTTER, "GetIdletime", &[])
        .map_err(e)?
        .u64()
        .unwrap_or(0);
    bus.add_match(&format!(
        "type='signal',interface='{MUTTER}',member='WatchFired'"
    ))
    .map_err(e)?;
    bus.add_match(&format!(
        "type='signal',interface='{SAVER}',member='ActiveChanged'"
    ))
    .map_err(e)?;
    let idle_id = bus
        .call(
            MUTTER,
            MUTTER_PATH,
            MUTTER,
            "AddIdleWatch",
            &[Val::U64(idle_ms)],
        )
        .map_err(e)?
        .u32()
        .unwrap_or(0);
    let locked = bus
        .call(SAVER, SAVER_PATH, SAVER, "GetActive", &[])
        .ok()
        .and_then(|m| m.bool())
        .unwrap_or(false);
    if locked {
        send(IdleEvent::Locked(true));
    }
    let mut active_id: Option<u32> = None;
    // already idle when we start (started at boot with nobody there): the
    // idle watch only fires on the transition
    if idle_now >= idle_ms {
        send(IdleEvent::Idle);
        active_id = bus
            .call(MUTTER, MUTTER_PATH, MUTTER, "AddUserActiveWatch", &[])
            .map_err(e)?
            .u32();
    }
    loop {
        let m = bus.next_signal().map_err(e)?;
        match m.member.as_str() {
            "WatchFired" if m.path == MUTTER_PATH => {
                let id = m.u32();
                if id == Some(idle_id) && active_id.is_none() {
                    send(IdleEvent::Idle);
                    active_id = bus
                        .call(MUTTER, MUTTER_PATH, MUTTER, "AddUserActiveWatch", &[])
                        .map_err(e)?
                        .u32();
                } else if id.is_some() && id == active_id {
                    // user-active watches are one-shot
                    active_id = None;
                    send(IdleEvent::Active);
                }
            }
            "ActiveChanged" => send(IdleEvent::Locked(m.bool().unwrap_or(false))),
            _ => {}
        }
    }
}

// ---- Wayland: ext-idle-notify-v1 ----------------------------------------------

mod wl {
    use crate::saver::{IdleEvent, IdleSink};
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::{wl_registry, wl_seat};
    use wayland_client::{Connection, Dispatch, QueueHandle};
    use wayland_protocols::ext::idle_notify::v1::client::{
        ext_idle_notification_v1::{self, ExtIdleNotificationV1},
        ext_idle_notifier_v1::ExtIdleNotifierV1,
    };

    struct St {
        send: std::rc::Rc<IdleSink>,
    }

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for St {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
    impl Dispatch<wl_seat::WlSeat, ()> for St {
        fn event(
            _: &mut Self,
            _: &wl_seat::WlSeat,
            _: wl_seat::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
    impl Dispatch<ExtIdleNotifierV1, ()> for St {
        fn event(
            _: &mut Self,
            _: &ExtIdleNotifierV1,
            _: <ExtIdleNotifierV1 as wayland_client::Proxy>::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
    impl Dispatch<ExtIdleNotificationV1, ()> for St {
        fn event(
            st: &mut Self,
            _: &ExtIdleNotificationV1,
            ev: ext_idle_notification_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match ev {
                ext_idle_notification_v1::Event::Idled => (st.send)(IdleEvent::Idle),
                ext_idle_notification_v1::Event::Resumed => (st.send)(IdleEvent::Active),
                _ => {}
            }
        }
    }

    pub fn watch(idle_ms: u64, send: std::rc::Rc<IdleSink>) -> Result<(), String> {
        let conn = Connection::connect_to_env().map_err(|e| e.to_string())?;
        let (globals, mut q) = registry_queue_init::<St>(&conn).map_err(|e| e.to_string())?;
        let qh = q.handle();
        let seat: wl_seat::WlSeat = globals.bind(&qh, 1..=1, ()).map_err(|e| e.to_string())?;
        let notifier: ExtIdleNotifierV1 = globals
            .bind(&qh, 1..=1, ())
            .map_err(|_| "compositor has no ext-idle-notify-v1".to_string())?;
        let _n =
            notifier.get_idle_notification(idle_ms.min(u32::MAX as u64) as u32, &seat, &qh, ());
        let mut st = St { send };
        loop {
            q.blocking_dispatch(&mut st).map_err(|e| e.to_string())?;
        }
    }
}

fn wayland_watch(idle_ms: u64, send: &std::rc::Rc<IdleSink>) -> Result<(), String> {
    wl::watch(idle_ms, send.clone())
}

// ---- X11: MIT-SCREEN-SAVER ---------------------------------------------------------

fn x11_watch(idle_ms: u64, send: &IdleSink) -> Result<(), String> {
    use x11rb::connection::Connection;
    use x11rb::protocol::screensaver::ConnectionExt;
    let (conn, screen) = x11rb::xcb_ffi::XCBConnection::connect(None).map_err(|e| e.to_string())?;
    let root = conn.setup().roots[screen].root;
    let q = |c: &x11rb::xcb_ffi::XCBConnection| -> Result<u64, String> {
        Ok(c.screensaver_query_info(root)
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?
            .ms_since_user_input as u64)
    };
    q(&conn)?; // fails when the extension is missing
    let mut idle = false;
    loop {
        let t = q(&conn)?;
        let wait = if !idle {
            if t >= idle_ms {
                idle = true;
                send(IdleEvent::Idle);
                1000
            } else {
                // nothing can happen before the timeout is reached
                (idle_ms - t).max(1000)
            }
        } else if t < 1500 {
            idle = false;
            send(IdleEvent::Active);
            (idle_ms).max(1000)
        } else {
            1000
        };
        std::thread::sleep(Duration::from_millis(wait));
    }
}
