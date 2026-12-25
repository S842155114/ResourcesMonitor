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
}
impl MemoryInfo {
    pub fn usage_percent(&self) -> f32 {
        if self.total_bytes == 0 {
            0.0
        } else {
            self.used_bytes as f32 * 100.0 / self.total_bytes as f32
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
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ProcessInfo {
    pub pid: u32,
    pub start_time: u64,
    pub name: String,
    pub exe: Option<String>,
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
            warnings: vec![],
        }
    }
}
impl Snapshot {
    pub fn primary_gpu(&self) -> Option<&GpuInfo> {
        self.gpus.first()
    }
    pub fn primary_disk(&self) -> Option<&DiskInfo> {
        self.disks.iter().max_by_key(|d| d.total_bytes)
    }
    pub fn primary_network(&self) -> Option<&NetworkInfo> {
        self.networks.iter().max_by(|a, b| {
            (a.download_bytes_per_sec + a.upload_bytes_per_sec)
                .total_cmp(&(b.download_bytes_per_sec + b.upload_bytes_per_sec))
        })
    }
    pub fn metric_value(&self, key: &str) -> Option<f64> {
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
            "disk.read" => disk.map(|d| d.read_bytes_per_sec),
            "disk.write" => disk.map(|d| d.write_bytes_per_sec),
            "disk.temp" => disk.and_then(|d| d.temperature_c).map(|v| v as f64),
            "disk.activity" => disk.and_then(|d| d.activity_percent).map(|v| v as f64),
            "disk.queue" => disk.and_then(|d| d.queue_length).map(|v| v as f64),
            "net.down" => net.map(|n| n.download_bytes_per_sec),
            "net.up" => net.map(|n| n.upload_bytes_per_sec),
            "battery.percent" => self.battery.percent.map(|v| v as f64),
            "battery.power" => self.battery.power_w.map(|v| v as f64),
            "fps" => self.fps.fps.map(|v| v as f64),
            "mobo.temp" => self.motherboard_temperature_c.map(|v| v as f64),
            "case.fan" => self.case_fan_rpm.map(|v| v as f64),
            _ => self.plugin_metrics.get(key).and_then(|v| v.parse().ok()),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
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
        Self {
            timestamp_unix_ms: s.timestamp_unix_ms,
            cpu_percent: s.cpu.usage_percent,
            cpu_temp_c: s.cpu.temperature_c,
            gpu_percent: s.primary_gpu().and_then(|g| g.usage_percent),
            gpu_temp_c: s.primary_gpu().and_then(|g| g.temperature_c),
            memory_percent: s.memory.usage_percent(),
            disk_read_bps: s
                .primary_disk()
                .map(|d| d.read_bytes_per_sec)
                .unwrap_or(0.0),
            disk_write_bps: s
                .primary_disk()
                .map(|d| d.write_bytes_per_sec)
                .unwrap_or(0.0),
            net_down_bps: s
                .primary_network()
                .map(|n| n.download_bytes_per_sec)
                .unwrap_or(0.0),
            net_up_bps: s
                .primary_network()
                .map(|n| n.upload_bytes_per_sec)
                .unwrap_or(0.0),
            fps: s.fps.fps,
            battery_percent: s.battery.percent,
        }
    }
}
