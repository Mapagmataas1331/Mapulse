//! StatusNotifierItem tray over the session bus (no libdbus / zbus / ksni).
//! GNOME needs the AppIndicator / KStatusNotifierItem shell extension;
//! without a StatusNotifier host the icon is simply not shown.

use super::dbus::{Bus, METHOD_CALL, Msg, Val};
use crate::tray::{Action, Actions};
use crate::win;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const SNI: &str = "org.kde.StatusNotifierItem";
const SNI_PATH: &str = "/StatusNotifierItem";
const MENU: &str = "com.canonical.dbusmenu";
const MENU_PATH: &str = "/MenuBar";
const PROPS: &str = "org.freedesktop.DBus.Properties";

const ID_TOGGLE: i32 = 1;
const ID_EDIT: i32 = 2;
const ID_SETTINGS: i32 = 3;
const ID_PRESET: i32 = 4;
const ID_LOOK: i32 = 10;
const ID_CUSTOM: i32 = 40;
const ID_SEP1: i32 = 41;
const ID_STRIP: i32 = 47;
const ID_ONTOP: i32 = 42;
const ID_CLICK: i32 = 43;
const ID_SEP2: i32 = 44;
const ID_UPDATE: i32 = 45;
const ID_QUIT: i32 = 46;

enum Cmd {
    Tooltip(String),
    RefreshMenu,
    Stop,
}

pub struct Tray {
    tx: Sender<Cmd>,
    ontop: Arc<AtomicBool>,
    click: Arc<AtomicBool>,
    strip: Arc<AtomicBool>,
    tooltip: String,
}

// 32 px app icon. The tile is dark and the ring is light, so it stays readable on a dark top bar.
static WHITE: &[u8] = include_bytes!("../../assets/logo_white_32.rgba");

pub fn create(
    hwnd: isize,
    ctx: egui::Context,
    actions: Actions,
    ontop: bool,
    click: bool,
    strip: bool,
) -> Option<Tray> {
    let mut bus = Bus::session().ok()?;
    if !bus.name_has_owner(WATCHER) {
        return None;
    }
    let name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
    bus.request_name(&name).ok()?;
    if bus
        .call(
            WATCHER,
            "/StatusNotifierWatcher",
            WATCHER,
            "RegisterStatusNotifierItem",
            &[Val::Str(name.clone())],
        )
        .is_err()
    {
        bus.call(
            WATCHER,
            "/StatusNotifierWatcher",
            WATCHER,
            "RegisterStatusNotifierItem",
            &[Val::Str(bus.unique.clone())],
        )
        .ok()?;
    }

    let (tx, rx) = mpsc::channel();
    let ontop = Arc::new(AtomicBool::new(ontop));
    let click = Arc::new(AtomicBool::new(click));
    let strip = Arc::new(AtomicBool::new(strip));
    let ontop_t = ontop.clone();
    let click_t = click.clone();
    let strip_t = strip.clone();
    std::thread::Builder::new()
        .name("mapulse-tray".into())
        .stack_size(256 * 1024)
        .spawn(move || serve(bus, rx, ctx, actions, hwnd, ontop_t, click_t, strip_t))
        .ok()?;
    Some(Tray {
        tx,
        ontop,
        click,
        strip,
        tooltip: String::new(),
    })
}

impl Tray {
    pub fn set_tooltip(&mut self, s: String) {
        if s != self.tooltip {
            let _ = self.tx.send(Cmd::Tooltip(s.clone()));
            self.tooltip = s;
        }
    }
    pub fn ontop_checked(&self) -> bool {
        self.ontop.load(Ordering::Relaxed)
    }
    pub fn click_checked(&self) -> bool {
        self.click.load(Ordering::Relaxed)
    }
    pub fn set_ontop_checked(&self, v: bool) {
        self.ontop.store(v, Ordering::Relaxed);
        let _ = self.tx.send(Cmd::RefreshMenu);
    }
    pub fn set_click_checked(&self, v: bool) {
        self.click.store(v, Ordering::Relaxed);
        let _ = self.tx.send(Cmd::RefreshMenu);
    }
    pub fn strip_checked(&self) -> bool {
        self.strip.load(Ordering::Relaxed)
    }
    pub fn set_strip_checked(&self, v: bool) {
        self.strip.store(v, Ordering::Relaxed);
        let _ = self.tx.send(Cmd::RefreshMenu);
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Stop);
    }
}

fn pixmap() -> Val {
    let mut argb = Vec::with_capacity(WHITE.len());
    for c in WHITE.chunks_exact(4) {
        argb.extend_from_slice(&[c[3], c[0], c[1], c[2]]);
    }
    Val::Array {
        elem: "(iiay)".into(),
        items: vec![Val::Struct(vec![
            Val::I32(32),
            Val::I32(32),
            Val::Bytes(argb),
        ])],
    }
}

fn empty_pixmap() -> Val {
    Val::Array {
        elem: "(iiay)".into(),
        items: vec![],
    }
}

fn tooltip(text: &str) -> Val {
    Val::Struct(vec![
        Val::Str(String::new()),
        empty_pixmap(),
        Val::Str("Mapulse".into()),
        Val::Str(text.into()),
    ])
}

fn sni_prop(name: &str, tip: &str) -> Option<Val> {
    Some(match name {
        "Category" => Val::Str("ApplicationStatus".into()),
        "Id" => Val::Str("mapulse".into()),
        "Title" => Val::Str("Mapulse".into()),
        "Status" => Val::Str("Active".into()),
        "WindowId" => Val::I32(0),
        "IconName" | "OverlayIconName" | "AttentionIconName" | "AttentionMovieName" => {
            Val::Str(String::new())
        }
        "IconPixmap" => pixmap(),
        "OverlayIconPixmap" | "AttentionIconPixmap" => empty_pixmap(),
        "ToolTip" => tooltip(tip),
        "ItemIsMenu" => Val::Bool(false),
        "Menu" => Val::Path(MENU_PATH.into()),
        _ => return None,
    })
}

fn sni_all(tip: &str) -> Val {
    let keys = [
        "Category",
        "Id",
        "Title",
        "Status",
        "WindowId",
        "IconName",
        "IconPixmap",
        "OverlayIconName",
        "OverlayIconPixmap",
        "AttentionIconName",
        "AttentionIconPixmap",
        "AttentionMovieName",
        "ToolTip",
        "ItemIsMenu",
        "Menu",
    ];
    Val::Dict(
        keys.into_iter()
            .filter_map(|k| Some((k.into(), sni_prop(k, tip)?)))
            .collect(),
    )
}

fn kv(k: &str, v: Val) -> (String, Val) {
    (k.into(), v)
}

fn item(id: i32, props: Vec<(String, Val)>, kids: Vec<Val>) -> Val {
    Val::Struct(vec![
        Val::I32(id),
        Val::Dict(props),
        Val::Array {
            elem: "v".into(),
            items: kids
                .into_iter()
                .map(|k| Val::Variant(Box::new(k)))
                .collect(),
        },
    ])
}

fn std_item(id: i32, label: &str) -> Val {
    item(
        id,
        vec![
            kv("type", Val::Str("standard".into())),
            kv("label", Val::Str(label.into())),
            kv("enabled", Val::Bool(true)),
            kv("visible", Val::Bool(true)),
        ],
        vec![],
    )
}

fn sep(id: i32) -> Val {
    item(
        id,
        vec![
            kv("type", Val::Str("separator".into())),
            kv("visible", Val::Bool(true)),
        ],
        vec![],
    )
}

fn check(id: i32, label: &str, on: bool) -> Val {
    item(
        id,
        vec![
            kv("type", Val::Str("standard".into())),
            kv("label", Val::Str(label.into())),
            kv("enabled", Val::Bool(true)),
            kv("visible", Val::Bool(true)),
            kv("toggle-type", Val::Str("checkmark".into())),
            kv("toggle-state", Val::I32(if on { 1 } else { 0 })),
        ],
        vec![],
    )
}

fn menu_layout(ontop: bool, click: bool, strip: bool) -> Val {
    let looks = crate::looks::all();
    let mut look_items: Vec<Val> = looks
        .iter()
        .enumerate()
        .map(|(i, l)| std_item(ID_LOOK + i as i32, l.name))
        .collect();
    look_items.push(sep(ID_CUSTOM - 1));
    look_items.push(std_item(ID_CUSTOM, "Custom (my setup)"));
    item(
        0,
        vec![
            kv("children-display", Val::Str("submenu".into())),
            kv("label", Val::Str("Mapulse".into())),
            kv("visible", Val::Bool(true)),
        ],
        vec![
            std_item(ID_TOGGLE, "Show / hide"),
            std_item(ID_EDIT, "Edit layout"),
            std_item(ID_SETTINGS, "Settings…"),
            item(
                ID_PRESET,
                vec![
                    kv("type", Val::Str("standard".into())),
                    kv("label", Val::Str("Preset".into())),
                    kv("enabled", Val::Bool(true)),
                    kv("visible", Val::Bool(true)),
                    kv("children-display", Val::Str("submenu".into())),
                ],
                look_items,
            ),
            sep(ID_SEP1),
            check(ID_STRIP, "Compact strip mode", strip),
            check(ID_ONTOP, "Always on top", ontop),
            check(ID_CLICK, "Click-through", click),
            sep(ID_SEP2),
            std_item(ID_UPDATE, "Check for updates…"),
            std_item(ID_QUIT, "Quit Mapulse"),
        ],
    )
}

fn find_item(node: &Val, id: i32) -> Option<Val> {
    let Val::Struct(fs) = node else { return None };
    let Val::I32(nid) = fs.first()? else {
        return None;
    };
    if *nid == id {
        return Some(node.clone());
    }
    let Val::Array { items, .. } = fs.get(2)? else {
        return None;
    };
    for k in items {
        let child = match k {
            Val::Variant(v) => v.as_ref(),
            v => v,
        };
        if let Some(hit) = find_item(child, id) {
            return Some(hit);
        }
    }
    None
}

fn menu_props(id: i32, ontop: bool, click: bool, strip: bool) -> Option<Val> {
    let layout = menu_layout(ontop, click, strip);
    let item = find_item(&layout, id)?;
    let Val::Struct(fs) = item else { return None };
    fs.get(1).cloned()
}

const SNI_XML: &str = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<node>
 <interface name="org.kde.StatusNotifierItem">
  <method name="ContextMenu"><arg type="i" name="x" direction="in"/><arg type="i" name="y" direction="in"/></method>
  <method name="Activate"><arg type="i" name="x" direction="in"/><arg type="i" name="y" direction="in"/></method>
  <method name="SecondaryActivate"><arg type="i" name="x" direction="in"/><arg type="i" name="y" direction="in"/></method>
  <method name="Scroll"><arg type="i" name="delta" direction="in"/><arg type="s" name="orientation" direction="in"/></method>
  <property name="Category" type="s" access="read"/>
  <property name="Id" type="s" access="read"/>
  <property name="Title" type="s" access="read"/>
  <property name="Status" type="s" access="read"/>
  <property name="WindowId" type="i" access="read"/>
  <property name="IconName" type="s" access="read"/>
  <property name="IconPixmap" type="a(iiay)" access="read"/>
  <property name="OverlayIconName" type="s" access="read"/>
  <property name="OverlayIconPixmap" type="a(iiay)" access="read"/>
  <property name="AttentionIconName" type="s" access="read"/>
  <property name="AttentionIconPixmap" type="a(iiay)" access="read"/>
  <property name="AttentionMovieName" type="s" access="read"/>
  <property name="ToolTip" type="(sa(iiay)ss)" access="read"/>
  <property name="ItemIsMenu" type="b" access="read"/>
  <property name="Menu" type="o" access="read"/>
  <signal name="NewTitle"/>
  <signal name="NewIcon"/>
  <signal name="NewAttentionIcon"/>
  <signal name="NewOverlayIcon"/>
  <signal name="NewToolTip"/>
  <signal name="NewStatus"><arg type="s" name="status"/></signal>
 </interface>
 <interface name="org.freedesktop.DBus.Properties">
  <method name="Get"><arg type="s" name="interface_name" direction="in"/><arg type="s" name="property_name" direction="in"/><arg type="v" name="value" direction="out"/></method>
  <method name="GetAll"><arg type="s" name="interface_name" direction="in"/><arg type="a{sv}" name="properties" direction="out"/></method>
  <method name="Set"><arg type="s" name="interface_name" direction="in"/><arg type="s" name="property_name" direction="in"/><arg type="v" name="value" direction="in"/></method>
 </interface>
 <interface name="org.freedesktop.DBus.Introspectable">
  <method name="Introspect"><arg type="s" name="xml_data" direction="out"/></method>
 </interface>
 <interface name="org.freedesktop.DBus.Peer">
  <method name="Ping"/>
  <method name="GetMachineId"><arg type="s" name="machine_uuid" direction="out"/></method>
 </interface>
</node>"#;

const MENU_XML: &str = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<node>
 <interface name="com.canonical.dbusmenu">
  <property name="Version" type="u" access="read"/>
  <property name="TextDirection" type="s" access="read"/>
  <property name="Status" type="s" access="read"/>
  <property name="IconThemePath" type="as" access="read"/>
  <method name="GetLayout"><arg type="i" name="parentId" direction="in"/><arg type="i" name="recursionDepth" direction="in"/><arg type="as" name="propertyNames" direction="in"/><arg type="u" name="revision" direction="out"/><arg type="(ia{sv}av)" name="layout" direction="out"/></method>
  <method name="GetGroupProperties"><arg type="ai" name="ids" direction="in"/><arg type="as" name="propertyNames" direction="in"/><arg type="a(ia{sv})" name="properties" direction="out"/></method>
  <method name="GetProperty"><arg type="i" name="id" direction="in"/><arg type="s" name="name" direction="in"/><arg type="v" name="value" direction="out"/></method>
  <method name="Event"><arg type="i" name="id" direction="in"/><arg type="s" name="eventId" direction="in"/><arg type="v" name="data" direction="in"/><arg type="u" name="timestamp" direction="in"/></method>
  <method name="AboutToShow"><arg type="i" name="id" direction="in"/><arg type="b" name="needUpdate" direction="out"/></method>
  <signal name="ItemsPropertiesUpdated"/>
  <signal name="LayoutUpdated"><arg type="u" name="revision"/><arg type="i" name="parent"/></signal>
 </interface>
 <interface name="org.freedesktop.DBus.Properties">
  <method name="Get"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="out"/></method>
  <method name="GetAll"><arg type="s" direction="in"/><arg type="a{sv}" direction="out"/></method>
  <method name="Set"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="in"/></method>
 </interface>
 <interface name="org.freedesktop.DBus.Introspectable">
  <method name="Introspect"><arg type="s" direction="out"/></method>
 </interface>
</node>"#;

fn menu_dbus_prop(name: &str) -> Option<Val> {
    Some(match name {
        "Version" => Val::U32(3),
        "TextDirection" => Val::Str("ltr".into()),
        "Status" => Val::Str("normal".into()),
        "IconThemePath" => Val::Array {
            elem: "s".into(),
            items: vec![],
        },
        _ => return None,
    })
}

fn ids_of(v: Option<&Val>) -> Vec<i32> {
    match v {
        Some(Val::Array { items, .. }) => items
            .iter()
            .filter_map(|x| match x {
                Val::I32(n) => Some(*n),
                Val::U32(n) => i32::try_from(*n).ok(),
                _ => None,
            })
            .collect(),
        Some(Val::I32(n)) => vec![*n],
        _ => vec![],
    }
}

#[allow(clippy::too_many_arguments)]
fn serve(
    mut bus: Bus,
    rx: Receiver<Cmd>,
    ctx: egui::Context,
    actions: Actions,
    hwnd: isize,
    ontop: Arc<AtomicBool>,
    click: Arc<AtomicBool>,
    strip: Arc<AtomicBool>,
) {
    let mut tip = String::from("Mapulse");
    let mut rev = 1u32;
    loop {
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                Cmd::Stop => return,
                Cmd::Tooltip(s) => {
                    tip = s;
                    let _ = bus.emit(SNI_PATH, SNI, "NewToolTip", &[]);
                }
                Cmd::RefreshMenu => {
                    rev = rev.wrapping_add(1);
                    let _ = bus.emit(
                        MENU_PATH,
                        MENU,
                        "LayoutUpdated",
                        &[Val::U32(rev), Val::I32(0)],
                    );
                }
            }
        }
        match bus.wait(250) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(_) => return,
        }
        let m = match bus.next() {
            Ok(m) => m,
            Err(_) => return,
        };
        if m.kind != METHOD_CALL {
            continue;
        }
        if handle(
            &mut bus,
            &m,
            &tip,
            &mut rev,
            ontop.load(Ordering::Relaxed),
            click.load(Ordering::Relaxed),
            strip.load(Ordering::Relaxed),
            &ctx,
            &actions,
            hwnd,
            &ontop,
            &click,
            &strip,
        )
        .is_err()
        {
            return;
        }
    }
}

fn push(actions: &Actions, ctx: &egui::Context, hwnd: isize, a: Action) {
    if matches!(
        a,
        Action::ToggleEdit | Action::Look(_) | Action::StripToggled
    ) {
        win::show(hwnd);
    }
    actions.lock().unwrap().push(a);
    ctx.request_repaint();
}

#[allow(clippy::too_many_arguments)]
fn handle(
    bus: &mut Bus,
    m: &Msg,
    tip: &str,
    rev: &mut u32,
    ontop_v: bool,
    click_v: bool,
    strip_v: bool,
    ctx: &egui::Context,
    actions: &Actions,
    hwnd: isize,
    ontop: &Arc<AtomicBool>,
    click: &Arc<AtomicBool>,
    strip: &Arc<AtomicBool>,
) -> std::io::Result<()> {
    let iface = m.interface.as_str();
    let member = m.member.as_str();
    if member == "Introspect" {
        let xml = if m.path == MENU_PATH {
            MENU_XML
        } else {
            SNI_XML
        };
        return bus.reply(m, &[Val::Str(xml.into())]);
    }
    if iface == "org.freedesktop.DBus.Peer" && member == "Ping" {
        return bus.reply(m, &[]);
    }
    if iface == PROPS || member == "Get" || member == "GetAll" || member == "Set" {
        let target = m
            .str()
            .unwrap_or(if m.path == MENU_PATH { MENU } else { SNI });
        match member {
            "Get" => {
                let prop = match &m.body.get(1) {
                    Some(Val::Str(s)) => s.as_str(),
                    _ => "",
                };
                let v = if target == MENU || m.path == MENU_PATH {
                    menu_dbus_prop(prop)
                } else {
                    sni_prop(prop, tip)
                };
                match v {
                    Some(v) => bus.reply(m, &[Val::Variant(Box::new(v))])?,
                    None => bus.error(m, "org.freedesktop.DBus.Error.UnknownProperty", prop)?,
                }
                return Ok(());
            }
            "GetAll" => {
                let v = if target == MENU || m.path == MENU_PATH {
                    Val::Dict(
                        ["Version", "TextDirection", "Status", "IconThemePath"]
                            .into_iter()
                            .filter_map(|k| Some((k.into(), menu_dbus_prop(k)?)))
                            .collect(),
                    )
                } else {
                    sni_all(tip)
                };
                return bus.reply(m, &[v]);
            }
            "Set" => return bus.reply(m, &[]),
            _ => {}
        }
    }
    if (iface == SNI || m.path == SNI_PATH)
        && matches!(
            member,
            "Activate" | "SecondaryActivate" | "ContextMenu" | "Scroll"
        )
    {
        if matches!(member, "Activate" | "SecondaryActivate") {
            win::toggle(hwnd);
            ctx.request_repaint();
        }
        return bus.reply(m, &[]);
    }
    if iface == MENU || m.path == MENU_PATH {
        match member {
            "GetLayout" => {
                let parent = m.i32().unwrap_or(0);
                let mut layout = menu_layout(ontop_v, click_v, strip_v);
                if parent != 0 {
                    layout = find_item(&layout, parent).unwrap_or(layout);
                }
                return bus.reply(m, &[Val::U32(*rev), layout]);
            }
            "GetGroupProperties" => {
                let ids = ids_of(m.body.first());
                let items: Vec<Val> = ids
                    .into_iter()
                    .filter_map(|id| {
                        Some(Val::Struct(vec![
                            Val::I32(id),
                            menu_props(id, ontop_v, click_v, strip_v)?,
                        ]))
                    })
                    .collect();
                return bus.reply(
                    m,
                    &[Val::Array {
                        elem: "(ia{sv})".into(),
                        items,
                    }],
                );
            }
            "GetProperty" => {
                let id = m.i32().unwrap_or(0);
                let name = m.body.iter().find_map(|v| match v {
                    Val::Str(s) => Some(s.as_str()),
                    _ => None,
                });
                if let (Some(name), Some(Val::Dict(d))) =
                    (name, menu_props(id, ontop_v, click_v, strip_v))
                {
                    if let Some((_, v)) = d.into_iter().find(|(k, _)| k == name) {
                        return bus.reply(m, &[Val::Variant(Box::new(v))]);
                    }
                }
                return bus.error(m, "org.freedesktop.DBus.Error.UnknownProperty", "");
            }
            "AboutToShow" => return bus.reply(m, &[Val::Bool(true)]),
            "AboutToShowGroup" => {
                return bus.reply(
                    m,
                    &[
                        Val::Array {
                            elem: "i".into(),
                            items: vec![],
                        },
                        Val::Array {
                            elem: "i".into(),
                            items: vec![],
                        },
                    ],
                );
            }
            "Event" => {
                let id = m.i32().unwrap_or(0);
                let ev = m.body.iter().find_map(|v| match v {
                    Val::Str(s) => Some(s.as_str()),
                    _ => None,
                });
                if ev == Some("clicked") {
                    match id {
                        ID_TOGGLE => {
                            win::toggle(hwnd);
                            ctx.request_repaint();
                        }
                        ID_EDIT => push(actions, ctx, hwnd, Action::ToggleEdit),
                        ID_SETTINGS => push(actions, ctx, hwnd, Action::Settings),
                        ID_CUSTOM => push(actions, ctx, hwnd, Action::Look(usize::MAX)),
                        ID_STRIP => {
                            strip.store(!strip_v, Ordering::Relaxed);
                            push(actions, ctx, hwnd, Action::StripToggled);
                            *rev = rev.wrapping_add(1);
                        }
                        ID_ONTOP => {
                            ontop.store(!ontop_v, Ordering::Relaxed);
                            push(actions, ctx, hwnd, Action::OnTopToggled);
                            *rev = rev.wrapping_add(1);
                        }
                        ID_CLICK => {
                            click.store(!click_v, Ordering::Relaxed);
                            push(actions, ctx, hwnd, Action::ClickThroughToggled);
                            *rev = rev.wrapping_add(1);
                        }
                        ID_UPDATE => push(actions, ctx, hwnd, Action::CheckUpdates),
                        ID_QUIT => push(actions, ctx, hwnd, Action::Quit),
                        n if n >= ID_LOOK && n < ID_CUSTOM => {
                            push(actions, ctx, hwnd, Action::Look((n - ID_LOOK) as usize));
                        }
                        _ => {}
                    }
                }
                return bus.reply(m, &[]);
            }
            _ => {}
        }
    }
    bus.error(m, "org.freedesktop.DBus.Error.UnknownMethod", member)
}
