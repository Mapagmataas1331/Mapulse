use crate::framebuffer::{Framebuffer, Rect, rgb565};
use crate::model::{Orientation, Telemetry, Theme};

#[allow(dead_code)]
pub const CMD_RESET: u8 = 101;
pub const CMD_CLEAR: u8 = 102;
pub const CMD_SCREEN_OFF: u8 = 108;
pub const CMD_SCREEN_ON: u8 = 109;
pub const CMD_SET_BRIGHTNESS: u8 = 110;
pub const CMD_SET_ORIENTATION: u8 = 121;
pub const CMD_DISPLAY_BITMAP: u8 = 197;

/// Encode a standard 6-byte Turing Smart Screen Rev A command header.
/// Coordinates x, y, ex, ey are 10-bit unsigned integers (0..=1023).
pub fn encode_command(cmd: u8, x: u16, y: u16, ex: u16, ey: u16) -> [u8; 6] {
    let x = x & 0x03FF;
    let y = y & 0x03FF;
    let ex = ex & 0x03FF;
    let ey = ey & 0x03FF;
    [
        (x >> 2) as u8,
        (((x & 0x03) << 6) | (y >> 4)) as u8,
        (((y & 0x0F) << 4) | (ex >> 6)) as u8,
        (((ex & 0x3F) << 2) | (ey >> 8)) as u8,
        (ey & 0xFF) as u8,
        cmd,
    ]
}

#[allow(dead_code)]
pub fn cmd_reset() -> [u8; 6] {
    encode_command(CMD_RESET, 0, 0, 0, 0)
}

pub fn cmd_clear() -> [u8; 6] {
    encode_command(CMD_CLEAR, 0, 0, 0, 0)
}

pub fn cmd_screen_off() -> [u8; 6] {
    encode_command(CMD_SCREEN_OFF, 0, 0, 0, 0)
}

pub fn cmd_screen_on() -> [u8; 6] {
    encode_command(CMD_SCREEN_ON, 0, 0, 0, 0)
}

/// Map 0..=100% brightness to Turing Rev A's inverted 0..=255 level (0 = brightest, 255 = darkest).
pub fn brightness_pct_to_level(pct: u8) -> u8 {
    let clamped = pct.min(100) as u16;
    (255 - (clamped * 255 / 100)) as u8
}

pub fn cmd_set_brightness(pct: u8) -> [u8; 6] {
    let level = brightness_pct_to_level(pct) as u16;
    encode_command(CMD_SET_BRIGHTNESS, level, 0, 0, 0)
}

/// Encode Turing Rev A 16-byte SET_ORIENTATION packet (6-byte header + 10-byte payload).
/// Portrait = 0 (320x480), Landscape = 2 (480x320).
pub fn cmd_set_orientation(orientation: Orientation) -> [u8; 16] {
    let header = encode_command(CMD_SET_ORIENTATION, 0, 0, 0, 0);
    let (orient_code, (w, h)) = match orientation {
        Orientation::Portrait => (0u8, orientation.dimensions()),
        Orientation::Landscape => (2u8, orientation.dimensions()),
    };
    let mut pkt = [0u8; 16];
    pkt[0..6].copy_from_slice(&header);
    pkt[6] = orient_code.saturating_add(100);
    pkt[7] = (w >> 8) as u8;
    pkt[8] = (w & 0xFF) as u8;
    pkt[9] = (h >> 8) as u8;
    pkt[10] = (h & 0xFF) as u8;
    pkt
}

/// Build a DISPLAY_BITMAP command header + little-endian RGB565 payload for a clipped rect.
pub fn encode_bitmap_rect(fb: &Framebuffer, rect: Rect) -> Option<Vec<u8>> {
    let clipped = rect.clip(fb.width, fb.height)?;
    let header = encode_command(
        CMD_DISPLAY_BITMAP,
        clipped.x,
        clipped.y,
        clipped.ex(),
        clipped.ey(),
    );
    let pixels = fb.to_rgb565_le_bytes(clipped);
    let mut out = Vec::with_capacity(6 + pixels.len());
    out.extend_from_slice(&header);
    out.extend_from_slice(&pixels);
    Some(out)
}

struct Palette {
    bg: u16,
    card: u16,
    border: u16,
    title: u16,
    text: u16,
    muted: u16,
    accent: u16,
    bar_track: u16,
    ok: u16,
    warn: u16,
    hot: u16,
}

fn palette(theme: Theme) -> Palette {
    match theme {
        Theme::Dark => Palette {
            bg: rgb565(12, 14, 20),
            card: rgb565(22, 26, 36),
            border: rgb565(46, 54, 72),
            title: rgb565(130, 180, 255),
            text: rgb565(240, 244, 252),
            muted: rgb565(138, 148, 168),
            accent: rgb565(80, 160, 255),
            bar_track: rgb565(34, 40, 54),
            ok: rgb565(64, 210, 130),
            warn: rgb565(245, 185, 65),
            hot: rgb565(245, 85, 85),
        },
        Theme::Amber => Palette {
            bg: rgb565(16, 12, 8),
            card: rgb565(30, 22, 14),
            border: rgb565(84, 58, 28),
            title: rgb565(255, 188, 66),
            text: rgb565(255, 236, 198),
            muted: rgb565(184, 140, 82),
            accent: rgb565(255, 162, 36),
            bar_track: rgb565(46, 34, 20),
            ok: rgb565(255, 196, 68),
            warn: rgb565(255, 132, 32),
            hot: rgb565(255, 72, 48),
        },
        Theme::Cyan => Palette {
            bg: rgb565(8, 16, 22),
            card: rgb565(14, 30, 40),
            border: rgb565(32, 78, 98),
            title: rgb565(68, 232, 245),
            text: rgb565(224, 250, 255),
            muted: rgb565(112, 174, 192),
            accent: rgb565(38, 214, 238),
            bar_track: rgb565(22, 46, 58),
            ok: rgb565(56, 230, 185),
            warn: rgb565(245, 196, 68),
            hot: rgb565(250, 88, 108),
        },
    }
}

fn temp_color(temp: Option<f32>, pal: &Palette) -> u16 {
    match temp {
        Some(t) if t >= 85.0 => pal.hot,
        Some(t) if t >= 70.0 => pal.warn,
        Some(_) => pal.ok,
        None => pal.muted,
    }
}

fn load_color(pct: Option<f32>, pal: &Palette) -> u16 {
    match pct {
        Some(v) if v >= 90.0 => pal.hot,
        Some(v) if v >= 70.0 => pal.warn,
        Some(_) => pal.accent,
        None => pal.muted,
    }
}

fn fmt_temp(t: Option<f32>) -> String {
    match t {
        Some(v) => format!("{v:.0}C"),
        None => "--C".to_owned(),
    }
}

fn fmt_pct(v: Option<f32>) -> String {
    match v {
        Some(p) => format!("{p:.0}%"),
        None => "--%".to_owned(),
    }
}

fn fmt_watts(w: Option<f32>) -> String {
    match w {
        Some(v) => format!("{v:.0}W"),
        None => "--W".to_owned(),
    }
}

/// Render the live Mapulse hardware dashboard into an RGB565 framebuffer.
pub fn render_dashboard(
    telemetry: &Telemetry,
    theme: Theme,
    orientation: Orientation,
    frames_sent: u64,
) -> Framebuffer {
    let (w, h) = orientation.dimensions();
    let pal = palette(theme);
    let mut fb = Framebuffer::new(w, h, pal.bg);

    // Header bar
    fb.fill_rect(Rect::new(0, 0, w, 40), pal.card);
    fb.fill_rect(Rect::new(0, 39, w, 1), pal.border);
    fb.draw_text(14, 12, "MAPULSE", 2, pal.title);
    let badge = format!("F:{frames_sent}");
    let badge_w = Framebuffer::measure_text(&badge, 2);
    fb.draw_text(w.saturating_sub(badge_w + 14), 12, &badge, 2, pal.muted);

    match orientation {
        Orientation::Portrait => {
            draw_metric_card(
                &mut fb,
                Rect::new(12, 52, w - 24, 120),
                "CPU",
                telemetry.cpu_temp,
                telemetry.cpu_load,
                telemetry.cpu_power,
                &pal,
            );
            draw_metric_card(
                &mut fb,
                Rect::new(12, 184, w - 24, 120),
                "GPU",
                telemetry.gpu_temp,
                telemetry.gpu_load,
                telemetry.gpu_power,
                &pal,
            );
            draw_ram_card(&mut fb, Rect::new(12, 316, w - 24, 108), telemetry, &pal);
            fb.draw_text(14, 444, "USB LCD BRIDGE", 2, pal.muted);
        }
        Orientation::Landscape => {
            let half = (w - 36) / 2;
            draw_metric_card(
                &mut fb,
                Rect::new(12, 52, half, 126),
                "CPU",
                telemetry.cpu_temp,
                telemetry.cpu_load,
                telemetry.cpu_power,
                &pal,
            );
            draw_metric_card(
                &mut fb,
                Rect::new(24 + half, 52, half, 126),
                "GPU",
                telemetry.gpu_temp,
                telemetry.gpu_load,
                telemetry.gpu_power,
                &pal,
            );
            draw_ram_card(&mut fb, Rect::new(12, 190, w - 24, 96), telemetry, &pal);
            fb.draw_text(14, 296, "MAPULSE USB LCD", 2, pal.muted);
        }
    }

    fb
}

fn draw_metric_card(
    fb: &mut Framebuffer,
    card: Rect,
    title: &str,
    temp: Option<f32>,
    load: Option<f32>,
    power: Option<f32>,
    pal: &Palette,
) {
    fb.fill_rect(card, pal.card);
    fb.draw_rect_outline(card, 1, pal.border);

    let pad = 12u16;
    fb.draw_text(card.x + pad, card.y + 10, title, 2, pal.title);
    let pwr = fmt_watts(power);
    let pwr_w = Framebuffer::measure_text(&pwr, 2);
    fb.draw_text(
        card.x + card.w.saturating_sub(pwr_w + pad),
        card.y + 10,
        &pwr,
        2,
        pal.muted,
    );

    let temp_str = fmt_temp(temp);
    fb.draw_text(
        card.x + pad,
        card.y + 38,
        &temp_str,
        4,
        temp_color(temp, pal),
    );

    let load_str = fmt_pct(load);
    let load_w = Framebuffer::measure_text(&load_str, 3);
    fb.draw_text(
        card.x + card.w.saturating_sub(load_w + pad),
        card.y + 44,
        &load_str,
        3,
        pal.text,
    );

    let bar_y = card.y + card.h.saturating_sub(24);
    fb.draw_bar(
        Rect::new(card.x + pad, bar_y, card.w.saturating_sub(pad * 2), 14),
        load.unwrap_or(0.0) / 100.0,
        pal.bar_track,
        load_color(load, pal),
        pal.border,
    );
}

fn draw_ram_card(fb: &mut Framebuffer, card: Rect, telemetry: &Telemetry, pal: &Palette) {
    fb.fill_rect(card, pal.card);
    fb.draw_rect_outline(card, 1, pal.border);

    let pad = 12u16;
    fb.draw_text(card.x + pad, card.y + 10, "RAM", 2, pal.title);
    let detail = match (telemetry.ram_used_gb, telemetry.ram_total_gb) {
        (Some(u), Some(t)) => format!("{u:.1}/{t:.0}GB"),
        _ => "MEMORY".to_owned(),
    };
    let detail_w = Framebuffer::measure_text(&detail, 2);
    fb.draw_text(
        card.x + card.w.saturating_sub(detail_w + pad),
        card.y + 10,
        &detail,
        2,
        pal.muted,
    );

    let pct_str = fmt_pct(telemetry.ram_pct);
    fb.draw_text(
        card.x + pad,
        card.y + 34,
        &pct_str,
        3,
        load_color(telemetry.ram_pct, pal),
    );

    let bar_y = card.y + card.h.saturating_sub(24);
    fb.draw_bar(
        Rect::new(card.x + pad, bar_y, card.w.saturating_sub(pad * 2), 14),
        telemetry.ram_pct.unwrap_or(0.0) / 100.0,
        pal.bar_track,
        load_color(telemetry.ram_pct, pal),
        pal.border,
    );
}

/// Render a high-contrast color-bar calibration test frame.
pub fn render_test_frame(theme: Theme, orientation: Orientation) -> Framebuffer {
    let (w, h) = orientation.dimensions();
    let pal = palette(theme);
    let mut fb = Framebuffer::new(w, h, pal.bg);

    let colors = [
        rgb565(240, 60, 60),
        rgb565(60, 220, 100),
        rgb565(60, 140, 250),
        rgb565(250, 200, 50),
        rgb565(50, 220, 235),
        rgb565(220, 80, 220),
    ];
    let stripe_w = w / (colors.len() as u16);
    for (i, &c) in colors.iter().enumerate() {
        fb.fill_rect(Rect::new((i as u16) * stripe_w, 0, stripe_w, 48), c);
    }

    fb.draw_rect_outline(Rect::new(4, 56, w - 8, h - 64), 2, pal.accent);
    fb.draw_text(20, 90, "MAPULSE", 4, pal.title);
    fb.draw_text(20, 140, "USB LCD TEST", 3, pal.text);
    fb.draw_text(20, 184, orientation.label(), 2, pal.muted);
    fb.draw_text(20, 212, theme.label(), 2, pal.accent);
    fb
}
