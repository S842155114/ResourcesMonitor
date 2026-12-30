use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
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
#[serde(default)]
pub struct MetricConfig {
    pub key: String,
    pub label: String,
    pub short_label: String,
    pub unit: String,
    pub visible_panel: bool,
    pub visible_taskbar: bool,
    pub sort_order: i32,
}
impl Default for MetricConfig {
    fn default() -> Self {
        // A metric entry missing a field (older file, hand edit)
        // must not fail the whole settings parse; visibility
        // defaults on, matching `MetricConfig::new`.
        Self {
            key: String::new(),
            label: String::new(),
            short_label: String::new(),
            unit: String::new(),
            visible_panel: true,
            visible_taskbar: true,
            sort_order: 0,
        }
    }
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
#[serde(default)]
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
    // Per-field defaults, deliberately not `#[serde(default)]` on
    // the struct: that would fill a truncated rule from
    // `AlertRule::default()` and resurrect it as an enabled
    // duplicate "cpu-high". Missing identity fields stay empty
    // and `normalize` disables such a rule; missing tuning fields
    // take the same values a new rule starts with.
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub metric: String,
    #[serde(default = "default_rule_operator")]
    pub operator: String,
    #[serde(default = "default_rule_threshold")]
    pub threshold: f64,
    #[serde(default = "default_rule_duration_secs")]
    pub duration_secs: u64,
    #[serde(default = "default_rule_cooldown_secs")]
    pub cooldown_secs: u64,
    #[serde(default = "default_true")]
    pub enabled: bool,
}
fn default_rule_operator() -> String {
    ">=".into()
}
fn default_rule_threshold() -> f64 {
    90.0
}
fn default_rule_duration_secs() -> u64 {
    30
}
fn default_rule_cooldown_secs() -> u64 {
    300
}
fn default_true() -> bool {
    true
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
    /// (plugin id, input key) pairs the plugin templates declare as
    /// `secret`/`password` inputs. Those are session-only by contract
    /// (plugin guide: never written to settings.json), so `save`
    /// strips them whatever the key happens to be named; the name
    /// heuristic in `is_sensitive_input_key` is only a backstop for
    /// values whose template is no longer around. Populated from the
    /// loaded templates at startup and whenever the plugin page
    /// re-reads them; never serialized.
    #[serde(skip)]
    pub secret_plugin_inputs: BTreeSet<(String, String)>,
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
            secret_plugin_inputs: BTreeSet::new(),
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
        // Bounded: settings are kilobytes; an oversized file is
        // preserved aside as corrupt below, never loaded whole.
        let mut settings = match crate::util::read_text_file_bounded(path, 4 * 1024 * 1024) {
            Ok(text) => match parse_settings(&text) {
                Some(settings) => settings,
                None => {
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
        // Secrets are session-only: never write the web token or
        // credential plugin inputs to settings.json. They remain in
        // memory for this run and must be re-entered / regenerated
        // after restart. Declared secret inputs are stripped by
        // (plugin, key) pair — the previous name-only heuristic let a
        // secret input named e.g. `key`, `bearer` or `cookie` through
        // to disk in plain text, breaking the plugin guide's promise;
        // the heuristic stays as a backstop for orphaned values.
        let mut disk = self.clone();
        disk.web_token.clear();
        for (plugin_id, inputs) in disk.plugin_inputs.iter_mut() {
            inputs.retain(|key, _| {
                !is_sensitive_input_key(key)
                    && !self
                        .secret_plugin_inputs
                        .contains(&(plugin_id.clone(), key.clone()))
            });
        }
        disk.plugin_inputs.retain(|_, inputs| !inputs.is_empty());
        let text = serde_json::to_string_pretty(&disk).map_err(|e| e.to_string())?;
        crate::util::write_file_atomically(path, text.as_bytes()).map_err(|e| e.to_string())
    }
    pub fn normalize(&mut self) {
        // Canonicalize so the settings dropdown, the builtin table
        // and the pack file name all agree (see
        // `i18n::normalize_language`).
        self.language = crate::i18n::normalize_language(&self.language);
        self.refresh_ms = self.refresh_ms.clamp(200, 5000);
        self.hidden_refresh_ms = self.hidden_refresh_ms.clamp(1000, 60_000);
        // `f32::clamp` passes NaN through, and serde_json writes a
        // non-finite float as `null` — one such value would make the
        // whole settings.json unloadable on the next start and fall
        // back to defaults. Repair non-finite values to the default
        // before clamping, here and for every float below.
        self.opacity = sane_clamp(self.opacity, 0.92, 0.25, 1.0);
        self.ui_scale = sane_clamp(self.ui_scale, 1.0, 0.6, 2.0);
        self.panel_width = sane_clamp(self.panel_width, 280.0, 200.0, 1200.0);
        self.animation_speed = sane_clamp(self.animation_speed, 0.35, 0.02, 1.0);
        self.taskbar_offset = sane_clamp(self.taskbar_offset, 0.0, 0.0, 1000.0);
        if let Some(position) = self.window_position
            && !position.iter().all(|v| v.is_finite())
        {
            self.window_position = None;
        }
        // Threshold pairs must stay ordered and in range: the panel
        // checks crit before warn, so a warn dragged (or hand-edited)
        // above crit makes the warn color unreachable and everything
        // past the lower value renders critical; a negative or
        // non-finite threshold colors every reading. Swapping an
        // inverted pair keeps both numbers the user entered.
        let defaults = Thresholds::default();
        let t = &mut self.thresholds;
        normalize_pair(
            &mut t.load_warn,
            &mut t.load_crit,
            (defaults.load_warn, defaults.load_crit),
            0.0,
            100.0,
        );
        normalize_pair(
            &mut t.temp_warn,
            &mut t.temp_crit,
            (defaults.temp_warn, defaults.temp_crit),
            0.0,
            150.0,
        );
        normalize_pair(
            &mut t.disk_warn_mb,
            &mut t.disk_crit_mb,
            (defaults.disk_warn_mb, defaults.disk_crit_mb),
            0.0,
            10_000.0,
        );
        normalize_pair(
            &mut t.net_up_warn_mb,
            &mut t.net_up_crit_mb,
            (defaults.net_up_warn_mb, defaults.net_up_crit_mb),
            0.0,
            10_000.0,
        );
        normalize_pair(
            &mut t.net_down_warn_mb,
            &mut t.net_down_crit_mb,
            (defaults.net_down_warn_mb, defaults.net_down_crit_mb),
            0.0,
            10_000.0,
        );
        // Same range as the settings slider: a hand-edited 0 would
        // fire the temperature alert on every cooldown, forever.
        self.alert_temp_threshold = sane_clamp(self.alert_temp_threshold, 85.0, 50.0, 110.0);
        for rule in &mut self.alert_rules {
            // Identity fields are matched exactly (engine state is
            // keyed by id, readings by metric), so stray whitespace
            // from a hand edit would make a rule silently never
            // match instead of watching what it names.
            rule.id = rule.id.trim().to_string();
            rule.metric = rule.metric.trim().to_string();
            rule.operator = rule.operator.trim().to_string();
            if rule.id.is_empty() || rule.metric.is_empty() {
                // A rule that lost its identity to a truncated or
                // hand-edited file cannot be evaluated or tracked;
                // disable it instead of guessing what it watched.
                rule.enabled = false;
            }
            // A week is beyond any sustained/cooldown intent; the cap
            // also keeps the engine's seconds-to-ms math far from
            // overflow (it saturates as a second line of defence).
            rule.duration_secs = rule.duration_secs.min(7 * 24 * 60 * 60);
            rule.cooldown_secs = rule.cooldown_secs.min(7 * 24 * 60 * 60);
            if !rule.threshold.is_finite() {
                // Never/always-matching and unserializable (see
                // above): disable rather than guess a threshold.
                rule.threshold = 0.0;
                rule.enabled = false;
            }
        }
        // Duplicate rule ids cannot both work: the anomaly engine
        // keys sustained/active/cooldown state by id, so two rules
        // sharing one reset each other's timer on every unmatched
        // sample and suppress each other once fired. Keep the
        // first (the one earlier in the file wins, as with the
        // metric dedupe below).
        let mut seen_rule_ids = BTreeSet::new();
        self.alert_rules
            .retain(|rule| seen_rule_ids.insert(rule.id.clone()));
        // Entries that lost their key cannot render or be matched
        // to a reading; the defaults pass below re-adds any real
        // metric that is missing. Duplicate keys render the same
        // metric twice on the panel/taskbar and twice in Settings
        // (toggling one copy leaves the other), so keep the first
        // occurrence with its customized label/visibility/order.
        let mut seen_metric_keys = BTreeSet::new();
        self.metrics.retain_mut(|m| {
            m.key = m.key.trim().to_string();
            !m.key.is_empty() && seen_metric_keys.insert(m.key.clone())
        });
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

/// Clamp to `lo..=hi`, replacing a non-finite value with `default`
/// (`clamp` alone passes NaN through and maps infinity to a bound
/// that may not be what a corrupt value should become).
fn sane_clamp(value: f32, default: f32, lo: f32, hi: f32) -> f32 {
    if value.is_finite() {
        value.clamp(lo, hi)
    } else {
        default
    }
}

/// Repair one warn/crit threshold pair: non-finite sides fall back to
/// their defaults, both sides clamp to `lo..=hi`, and an inverted
/// pair is swapped so warn is always reachable below crit.
fn normalize_pair(warn: &mut f64, crit: &mut f64, defaults: (f64, f64), lo: f64, hi: f64) {
    if !warn.is_finite() {
        *warn = defaults.0;
    }
    if !crit.is_finite() {
        *crit = defaults.1;
    }
    *warn = warn.clamp(lo, hi);
    *crit = crit.clamp(lo, hi);
    if warn > crit {
        std::mem::swap(warn, crit);
    }
}

fn sane_maximum(value: f32, default: f32, cap: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value.min(cap)
    } else {
        default
    }
}

/// Parse settings field by field. The whole-document deserialize
/// used to make one malformed field — `opacity` written as a
/// string by a hand edit or a merge, an unknown `mode` from a
/// newer build, a `web_port` past the `u16` range, one metric or
/// alert-rule entry whose field changed type — fail the entire
/// file, so every setting (language, theme, metric layout, alert
/// rules, plugin inputs) reset to defaults and the original
/// survived only as `.corrupt`. Now each field is parsed on its
/// own: a field that does not parse keeps its default, list and
/// map entries degrade individually, and the rest load. A
/// document that is not a JSON object at all is still corrupt as
/// a whole (`None`), so the caller preserves it aside instead of
/// silently replacing it.
fn parse_settings(text: &str) -> Option<Settings> {
    let serde_json::Value::Object(mut root) = crate::util::parse_json_value(text)? else {
        return None;
    };
    let mut settings = Settings::default();
    macro_rules! field {
        ($($name:ident),+ $(,)?) => {$(
            take_field(&mut root, stringify!($name), &mut settings.$name);
        )+};
    }
    field!(
        schema_version,
        language,
        theme,
        accent_color,
        mode,
        refresh_ms,
        hidden_refresh_ms,
        animation_speed,
        opacity,
        ui_scale,
        panel_width,
        always_on_top,
        click_through,
        auto_hide_edge,
        clamp_to_screen,
        hide_tray_icon,
        hotkey_enabled,
        hotkey,
        auto_start,
        auto_check_update,
        window_position,
        taskbar_offset,
        taskbar_single_line,
        horizontal_single_line,
        preferred_network,
        preferred_disk,
        preferred_gpu,
        ignore_smb_traffic,
        memory_display_percent,
        fps_enabled,
        presentmon_path,
        sensor_bridge_path,
        web_enabled,
        web_bind,
        web_port,
        web_token,
        alert_temp_enabled,
        alert_temp_threshold,
        recorded_max_cpu_power_w,
        recorded_max_gpu_power_w,
        recorded_max_fps,
    );
    if let Some(serde_json::Value::Object(mut thresholds)) = root.remove("thresholds") {
        let t = &mut settings.thresholds;
        macro_rules! threshold {
            ($($name:ident),+ $(,)?) => {$(
                take_field(&mut thresholds, stringify!($name), &mut t.$name);
            )+};
        }
        threshold!(
            load_warn,
            load_crit,
            temp_warn,
            temp_crit,
            disk_warn_mb,
            disk_crit_mb,
            net_up_warn_mb,
            net_up_crit_mb,
            net_down_warn_mb,
            net_down_crit_mb,
        );
    }
    take_entries(&mut root, "metrics", &mut settings.metrics);
    take_entries(&mut root, "alert_rules", &mut settings.alert_rules);
    take_map(&mut root, "group_aliases", &mut settings.group_aliases);
    take_map(&mut root, "plugin_enabled", &mut settings.plugin_enabled);
    take_map(
        &mut root,
        "plugin_intervals",
        &mut settings.plugin_intervals,
    );
    if let Some(serde_json::Value::Object(plugins)) = root.remove("plugin_inputs") {
        settings.plugin_inputs = plugins
            .into_iter()
            .filter_map(|(plugin, inputs)| {
                let serde_json::Value::Object(inputs) = inputs else {
                    return None;
                };
                let inputs: BTreeMap<String, String> = inputs
                    .into_iter()
                    .filter_map(|(key, value)| serde_json::from_value(value).ok().map(|v| (key, v)))
                    .collect();
                (!inputs.is_empty()).then_some((plugin, inputs))
            })
            .collect();
    }
    Some(settings)
}

/// Replace `slot` with the parsed `name` field when present and
/// well-typed; a missing or malformed field leaves the default.
fn take_field<T: serde::de::DeserializeOwned>(
    root: &mut serde_json::Map<String, serde_json::Value>,
    name: &str,
    slot: &mut T,
) {
    if let Some(value) = root.remove(name)
        && let Ok(value) = serde_json::from_value(value)
    {
        *slot = value;
    }
}

/// Like `take_field` for a list: entries parse individually, so
/// one malformed metric/rule is dropped instead of the list (and
/// the file) with it. A non-array value keeps the default list.
fn take_entries<T: serde::de::DeserializeOwned>(
    root: &mut serde_json::Map<String, serde_json::Value>,
    name: &str,
    slot: &mut Vec<T>,
) {
    if let Some(serde_json::Value::Array(entries)) = root.remove(name) {
        *slot = entries
            .into_iter()
            .filter_map(|entry| serde_json::from_value(entry).ok())
            .collect();
    }
}

/// Like `take_entries` for a map: one malformed value drops only
/// its own entry. A non-object value keeps the default map.
fn take_map<V: serde::de::DeserializeOwned>(
    root: &mut serde_json::Map<String, serde_json::Value>,
    name: &str,
    slot: &mut BTreeMap<String, V>,
) {
    if let Some(serde_json::Value::Object(entries)) = root.remove(name) {
        *slot = entries
            .into_iter()
            .filter_map(|(key, value)| serde_json::from_value(value).ok().map(|v| (key, v)))
            .collect();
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
    fn normalize_repairs_inverted_and_non_finite_thresholds() {
        let mut s = Settings::default();
        // Inverted pair: swapped, both entered numbers kept.
        s.thresholds.load_warn = 90.0;
        s.thresholds.load_crit = 60.0;
        // Out of range and non-finite sides.
        s.thresholds.temp_warn = -10.0;
        s.thresholds.temp_crit = f64::INFINITY;
        s.thresholds.disk_warn_mb = f64::NAN;
        s.thresholds.net_down_crit_mb = 1.0e9;
        s.alert_temp_threshold = 0.0;
        s.opacity = f32::NAN;
        s.window_position = Some([f32::INFINITY, 10.0]);
        s.alert_rules[0].duration_secs = u64::MAX;
        s.alert_rules[0].cooldown_secs = u64::MAX;
        s.alert_rules[1].threshold = f64::NAN;
        s.normalize();
        assert_eq!(
            (s.thresholds.load_warn, s.thresholds.load_crit),
            (60.0, 90.0)
        );
        assert_eq!(
            (s.thresholds.temp_warn, s.thresholds.temp_crit),
            (0.0, 80.0)
        );
        assert_eq!(
            s.thresholds.disk_warn_mb,
            Thresholds::default().disk_warn_mb
        );
        assert_eq!(s.thresholds.net_down_crit_mb, 10_000.0);
        assert_eq!(s.alert_temp_threshold, 50.0);
        assert_eq!(s.opacity, 0.92);
        assert_eq!(s.window_position, None);
        assert_eq!(s.alert_rules[0].duration_secs, 7 * 24 * 60 * 60);
        assert_eq!(s.alert_rules[0].cooldown_secs, 7 * 24 * 60 * 60);
        // A non-finite rule threshold disables the rule instead of
        // serializing as null and corrupting the whole file.
        assert!(!s.alert_rules[1].enabled);
        assert!(s.alert_rules[1].threshold.is_finite());
        // Everything normalized must round-trip through JSON.
        let text = serde_json::to_string(&s).unwrap();
        assert!(!text.contains("null") || text.contains("\"window_position\":null"));
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back.thresholds.load_warn, 60.0);
    }
    #[test]
    fn partial_nested_fields_do_not_reset_everything() {
        // An older or hand-edited file missing nested fields used
        // to fail the whole parse and reset every setting to
        // defaults (the original survived only as `.corrupt`).
        // Each missing field now takes its own default and the
        // values that are present are kept.
        let text = r#"{
            "language": "en",
            "thresholds": {"load_warn": 70.0},
            "metrics": [{"key": "cpu.load", "visible_panel": false}],
            "alert_rules": [
                {"id": "gpu-hot", "metric": "gpu.temp", "threshold": 85.0},
                {"threshold": 1.0}
            ]
        }"#;
        let mut settings: Settings = serde_json::from_str(text).unwrap();
        settings.normalize();
        assert_eq!(settings.language, "en");
        assert_eq!(settings.thresholds.load_warn, 70.0);
        assert_eq!(
            settings.thresholds.temp_crit,
            Thresholds::default().temp_crit
        );
        let cpu = settings
            .metrics
            .iter()
            .find(|m| m.key == "cpu.load")
            .unwrap();
        assert!(!cpu.visible_panel);
        assert!(cpu.visible_taskbar);
        // Defaults for the other metrics are still filled in.
        assert!(settings.metrics.iter().any(|m| m.key == "mem.load"));
        // A rule missing only tuning fields keeps its identity and
        // stays enabled with new-rule defaults…
        let rule = &settings.alert_rules[0];
        assert_eq!(rule.id, "gpu-hot");
        assert!(rule.enabled);
        assert_eq!(rule.operator, ">=");
        assert_eq!(rule.duration_secs, 30);
        // …while a rule with no identity is disabled, not
        // resurrected as a duplicate enabled "cpu-high".
        let orphan = &settings.alert_rules[1];
        assert!(orphan.id.is_empty());
        assert!(!orphan.enabled);
    }

    #[test]
    fn normalize_dedupes_metric_keys_and_rule_ids() {
        // A merged/hand-edited file can carry the same metric key
        // or rule id twice: the metric would render twice on the
        // panel (toggling one copy in Settings leaves the other),
        // and the rules would share one engine state entry and
        // reset/suppress each other. First occurrence wins, and
        // identity fields are trimmed so " cpu.load " still
        // matches its reading instead of sitting unavailable.
        let text = r#"{
            "metrics": [
                {"key": " cpu.load ", "label": "Mine", "visible_panel": false},
                {"key": "cpu.load", "label": "Copy"}
            ],
            "alert_rules": [
                {"id": " hot ", "metric": " cpu.temp ", "threshold": 85.0},
                {"id": "hot", "metric": "gpu.temp", "threshold": 90.0},
                {"id": "mem", "metric": "mem.load", "threshold": 90.0}
            ]
        }"#;
        let mut settings: Settings = serde_json::from_str(text).unwrap();
        settings.normalize();
        let cpu: Vec<_> = settings
            .metrics
            .iter()
            .filter(|m| m.key == "cpu.load")
            .collect();
        assert_eq!(cpu.len(), 1);
        assert_eq!(cpu[0].label, "Mine");
        assert!(!cpu[0].visible_panel);
        let ids: Vec<&str> = settings.alert_rules.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, vec!["hot", "mem"]);
        assert_eq!(settings.alert_rules[0].metric, "cpu.temp");
        assert_eq!(settings.alert_rules[0].threshold, 85.0);
    }

    #[test]
    fn malformed_fields_degrade_individually() {
        // One field with the wrong type (hand edit, merge, a newer
        // build's enum variant) used to fail the whole-document
        // parse and reset every setting to defaults. Each field —
        // and each list/map entry — now degrades on its own.
        let text = r#"{
            "language": "en",
            "mode": "diagonal",
            "opacity": "0.9",
            "refresh_ms": 500,
            "web_port": 99999,
            "recorded_max_fps": 1e999,
            "future_field": -1e999,
            "thresholds": {"load_warn": "high", "load_crit": 95.0},
            "metrics": [
                {"key": "cpu.load", "visible_panel": false},
                {"key": "mem.load", "visible_panel": "yes"},
                "not-an-object"
            ],
            "alert_rules": [
                {"id": "gpu-hot", "metric": "gpu.temp", "threshold": 85.0},
                {"id": "bad", "metric": "cpu.load", "threshold": "hot"}
            ],
            "plugin_enabled": {"weather": true, "broken": "yes"},
            "plugin_inputs": {
                "weather": {"city": "Oslo", "units": 3},
                "broken": "not-an-object"
            },
            "group_aliases": {"chrome": "Browser", "bad": 1}
        }"#;
        let mut settings = parse_settings(text).unwrap();
        settings.normalize();
        // Well-typed fields survive…
        assert_eq!(settings.language, "en");
        assert_eq!(settings.refresh_ms, 500);
        assert_eq!(settings.thresholds.load_crit, 95.0);
        // …malformed ones fall back to their own defaults.
        assert_eq!(settings.mode, DisplayMode::Panel);
        assert_eq!(settings.opacity, Settings::default().opacity);
        assert_eq!(settings.web_port, Settings::default().web_port);
        // An overflow number (valid JSON, out of f64 range) used
        // to fail the Value parse before any field could degrade,
        // resetting every setting; it now degrades alone, even in
        // a field this build does not know.
        assert_eq!(
            settings.recorded_max_fps,
            Settings::default().recorded_max_fps
        );
        assert_eq!(
            settings.thresholds.load_warn,
            Thresholds::default().load_warn
        );
        // Entries degrade individually: the good metric keeps its
        // customization, the malformed ones are dropped (defaults
        // are re-added by normalize), the good rule survives.
        let cpu = settings
            .metrics
            .iter()
            .find(|m| m.key == "cpu.load")
            .unwrap();
        assert!(!cpu.visible_panel);
        assert!(settings.metrics.iter().any(|m| m.key == "mem.load"));
        assert_eq!(settings.alert_rules.len(), 1);
        assert_eq!(settings.alert_rules[0].id, "gpu-hot");
        assert_eq!(settings.plugin_enabled.get("weather"), Some(&true));
        assert!(!settings.plugin_enabled.contains_key("broken"));
        assert_eq!(
            settings.plugin_inputs["weather"].get("city").unwrap(),
            "Oslo"
        );
        assert!(!settings.plugin_inputs["weather"].contains_key("units"));
        assert!(!settings.plugin_inputs.contains_key("broken"));
        assert_eq!(settings.group_aliases.get("chrome").unwrap(), "Browser");
        assert!(!settings.group_aliases.contains_key("bad"));
        // Not a JSON object at all: still corrupt as a whole.
        assert!(parse_settings("[1, 2]").is_none());
        assert!(parse_settings("{broken").is_none());
        // An empty object is all defaults, as before.
        let empty = parse_settings("{}").unwrap();
        assert_eq!(empty.refresh_ms, Settings::default().refresh_ms);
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
                // Declared `secret` in the template but innocuously
                // named: the name heuristic alone used to write this
                // to disk in plain text.
                ("key".into(), "do-not-persist".into()),
                ("bearer".into(), "do-not-persist".into()),
            ]),
        );
        s.secret_plugin_inputs.insert(("demo".into(), "key".into()));
        s.secret_plugin_inputs
            .insert(("demo".into(), "bearer".into()));
        // The same key name on a different plugin is not a declared
        // secret there and must persist.
        s.plugin_inputs.insert(
            "other".into(),
            BTreeMap::from([("key".into(), "persist-me".into())]),
        );
        let path = std::env::temp_dir().join(format!(
            "resources-monitor-settings-test-{}.json",
            std::process::id()
        ));
        s.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert!(text.contains("octocat"));
        assert!(text.contains("persist-me"));
        assert!(!text.contains("do-not-persist"));
        // The declared-secret registry itself is never serialized.
        assert!(!text.contains("secret_plugin_inputs"));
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
