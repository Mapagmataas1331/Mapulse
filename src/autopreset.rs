//! Automatic preset switching based on running processes, fullscreen apps,
//! or battery/UPS power state.
//!
//! Evaluated on a calm 2.5 s cadence ONLY when enabled with at least one active
//! rule. Uses 2-tick hysteresis so brief alt-tabs do not cause flicker, saves
//! the user's pre-rule baseline before switching, and restores it cleanly when
//! no rule matches — never clobbering the user's permanent config on disk.

use crate::config::{AutoPresetCfg, AutoPresetRule, AutoTrigger, Config};
use crate::looks::LookCfg;
use std::time::{Duration, Instant};

/// Evaluation cadence while auto-preset switching is enabled.
const EVAL_INTERVAL: Duration = Duration::from_millis(2500);
/// Consecutive ticks a new desired state must hold before switching (prevents alt-tab flicker).
pub const HYSTERESIS_TICKS: u8 = 2;

/// Target id reserved for compact strip mode.
pub const STRIP_TARGET: &str = "strip";

/// Snapshot of the user's permanent look/strip setup saved before the first rule activates.
#[derive(Clone, Debug, PartialEq)]
pub struct Baseline {
    pub look_cfg: LookCfg,
    pub look_id: String,
    pub strip_enabled: bool,
}

impl Baseline {
    pub fn capture(cfg: &Config) -> Self {
        Self {
            look_cfg: LookCfg::capture(cfg),
            look_id: cfg.look.clone(),
            strip_enabled: cfg.strip.enabled,
        }
    }

    /// Restore the saved baseline look, window size, and strip state onto `cfg`.
    pub fn restore(&self, cfg: &mut Config) {
        self.look_cfg.apply(cfg);
        if self.look_cfg.w > 0.0 && self.look_cfg.h > 0.0 {
            cfg.window.w = self.look_cfg.w;
            cfg.window.h = self.look_cfg.h;
        }
        cfg.look = self.look_id.clone();
        cfg.strip.enabled = self.strip_enabled;
    }
}

/// Environment snapshot probed on each evaluation tick.
#[derive(Clone, Debug, Default)]
pub struct EvalEnv {
    pub processes: Vec<String>,
    pub fullscreen: bool,
    pub on_battery: bool,
}

/// Action returned by `AutoPreset::evaluate` for the app to apply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutoAction {
    None,
    /// First rule became active: caller must capture baseline before applying `target`.
    Activate {
        rule_idx: usize,
        target: String,
    },
    /// Switched directly from one active rule to another: keep original baseline.
    Switch {
        rule_idx: usize,
        target: String,
    },
    /// No rule matches (or feature disabled): restore original baseline.
    Restore,
}

/// Hysteretic runtime state for automatic preset switching.
#[derive(Debug, Default)]
pub struct AutoPreset {
    last_eval: Option<Instant>,
    active_rule: Option<usize>,
    active_target: Option<String>,
    pending: Option<Option<usize>>,
    pending_ticks: u8,
    baseline: Option<Baseline>,
}

impl AutoPreset {
    pub fn new() -> Self {
        Self::default()
    }

    /// Index of the currently active rule, if any.
    pub fn active_rule(&self) -> Option<usize> {
        self.active_rule
    }

    /// Whether an auto-preset override is currently applied.
    pub fn is_active(&self) -> bool {
        self.active_rule.is_some()
    }

    /// Borrow the saved baseline (present while a rule is active).
    pub fn baseline(&self) -> Option<&Baseline> {
        self.baseline.as_ref()
    }

    /// Store the baseline captured right before applying the first rule.
    pub fn set_baseline(&mut self, b: Baseline) {
        self.baseline = Some(b);
    }

    /// Take and clear the saved baseline when restoring.
    pub fn take_baseline(&mut self) -> Option<Baseline> {
        self.baseline.take()
    }

    /// Return a copy of `cfg` suitable for saving to disk: if an auto-preset override
    /// is active, the temporary look/strip/window override is replaced with the saved
    /// permanent baseline so temporary switches never clobber `config.toml`.
    pub fn config_for_save(&self, cfg: &Config) -> Config {
        let mut out = cfg.clone();
        if let Some(b) = &self.baseline {
            b.restore(&mut out);
        }
        out
    }

    /// Poll on the app tick. Does nothing (zero syscalls) if disabled or within `EVAL_INTERVAL`.
    pub fn tick(&mut self, cfg: &AutoPresetCfg, own_hwnd: isize) -> AutoAction {
        if !cfg.enabled || !cfg.rules.iter().any(|r| r.enabled) {
            self.last_eval = None;
            if self.active_rule.is_some() {
                self.active_rule = None;
                self.active_target = None;
                self.pending = None;
                self.pending_ticks = 0;
                return AutoAction::Restore;
            }
            self.pending = None;
            self.pending_ticks = 0;
            return AutoAction::None;
        }

        let now = Instant::now();
        if let Some(last) = self.last_eval
            && now.saturating_duration_since(last) < EVAL_INTERVAL
        {
            return AutoAction::None;
        }
        self.last_eval = Some(now);

        let env = probe_env(cfg, own_hwnd);
        self.evaluate(cfg, &env)
    }

    /// Pure state-machine step (unit-tested directly without OS calls).
    pub fn evaluate(&mut self, cfg: &AutoPresetCfg, env: &EvalEnv) -> AutoAction {
        if !cfg.enabled {
            if self.active_rule.is_some() {
                self.active_rule = None;
                self.active_target = None;
                self.pending = None;
                self.pending_ticks = 0;
                return AutoAction::Restore;
            }
            self.pending = None;
            self.pending_ticks = 0;
            return AutoAction::None;
        }

        // If the rule list shrank/changed beneath us, clamp active_rule safely.
        if let Some(idx) = self.active_rule
            && (idx >= cfg.rules.len() || !cfg.rules[idx].enabled)
        {
            self.active_rule = None;
            self.active_target = None;
            self.pending = None;
            self.pending_ticks = 0;
            return AutoAction::Restore;
        }

        let matched = find_matching_rule(&cfg.rules, env);

        // If the same rule stays active but the user edited its target preset, apply the update.
        if matched == self.active_rule {
            self.pending = None;
            self.pending_ticks = 0;
            if let Some(idx) = matched {
                let target = cfg.rules[idx].preset.trim();
                if !target.is_empty() && self.active_target.as_deref() != Some(target) {
                    self.active_target = Some(target.to_owned());
                    return AutoAction::Switch {
                        rule_idx: idx,
                        target: target.to_owned(),
                    };
                }
            }
            return AutoAction::None;
        }

        // Hysteresis: require HYSTERESIS_TICKS consecutive observations of the new desired state.
        if self.pending == Some(matched) {
            self.pending_ticks = self.pending_ticks.saturating_add(1);
        } else {
            self.pending = Some(matched);
            self.pending_ticks = 1;
        }

        if self.pending_ticks < HYSTERESIS_TICKS {
            return AutoAction::None;
        }

        self.pending = None;
        self.pending_ticks = 0;

        let prev = self.active_rule;
        self.active_rule = matched;

        match (prev, matched) {
            (None, Some(idx)) => {
                let target = cfg.rules[idx].preset.trim().to_owned();
                self.active_target = Some(target.clone());
                AutoAction::Activate {
                    rule_idx: idx,
                    target,
                }
            }
            (Some(_), Some(idx)) => {
                let target = cfg.rules[idx].preset.trim().to_owned();
                self.active_target = Some(target.clone());
                AutoAction::Switch {
                    rule_idx: idx,
                    target,
                }
            }
            (Some(_), None) => {
                self.active_target = None;
                AutoAction::Restore
            }
            (None, None) => AutoAction::None,
        }
    }
}

/// Find the index of the first enabled rule whose trigger matches `env`.
pub fn find_matching_rule(rules: &[AutoPresetRule], env: &EvalEnv) -> Option<usize> {
    rules.iter().enumerate().find_map(|(i, r)| {
        if !r.enabled || r.preset.trim().is_empty() {
            return None;
        }
        let hit = match &r.trigger {
            AutoTrigger::Process(pat) => matches_process_list(pat, &env.processes),
            AutoTrigger::Fullscreen => env.fullscreen,
            AutoTrigger::OnBattery => env.on_battery,
        };
        hit.then_some(i)
    })
}

/// Case-insensitive matching against a comma/semicolon-separated list of process names.
/// Matches with or without a trailing `.exe` suffix for cross-platform convenience.
pub fn matches_process_list(pattern: &str, running: &[String]) -> bool {
    if running.is_empty() {
        return false;
    }
    for token in pattern.split([',', ';']) {
        let want = token.trim().to_ascii_lowercase();
        if want.is_empty() {
            continue;
        }
        let want_stem = want.strip_suffix(".exe").unwrap_or(&want);
        for proc_name in running {
            let cur = proc_name.trim().to_ascii_lowercase();
            if cur == want {
                return true;
            }
            let cur_stem = cur.strip_suffix(".exe").unwrap_or(&cur);
            if !want_stem.is_empty() && cur_stem == want_stem {
                return true;
            }
        }
    }
    false
}

/// Probe only the signals actually needed by enabled rules.
fn probe_env(cfg: &AutoPresetCfg, own_hwnd: isize) -> EvalEnv {
    let mut need_proc = false;
    let mut need_fs = false;
    let mut need_batt = false;
    for r in &cfg.rules {
        if !r.enabled || r.preset.trim().is_empty() {
            continue;
        }
        match r.trigger {
            AutoTrigger::Process(_) => need_proc = true,
            AutoTrigger::Fullscreen => need_fs = true,
            AutoTrigger::OnBattery => need_batt = true,
        }
    }
    EvalEnv {
        processes: if need_proc {
            crate::procs::running_process_names()
        } else {
            Vec::new()
        },
        fullscreen: if need_fs {
            is_other_app_fullscreen(own_hwnd)
        } else {
            false
        },
        on_battery: if need_batt { is_on_battery() } else { false },
    }
}

/// True if either the monitored UPS or the OS system battery is currently discharging.
fn is_on_battery() -> bool {
    if let Some(snap) = crate::ups::snap()
        && let Some(r) = &snap.last
        && r.flags.on_battery()
    {
        return true;
    }
    #[cfg(windows)]
    {
        win_probe::on_battery()
    }
    #[cfg(target_os = "linux")]
    {
        linux_probe::on_battery()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        false
    }
}

fn is_other_app_fullscreen(own_hwnd: isize) -> bool {
    #[cfg(windows)]
    {
        win_probe::other_fullscreen(own_hwnd)
    }
    #[cfg(not(windows))]
    {
        let _ = own_hwnd;
        false
    }
}

#[cfg(windows)]
mod win_probe {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClassNameW, GetDesktopWindow, GetForegroundWindow, GetShellWindow, GetWindowRect,
        IsIconic, IsWindowVisible,
    };

    pub fn other_fullscreen(own_hwnd: isize) -> bool {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.0.is_null() {
                return false;
            }
            if own_hwnd != 0 && fg == HWND(own_hwnd as *mut core::ffi::c_void) {
                return false;
            }
            if fg == GetDesktopWindow() || fg == GetShellWindow() {
                return false;
            }
            if !IsWindowVisible(fg).as_bool() || IsIconic(fg).as_bool() {
                return false;
            }

            // Exclude Explorer desktop/taskbar shell classes.
            let mut cls_buf = [0u16; 64];
            let len = GetClassNameW(fg, &mut cls_buf);
            if len > 0 {
                let cls = String::from_utf16_lossy(&cls_buf[..len as usize]);
                if matches!(
                    cls.as_str(),
                    "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
                ) {
                    return false;
                }
            }

            let mut wr = RECT::default();
            if GetWindowRect(fg, &mut wr).is_err() {
                return false;
            }
            let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
            if mon.0.is_null() {
                return false;
            }
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(mon, &mut mi).as_bool() {
                return false;
            }
            let m = mi.rcMonitor;
            let tol = 2;
            wr.left <= m.left + tol
                && wr.top <= m.top + tol
                && wr.right >= m.right - tol
                && wr.bottom >= m.bottom - tol
        }
    }

    pub fn on_battery() -> bool {
        unsafe {
            let mut sps = SYSTEM_POWER_STATUS::default();
            if GetSystemPowerStatus(&mut sps).is_ok() {
                // ACLineStatus == 0 (offline) and BatteryFlag != 128 (no battery) and != 255 (unknown)
                sps.ACLineStatus == 0 && sps.BatteryFlag != 128 && sps.BatteryFlag != 255
            } else {
                false
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod linux_probe {
    use std::fs;

    pub fn on_battery() -> bool {
        let Ok(entries) = fs::read_dir("/sys/class/power_supply") else {
            return false;
        };
        for entry in entries.flatten() {
            if let Ok(status) = fs::read_to_string(entry.path().join("status"))
                && status.trim().eq_ignore_ascii_case("discharging")
            {
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(name: &str, trigger: AutoTrigger, preset: &str) -> AutoPresetRule {
        AutoPresetRule {
            name: name.into(),
            trigger,
            preset: preset.into(),
            enabled: true,
        }
    }

    #[test]
    fn process_matching_case_insensitive_and_multi() {
        let running = vec!["Explorer.EXE".into(), "Blender.exe".into(), "code".into()];
        assert!(matches_process_list("blender.exe", &running));
        assert!(matches_process_list("BLENDER", &running));
        assert!(matches_process_list("foo.exe, blender.exe ; bar", &running));
        assert!(matches_process_list("code.exe", &running));
        assert!(!matches_process_list("notepad.exe", &running));
        assert!(!matches_process_list(" , ; ", &running));
    }

    #[test]
    fn hysteresis_activation_priority_and_restoration() {
        let cfg = AutoPresetCfg {
            enabled: true,
            rules: vec![
                rule("Game", AutoTrigger::Process("game.exe".into()), "gamer"),
                rule("Fullscreen", AutoTrigger::Fullscreen, "strip"),
                rule("Battery", AutoTrigger::OnBattery, "widget"),
            ],
        };
        let mut ap = AutoPreset::new();
        let idle = EvalEnv::default();
        let fs_env = EvalEnv {
            fullscreen: true,
            ..Default::default()
        };
        let game_and_fs = EvalEnv {
            processes: vec!["GAME.EXE".into()],
            fullscreen: true,
            on_battery: false,
        };

        // Idle -> None
        assert_eq!(ap.evaluate(&cfg, &idle), AutoAction::None);

        // 1 tick of fullscreen does NOT activate yet (hysteresis = 2)
        assert_eq!(ap.evaluate(&cfg, &fs_env), AutoAction::None);
        assert!(!ap.is_active());

        // 2nd consecutive tick activates rule 1 ("strip")
        assert_eq!(
            ap.evaluate(&cfg, &fs_env),
            AutoAction::Activate {
                rule_idx: 1,
                target: "strip".into(),
            }
        );
        assert_eq!(ap.active_rule(), Some(1));

        // Brief 1-tick alt-tab back to idle does NOT restore yet
        assert_eq!(ap.evaluate(&cfg, &idle), AutoAction::None);
        assert_eq!(ap.active_rule(), Some(1));

        // Back to fullscreen resets pending restore
        assert_eq!(ap.evaluate(&cfg, &fs_env), AutoAction::None);
        assert_eq!(ap.active_rule(), Some(1));

        // Higher-priority rule 0 ("game.exe") matches alongside fullscreen -> takes 2 ticks to switch
        assert_eq!(ap.evaluate(&cfg, &game_and_fs), AutoAction::None);
        assert_eq!(
            ap.evaluate(&cfg, &game_and_fs),
            AutoAction::Switch {
                rule_idx: 0,
                target: "gamer".into(),
            }
        );
        assert_eq!(ap.active_rule(), Some(0));

        // 2 consecutive idle ticks restore cleanly
        assert_eq!(ap.evaluate(&cfg, &idle), AutoAction::None);
        assert_eq!(ap.evaluate(&cfg, &idle), AutoAction::Restore);
        assert!(!ap.is_active());
    }

    #[test]
    fn no_permanent_config_clobber_while_active() {
        let mut cfg = Config {
            look: "dashboard".into(),
            ..Default::default()
        };
        cfg.strip.enabled = false;
        cfg.window.w = 800.0;
        cfg.window.h = 520.0;

        let mut ap = AutoPreset::new();
        let baseline = Baseline::capture(&cfg);
        ap.set_baseline(baseline);

        // Simulate temporary auto-switch to strip mode + gamer look + changed window size
        cfg.strip.enabled = true;
        cfg.look = "gamer".into();
        cfg.window.w = 300.0;
        cfg.window.h = 30.0;
        // User also changed an unrelated setting (e.g. fahrenheit) while rule is active
        cfg.fahrenheit = true;

        let to_save = ap.config_for_save(&cfg);
        assert!(!to_save.strip.enabled);
        assert_eq!(to_save.look, "dashboard");
        assert_eq!(to_save.window.w, 800.0);
        assert_eq!(to_save.window.h, 520.0);
        // Unrelated user setting is preserved!
        assert!(to_save.fahrenheit);

        // Restoring baseline brings cfg back cleanly
        ap.take_baseline().unwrap().restore(&mut cfg);
        assert!(!cfg.strip.enabled);
        assert_eq!(cfg.look, "dashboard");
        assert_eq!(cfg.window.w, 800.0);
        assert_eq!(cfg.window.h, 520.0);
    }

    #[test]
    fn disabling_feature_restores_immediately() {
        let mut cfg = AutoPresetCfg {
            enabled: true,
            rules: vec![rule("Batt", AutoTrigger::OnBattery, "widget")],
        };
        let batt = EvalEnv {
            on_battery: true,
            ..Default::default()
        };
        let mut ap = AutoPreset::new();
        assert_eq!(ap.evaluate(&cfg, &batt), AutoAction::None);
        assert_eq!(
            ap.evaluate(&cfg, &batt),
            AutoAction::Activate {
                rule_idx: 0,
                target: "widget".into(),
            }
        );

        cfg.enabled = false;
        assert_eq!(ap.evaluate(&cfg, &batt), AutoAction::Restore);
        assert!(!ap.is_active());
    }
}
