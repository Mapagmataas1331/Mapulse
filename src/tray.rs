//! System tray icon + menu. Event handlers run on the UI thread inside the
//! normal message loop; show/hide is done directly with Win32 so it works even
//! while eframe is idle (no frames are produced while hidden).

use crate::win;
use std::sync::{Arc, Mutex};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Settings,
    ToggleEdit,
    /// tray check item toggled; app reads the item's new state
    OnTopToggled,
    ClickThroughToggled,
    Quit,
}

pub type Actions = Arc<Mutex<Vec<Action>>>;

pub struct Tray {
    icon: TrayIcon,
    tooltip: String,
    pub ontop: CheckMenuItem,
    pub click: CheckMenuItem,
}

static WHITE: &[u8] = include_bytes!("../assets/logo_white_32.rgba");
static BLACK: &[u8] = include_bytes!("../assets/logo_black_32.rgba");

pub fn create(
    hwnd: isize,
    ctx: egui::Context,
    actions: Actions,
    ontop: bool,
    click: bool,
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
    let ontop_i = CheckMenuItem::with_id("ontop", "Always on top", true, ontop, None);
    let click_i = CheckMenuItem::with_id("click", "Click-through (lock)", true, click, None);
    let quit = MenuItem::with_id("quit", "Quit Mapulse", true, None);
    menu.append_items(&[
        &show,
        &edit,
        &settings,
        &PredefinedMenuItem::separator(),
        &ontop_i,
        &click_i,
        &PredefinedMenuItem::separator(),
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
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = e
            {
                win::toggle(hwnd);
                ctx.request_repaint();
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
                "ontop" => Some(Action::OnTopToggled),
                "click" => Some(Action::ClickThroughToggled),
                "quit" => Some(Action::Quit),
                _ => None,
            };
            if let Some(a) = act {
                if matches!(a, Action::Settings | Action::ToggleEdit) {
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
    })
}

impl Tray {
    /// Update the hover text (only touches the shell when it changed).
    pub fn set_tooltip(&mut self, s: String) {
        if s != self.tooltip {
            let _ = self.icon.set_tooltip(Some(&s));
            self.tooltip = s;
        }
    }
}
