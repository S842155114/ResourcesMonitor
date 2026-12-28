use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DisplayMode {
    Panel,
    Horizontal,
    Taskbar,
    Dashboard,
}
impl DisplayMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Panel => "Panel",
            Self::Horizontal => "Horizontal",
            Self::Taskbar => "Taskbar",
            Self::Dashboard => "Dashboard",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MetricConfig {
    pub key: String,
    pub label: String,
    pub short_label: String,
    pub unit: String,
    pub visible_panel: bool,
    pub visible_taskbar: bool,
    pub sort_order: i32,
}
impl MetricConfig {
    fn new(key: &str, label: &str, short: &str, unit: &str, order: i32) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            short_label: short.into(),
            unit: unit.into(),
            visible_panel: true,
            visible_taskbar: true,
            sort_order: order,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Thresholds {
    pub load_warn: f64,
    pub load_crit: f64,
    pub temp_warn: f64,
    pub temp_crit: f64,
    pub disk_warn_mb: f64,
    pub disk_crit_mb: f64,
    pub net_up_warn_mb: f64,
    pub net_up_crit_mb: f64,
    pub net_down_warn_mb: f64,
    pub net_down_crit_mb: f64,
}
impl Default for Thresholds {
    fn default() -> Self {
        Self {
            load_warn: 60.0,
            load_crit: 85.0,
            temp_warn: 65.0,
            temp_crit: 80.0,
            disk_warn_mb: 20.0,
            disk_crit_mb: 100.0,
            net_up_warn_mb: 5.0,
            net_up_crit_mb: 20.0,
            net_down_warn_mb: 10.0,
            net_down_crit_mb: 50.0,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AlertRule {
    pub id: String,
    pub name: String,
    pub metric: String,
    pub operator: String,
    pub threshold: f64,
    pub duration_secs: u64,
    pub cooldown_secs: u64,
    pub enabled: bool,
}
impl Default for AlertRule {
    fn default() -> Self {
        Self {
            id: "cpu-high".into(),
            name: "CPU sustained high".into(),
            metric: "cpu.load".into(),
            operator: ">=".into(),
            threshold: 90.0,
            duration_secs: 30,
            cooldown_secs: 300,
            enabled: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub schema_version: u32,
    pub language: String,
    pub theme: String,
    /// Optional accent override (hex); empty keeps the theme accent.
    pub accent_color: String,
    pub mode: DisplayMode,
    pub refresh_ms: u64,
    /// Collection interval while the window is hidden/minimized. Never
    /// faster than `refresh_ms` (see `effective_refresh_ms`).
    pub hidden_refresh_ms: u64,
    pub animation_speed: f32,
    pub opacity: f32,
    pub ui_scale: f32,
    pub panel_width: f32,
    pub always_on_top: bool,
    pub click_through: bool,
    pub auto_hide_edge: bool,
    pub clamp_to_screen: bool,
    pub hide_tray_icon: bool,
    pub hotkey_enabled: bool,
    pub hotkey: String,
    pub auto_start: bool,
    pub auto_check_update: bool,
    pub window_position: Option<[f32; 2]>,
    pub taskbar_offset: f32,
    pub taskbar_single_line: bool,
    pub horizontal_single_line: bool,
    pub preferred_network: String,
    pub preferred_disk: String,
    pub preferred_gpu: String,
    pub ignore_smb_traffic: bool,
    pub memory_display_percent: bool,
    pub fps_enabled: bool,
    pub presentmon_path: String,
    pub sensor_bridge_path: String,
    pub web_enabled: bool,
    pub web_bind: String,
    pub web_port: u16,
    pub web_token: String,
    pub alert_temp_enabled: bool,
    pub alert_temp_threshold: f32,
    pub thresholds: Thresholds,
    pub metrics: Vec<MetricConfig>,
    pub group_aliases: BTreeMap<String, String>,
    pub plugin_inputs: BTreeMap<String, BTreeMap<String, String>>,
    pub plugin_enabled: BTreeMap<String, bool>,
    pub plugin_intervals: BTreeMap<String, u64>,
    pub alert_rules: Vec<AlertRule>,
    pub recorded_max_cpu_power_w: f32,
    pub recorded_max_gpu_power_w: f32,
    pub recorded_max_fps: f32,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            schema_version: 1,
            language: "zh".into(),
            theme: "Minimal System".into(),
            accent_color: String::new(),
            mode: DisplayMode::Panel,
            refresh_ms: 1000,
            hidden_refresh_ms: 5000,
            animation_speed: 0.35,
            opacity: 0.92,
            ui_scale: 1.0,
            panel_width: 280.0,
            always_on_top: true,
            click_through: false,
            auto_hide_edge: false,
            clamp_to_screen: true,
            hide_tray_icon: false,
            hotkey_enabled: true,
            hotkey: "Ctrl+Alt+M".into(),
            auto_start: false,
            auto_check_update: true,
            window_position: None,
            taskbar_offset: 0.0,
            taskbar_single_line: true,
            horizontal_single_line: false,
            preferred_network: String::new(),
            preferred_disk: String::new(),
            preferred_gpu: String::new(),
            ignore_smb_traffic: true,
            memory_display_percent: true,
            fps_enabled: true,
            presentmon_path: String::new(),
            sensor_bridge_path: String::new(),
            web_enabled: false,
            web_bind: "127.0.0.1".into(),
            web_port: 8765,
            web_token: String::new(),
            alert_temp_enabled: true,
            alert_temp_threshold: 85.0,
            thresholds: Thresholds::default(),
            metrics: default_metrics(),
            group_aliases: BTreeMap::new(),
            plugin_inputs: BTreeMap::new(),
            plugin_enabled: BTreeMap::new(),
            plugin_intervals: BTreeMap::new(),
            alert_rules: vec![
                AlertRule::default(),
                AlertRule {
                    id: "mem-high".into(),
                    name: "Memory sustained high".into(),
                    metric: "mem.load".into(),
                    operator: ">=".into(),
                    threshold: 90.0,
                    duration_secs: 60,
                    cooldown_secs: 600,
                    enabled: true,
                },
            ],
            recorded_max_cpu_power_w: 125.0,
            recorded_max_gpu_power_w: 250.0,
            recorded_max_fps: 144.0,
        }
    }
}
pub fn default_metrics() -> Vec<MetricConfig> {
    vec![
        MetricConfig::new("cpu.load", "CPU Load", "CPU", "%", 10),
        MetricConfig::new("cpu.temp", "CPU Temperature", "CT", "°C", 11),
        MetricConfig::new("cpu.clock", "CPU Clock", "CLK", "MHz", 12),
        MetricConfig::new("cpu.power", "CPU Power", "CP", "W", 13),
        MetricConfig::new("cpu.fan", "CPU Fan", "FAN", "RPM", 14),
        MetricConfig::new("cpu.pump", "Pump", "PMP", "RPM", 15),
        MetricConfig::new("gpu.load", "GPU Load", "GPU", "%", 20),
        MetricConfig::new("gpu.temp", "GPU Temperature", "GT", "°C", 21),
        MetricConfig::new("gpu.vram", "VRAM", "VRAM", "%", 22),
        MetricConfig::new("gpu.clock", "GPU Clock", "GCLK", "MHz", 23),
        MetricConfig::new("gpu.power", "GPU Power", "GP", "W", 24),
        MetricConfig::new("gpu.fan", "GPU Fan", "GFAN", "RPM", 25),
        MetricConfig::new("mem.load", "Memory", "MEM", "%", 30),
        MetricConfig::new("mem.committed", "Committed Memory", "CMT", "", 31),
        MetricConfig::new("disk.read", "Disk Read", "R", "/s", 40),
        MetricConfig::new("disk.write", "Disk Write", "W", "/s", 41),
        MetricConfig::new("disk.temp", "Disk Temperature", "DT", "°C", 42),
        MetricConfig::new("disk.activity", "Disk Activity", "DA", "%", 43),
        MetricConfig::new("disk.queue", "Disk Queue Length", "DQ", "", 44),
        MetricConfig::new("net.down", "Download", "↓", "/s", 50),
        MetricConfig::new("net.up", "Upload", "↑", "/s", 51),
        MetricConfig::new("battery.percent", "Battery", "BAT", "%", 60),
        MetricConfig::new("battery.power", "Battery Power", "BPWR", "W", 61),
        MetricConfig::new("battery.health", "Battery Health", "BHLT", "%", 62),
        MetricConfig::new("battery.cycles", "Battery Cycles", "BCYC", "", 63),
        MetricConfig::new("battery.voltage", "Battery Voltage", "BVLT", "V", 64),
        MetricConfig::new("battery.current", "Battery Current", "BAMP", "A", 65),
        MetricConfig::new("fps", "FPS", "FPS", "", 70),
        MetricConfig::new("mobo.temp", "Motherboard", "MB", "°C", 80),
        MetricConfig::new("case.fan", "Case Fan", "CASE", "RPM", 81),
        MetricConfig::new("sys.processes", "Processes", "PROC", "", 90),
        MetricConfig::new("sys.threads", "Threads", "THR", "", 91),
        MetricConfig::new("sys.handles", "Handles", "HND", "", 92),
    ]
}
impl Settings {
    pub fn load(path: &Path) -> Self {
        // A missing file is a first run; an existing but unparseable
        // one is preserved aside before falling back to defaults, so
        // the save-on-startup cannot destroy the user's settings.
        let mut settings = match std::fs::read_to_string(path) {
            Ok(text) => match serde_json::from_str::<Self>(&text) {
                Ok(settings) => settings,
                Err(_) => {
                    crate::util::preserve_corrupt_file(path);
                    Self::default()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(_) => {
                crate::util::preserve_corrupt_file(path);
                Self::default()
            }
        };
        settings.normalize();
        settings
    }
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        // Secrets are session-only: never write the web token or credential-like
        // plugin inputs to settings.json. They remain in memory for this run and
        // must be re-entered / regenerated after restart.
        let mut disk = self.clone();
        disk.web_token.clear();
        for inputs in disk.plugin_inputs.values_mut() {
            inputs.retain(|key, _| !is_sensitive_input_key(key));
        }
        disk.plugin_inputs.retain(|_, inputs| !inputs.is_empty());
        let tmp = path.with_extension("json.tmp");
        std::fs::write(
            &tmp,
            serde_json::to_string_pretty(&disk).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        std::fs::rename(tmp, path).map_err(|e| e.to_string())
    }
    pub fn normalize(&mut self) {
        self.refresh_ms = self.refresh_ms.clamp(200, 5000);
        self.hidden_refresh_ms = self.hidden_refresh_ms.clamp(1000, 60_000);
        self.opacity = self.opacity.clamp(0.25, 1.0);
        self.ui_scale = self.ui_scale.clamp(0.6, 2.0);
        self.panel_width = self.panel_width.clamp(200.0, 1200.0);
        self.animation_speed = self.animation_speed.clamp(0.02, 1.0);
        if self.metrics.is_empty() {
            self.metrics = default_metrics();
        }
        for metric in default_metrics() {
            if !self.metrics.iter().any(|m| m.key == metric.key) {
                self.metrics.push(metric);
            }
        }
        self.metrics.sort_by_key(|m| m.sort_order);
        if self.hotkey.trim().is_empty() {
            self.hotkey = "Ctrl+Alt+M".into();
        }
        if self.web_port == 0 {
            self.web_port = 8765;
        }
        if self.web_bind.trim().is_empty() {
            self.web_bind = "127.0.0.1".into();
        }
        // Hand-edited or corrupt maxima must not poison the bar scale:
        // NaN would make every later comparison false and freeze the
        // recorded value forever.
        self.recorded_max_cpu_power_w =
            sane_maximum(self.recorded_max_cpu_power_w, 125.0, MAX_CPU_POWER_W);
        self.recorded_max_gpu_power_w =
            sane_maximum(self.recorded_max_gpu_power_w, 250.0, MAX_GPU_POWER_W);
        self.recorded_max_fps = sane_maximum(self.recorded_max_fps, 144.0, MAX_FPS);
    }
    /// Fold one sample's CPU/GPU power and FPS into the recorded
    /// maxima that scale their bars. Returns true when a maximum grew.
    ///
    /// These fields were only ever read, never recorded, so the bars
    /// saturated permanently on hardware above the defaults (a 450 W
    /// GPU against 250, any 240 Hz display against 144). Implausible
    /// readings are ignored rather than recorded: one sensor glitch
    /// must not flatten the bar for the life of the settings file.
    /// Persistence rides the existing periodic/on-exit settings saves.
    pub fn record_observed_maxima(
        &mut self,
        cpu_power_w: Option<f32>,
        gpu_power_w: Option<f32>,
        fps: Option<f32>,
    ) -> bool {
        let mut changed = false;
        for (recorded, observed, cap) in [
            (
                &mut self.recorded_max_cpu_power_w,
                cpu_power_w,
                MAX_CPU_POWER_W,
            ),
            (
                &mut self.recorded_max_gpu_power_w,
                gpu_power_w,
                MAX_GPU_POWER_W,
            ),
            (&mut self.recorded_max_fps, fps, MAX_FPS),
        ] {
            if let Some(value) = observed
                && value.is_finite()
                && value > *recorded
                && value <= cap
            {
                *recorded = value;
                changed = true;
            }
        }
        changed
    }
    /// Interval between collections for the current window state.
    ///
    /// Hidden/minimized windows collect at `hidden_refresh_ms` (never
    /// faster than the visible rate) to cut background CPU/process scans.
    /// The web monitor is exempt: someone may be watching remotely while
    /// the local window sits in the tray.
    pub fn effective_refresh_ms(&self, window_visible: bool) -> u64 {
        if window_visible || self.web_enabled {
            self.refresh_ms
        } else {
            self.refresh_ms.max(self.hidden_refresh_ms)
        }
    }
    /// Return the session web token, generating one if none is set.
    ///
    /// Generated tokens are 256 bits from the operating system's
    /// CSPRNG. The previous scheme hashed the PID, start time and port
    /// with FNV, so anyone who could guess roughly when the app
    /// started (and reach the bind address) could reconstruct the
    /// token offline. If the OS random source fails this returns an
    /// error and the caller must not start the server — falling back
    /// to a predictable token would be worse than no web monitor.
    pub fn ensure_web_token(&mut self) -> Result<String, String> {
        if self.web_token.len() < 16 {
            let mut bytes = [0u8; 32];
            getrandom::fill(&mut bytes)
                .map_err(|e| format!("operating system random source unavailable: {e}"))?;
            let mut token = String::with_capacity(3 + bytes.len() * 2);
            token.push_str("rm-");
            for byte in bytes {
                token.push_str(&format!("{byte:02x}"));
            }
            self.web_token = token;
        }
        Ok(self.web_token.clone())
    }
}
/// Plausibility caps for recorded maxima; readings above these are
/// sensor glitches, not hardware.
const MAX_CPU_POWER_W: f32 = 1000.0;
const MAX_GPU_POWER_W: f32 = 2000.0;
const MAX_FPS: f32 = 1000.0;

fn sane_maximum(value: f32, default: f32, cap: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value.min(cap)
    } else {
        default
    }
}

pub fn is_sensitive_input_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    [
        "password",
        "passwd",
        "secret",
        "token",
        "api_key",
        "apikey",
        "credential",
        "authorization",
        "auth_key",
        "private_key",
    ]
    .iter()
    .any(|needle| key.contains(needle))
}
pub fn app_dirs() -> (PathBuf, PathBuf) {
    if let Some(dirs) =
        directories::ProjectDirs::from("io.github", "S842155114", "ResourcesMonitor")
    {
        (
            dirs.config_dir().to_path_buf(),
            dirs.data_dir().to_path_buf(),
        )
    } else {
        let base = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        (
            base.join(".resources-monitor"),
            base.join(".resources-monitor-data"),
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn defaults_normalize() {
        let mut s = Settings {
            refresh_ms: 1,
            ..Default::default()
        };
        s.normalize();
        assert_eq!(s.refresh_ms, 200);
        assert!(s.metrics.len() >= 20);
        assert!(s.ensure_web_token().unwrap().len() >= 16);
    }
    #[test]
    fn web_token_is_os_random_and_stable_within_session() {
        let mut a = Settings::default();
        let token_a = a.ensure_web_token().unwrap();
        // "rm-" + 32 random bytes as hex.
        assert_eq!(token_a.len(), 3 + 64);
        assert!(token_a.starts_with("rm-"));
        assert!(
            token_a[3..]
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        // Repeated calls keep the same session token…
        assert_eq!(a.ensure_web_token().unwrap(), token_a);
        // …while a fresh session gets an unrelated one (not derived
        // from PID/start time/port, which two same-process settings
        // would share).
        let mut b = Settings::default();
        assert_ne!(b.ensure_web_token().unwrap(), token_a);
        // A user-supplied token of sufficient length is kept as-is;
        // a too-short one is replaced, never padded predictably.
        let mut c = Settings {
            web_token: "user-supplied-token-0123456789".into(),
            ..Default::default()
        };
        assert_eq!(
            c.ensure_web_token().unwrap(),
            "user-supplied-token-0123456789"
        );
        let mut d = Settings {
            web_token: "short".into(),
            ..Default::default()
        };
        let replaced = d.ensure_web_token().unwrap();
        assert_eq!(replaced.len(), 3 + 64);
        assert!(!replaced.contains("short"));
    }
    #[test]
    fn hidden_refresh_throttles_only_when_hidden() {
        let mut s = Settings {
            refresh_ms: 1000,
            hidden_refresh_ms: 5000,
            ..Default::default()
        };
        s.normalize();
        assert_eq!(s.effective_refresh_ms(true), 1000);
        assert_eq!(s.effective_refresh_ms(false), 5000);
        // Hidden rate never beats the visible rate.
        s.refresh_ms = 5000;
        s.hidden_refresh_ms = 1000;
        assert_eq!(s.effective_refresh_ms(false), 5000);
        // Web monitor viewers keep the visible rate.
        s.web_enabled = true;
        s.refresh_ms = 1000;
        s.hidden_refresh_ms = 5000;
        assert_eq!(s.effective_refresh_ms(false), 1000);
        // Out-of-range values clamp.
        s.hidden_refresh_ms = 1;
        s.normalize();
        assert_eq!(s.hidden_refresh_ms, 1000);
        s.hidden_refresh_ms = u64::MAX;
        s.normalize();
        assert_eq!(s.hidden_refresh_ms, 60_000);
    }
    #[test]
    fn corrupt_settings_are_preserved_not_overwritten() {
        let dir =
            std::env::temp_dir().join(format!("rm-corrupt-settings-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        // Missing file: plain defaults, nothing preserved.
        let _ = Settings::load(&path);
        assert!(!dir.join("settings.json.corrupt").exists());
        // Corrupt file: defaults load, original bytes survive the
        // save-on-startup that follows.
        std::fs::write(&path, "{\"refresh_ms\": \"fast\",}").unwrap();
        let settings = Settings::load(&path);
        assert_eq!(settings.refresh_ms, Settings::default().refresh_ms);
        settings.save(&path).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("settings.json.corrupt")).unwrap(),
            "{\"refresh_ms\": \"fast\",}"
        );
        // The re-saved file is valid and loads back without preserving.
        let _ = Settings::load(&path);
        assert!(!dir.join("settings.json.corrupt-1").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn save_strips_secrets() {
        let mut s = Settings {
            web_token: "do-not-persist-this-token".into(),
            ..Default::default()
        };
        s.plugin_inputs.insert(
            "demo".into(),
            BTreeMap::from([
                ("owner".into(), "octocat".into()),
                ("token".into(), "do-not-persist".into()),
                ("api_key".into(), "do-not-persist".into()),
            ]),
        );
        let path = std::env::temp_dir().join(format!(
            "resources-monitor-settings-test-{}.json",
            std::process::id()
        ));
        s.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(text.contains("octocat"));
        assert!(!text.contains("do-not-persist"));
        assert_eq!(s.web_token, "do-not-persist-this-token");
    }
    #[test]
    fn recorded_maxima_grow_to_observed_hardware() {
        let mut s = Settings::default();
        // Below the defaults nothing changes.
        assert!(!s.record_observed_maxima(Some(65.0), Some(180.0), Some(60.0)));
        assert_eq!(s.recorded_max_gpu_power_w, 250.0);
        // A 450 W GPU and a 240 Hz display raise their scales…
        assert!(s.record_observed_maxima(Some(253.0), Some(450.0), Some(240.0)));
        assert_eq!(s.recorded_max_cpu_power_w, 253.0);
        assert_eq!(s.recorded_max_gpu_power_w, 450.0);
        assert_eq!(s.recorded_max_fps, 240.0);
        // …and never shrink back on quieter samples or missing data.
        assert!(!s.record_observed_maxima(Some(40.0), None, None));
        assert_eq!(s.recorded_max_cpu_power_w, 253.0);
    }
    #[test]
    fn recorded_maxima_ignore_glitches_and_normalize_repairs() {
        let mut s = Settings::default();
        // Sensor glitches, NaN and negative readings are not recorded.
        assert!(!s.record_observed_maxima(Some(99_999.0), Some(f32::NAN), Some(-30.0)));
        assert_eq!(s.recorded_max_cpu_power_w, 125.0);
        assert_eq!(s.recorded_max_gpu_power_w, 250.0);
        assert_eq!(s.recorded_max_fps, 144.0);
        // A hand-edited settings file cannot freeze the scale with
        // NaN/zero or inflate it past the plausibility cap.
        s.recorded_max_cpu_power_w = f32::NAN;
        s.recorded_max_gpu_power_w = 0.0;
        s.recorded_max_fps = 50_000.0;
        s.normalize();
        assert_eq!(s.recorded_max_cpu_power_w, 125.0);
        assert_eq!(s.recorded_max_gpu_power_w, 250.0);
        assert_eq!(s.recorded_max_fps, MAX_FPS);
        // After repair, recording works again.
        assert!(s.record_observed_maxima(Some(200.0), None, None));
        assert_eq!(s.recorded_max_cpu_power_w, 200.0);
    }
}
