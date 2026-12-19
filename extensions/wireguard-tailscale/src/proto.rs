//! Mapulse Extension Protocol v2 line encoder and ASCII sanitizer.

/// Sanitize a protocol field: ASCII only (no tofu glyphs) and no tabs or newlines.
pub fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\t' | '\n' | '\r' => ' ',
            c if c.is_ascii() && !c.is_ascii_control() => c,
            _ => '?',
        })
        .collect()
}

/// Format one tab-separated protocol line (without trailing newline).
pub fn encode_line(fields: &[&str]) -> String {
    let mut out = String::with_capacity(64);
    for (i, f) in fields.iter().enumerate() {
        if i > 0 {
            out.push('\t');
        }
        out.push_str(&sanitize(f));
    }
    out
}

/// Collects protocol lines so view rendering can be emitted to stdout or inspected in tests.
#[derive(Default)]
pub struct FrameBuf {
    lines: Vec<String>,
}

impl FrameBuf {
    pub fn push(&mut self, fields: &[&str]) {
        self.lines.push(encode_line(fields));
    }

    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    pub fn hello(&mut self, ver: u8, name: &str, version: &str) {
        let v = ver.to_string();
        self.push(&["hello", &v, name, version]);
    }

    pub fn fields_clear(&mut self) {
        self.push(&["fields"]);
    }

    pub fn field(&mut self, key: &str, kind: &str, label: &str, val: &str, opts: &str, help: &str) {
        self.push(&["field", key, kind, label, val, opts, help]);
    }

    pub fn val(&mut self, key: &str, name: &str, unit: &str, num: f64) {
        let s = format!("{num:.1}");
        self.push(&["val", key, name, unit, &s]);
    }

    pub fn begin(&mut self) {
        self.push(&["begin"]);
    }

    pub fn end(&mut self) {
        self.push(&["end"]);
    }

    pub fn head(&mut self, tone: &str, text: &str) {
        self.push(&["head", tone, text]);
    }

    pub fn line(&mut self, text: &str, dim: &str) {
        self.push(&["line", text, dim]);
    }

    pub fn bar(&mut self, label: &str, frac: f64, value: &str, tone: &str) {
        let f = format!("{:.3}", frac.clamp(0.0, 1.0));
        self.push(&["bar", label, &f, value, tone]);
    }

    pub fn graph(&mut self, keys: &[&str]) {
        let mut fields = Vec::with_capacity(keys.len() + 1);
        fields.push("graph");
        fields.extend_from_slice(keys);
        self.push(&fields);
    }

    pub fn row(&mut self, label: &str, value: &str, hint: &str) {
        self.push(&["row", label, value, hint]);
    }

    pub fn select(&mut self, id: &str, selected: usize, options: &[(String, String)]) {
        let idx = selected.to_string();
        let encoded: Vec<String> = options
            .iter()
            .map(|(v, l)| {
                let sv = sanitize(v).replace(['|', '='], "-");
                let sl = sanitize(l).replace(['|', '='], " ");
                format!("{sv}={sl}")
            })
            .collect();
        let opts = encoded.join("|");
        self.push(&["select", id, &idx, &opts]);
    }

    pub fn button(&mut self, id: &str, label: &str, style: &str) {
        self.push(&["button", id, label, style]);
    }

    pub fn alert(&mut self, level: &str, title: &str, message: &str) {
        self.push(&["alert", level, title, message]);
    }

    pub fn alert_clear(&mut self) {
        self.push(&["alert", "clear"]);
    }

    pub fn toast(&mut self, text: &str) {
        self.push(&["toast", text]);
    }
}

pub fn fmt_rate(bytes_per_sec: f64) -> String {
    let b = bytes_per_sec.max(0.0);
    if b < 1000.0 {
        format!("{b:.0} B/s")
    } else if b < 1000.0 * 1024.0 {
        format!("{:.1} KB/s", b / 1024.0)
    } else if b < 1000.0 * 1024.0 * 1024.0 {
        format!("{:.2} MB/s", b / 1_048_576.0)
    } else {
        format!("{:.2} GB/s", b / 1_073_741_824.0)
    }
}

pub fn fmt_age(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {}s", secs / 60, secs % 60)
    } else if secs < 86400 {
        format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
    } else {
        format!("{}d {}h", secs / 86400, (secs % 86400) / 3600)
    }
}
