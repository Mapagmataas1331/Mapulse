//! System tray icon + menu. Event handlers run off the UI thread on Linux
//! (D-Bus) and on the UI thread on Windows; show/hide is done through
//! `crate::win` so it works even while no frames are produced.

use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Settings,
    /// "Check for updates" in the menu: check now and open Settings > About
    CheckUpdates,
    ToggleEdit,
    /// tray check item toggled; app reads the item's new state
    OnTopToggled,
    ClickThroughToggled,
    StripToggled,
    Quit,
    /// switch to look n of `looks::all()` (usize::MAX = Custom)
    Look(usize),
}

pub type Actions = Arc<Mutex<Vec<Action>>>;

#[cfg(target_os = "linux")]
pub use crate::linux::tray::{Tray, create};

#[cfg(windows)]
use crate::win;
#[cfg(windows)]
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
#[cfg(windows)]
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[cfg(windows)]
pub struct Tray {
    icon: TrayIcon,
    tooltip: String,
    pub ontop: CheckMenuItem,
    pub click: CheckMenuItem,
    pub strip: CheckMenuItem,
}

#[cfg(windows)]
static WHITE: &[u8] = include_bytes!("../assets/logo_white_32.rgba");
#[cfg(windows)]
static BLACK: &[u8] = include_bytes!("../assets/logo_black_32.rgba");
// Both files hold the color app icon, so the tray matches on a light or dark taskbar.

#[cfg(windows)]
pub fn create(
    hwnd: isize,
    ctx: egui::Context,
    actions: Actions,
    ontop: bool,
    click: bool,
    strip: bool,
) -> Option<Tray> {
    let rgba = if win::taskbar_is_light() {
        BLACK
    } else {
        WHITE
    };
    let icon = Icon::from_rgba(rgba.to_vec(), 32, 32).ok()?;

    let menu = Menu::new();
    let show = MenuItem::with_id("toggle", "Show / hide", true, None);
    let edit = MenuItem::with_id("edit", "Edit layout", true, None);
    let settings = MenuItem::with_id("settings", "Settings…", true, None);
    let update = MenuItem::with_id("update", "Check for updates…", true, None);
    let strip_i = CheckMenuItem::with_id("strip", "Compact strip mode", true, strip, None);
    let ontop_i = CheckMenuItem::with_id("ontop", "Always on top", true, ontop, None);
    let click_i = CheckMenuItem::with_id("click", "Click-through", true, click, None);
    let quit = MenuItem::with_id("quit", "Quit Mapulse", true, None);
    let look = Submenu::new("Preset", true);
    for (i, l) in crate::looks::all().iter().enumerate() {
        let _ = look.append(&MenuItem::with_id(format!("look:{i}"), l.name, true, None));
    }
    let _ = look.append(&PredefinedMenuItem::separator());
    let _ = look.append(&MenuItem::with_id(
        "look:custom",
        "Custom (my setup)",
        true,
        None,
    ));
    menu.append_items(&[
        &show,
        &edit,
        &settings,
        &look,
        &PredefinedMenuItem::separator(),
        &strip_i,
        &ontop_i,
        &click_i,
        &PredefinedMenuItem::separator(),
        &update,
        &quit,
    ])
    .ok()?;

    let icon = TrayIconBuilder::new()
        .with_tooltip("Mapulse")
        .with_icon(icon)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()
        .ok()?;

    {
        let ctx = ctx.clone();
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            match e {
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } => {
                    win::toggle(hwnd);
                    ctx.request_repaint();
                }
                // hovering while hidden: refresh the tooltip (one cheap pass)
                TrayIconEvent::Enter { .. } if !win::is_shown(hwnd) => ctx.request_repaint(),
                _ => {}
            }
        }));
    }
    {
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
            let id = e.id.0.as_str();
            let act = match id {
                "toggle" => {
                    win::toggle(hwnd);
                    None
                }
                "edit" => Some(Action::ToggleEdit),
                "settings" => Some(Action::Settings),
                "update" => Some(Action::CheckUpdates),
                "strip" => Some(Action::StripToggled),
                "ontop" => Some(Action::OnTopToggled),
                "click" => Some(Action::ClickThroughToggled),
                "quit" => Some(Action::Quit),
                "look:custom" => Some(Action::Look(usize::MAX)),
                x => x
                    .strip_prefix("look:")
                    .and_then(|n| n.parse().ok())
                    .map(Action::Look),
            };
            if let Some(a) = act {
                if matches!(
                    a,
                    Action::ToggleEdit | Action::Look(_) | Action::StripToggled
                ) {
                    win::show(hwnd);
                }
                actions.lock().unwrap().push(a);
            }
            ctx.request_repaint();
        })));
    }
    Some(Tray {
        icon,
        tooltip: String::new(),
        ontop: ontop_i,
        click: click_i,
        strip: strip_i,
    })
}

#[cfg(windows)]
impl Tray {
    /// Update the hover text (only touches the shell when it changed).
    pub fn set_tooltip(&mut self, s: String) {
        if s != self.tooltip {
            let _ = self.icon.set_tooltip(Some(&s));
            self.tooltip = s;
        }
    }
    pub fn ontop_checked(&self) -> bool {
        self.ontop.is_checked()
    }
    pub fn click_checked(&self) -> bool {
        self.click.is_checked()
    }
    pub fn set_ontop_checked(&self, v: bool) {
        self.ontop.set_checked(v);
    }
    pub fn set_click_checked(&self, v: bool) {
        self.click.set_checked(v);
    }
    pub fn strip_checked(&self) -> bool {
        self.strip.is_checked()
    }
    pub fn set_strip_checked(&self, v: bool) {
        self.strip.set_checked(v);
    }
}
