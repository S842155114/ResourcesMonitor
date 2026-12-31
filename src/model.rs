use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    High,
    Medium,
    Low,
    Unavailable,
}
impl Confidence {
    pub fn label(&self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
            Self::Unavailable => "unavailable",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SensorReading {
    pub id: String,
    pub name: String,
    pub category: String,
    pub value: Option<f64>,
    pub unit: String,
    pub source: String,
    pub confidence: Confidence,
    pub max: Option<f64>,
    pub critical: Option<f64>,
}
impl SensorReading {
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        category: &str,
        value: Option<f64>,
        unit: &str,
        source: &str,
        confidence: Confidence,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            category: category.into(),
            value,
            unit: unit.into(),
            source: source.into(),
            confidence,
            max: None,
            critical: None,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CpuInfo {
    pub brand: String,
    pub usage_percent: f32,
    pub per_core_percent: Vec<f32>,
    pub frequency_mhz: Option<u64>,
    pub physical_cores: Option<usize>,
    pub temperature_c: Option<f32>,
    pub power_w: Option<f32>,
    pub voltage_v: Option<f32>,
    pub fan_rpm: Option<f32>,
    pub pump_rpm: Option<f32>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MemoryInfo {
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub available_bytes: u64,
    pub free_bytes: u64,
    pub swap_total_bytes: u64,
    pub swap_used_bytes: u64,
    /// Committed virtual memory (Windows commit charge / Linux
    /// `Committed_AS`); `None` when the platform does not report it.
    #[serde(default)]
    pub committed_bytes: Option<u64>,
    /// Commit limit the committed charge is measured against.
    #[serde(default)]
    pub commit_limit_bytes: Option<u64>,
}
impl MemoryInfo {
    pub fn usage_percent(&self) -> f32 {
        if self.total_bytes == 0 {
            0.0
        } else {
            self.used_bytes as f32 * 100.0 / self.total_bytes as f32
        }
    }
    /// Committed charge as a percentage of the commit limit; `None`
    /// unless both are known and the limit is non-zero.
    pub fn commit_percent(&self) -> Option<f32> {
        match (self.committed_bytes, self.commit_limit_bytes) {
            (Some(committed), Some(limit)) if limit > 0 => {
                Some(committed as f32 * 100.0 / limit as f32)
            }
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GpuInfo {
    pub id: String,
    pub name: String,
    pub vendor: Option<String>,
    pub usage_percent: Option<f32>,
    pub vram_used_bytes: Option<u64>,
    pub vram_total_bytes: Option<u64>,
    pub temperature_c: Option<f32>,
    pub power_w: Option<f32>,
    pub fan_rpm: Option<f32>,
    pub fan_percent: Option<f32>,
    pub clock_mhz: Option<u32>,
    pub memory_clock_mhz: Option<u32>,
    pub source: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DiskInfo {
    pub id: String,
    pub name: String,
    pub mount_point: String,
    pub file_system: String,
    pub kind: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub read_bytes_per_sec: f64,
    pub write_bytes_per_sec: f64,
    pub activity_percent: Option<f32>,
    /// Average disk queue length (PDH Avg. Disk Queue Length); `None`
    /// when unavailable, never estimated.
    #[serde(default)]
    pub queue_length: Option<f32>,
    pub activity_source: String,
    pub temperature_c: Option<f32>,
    pub removable: bool,
}
impl DiskInfo {
    pub fn used_percent(&self) -> f32 {
        if self.total_bytes == 0 {
            0.0
        } else {
            (self.total_bytes.saturating_sub(self.available_bytes)) as f32 * 100.0
                / self.total_bytes as f32
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct NetworkInfo {
    pub name: String,
    pub mac_address: String,
    pub ip_addresses: Vec<String>,
    pub received_total_bytes: u64,
    pub transmitted_total_bytes: u64,
    pub download_bytes_per_sec: f64,
    pub upload_bytes_per_sec: f64,
    pub errors_received: u64,
    pub errors_transmitted: u64,
    pub link_speed_bps: Option<u64>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BatteryInfo {
    pub present: bool,
    pub percent: Option<f32>,
    pub charging: Option<bool>,
    pub ac_online: Option<bool>,
    pub seconds_remaining: Option<u64>,
    pub power_w: Option<f32>,
    pub voltage_v: Option<f32>,
    pub current_a: Option<f32>,
    /// Full-charged capacity as a percentage of designed capacity.
    #[serde(default)]
    pub health_percent: Option<f32>,
    #[serde(default)]
    pub designed_capacity_mwh: Option<u32>,
    #[serde(default)]
    pub full_charged_capacity_mwh: Option<u32>,
    #[serde(default)]
    pub cycle_count: Option<u32>,
    pub source: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FpsInfo {
    pub available: bool,
    pub fps: Option<f32>,
    pub frame_time_ms: Option<f32>,
    pub one_percent_low: Option<f32>,
    pub process_name: Option<String>,
    pub pid: Option<u32>,
    pub source: String,
    pub message: String,
}
/// Windows process priority class. `Realtime` can be reported as the
/// current class (set by another tool) but is never offered as a target:
/// a realtime process can starve the whole system, so raising a process
/// that far stays a deliberate act in Task Manager, not a misclick here.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProcessPriority {
    Idle,
    BelowNormal,
    Normal,
    AboveNormal,
    High,
    Realtime,
}
impl ProcessPriority {
    /// Classes the UI offers to set, lowest first.
    pub const SETTABLE: [Self; 5] = [
        Self::Idle,
        Self::BelowNormal,
        Self::Normal,
        Self::AboveNormal,
        Self::High,
    ];
    pub fn i18n_key(&self) -> &'static str {
        match self {
            Self::Idle => "priority_idle",
            Self::BelowNormal => "priority_below_normal",
            Self::Normal => "priority_normal",
            Self::AboveNormal => "priority_above_normal",
            Self::High => "priority_high",
            Self::Realtime => "priority_realtime",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ProcessInfo {
    pub pid: u32,
    pub start_time: u64,
    pub name: String,
    pub exe: Option<String>,
    /// Full command line for the local UI only (copy action). Arguments can
    /// carry secrets, so this is never serialized: it stays out of the web
    /// API, history and exports. `None` when the OS does not expose it.
    #[serde(skip)]
    pub command_line: Option<String>,
    pub parent_pid: Option<u32>,
    pub cpu_percent: f32,
    pub memory_bytes: u64,
    pub virtual_memory_bytes: u64,
    pub disk_read_bytes_per_sec: f64,
    pub disk_write_bytes_per_sec: f64,
    pub run_time_secs: u64,
    pub status: String,
}
impl ProcessInfo {
    pub fn identity(&self) -> String {
        format!("{}:{}", self.pid, self.start_time)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub timestamp_unix_ms: i64,
    pub hostname: String,
    pub os_name: String,
    pub uptime_secs: u64,
    pub local_ip: Option<String>,
    /// System-wide process/thread/handle totals; `None` when the
    /// platform does not report them, never estimated from the
    /// (possibly partial) process list alone on Windows.
    #[serde(default)]
    pub process_count: Option<u32>,
    #[serde(default)]
    pub thread_count: Option<u32>,
    #[serde(default)]
    pub handle_count: Option<u32>,
    #[serde(default)]
    pub system_counts_source: String,
    pub cpu: CpuInfo,
    pub memory: MemoryInfo,
    pub gpus: Vec<GpuInfo>,
    pub disks: Vec<DiskInfo>,
    pub networks: Vec<NetworkInfo>,
    pub battery: BatteryInfo,
    pub fps: FpsInfo,
    pub motherboard_temperature_c: Option<f32>,
    pub case_fan_rpm: Option<f32>,
    pub sensors: Vec<SensorReading>,
    pub processes: Vec<ProcessInfo>,
    pub plugin_metrics: BTreeMap<String, String>,
    /// Raw numeric plugin outputs, keyed like `plugin_metrics`.
    /// The display strings are formatted for humans (`1,234,567`,
    /// `65%`, `21.5°C`, `1.5 KiB`), so alert rules and metric tiles
    /// cannot recover the value by parsing them — every formatted
    /// output used to read as unavailable to `metric_value` and a
    /// rule on it silently never fired. Only outputs whose raw
    /// value is a finite number appear here.
    #[serde(default)]
    pub plugin_metric_values: BTreeMap<String, f64>,
    /// Declared plugin output labels keyed like `plugin_metrics`,
    /// so the panel (and `/api/snapshot` consumers) can show the
    /// label the plugin declared instead of the raw
    /// `plugin.<id>.<key>` identity.
    #[serde(default)]
    pub plugin_metric_labels: BTreeMap<String, String>,
    pub warnings: Vec<String>,
}
impl Default for Snapshot {
    fn default() -> Self {
        Self {
            timestamp_unix_ms: chrono::Utc::now().timestamp_millis(),
            hostname: "unknown".into(),
            os_name: "unknown".into(),
            uptime_secs: 0,
            local_ip: None,
            process_count: None,
            thread_count: None,
            handle_count: None,
            system_counts_source: String::new(),
            cpu: CpuInfo::default(),
            memory: MemoryInfo::default(),
            gpus: vec![],
            disks: vec![],
            networks: vec![],
            battery: BatteryInfo::default(),
            fps: FpsInfo {
                source: "PresentMon".into(),
                message: "not started".into(),
                ..Default::default()
            },
            motherboard_temperature_c: None,
            case_fan_rpm: None,
            sensors: vec![],
            processes: vec![],
            plugin_metrics: BTreeMap::new(),
            plugin_metric_values: BTreeMap::new(),
            plugin_metric_labels: BTreeMap::new(),
            warnings: vec![],
        }
    }
}
impl Snapshot {
    /// The collector orders each device list with the user's preferred
    /// device first (then largest disk / busiest adapter), so the
    /// primary device is simply the head of the list. Picking by size
    /// or throughput here instead would silently override the
    /// preferred-disk / preferred-network settings — and, for
    /// networks, make the headline rate hop between adapters whenever
    /// a background interface briefly outruns the preferred one.
    pub fn primary_gpu(&self) -> Option<&GpuInfo> {
        self.gpus.first()
    }
    pub fn primary_disk(&self) -> Option<&DiskInfo> {
        self.disks.first()
    }
    pub fn primary_network(&self) -> Option<&NetworkInfo> {
        self.networks.first()
    }
    /// Numeric value of one metric, or `None` when unavailable.
    ///
    /// Non-finite readings count as unavailable, never as data.
    /// They reach here more easily than expected: a plugin output
    /// of `inf`, `NaN` or `1e999` parses as a perfectly good `f64`,
    /// a sensor-bridge JSON number like `1e999` deserializes to
    /// infinity, and a glitching sensor can report NaN. Letting one
    /// through fired `>` alert rules with an infinite event value,
    /// poisoned the panel's smoothed tile permanently (one NaN
    /// sample makes every later smoothed value NaN until restart),
    /// and left the spike detector comparing against a NaN
    /// baseline. As `None` it takes the existing unavailable path
    /// everywhere: tile shows `—`, sustained timers reset, spike
    /// baselines drop.
    pub fn metric_value(&self, key: &str) -> Option<f64> {
        self.raw_metric_value(key).filter(|v| v.is_finite())
    }
    fn raw_metric_value(&self, key: &str) -> Option<f64> {
        let gpu = self.primary_gpu();
        let disk = self.primary_disk();
        let net = self.primary_network();
        match key {
            "cpu.load" => Some(self.cpu.usage_percent as f64),
            "cpu.temp" => self.cpu.temperature_c.map(|v| v as f64),
            "cpu.clock" => self.cpu.frequency_mhz.map(|v| v as f64),
            "cpu.power" => self.cpu.power_w.map(|v| v as f64),
            "cpu.fan" => self.cpu.fan_rpm.map(|v| v as f64),
            "cpu.pump" => self.cpu.pump_rpm.map(|v| v as f64),
            "gpu.load" => gpu.and_then(|g| g.usage_percent).map(|v| v as f64),
            "gpu.temp" => gpu.and_then(|g| g.temperature_c).map(|v| v as f64),
            "gpu.power" => gpu.and_then(|g| g.power_w).map(|v| v as f64),
            "gpu.fan" => gpu.and_then(|g| g.fan_rpm).map(|v| v as f64),
            "gpu.clock" => gpu.and_then(|g| g.clock_mhz).map(|v| v as f64),
            "gpu.vram" => gpu.and_then(|g| match (g.vram_used_bytes, g.vram_total_bytes) {
                (Some(u), Some(t)) if t > 0 => Some(u as f64 * 100.0 / t as f64),
                _ => None,
            }),
            "mem.load" => Some(self.memory.usage_percent() as f64),
            "mem.used" => Some(self.memory.used_bytes as f64),
            "mem.committed" => self.memory.committed_bytes.map(|v| v as f64),
            "sys.processes" => self.process_count.map(|v| v as f64),
            "sys.threads" => self.thread_count.map(|v| v as f64),
            "sys.handles" => self.handle_count.map(|v| v as f64),
            "disk.read" => disk.map(|d| d.read_bytes_per_sec),
            "disk.write" => disk.map(|d| d.write_bytes_per_sec),
            "disk.temp" => disk.and_then(|d| d.temperature_c).map(|v| v as f64),
            "disk.activity" => disk.and_then(|d| d.activity_percent).map(|v| v as f64),
            "disk.queue" => disk.and_then(|d| d.queue_length).map(|v| v as f64),
            "net.down" => net.map(|n| n.download_bytes_per_sec),
            "net.up" => net.map(|n| n.upload_bytes_per_sec),
            "battery.percent" => self.battery.percent.map(|v| v as f64),
            "battery.power" => self.battery.power_w.map(|v| v as f64),
            "battery.health" => self.battery.health_percent.map(|v| v as f64),
            "battery.cycles" => self.battery.cycle_count.map(|v| v as f64),
            "battery.voltage" => self.battery.voltage_v.map(|v| v as f64),
            "battery.current" => self.battery.current_a.map(|v| v as f64),
            "fps" => self
                .fps
                .available
                .then_some(self.fps.fps)
                .flatten()
                .map(|v| v as f64),
            "mobo.temp" => self.motherboard_temperature_c.map(|v| v as f64),
            "case.fan" => self.case_fan_rpm.map(|v| v as f64),
            // Raw numeric value first; the display string is only a
            // fallback for outputs that carried no numeric value
            // (a plain-number `format_val` template, older data).
            _ => self
                .plugin_metric_values
                .get(key)
                .copied()
                .or_else(|| self.plugin_metrics.get(key).and_then(|v| v.parse().ok())),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HistoryPoint {
    pub timestamp_unix_ms: i64,
    pub cpu_percent: f32,
    pub cpu_temp_c: Option<f32>,
    pub gpu_percent: Option<f32>,
    pub gpu_temp_c: Option<f32>,
    pub memory_percent: f32,
    pub disk_read_bps: f64,
    pub disk_write_bps: f64,
    pub net_down_bps: f64,
    pub net_up_bps: f64,
    pub fps: Option<f32>,
    pub battery_percent: Option<f32>,
}
impl From<&Snapshot> for HistoryPoint {
    fn from(s: &Snapshot) -> Self {
        // Non-finite readings must never reach the persisted
        // history: serde_json writes NaN/infinity as `null`, and a
        // `null` in a non-optional field (cpu_percent, the rates)
        // makes the whole history.json fail to deserialize on the
        // next start — one glitching sample would take the full
        // 7 days of history with it. Optional fields degrade to
        // unavailable; plain fields record 0 for that sample.
        fn finite(v: Option<f32>) -> Option<f32> {
            v.filter(|x| x.is_finite())
        }
        fn finite_or_zero(v: f64) -> f64 {
            if v.is_finite() { v } else { 0.0 }
        }
        Self {
            timestamp_unix_ms: s.timestamp_unix_ms,
            cpu_percent: finite(Some(s.cpu.usage_percent)).unwrap_or(0.0),
            cpu_temp_c: finite(s.cpu.temperature_c),
            gpu_percent: finite(s.primary_gpu().and_then(|g| g.usage_percent)),
            gpu_temp_c: finite(s.primary_gpu().and_then(|g| g.temperature_c)),
            memory_percent: finite(Some(s.memory.usage_percent())).unwrap_or(0.0),
            disk_read_bps: finite_or_zero(
                s.primary_disk()
                    .map(|d| d.read_bytes_per_sec)
                    .unwrap_or(0.0),
            ),
            disk_write_bps: finite_or_zero(
                s.primary_disk()
                    .map(|d| d.write_bytes_per_sec)
                    .unwrap_or(0.0),
            ),
            net_down_bps: finite_or_zero(
                s.primary_network()
                    .map(|n| n.download_bytes_per_sec)
                    .unwrap_or(0.0),
            ),
            net_up_bps: finite_or_zero(
                s.primary_network()
                    .map(|n| n.upload_bytes_per_sec)
                    .unwrap_or(0.0),
            ),
            fps: finite(s.fps.available.then_some(s.fps.fps).flatten()),
            battery_percent: finite(s.battery.percent),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn command_line_is_never_serialized() {
        let p = ProcessInfo {
            pid: 42,
            command_line: Some("app.exe --token secret".into()),
            ..Default::default()
        };
        let json = serde_json::to_string(&p).unwrap();
        assert!(!json.contains("command_line"), "{json}");
        assert!(!json.contains("secret"), "{json}");
        // Snapshots persisted before this field existed still deserialize.
        let back: ProcessInfo = serde_json::from_str(&json).unwrap();
        assert_eq!(back.command_line, None);
    }

    #[test]
    fn unavailable_fps_is_not_a_metric_or_history_value() {
        // A leftover FPS value with available=false (capture stopped)
        // must not leak into alerts/metrics or the recorded history.
        let mut snap = Snapshot::default();
        snap.fps.fps = Some(144.0);
        snap.fps.available = false;
        assert_eq!(snap.metric_value("fps"), None);
        assert_eq!(HistoryPoint::from(&snap).fps, None);
        snap.fps.available = true;
        assert_eq!(snap.metric_value("fps"), Some(144.0));
        assert_eq!(HistoryPoint::from(&snap).fps, Some(144.0));
    }

    #[test]
    fn commit_percent_needs_both_values() {
        let mut memory = MemoryInfo {
            committed_bytes: Some(30),
            commit_limit_bytes: Some(40),
            ..Default::default()
        };
        assert_eq!(memory.commit_percent(), Some(75.0));
        memory.commit_limit_bytes = Some(0);
        assert_eq!(memory.commit_percent(), None);
        memory.commit_limit_bytes = None;
        assert_eq!(memory.commit_percent(), None);
    }

    #[test]
    fn non_finite_metrics_are_unavailable_not_data() {
        // Plugin outputs parse as f64, so "inf"/"NaN"/"1e999" used
        // to come back as Some(inf/NaN): `>` alert rules fired on
        // infinity and one NaN sample poisoned the panel smoothing
        // for the rest of the run. They are unavailable instead.
        let mut snap = Snapshot::default();
        snap.cpu.usage_percent = f32::NAN;
        snap.cpu.temperature_c = Some(f32::INFINITY);
        snap.plugin_metrics
            .insert("plugin.x.a".into(), "inf".into());
        snap.plugin_metrics
            .insert("plugin.x.b".into(), "NaN".into());
        snap.plugin_metrics
            .insert("plugin.x.c".into(), "1e999".into());
        snap.plugin_metrics
            .insert("plugin.x.d".into(), "42.5".into());
        assert_eq!(snap.metric_value("cpu.load"), None);
        assert_eq!(snap.metric_value("cpu.temp"), None);
        assert_eq!(snap.metric_value("plugin.x.a"), None);
        assert_eq!(snap.metric_value("plugin.x.b"), None);
        assert_eq!(snap.metric_value("plugin.x.c"), None);
        assert_eq!(snap.metric_value("plugin.x.d"), Some(42.5));
        // A formatted display string (`21.5°C`) does not parse;
        // the raw numeric value carried alongside it is what
        // alert rules and metric tiles read.
        snap.plugin_metrics
            .insert("plugin.weather.temperature".into(), "21.5°C".into());
        snap.plugin_metric_values
            .insert("plugin.weather.temperature".into(), 21.5);
        assert_eq!(snap.metric_value("plugin.weather.temperature"), Some(21.5));
    }

    #[test]
    fn history_point_never_persists_non_finite_values() {
        // serde_json writes NaN/infinity as null; a null in a
        // non-optional field makes the whole history.json
        // unloadable next start. The recorded point must round-trip.
        let mut snap = Snapshot::default();
        snap.cpu.usage_percent = f32::NAN;
        snap.cpu.temperature_c = Some(f32::INFINITY);
        snap.disks.push(DiskInfo {
            read_bytes_per_sec: f64::NAN,
            write_bytes_per_sec: f64::INFINITY,
            ..Default::default()
        });
        snap.networks.push(NetworkInfo {
            download_bytes_per_sec: f64::NEG_INFINITY,
            upload_bytes_per_sec: 1000.0,
            ..Default::default()
        });
        snap.battery.percent = Some(f32::NAN);
        let point = HistoryPoint::from(&snap);
        assert_eq!(point.cpu_percent, 0.0);
        assert_eq!(point.cpu_temp_c, None);
        assert_eq!(point.disk_read_bps, 0.0);
        assert_eq!(point.disk_write_bps, 0.0);
        assert_eq!(point.net_down_bps, 0.0);
        assert_eq!(point.net_up_bps, 1000.0);
        assert_eq!(point.battery_percent, None);
        let json = serde_json::to_string(&point).unwrap();
        assert!(
            !json.contains("null") || json.contains("\"cpu_temp_c\":null"),
            "{json}"
        );
        let back: HistoryPoint = serde_json::from_str(&json).unwrap();
        assert_eq!(back.net_up_bps, 1000.0);
    }

    #[test]
    fn system_count_metrics_are_exposed() {
        let snap = Snapshot {
            process_count: Some(210),
            thread_count: Some(3200),
            handle_count: Some(98_000),
            ..Default::default()
        };
        assert_eq!(snap.metric_value("sys.processes"), Some(210.0));
        assert_eq!(snap.metric_value("sys.threads"), Some(3200.0));
        assert_eq!(snap.metric_value("sys.handles"), Some(98_000.0));
        assert_eq!(Snapshot::default().metric_value("sys.handles"), None);
    }
}
