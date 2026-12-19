/// Pack 8-bit RGB channels into 16-bit RGB565 (R:5, G:6, B:5).
#[inline]
pub const fn rgb565(r: u8, g: u8, b: u8) -> u16 {
    (((r as u16) & 0xF8) << 8) | (((g as u16) & 0xFC) << 3) | ((b as u16) >> 3)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

impl Rect {
    pub fn new(x: u16, y: u16, w: u16, h: u16) -> Self {
        Self { x, y, w, h }
    }

    /// Clip rectangle to framebuffer bounds (width, height).
    pub fn clip(self, width: u16, height: u16) -> Option<Self> {
        if self.w == 0 || self.h == 0 || self.x >= width || self.y >= height {
            return None;
        }
        let max_w = width - self.x;
        let max_h = height - self.y;
        let w = self.w.min(max_w);
        let h = self.h.min(max_h);
        if w == 0 || h == 0 {
            None
        } else {
            Some(Self {
                x: self.x,
                y: self.y,
                w,
                h,
            })
        }
    }

    /// Inclusive end X coordinate (x + w - 1).
    pub fn ex(self) -> u16 {
        self.x + self.w.saturating_sub(1)
    }

    /// Inclusive end Y coordinate (y + h - 1).
    pub fn ey(self) -> u16 {
        self.y + self.h.saturating_sub(1)
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Framebuffer {
    pub width: u16,
    pub height: u16,
    pub pixels: Vec<u16>,
}

impl Framebuffer {
    pub fn new(width: u16, height: u16, bg: u16) -> Self {
        Self {
            width,
            height,
            pixels: vec![bg; (width as usize) * (height as usize)],
        }
    }

    pub fn fill_rect(&mut self, rect: Rect, color: u16) {
        let Some(r) = rect.clip(self.width, self.height) else {
            return;
        };
        let stride = self.width as usize;
        for row in r.y..(r.y + r.h) {
            let start = (row as usize) * stride + (r.x as usize);
            let end = start + (r.w as usize);
            self.pixels[start..end].fill(color);
        }
    }

    pub fn draw_rect_outline(&mut self, rect: Rect, thickness: u16, color: u16) {
        let t = thickness.max(1);
        if rect.w == 0 || rect.h == 0 {
            return;
        }
        self.fill_rect(Rect::new(rect.x, rect.y, rect.w, t.min(rect.h)), color);
        if rect.h > t {
            self.fill_rect(Rect::new(rect.x, rect.y + rect.h - t, rect.w, t), color);
        }
        self.fill_rect(Rect::new(rect.x, rect.y, t.min(rect.w), rect.h), color);
        if rect.w > t {
            self.fill_rect(Rect::new(rect.x + rect.w - t, rect.y, t, rect.h), color);
        }
    }

    pub fn draw_bar(
        &mut self,
        rect: Rect,
        frac: f32,
        track_color: u16,
        fill_color: u16,
        border_color: u16,
    ) {
        self.fill_rect(rect, track_color);
        let clamped = frac.clamp(0.0, 1.0);
        let inner_w = rect.w.saturating_sub(2);
        let inner_h = rect.h.saturating_sub(2);
        if inner_w > 0 && inner_h > 0 {
            let fill_w = ((inner_w as f32) * clamped).round() as u16;
            if fill_w > 0 {
                self.fill_rect(
                    Rect::new(rect.x + 1, rect.y + 1, fill_w.min(inner_w), inner_h),
                    fill_color,
                );
            }
        }
        self.draw_rect_outline(rect, 1, border_color);
    }

    /// Draw ASCII text using the built-in 5x7 bitmap font at integer scale.
    pub fn draw_text(&mut self, mut x: u16, y: u16, text: &str, scale: u16, color: u16) {
        let s = scale.max(1);
        let advance = 6 * s;
        for ch in text.chars() {
            let glyph = glyph_5x7(ch);
            for (row, &bits) in glyph.iter().enumerate() {
                for col in 0..5u16 {
                    if (bits & (1 << (4 - col))) != 0 {
                        let px = x.saturating_add(col * s);
                        let py = y.saturating_add((row as u16) * s);
                        self.fill_rect(Rect::new(px, py, s, s), color);
                    }
                }
            }
            x = x.saturating_add(advance);
            if x >= self.width {
                break;
            }
        }
    }

    /// Width in pixels of text rendered with draw_text at scale.
    pub fn measure_text(text: &str, scale: u16) -> u16 {
        let s = scale.max(1);
        let count = text.chars().count();
        if count == 0 {
            0
        } else {
            ((count as u16) * 6 - 1).saturating_mul(s)
        }
    }

    /// Extract a clipped rectangle as little-endian RGB565 bytes.
    pub fn to_rgb565_le_bytes(&self, rect: Rect) -> Vec<u8> {
        let Some(r) = rect.clip(self.width, self.height) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity((r.w as usize) * (r.h as usize) * 2);
        let stride = self.width as usize;
        for row in r.y..(r.y + r.h) {
            let start = (row as usize) * stride + (r.x as usize);
            let end = start + (r.w as usize);
            for &px in &self.pixels[start..end] {
                out.extend_from_slice(&px.to_le_bytes());
            }
        }
        out
    }

    /// Compute compact dirty rectangles compared to prev.
    /// Merges adjacent changed rows into vertical bands and tightens each band's X span.
    pub fn diff_rects(&self, prev: &Framebuffer) -> Vec<Rect> {
        if self.width != prev.width || self.height != prev.height {
            return vec![Rect::new(0, 0, self.width, self.height)];
        }
        let w = self.width as usize;
        let h = self.height as usize;
        let mut rects: Vec<Rect> = Vec::new();
        let mut band: Option<(u16, u16, u16, u16)> = None;

        for y in 0..h {
            let row_start = y * w;
            let curr_row = &self.pixels[row_start..row_start + w];
            let prev_row = &prev.pixels[row_start..row_start + w];
            let mut min_x = None;
            let mut max_x = 0usize;
            for x in 0..w {
                if curr_row[x] != prev_row[x] {
                    if min_x.is_none() {
                        min_x = Some(x);
                    }
                    max_x = x;
                }
            }
            match (min_x, band) {
                (Some(rx0), Some((bx0, bx1, by0, by1))) if (y as u16) <= by1 + 2 => {
                    band = Some((bx0.min(rx0 as u16), bx1.max(max_x as u16), by0, y as u16));
                }
                (Some(rx0), Some((bx0, bx1, by0, by1))) => {
                    rects.push(Rect::new(bx0, by0, bx1 - bx0 + 1, by1 - by0 + 1));
                    band = Some((rx0 as u16, max_x as u16, y as u16, y as u16));
                }
                (Some(rx0), None) => {
                    band = Some((rx0 as u16, max_x as u16, y as u16, y as u16));
                }
                (None, Some((bx0, bx1, by0, by1))) if (y as u16) > by1 + 2 => {
                    rects.push(Rect::new(bx0, by0, bx1 - bx0 + 1, by1 - by0 + 1));
                    band = None;
                }
                _ => {}
            }
        }
        if let Some((bx0, bx1, by0, by1)) = band {
            rects.push(Rect::new(bx0, by0, bx1 - bx0 + 1, by1 - by0 + 1));
        }
        rects
    }
}

/// Minimal crisp 5x7 ASCII bitmap font (each byte holds 5 bits: MSB bit 4 = left pixel).
pub fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x06, 0x08, 0x10, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x04, 0x04, 0x08],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '%' => [0x19, 0x19, 0x02, 0x04, 0x08, 0x13, 0x13],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '?' => [0x0E, 0x11, 0x01, 0x06, 0x04, 0x00, 0x04],
        ' ' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        _ => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
    }
}
