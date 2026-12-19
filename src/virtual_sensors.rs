//! User-defined virtual / formula sensors (`virt/<slug>`).
//!
//! Formulas are compiled once when config is loaded or edited (never re-parsed
//! on each sampling tick). Evaluation runs right after hardware and extension
//! readings are applied to [`Store`], with zero overhead when no virtual
//! sensors are configured.

use crate::config::VirtualSensorCfg;
use crate::sensors::{Kind, Role, Store};
use std::collections::HashMap;

/// Maximum nesting depth for parenthesised expressions / function calls.
const MAX_DEPTH: usize = 64;

/// Sanitize a raw string into a clean lowercase slug (`[a-z0-9_-]`).
pub fn sanitize_slug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut last_sep = false;
    for ch in raw.trim().chars() {
        let c = ch.to_ascii_lowercase();
        if c.is_ascii_alphanumeric() {
            out.push(c);
            last_sep = false;
        } else if (c == '_' || c == '-' || c.is_whitespace() || c == '/' || c == '.')
            && !out.is_empty()
            && !last_sep
        {
            out.push(if c == '-' { '-' } else { '_' });
            last_sep = true;
        }
    }
    while out.ends_with('_') || out.ends_with('-') {
        out.pop();
    }
    out
}

/// Produce a unique slug not already present in `used`.
pub fn unique_slug(raw: &str, used: &[String]) -> String {
    let base = {
        let s = sanitize_slug(raw);
        if s.is_empty() {
            String::from("sensor")
        } else {
            s
        }
    };
    if !used.iter().any(|u| u == &base) {
        return base;
    }
    let mut n = 2usize;
    loop {
        let cand = format!("{base}_{n}");
        if !used.iter().any(|u| u == &cand) {
            return cand;
        }
        n += 1;
    }
}

/// Full sensor ID in [`Store`] for a virtual sensor slug.
pub fn sensor_id(slug: &str) -> String {
    let s = sanitize_slug(slug);
    let s = if s.is_empty() { "sensor" } else { s.as_str() };
    format!("virt/{s}")
}

/// Infer [`Kind`] from an optional explicit kind override or the display unit.
pub fn infer_kind(unit: &str, explicit: Option<&str>) -> Kind {
    if let Some(k) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        match k.to_ascii_lowercase().as_str() {
            "temp" | "temperature" => return Kind::Temperature,
            "fan" | "rpm" => return Kind::Fan,
            "load" | "pct" | "percent" => return Kind::Load,
            "clock" | "freq" | "frequency" => return Kind::Clock,
            "power" | "watts" => return Kind::Power,
            "volt" | "voltage" => return Kind::Voltage,
            "current" | "amps" => return Kind::Current,
            "data" | "bytes" => return Kind::Data,
            "throughput" | "rate" => return Kind::Throughput,
            "control" => return Kind::Control,
            "duration" | "time" => return Kind::Duration,
            "other" => return Kind::Other,
            _ => {}
        }
    }
    match unit.trim().to_ascii_lowercase().as_str() {
        "c" | "°c" | "degc" | "celsius" => Kind::Temperature,
        "w" | "watt" | "watts" => Kind::Power,
        "%" | "pct" | "percent" => Kind::Load,
        "rpm" => Kind::Fan,
        "v" | "volt" | "volts" => Kind::Voltage,
        "a" | "amp" | "amps" => Kind::Current,
        "mhz" => Kind::Clock,
        "b" | "bytes" => Kind::Data,
        "b/s" | "bps" => Kind::Throughput,
        "s" | "sec" | "secs" => Kind::Duration,
        _ => Kind::Other,
    }
}

// ------------------------------------------------------------------ lexer

#[derive(Debug, Clone, PartialEq)]
enum TokKind {
    Number(f64),
    AtAlias(String),
    Ident(String),
    Str(String),
    Plus,
    Minus,
    Star,
    Slash,
    LParen,
    RParen,
    Comma,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokKind,
    pos: usize,
}

fn tokenize(input: &str) -> Result<Vec<Token>, String> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut out = Vec::new();

    while i < len {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let pos = i;
        match b {
            b'+' => {
                out.push(Token {
                    kind: TokKind::Plus,
                    pos,
                });
                i += 1;
            }
            b'-' => {
                out.push(Token {
                    kind: TokKind::Minus,
                    pos,
                });
                i += 1;
            }
            b'*' => {
                out.push(Token {
                    kind: TokKind::Star,
                    pos,
                });
                i += 1;
            }
            b'/' => {
                out.push(Token {
                    kind: TokKind::Slash,
                    pos,
                });
                i += 1;
            }
            b'(' => {
                out.push(Token {
                    kind: TokKind::LParen,
                    pos,
                });
                i += 1;
            }
            b')' => {
                out.push(Token {
                    kind: TokKind::RParen,
                    pos,
                });
                i += 1;
            }
            b',' => {
                out.push(Token {
                    kind: TokKind::Comma,
                    pos,
                });
                i += 1;
            }
            b'"' | b'\'' => {
                let quote = b;
                i += 1;
                let mut s = String::new();
                let mut closed = false;
                while i < len {
                    let ch = input[i..].chars().next().unwrap();
                    if ch as u32 == quote as u32 {
                        i += 1;
                        closed = true;
                        break;
                    }
                    if ch == '\\' {
                        i += 1;
                        if i >= len {
                            break;
                        }
                        let esc = input[i..].chars().next().unwrap();
                        s.push(esc);
                        i += esc.len_utf8();
                    } else {
                        s.push(ch);
                        i += ch.len_utf8();
                    }
                }
                if !closed {
                    return Err(format!(
                        "unterminated string literal at position {}",
                        pos + 1
                    ));
                }
                out.push(Token {
                    kind: TokKind::Str(s),
                    pos,
                });
            }
            b'@' => {
                i += 1;
                let start = i;
                while i < len
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.')
                {
                    i += 1;
                }
                if i == start {
                    return Err(format!(
                        "expected sensor alias after '@' at position {}",
                        pos + 1
                    ));
                }
                out.push(Token {
                    kind: TokKind::AtAlias(input[pos..i].to_string()),
                    pos,
                });
            }
            c if c.is_ascii_digit()
                || (c == b'.' && i + 1 < len && bytes[i + 1].is_ascii_digit()) =>
            {
                let start = i;
                while i < len && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i < len && bytes[i] == b'.' {
                    i += 1;
                    while i < len && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                if i < len && (bytes[i] == b'e' || bytes[i] == b'E') {
                    let exp_start = i;
                    i += 1;
                    if i < len && (bytes[i] == b'+' || bytes[i] == b'-') {
                        i += 1;
                    }
                    let digits_start = i;
                    while i < len && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    if i == digits_start {
                        return Err(format!(
                            "invalid exponent in number at position {}",
                            exp_start + 1
                        ));
                    }
                }
                let raw = &input[start..i];
                let val: f64 = raw
                    .parse()
                    .map_err(|_| format!("invalid number '{raw}' at position {}", pos + 1))?;
                if !val.is_finite() {
                    return Err(format!(
                        "number '{raw}' is out of range at position {}",
                        pos + 1
                    ));
                }
                out.push(Token {
                    kind: TokKind::Number(val),
                    pos,
                });
            }
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let start = i;
                while i < len {
                    let ch = bytes[i];
                    if ch.is_ascii_alphanumeric() || ch == b'_' || ch == b'.' {
                        i += 1;
                    } else if (ch == b'/' || ch == b'-')
                        && i + 1 < len
                        && (bytes[i + 1].is_ascii_alphanumeric() || bytes[i + 1] == b'_')
                    {
                        // Path-style bare sensor IDs like `cpu/temp`, `nvml/0/power`,
                        // `ext.wireguard-tailscale.rx`. Spaces around `/` or `-`
                        // keep them as binary operators.
                        i += 1;
                    } else {
                        break;
                    }
                }
                out.push(Token {
                    kind: TokKind::Ident(input[start..i].to_string()),
                    pos,
                });
            }
            _ => {
                let ch = input[i..].chars().next().unwrap();
                return Err(format!(
                    "unexpected character '{ch}' at position {}",
                    pos + 1
                ));
            }
        }
    }

    Ok(out)
}

// ------------------------------------------------------------------ AST & parser

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Func {
    Min,
    Max,
    Avg,
    Sum,
    Abs,
    Clamp,
    Round,
    Delta,
    Ema,
    Smooth,
}

#[derive(Debug, Clone)]
enum Expr {
    Number(f64),
    Sensor(String),
    Neg(Box<Expr>),
    Binary {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Call {
        func: Func,
        args: Vec<Expr>,
        slot: Option<usize>,
    },
}

/// A parsed and validated formula ready for repeated zero-parse evaluation.
#[derive(Debug, Clone)]
pub struct CompiledExpr {
    root: Expr,
    state_slots: usize,
}

struct Parser<'a> {
    toks: &'a [Token],
    pos: usize,
    state_slots: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&'a Token> {
        self.toks.get(self.pos)
    }

    fn bump(&mut self) -> Option<&'a Token> {
        let t = self.toks.get(self.pos)?;
        self.pos += 1;
        Some(t)
    }

    fn parse_expr(&mut self, depth: usize) -> Result<Expr, String> {
        if depth > MAX_DEPTH {
            return Err("formula is nested too deeply".into());
        }
        self.parse_add_sub(depth)
    }

    fn parse_add_sub(&mut self, depth: usize) -> Result<Expr, String> {
        let mut lhs = self.parse_mul_div(depth)?;
        while let Some(tok) = self.peek() {
            let op = match tok.kind {
                TokKind::Plus => BinOp::Add,
                TokKind::Minus => BinOp::Sub,
                _ => break,
            };
            self.bump();
            let rhs = self.parse_mul_div(depth)?;
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_mul_div(&mut self, depth: usize) -> Result<Expr, String> {
        let mut lhs = self.parse_unary(depth)?;
        while let Some(tok) = self.peek() {
            let op = match tok.kind {
                TokKind::Star => BinOp::Mul,
                TokKind::Slash => BinOp::Div,
                _ => break,
            };
            self.bump();
            let rhs = self.parse_unary(depth)?;
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self, depth: usize) -> Result<Expr, String> {
        if depth > MAX_DEPTH {
            return Err("formula is nested too deeply".into());
        }
        if let Some(tok) = self.peek() {
            match tok.kind {
                TokKind::Plus => {
                    self.bump();
                    return self.parse_unary(depth + 1);
                }
                TokKind::Minus => {
                    self.bump();
                    let inner = self.parse_unary(depth + 1)?;
                    return Ok(Expr::Neg(Box::new(inner)));
                }
                _ => {}
            }
        }
        self.parse_primary(depth)
    }

    fn parse_primary(&mut self, depth: usize) -> Result<Expr, String> {
        let Some(tok) = self.bump() else {
            return Err("unexpected end of formula".into());
        };
        match &tok.kind {
            TokKind::Number(n) => Ok(Expr::Number(*n)),
            TokKind::AtAlias(s) => Ok(Expr::Sensor(s.clone())),
            TokKind::Str(s) => {
                if s.trim().is_empty() {
                    return Err(format!("empty sensor id at position {}", tok.pos + 1));
                }
                Ok(Expr::Sensor(s.clone()))
            }
            TokKind::Ident(name) => {
                if matches!(self.peek().map(|t| &t.kind), Some(TokKind::LParen)) {
                    self.parse_call(name, tok.pos, depth + 1)
                } else {
                    Ok(Expr::Sensor(name.clone()))
                }
            }
            TokKind::LParen => {
                let inner = self.parse_expr(depth + 1)?;
                match self.bump() {
                    Some(t) if t.kind == TokKind::RParen => Ok(inner),
                    Some(t) => Err(format!("expected ')' at position {}", t.pos + 1)),
                    None => Err("missing closing ')'".into()),
                }
            }
            TokKind::RParen => Err(format!("unexpected ')' at position {}", tok.pos + 1)),
            TokKind::Comma => Err(format!("unexpected ',' at position {}", tok.pos + 1)),
            TokKind::Plus | TokKind::Minus | TokKind::Star | TokKind::Slash => {
                Err(format!("unexpected operator at position {}", tok.pos + 1))
            }
        }
    }

    fn parse_call(&mut self, name: &str, pos: usize, depth: usize) -> Result<Expr, String> {
        if depth > MAX_DEPTH {
            return Err("formula is nested too deeply".into());
        }
        // consume '('
        self.bump();
        let lower = name.to_ascii_lowercase();

        if lower == "sensor" {
            let arg = match self.bump() {
                Some(Token {
                    kind: TokKind::Str(s),
                    ..
                })
                | Some(Token {
                    kind: TokKind::Ident(s),
                    ..
                })
                | Some(Token {
                    kind: TokKind::AtAlias(s),
                    ..
                }) => s.clone(),
                Some(t) => {
                    return Err(format!(
                        "sensor() expects a sensor id string at position {}",
                        t.pos + 1
                    ));
                }
                None => return Err("sensor() expects a sensor id".into()),
            };
            if arg.trim().is_empty() {
                return Err(format!(
                    "sensor() id cannot be empty at position {}",
                    pos + 1
                ));
            }
            match self.bump() {
                Some(t) if t.kind == TokKind::RParen => return Ok(Expr::Sensor(arg)),
                Some(t) => {
                    return Err(format!(
                        "sensor() expects a single argument; unexpected token at position {}",
                        t.pos + 1
                    ));
                }
                None => return Err("missing ')' after sensor()".into()),
            }
        }

        let func = match lower.as_str() {
            "min" => Func::Min,
            "max" => Func::Max,
            "avg" => Func::Avg,
            "sum" => Func::Sum,
            "abs" => Func::Abs,
            "clamp" => Func::Clamp,
            "round" => Func::Round,
            "delta" => Func::Delta,
            "ema" => Func::Ema,
            "smooth" => Func::Smooth,
            _ => {
                return Err(format!(
                    "unknown function '{name}()' at position {}",
                    pos + 1
                ));
            }
        };

        let mut args = Vec::new();
        if !matches!(self.peek().map(|t| &t.kind), Some(TokKind::RParen)) {
            loop {
                args.push(self.parse_expr(depth + 1)?);
                match self.peek().map(|t| &t.kind) {
                    Some(TokKind::Comma) => {
                        self.bump();
                    }
                    Some(TokKind::RParen) => break,
                    Some(_) => {
                        let p = self.peek().unwrap().pos + 1;
                        return Err(format!("expected ',' or ')' in {lower}() at position {p}"));
                    }
                    None => return Err(format!("missing ')' to close {lower}()")),
                }
            }
        }
        // consume ')'
        self.bump();

        match func {
            Func::Min | Func::Max | Func::Avg | Func::Sum => {
                if args.is_empty() {
                    return Err(format!("{lower}() requires at least 1 argument"));
                }
            }
            Func::Abs | Func::Delta => {
                if args.len() != 1 {
                    return Err(format!("{lower}() expects 1 argument, got {}", args.len()));
                }
            }
            Func::Round => {
                if args.is_empty() || args.len() > 2 {
                    return Err(format!(
                        "round() expects 1 or 2 arguments, got {}",
                        args.len()
                    ));
                }
            }
            Func::Ema | Func::Smooth => {
                if args.len() != 2 {
                    return Err(format!("{lower}() expects 2 arguments, got {}", args.len()));
                }
            }
            Func::Clamp => {
                if args.len() != 3 {
                    return Err(format!("clamp() expects 3 arguments, got {}", args.len()));
                }
            }
        }

        let slot = match func {
            Func::Delta | Func::Ema | Func::Smooth => {
                let s = self.state_slots;
                self.state_slots += 1;
                Some(s)
            }
            _ => None,
        };

        Ok(Expr::Call { func, args, slot })
    }
}

/// Compile a formula string into a reusable AST.
pub fn parse(formula: &str) -> Result<CompiledExpr, String> {
    let trimmed = formula.trim();
    if trimmed.is_empty() {
        return Err("formula is empty".into());
    }
    let toks = tokenize(trimmed)?;
    if toks.is_empty() {
        return Err("formula is empty".into());
    }
    let mut parser = Parser {
        toks: &toks,
        pos: 0,
        state_slots: 0,
    };
    let root = parser.parse_expr(0)?;
    if let Some(extra) = parser.peek() {
        return Err(format!("unexpected token at position {}", extra.pos + 1));
    }
    Ok(CompiledExpr {
        root,
        state_slots: parser.state_slots,
    })
}

// ------------------------------------------------------------------ evaluator

#[derive(Debug, Clone, Default)]
struct FuncState {
    prev: Option<f64>,
}

fn resolve_sensor(store: &Store, key: &str) -> Option<f64> {
    if let Some(s) = store.get(key) {
        let v = s.target as f64;
        return v.is_finite().then_some(v);
    }
    // Case-insensitive fallback for @role.key or bare role.key (e.g. "cpu.temp")
    let role_key = key.strip_prefix('@').unwrap_or(key);
    let lower = role_key.to_ascii_lowercase();
    Role::from_key(&lower)
        .and_then(|r| store.role(r))
        .map(|s| s.target as f64)
        .filter(|v| v.is_finite())
}

fn eval_expr(expr: &Expr, store: &Store, states: &mut [FuncState], dt_secs: f64) -> Option<f64> {
    let val = match expr {
        Expr::Number(n) => *n,
        Expr::Sensor(key) => resolve_sensor(store, key)?,
        Expr::Neg(inner) => -eval_expr(inner, store, states, dt_secs)?,
        Expr::Binary { op, lhs, rhs } => {
            let a = eval_expr(lhs, store, states, dt_secs)?;
            let b = eval_expr(rhs, store, states, dt_secs)?;
            match op {
                BinOp::Add => a + b,
                BinOp::Sub => a - b,
                BinOp::Mul => a * b,
                BinOp::Div => {
                    if b.abs() < 1e-12 {
                        return None;
                    }
                    a / b
                }
            }
        }
        Expr::Call { func, args, slot } => match func {
            Func::Min => {
                let mut acc = f64::INFINITY;
                for a in args {
                    acc = acc.min(eval_expr(a, store, states, dt_secs)?);
                }
                acc
            }
            Func::Max => {
                let mut acc = f64::NEG_INFINITY;
                for a in args {
                    acc = acc.max(eval_expr(a, store, states, dt_secs)?);
                }
                acc
            }
            Func::Sum => {
                let mut acc = 0.0;
                for a in args {
                    acc += eval_expr(a, store, states, dt_secs)?;
                }
                acc
            }
            Func::Avg => {
                let mut acc = 0.0;
                for a in args {
                    acc += eval_expr(a, store, states, dt_secs)?;
                }
                acc / args.len() as f64
            }
            Func::Abs => eval_expr(&args[0], store, states, dt_secs)?.abs(),
            Func::Clamp => {
                let x = eval_expr(&args[0], store, states, dt_secs)?;
                let lo = eval_expr(&args[1], store, states, dt_secs)?;
                let hi = eval_expr(&args[2], store, states, dt_secs)?;
                let (lo, hi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
                x.clamp(lo, hi)
            }
            Func::Round => {
                let x = eval_expr(&args[0], store, states, dt_secs)?;
                if args.len() == 2 {
                    let digits = eval_expr(&args[1], store, states, dt_secs)?
                        .round()
                        .clamp(-6.0, 6.0) as i32;
                    let factor = 10f64.powi(digits);
                    (x * factor).round() / factor
                } else {
                    x.round()
                }
            }
            Func::Delta => {
                let x = eval_expr(&args[0], store, states, dt_secs)?;
                let st = &mut states[slot.unwrap()];
                let out = match st.prev {
                    Some(prev) => x - prev,
                    None => 0.0,
                };
                st.prev = Some(x);
                out
            }
            Func::Ema => {
                let x = eval_expr(&args[0], store, states, dt_secs)?;
                let alpha = eval_expr(&args[1], store, states, dt_secs)?;
                if !alpha.is_finite() || alpha <= 0.0 {
                    return None;
                }
                let a = alpha.min(1.0);
                let st = &mut states[slot.unwrap()];
                let out = match st.prev {
                    Some(prev) => a * x + (1.0 - a) * prev,
                    None => x,
                };
                st.prev = Some(out);
                out
            }
            Func::Smooth => {
                let x = eval_expr(&args[0], store, states, dt_secs)?;
                let window_sec = eval_expr(&args[1], store, states, dt_secs)?;
                if !window_sec.is_finite() {
                    return None;
                }
                let st = &mut states[slot.unwrap()];
                let out = if window_sec <= 0.0 {
                    x
                } else {
                    let dt = dt_secs.max(0.0);
                    let alpha = (1.0 - (-dt / window_sec).exp()).clamp(0.0, 1.0);
                    match st.prev {
                        Some(prev) => prev + alpha * (x - prev),
                        None => x,
                    }
                };
                st.prev = Some(out);
                out
            }
        },
    };
    val.is_finite().then_some(val)
}

/// Evaluate a formula once without persistent state (for Settings UI previews).
pub fn preview(formula: &str, store: &Store) -> Result<Option<f32>, String> {
    let compiled = parse(formula)?;
    let mut states = vec![FuncState::default(); compiled.state_slots];
    let val = eval_expr(&compiled.root, store, &mut states, 1.0)
        .map(|v| v as f32)
        .filter(|v| v.is_finite());
    Ok(val)
}

// ------------------------------------------------------------------ engine

struct CompiledSensor {
    id: String,
    name: String,
    unit: String,
    kind: Kind,
    formula: String,
    enabled: bool,
    expr: Result<CompiledExpr, String>,
    states: Vec<FuncState>,
}

/// Compiled virtual sensor engine owned by the sampler thread.
/// Does zero work and zero allocations when no virtual sensors are configured.
#[derive(Default)]
pub struct VirtualEngine {
    cfgs: Vec<VirtualSensorCfg>,
    compiled: Vec<CompiledSensor>,
    active_ids: Vec<String>,
}

impl VirtualEngine {
    /// Sync with the latest config, recompiling only when the list changed.
    /// Preserves stateful `delta` / `ema` / `smooth` buffers for unchanged formulas.
    pub fn sync(&mut self, cfgs: &[VirtualSensorCfg]) {
        if self.cfgs == cfgs {
            return;
        }
        let mut prev_states: HashMap<(String, String), Vec<FuncState>> = self
            .compiled
            .drain(..)
            .map(|c| ((c.id, c.formula), c.states))
            .collect();

        self.cfgs.clear();
        self.cfgs.extend_from_slice(cfgs);
        self.active_ids.clear();

        let mut used_slugs: Vec<String> = Vec::with_capacity(cfgs.len());
        for cfg in cfgs {
            let slug = unique_slug(
                if cfg.id.trim().is_empty() {
                    &cfg.name
                } else {
                    &cfg.id
                },
                &used_slugs,
            );
            used_slugs.push(slug.clone());
            let id = format!("virt/{slug}");
            let name = if cfg.name.trim().is_empty() {
                slug
            } else {
                cfg.name.trim().to_string()
            };
            let kind = infer_kind(&cfg.unit, cfg.kind.as_deref());
            let expr = parse(&cfg.formula);
            let slots = expr.as_ref().map_or(0, |e| e.state_slots);
            let states = prev_states
                .remove(&(id.clone(), cfg.formula.clone()))
                .filter(|st| st.len() == slots)
                .unwrap_or_else(|| vec![FuncState::default(); slots]);

            if cfg.enabled && expr.is_ok() {
                self.active_ids.push(id.clone());
            }
            self.compiled.push(CompiledSensor {
                id,
                name,
                unit: cfg.unit.trim().to_string(),
                kind,
                formula: cfg.formula.clone(),
                enabled: cfg.enabled,
                expr,
                states,
            });
        }
    }

    /// Evaluate all enabled virtual sensors against `store` and upsert results.
    /// Removes any disabled or deleted `virt/*` sensors from `store`.
    pub fn evaluate(&mut self, store: &mut Store, dt_secs: f64) {
        if self.compiled.is_empty() {
            store.remove_stale_virtual(&[]);
            return;
        }
        for c in &mut self.compiled {
            if !c.enabled {
                continue;
            }
            let Ok(expr) = &c.expr else {
                continue;
            };
            if let Some(val) = eval_expr(&expr.root, store, &mut c.states, dt_secs) {
                let v = val as f32;
                if v.is_finite() {
                    store.upsert_virtual(&c.id, &c.name, &c.unit, c.kind, v);
                }
            }
        }
        store.remove_stale_virtual(&self.active_ids);
    }
}

/// Starter templates shown in Settings -> Sensors -> Virtual sensors.
pub struct Template {
    pub id: &'static str,
    pub name: &'static str,
    pub formula: &'static str,
    pub unit: &'static str,
}

pub const TEMPLATES: &[Template] = &[
    Template {
        id: "cpu_gpu_power",
        name: "CPU + GPU Power",
        formula: "@cpu.power + @gpu.power",
        unit: "W",
    },
    Template {
        id: "gpu_cpu_temp_delta",
        name: "GPU - CPU Temp Delta",
        formula: "@gpu.temp - @cpu.temp",
        unit: "C",
    },
    Template {
        id: "smoothed_cpu_temp",
        name: "Smoothed CPU Temp",
        formula: "smooth(@cpu.temp, 10)",
        unit: "C",
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sensors::{Batch, Kind, Role, Store};

    fn sample_store(cpu_temp: f32, gpu_temp: f32, cpu_power: f32, gpu_power: f32) -> Store {
        let mut st = Store::default();
        let mut b = Batch::default();
        b.push_role(
            Role::CpuTemp,
            "cpu/temp",
            "CPU",
            "Temp",
            Kind::Temperature,
            cpu_temp,
        );
        b.push_role(
            Role::GpuTemp,
            "gpu/temp",
            "GPU",
            "Temp",
            Kind::Temperature,
            gpu_temp,
        );
        b.push_role(
            Role::CpuPower,
            "cpu/power",
            "CPU",
            "Power",
            Kind::Power,
            cpu_power,
        );
        b.push_role(
            Role::GpuPower,
            "nvml/0/power",
            "GPU",
            "Power",
            Kind::Power,
            gpu_power,
        );
        b.push_unit("ext.containers.running", "Containers", "Running", "", 5.0);
        st.apply_for_test(&b);
        st
    }

    fn eval_once(formula: &str, store: &Store) -> Option<f64> {
        let compiled = parse(formula).expect("parse should succeed");
        let mut states = vec![FuncState::default(); compiled.state_slots];
        eval_expr(&compiled.root, store, &mut states, 1.0)
    }

    #[test]
    fn precedence_parentheses_and_unary() {
        let st = Store::default();
        assert_eq!(eval_once("2 + 3 * 4", &st), Some(14.0));
        assert_eq!(eval_once("(2 + 3) * 4", &st), Some(20.0));
        assert_eq!(eval_once("10 - 3 - 2", &st), Some(5.0));
        assert_eq!(eval_once("20 / 4 / 2", &st), Some(2.5));
        assert_eq!(eval_once("-5 + 3", &st), Some(-2.0));
        assert_eq!(eval_once("--5 + +2", &st), Some(7.0));
        assert_eq!(eval_once("-(2 + 3) * -2", &st), Some(10.0));
    }

    #[test]
    fn divide_by_zero_and_non_finite_return_none() {
        let st = Store::default();
        assert_eq!(eval_once("10 / 0", &st), None);
        assert_eq!(eval_once("10 / (5 - 5)", &st), None);
        assert_eq!(eval_once("10 / 1e-15", &st), None);
        assert_eq!(eval_once("1e308 * 10", &st), None);
    }

    #[test]
    fn sensor_aliases_and_raw_ids() {
        let st = sample_store(55.0, 68.0, 45.0, 180.0);
        assert_eq!(eval_once("@cpu.power + @gpu.power", &st), Some(225.0));
        assert_eq!(eval_once("@gpu.temp - @cpu.temp", &st), Some(13.0));
        assert_eq!(eval_once("@gpu.temp-@cpu.temp", &st), Some(13.0));
        assert_eq!(
            eval_once("sensor(\"nvml/0/power\") + cpu/power", &st),
            Some(225.0)
        );
        assert_eq!(eval_once("ext.containers.running * 2", &st), Some(10.0));
        assert_eq!(eval_once("cpu/temp / 2", &st), Some(27.5));
        assert_eq!(eval_once("@missing.sensor + 1", &st), None);
    }

    #[test]
    fn builtin_stateless_functions() {
        let st = sample_store(50.0, 70.0, 40.0, 200.0);
        assert_eq!(eval_once("min(@cpu.temp, @gpu.temp, 60)", &st), Some(50.0));
        assert_eq!(eval_once("max(@cpu.temp, @gpu.temp, 60)", &st), Some(70.0));
        assert_eq!(eval_once("avg(@cpu.temp, @gpu.temp)", &st), Some(60.0));
        assert_eq!(
            eval_once("sum(@cpu.power, @gpu.power, 10)", &st),
            Some(250.0)
        );
        assert_eq!(eval_once("abs(@cpu.temp - @gpu.temp)", &st), Some(20.0));
        assert_eq!(eval_once("clamp(@gpu.temp, 0, 65)", &st), Some(65.0));
        assert_eq!(eval_once("clamp(-5, 0, 100)", &st), Some(0.0));
        assert_eq!(eval_once("round(3.6)", &st), Some(4.0));
        assert_eq!(eval_once("round(12.3456, 2)", &st), Some(12.35));
    }

    #[test]
    fn delta_ema_and_smooth_stateful_functions() {
        let compiled_delta = parse("delta(@cpu.temp)").unwrap();
        let mut st_delta = vec![FuncState::default(); compiled_delta.state_slots];
        let s1 = sample_store(50.0, 60.0, 40.0, 100.0);
        let s2 = sample_store(55.0, 60.0, 40.0, 100.0);
        let s3 = sample_store(52.0, 60.0, 40.0, 100.0);
        assert_eq!(
            eval_expr(&compiled_delta.root, &s1, &mut st_delta, 1.0),
            Some(0.0)
        );
        assert_eq!(
            eval_expr(&compiled_delta.root, &s2, &mut st_delta, 1.0),
            Some(5.0)
        );
        assert_eq!(
            eval_expr(&compiled_delta.root, &s3, &mut st_delta, 1.0),
            Some(-3.0)
        );

        let compiled_ema = parse("ema(@cpu.temp, 0.5)").unwrap();
        let mut st_ema = vec![FuncState::default(); compiled_ema.state_slots];
        assert_eq!(
            eval_expr(&compiled_ema.root, &s1, &mut st_ema, 1.0),
            Some(50.0)
        );
        assert_eq!(
            eval_expr(&compiled_ema.root, &s2, &mut st_ema, 1.0),
            Some(52.5)
        );

        let compiled_smooth = parse("smooth(@cpu.temp, 10)").unwrap();
        let mut st_smooth = vec![FuncState::default(); compiled_smooth.state_slots];
        let v1 = eval_expr(&compiled_smooth.root, &s1, &mut st_smooth, 1.0).unwrap();
        let v2 = eval_expr(&compiled_smooth.root, &s2, &mut st_smooth, 1.0).unwrap();
        assert!((v1 - 50.0).abs() < 1e-9);
        assert!(v2 > 50.0 && v2 < 55.0);
    }

    #[test]
    fn parse_errors_are_clear() {
        assert!(parse("").is_err());
        assert!(parse("   ").is_err());
        assert!(parse("1 +").is_err());
        assert!(parse("(1 + 2").is_err());
        assert!(parse("1 + 2)").is_err());
        assert!(parse("unknown_fn(1)").is_err());
        assert!(parse("clamp(1, 2)").is_err());
        assert!(parse("min()").is_err());
        assert!(parse("sensor(\"\")").is_err());
        assert!(parse("@").is_err());
        assert!(parse("\"unterminated").is_err());
    }

    #[test]
    fn engine_injects_updates_and_removes_virtual_sensors() {
        let mut store = sample_store(50.0, 65.0, 45.0, 175.0);
        let mut engine = VirtualEngine::default();
        let cfgs = vec![
            VirtualSensorCfg {
                id: "total_power".into(),
                name: "Total Power".into(),
                formula: "@cpu.power + @gpu.power".into(),
                unit: "W".into(),
                kind: None,
                enabled: true,
            },
            VirtualSensorCfg {
                id: "temp_delta".into(),
                name: "Temp Delta".into(),
                formula: "@gpu.temp - @cpu.temp".into(),
                unit: "C".into(),
                kind: None,
                enabled: true,
            },
        ];
        engine.sync(&cfgs);
        engine.evaluate(&mut store, 1.0);

        let p = store.get("virt/total_power").expect("total_power injected");
        assert_eq!(p.name, "Total Power");
        assert_eq!(p.group, "Virtual");
        assert_eq!(p.kind, Kind::Power);
        assert_eq!(p.target, 220.0);

        let d = store.get("virt/temp_delta").expect("temp_delta injected");
        assert_eq!(d.kind, Kind::Temperature);
        assert_eq!(d.target, 15.0);

        // Disable one and delete the other
        let updated = vec![VirtualSensorCfg {
            enabled: false,
            ..cfgs[0].clone()
        }];
        engine.sync(&updated);
        engine.evaluate(&mut store, 1.0);
        assert!(store.get("virt/total_power").is_none());
        assert!(store.get("virt/temp_delta").is_none());
        // Built-in roles still intact after removal
        assert_eq!(store.val(Role::CpuTemp), Some(50.0));
        assert_eq!(store.val(Role::GpuPower), Some(175.0));
    }

    #[test]
    fn slug_and_kind_helpers() {
        assert_eq!(sanitize_slug("CPU + GPU Power!"), "cpu_gpu_power");
        assert_eq!(sensor_id("Total Power"), "virt/total_power");
        assert_eq!(infer_kind("W", None), Kind::Power);
        assert_eq!(infer_kind("°C", None), Kind::Temperature);
        assert_eq!(infer_kind("%", None), Kind::Load);
        assert_eq!(infer_kind("RPM", None), Kind::Fan);
        assert_eq!(infer_kind("V", None), Kind::Voltage);
        assert_eq!(infer_kind("custom", None), Kind::Other);
        assert_eq!(infer_kind("custom", Some("power")), Kind::Power);
    }
}
