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
            theme: "Midnight Glass".into(),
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
        MetricConfig::new("disk.read", "Disk Read", "R", "/s", 40),
        MetricConfig::new("disk.write", "Disk Write", "W", "/s", 41),
        MetricConfig::new("disk.temp", "Disk Temperature", "DT", "°C", 42),
        MetricConfig::new("disk.activity", "Disk Activity", "DA", "%", 43),
        MetricConfig::new("disk.queue", "Disk Queue Length", "DQ", "", 44),
        MetricConfig::new("net.down", "Download", "↓", "/s", 50),
        MetricConfig::new("net.up", "Upload", "↑", "/s", 51),
        MetricConfig::new("battery.percent", "Battery", "BAT", "%", 60),
        MetricConfig::new("battery.power", "Battery Power", "BPWR", "W", 61),
        MetricConfig::new("fps", "FPS", "FPS", "", 70),
        MetricConfig::new("mobo.temp", "Motherboard", "MB", "°C", 80),
        MetricConfig::new("case.fan", "Case Fan", "CASE", "RPM", 81),
    ]
}
impl Settings {
    pub fn load(path: &Path) -> Self {
        let mut settings = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<Self>(&s).ok())
            .unwrap_or_default();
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
    pub fn ensure_web_token(&mut self) -> String {
        if self.web_token.len() < 16 {
            let seed = format!(
                "{}-{}-{}",
                std::process::id(),
                chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default(),
                self.web_port
            );
            let mut hash = 0xcbf29ce484222325u64;
            for b in seed.bytes() {
                hash ^= b as u64;
                hash = hash.wrapping_mul(0x100000001b3);
            }
            self.web_token = format!(
                "rm-{hash:016x}-{:016x}",
                hash.rotate_left(23) ^ 0x9e3779b97f4a7c15
            );
        }
        self.web_token.clone()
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
        assert!(s.ensure_web_token().len() >= 16);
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
}
