use crate::model::{BatteryInfo, Confidence, FpsInfo, GpuInfo, SensorReading};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub fn local_ip() -> Option<String> {
    // A UDP "connect" selects a route without sending application data.
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("8.8.8.8:80").ok()?;
    socket.local_addr().ok().map(|a| a.ip().to_string())
}

/// Convert a `SYSTEM_BATTERY_STATE.Rate` value to signed watts. The rate is
/// in milliwatts, positive while charging and negative while discharging;
/// `i32::MIN` (`0x8000_0000`) is the documented "unknown rate" sentinel and
/// must stay unavailable rather than becoming a huge negative wattage.
pub fn battery_rate_watts(rate_mw: i32) -> Option<f32> {
    if rate_mw == i32::MIN {
        None
    } else {
        Some(rate_mw as f32 / 1000.0)
    }
}

/// Battery percent from `SYSTEM_BATTERY_STATE` capacities (milliwatt-hours).
/// `u32::MAX` means unknown and a zero/absent full capacity cannot produce a
/// percentage; both stay unavailable instead of fabricating a value.
pub fn battery_percent_from_capacity(remaining_mwh: u32, max_mwh: u32) -> Option<f32> {
    if remaining_mwh == u32::MAX || max_mwh == u32::MAX || max_mwh == 0 {
        None
    } else {
        Some((remaining_mwh as f32 * 100.0 / max_mwh as f32).clamp(0.0, 100.0))
    }
}

#[cfg(windows)]
pub fn battery() -> BatteryInfo {
    use windows::Win32::System::Power::{
        CallNtPowerInformation, GetSystemPowerStatus, SYSTEM_BATTERY_STATE, SYSTEM_POWER_STATUS,
        SystemBatteryState,
    };
    let mut status = SYSTEM_POWER_STATUS::default();
    let ok = unsafe { GetSystemPowerStatus(&mut status) }.is_ok();
    if !ok {
        return BatteryInfo {
            source: "GetSystemPowerStatus".into(),
            ..Default::default()
        };
    }
    let no_battery = status.BatteryFlag & 128 != 0;
    let mut info = BatteryInfo {
        present: !no_battery,
        percent: if status.BatteryLifePercent == 255 {
            None
        } else {
            Some(status.BatteryLifePercent as f32)
        },
        charging: Some(status.BatteryFlag & 8 != 0),
        ac_online: match status.ACLineStatus {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        },
        seconds_remaining: if status.BatteryLifeTime == u32::MAX {
            None
        } else {
            Some(status.BatteryLifeTime as u64)
        },
        power_w: None,
        voltage_v: None,
        current_a: None,
        source: "GetSystemPowerStatus".into(),
    };
    if no_battery {
        return info;
    }
    // GetSystemPowerStatus has no electrical readings; SystemBatteryState
    // adds the signed charge/discharge rate (mW) plus capacities. Voltage
    // and current are still not exposed by either API and stay None.
    let mut state = SYSTEM_BATTERY_STATE::default();
    // SAFETY: state is a valid SYSTEM_BATTERY_STATE out-buffer and the
    // length matches its size; no input buffer is used for this level.
    let nt_status = unsafe {
        CallNtPowerInformation(
            SystemBatteryState,
            None,
            0,
            Some(&mut state as *mut SYSTEM_BATTERY_STATE as *mut core::ffi::c_void),
            std::mem::size_of::<SYSTEM_BATTERY_STATE>() as u32,
        )
    };
    if nt_status.0 == 0 && state.BatteryPresent != 0 {
        info.power_w = battery_rate_watts(state.Rate as i32);
        if info.percent.is_none() {
            info.percent =
                battery_percent_from_capacity(state.RemainingCapacity, state.MaxCapacity);
        }
        if info.seconds_remaining.is_none() && state.EstimatedTime != u32::MAX {
            info.seconds_remaining = Some(state.EstimatedTime as u64);
        }
        info.source = "GetSystemPowerStatus + CallNtPowerInformation(SystemBatteryState)".into();
    }
    info
}
#[cfg(not(windows))]
pub fn battery() -> BatteryInfo {
    // Linux fallback is useful for development; Windows uses the native API above.
    let base = Path::new("/sys/class/power_supply");
    if let Ok(entries) = std::fs::read_dir(base) {
        for entry in entries.flatten() {
            let path = entry.path();
            if std::fs::read_to_string(path.join("type"))
                .map(|s| s.trim() == "Battery")
                .unwrap_or(false)
            {
                let read = |name: &str| {
                    std::fs::read_to_string(path.join(name))
                        .ok()
                        .and_then(|s| s.trim().parse::<f64>().ok())
                };
                let status = std::fs::read_to_string(path.join("status")).unwrap_or_default();
                return BatteryInfo {
                    present: true,
                    percent: read("capacity").map(|v| v as f32),
                    charging: Some(status.trim() == "Charging"),
                    ac_online: Some(status.trim() != "Discharging"),
                    seconds_remaining: None,
                    power_w: read("power_now").map(|v| (v / 1_000_000.0) as f32),
                    voltage_v: read("voltage_now").map(|v| (v / 1_000_000.0) as f32),
                    current_a: read("current_now").map(|v| (v / 1_000_000.0) as f32),
                    source: "sysfs power_supply".into(),
                };
            }
        }
    }
    BatteryInfo {
        source: "unavailable".into(),
        ..Default::default()
    }
}

#[cfg(all(windows, feature = "nvml"))]
pub fn enrich_nvidia_gpus(gpus: &mut [GpuInfo]) {
    use nvml_wrapper::Nvml;
    use nvml_wrapper::enum_wrappers::device::{Clock, TemperatureSensor};
    let Ok(nvml) = Nvml::init() else { return };
    let Ok(count) = nvml.device_count() else {
        return;
    };
    for index in 0..count {
        let Ok(device) = nvml.device_by_index(index) else {
            continue;
        };
        let name = device
            .name()
            .unwrap_or_else(|_| format!("NVIDIA GPU {index}"));
        let pos = gpus
            .iter()
            .position(|g| {
                g.name.to_lowercase().contains(&name.to_lowercase())
                    || name.to_lowercase().contains(&g.name.to_lowercase())
            })
            .unwrap_or(index as usize);
        if pos >= gpus.len() {
            continue;
        }
        let gpu = &mut gpus[pos];
        if gpu.name.is_empty() || gpu.name == "GPU" {
            gpu.name = name;
        }
        gpu.vendor = Some("NVIDIA".into());
        if let Ok(v) = device.temperature(TemperatureSensor::Gpu) {
            gpu.temperature_c = Some(v as f32);
        }
        if let Ok(v) = device.power_usage() {
            gpu.power_w = Some(v as f32 / 1000.0);
        }
        if let Ok(v) = device.fan_speed(0) {
            gpu.fan_percent = Some(v as f32);
        }
        if let Ok(v) = device.fan_speed_rpm(0) {
            gpu.fan_rpm = Some(v as f32);
        }
        if let Ok(v) = device.clock_info(Clock::Graphics) {
            gpu.clock_mhz = Some(v);
        }
        if let Ok(v) = device.clock_info(Clock::Memory) {
            gpu.memory_clock_mhz = Some(v);
        }
        if let Ok(util) = device.utilization_rates() {
            gpu.usage_percent = Some(util.gpu as f32);
        }
        if let Ok(mem) = device.memory_info() {
            gpu.vram_used_bytes = Some(mem.used);
            gpu.vram_total_bytes = Some(mem.total);
        }
        gpu.source = "sysinfo/DXGI/PDH + NVML".into();
    }
}
#[cfg(not(all(windows, feature = "nvml")))]
pub fn enrich_nvidia_gpus(_gpus: &mut [GpuInfo]) {}

/// One physical disk's PDH readings: activity percent derived from
/// `\PhysicalDisk(*)\% Idle Time` (activity = 100 - idle) and the
/// `\PhysicalDisk(*)\Avg. Disk Queue Length` (average number of read/write
/// requests queued or in service over the sample interval; the averaged
/// counter is used instead of the instantaneous Current queue length, which
/// is mostly noise at UI poll rates). Either value may be `None` when its
/// counter is unavailable; values are never estimated.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DiskPdhReading {
    pub instance: String,
    pub activity_percent: Option<f32>,
    pub queue_length: Option<f32>,
}

/// Merge per-counter `(instance, value)` lists into one reading per
/// instance. Instances present in only one list keep the other value as
/// `None`.
pub fn merge_disk_pdh(
    activity: Vec<(String, f32)>,
    queue: Vec<(String, f32)>,
) -> Vec<DiskPdhReading> {
    let mut out: Vec<DiskPdhReading> = activity
        .into_iter()
        .map(|(instance, value)| DiskPdhReading {
            instance,
            activity_percent: Some(value),
            queue_length: None,
        })
        .collect();
    for (instance, value) in queue {
        if let Some(reading) = out
            .iter_mut()
            .find(|r| r.instance.eq_ignore_ascii_case(&instance))
        {
            reading.queue_length = Some(value);
        } else {
            out.push(DiskPdhReading {
                instance,
                activity_percent: None,
                queue_length: Some(value),
            });
        }
    }
    out
}

/// Disk activity and queue length from the Windows PDH PhysicalDisk
/// counters. The query is kept open between polls because both counters are
/// interval-based and need two samples; the first poll only establishes the
/// baseline and returns nothing. If one counter cannot be added the other
/// still reports. Any PDH failure degrades to an empty result so callers
/// show the metrics as unavailable instead of estimating. Non-Windows
/// builds always return an empty result.
#[derive(Default)]
pub struct DiskActivitySampler {
    #[cfg(windows)]
    query: Option<isize>,
    #[cfg(windows)]
    idle_counter: Option<isize>,
    #[cfg(windows)]
    queue_counter: Option<isize>,
    #[cfg(windows)]
    primed: bool,
}

impl DiskActivitySampler {
    /// Returns one reading per physical disk instance, e.g. instance
    /// `"0 C:"`. The `_Total` instance is excluded.
    #[cfg(windows)]
    pub fn poll(&mut self) -> Vec<DiskPdhReading> {
        use windows::Win32::System::Performance::{
            PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W,
            PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA, PdhAddEnglishCounterW,
            PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
        };
        use windows::core::{PCWSTR, PWSTR, w};

        // Read one wildcard counter as `(instance, value)` pairs, excluding
        // `_Total` and invalid/non-finite samples.
        fn read_counter(counter: PDH_HCOUNTER) -> Vec<(String, f64)> {
            let mut buffer_size: u32 = 0;
            let mut item_count: u32 = 0;
            // SAFETY: null buffer with zero size asks PDH for the required size.
            let status = unsafe {
                PdhGetFormattedCounterArrayW(
                    counter,
                    PDH_FMT_DOUBLE,
                    &mut buffer_size,
                    &mut item_count,
                    None,
                )
            };
            if status != PDH_MORE_DATA || buffer_size == 0 {
                return Vec::new();
            }
            let mut buffer = vec![0u8; buffer_size as usize];
            // SAFETY: buffer has buffer_size bytes as PDH requested; PDH writes
            // item_count PDH_FMT_COUNTERVALUE_ITEM_W entries plus name strings
            // into it.
            let status = unsafe {
                PdhGetFormattedCounterArrayW(
                    counter,
                    PDH_FMT_DOUBLE,
                    &mut buffer_size,
                    &mut item_count,
                    Some(buffer.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W),
                )
            };
            if status != 0 {
                return Vec::new();
            }
            let items = unsafe {
                std::slice::from_raw_parts(
                    buffer.as_ptr() as *const PDH_FMT_COUNTERVALUE_ITEM_W,
                    item_count as usize,
                )
            };
            let mut out = Vec::new();
            for item in items {
                let cstatus = item.FmtValue.CStatus;
                if cstatus != PDH_CSTATUS_VALID_DATA && cstatus != PDH_CSTATUS_NEW_DATA {
                    continue;
                }
                if item.szName.is_null() {
                    continue;
                }
                // SAFETY: szName points into buffer and is NUL-terminated.
                let name = unsafe { PWSTR(item.szName.0).to_string() }.unwrap_or_default();
                if name.eq_ignore_ascii_case("_Total") {
                    continue;
                }
                // SAFETY: PDH_FMT_DOUBLE was requested, so doubleValue is valid.
                let value = unsafe { item.FmtValue.Anonymous.doubleValue };
                if value.is_finite() {
                    out.push((name, value));
                }
            }
            out
        }

        if self.query.is_none() {
            let mut query = PDH_HQUERY(std::ptr::null_mut());
            // SAFETY: query is a valid out-pointer; null data source means
            // real-time data from the local machine.
            let status = unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) };
            if status != 0 || query.0.is_null() {
                return Vec::new();
            }
            // English counter names work regardless of the Windows UI
            // language; the wildcard expands to every physical disk. Each
            // counter is added independently so one failing does not lose
            // the other.
            let add = |path: PCWSTR| -> Option<isize> {
                let mut counter = PDH_HCOUNTER(std::ptr::null_mut());
                // SAFETY: query is live; counter is a valid out-pointer.
                let status = unsafe { PdhAddEnglishCounterW(query, path, 0, &mut counter) };
                if status != 0 || counter.0.is_null() {
                    None
                } else {
                    Some(counter.0 as isize)
                }
            };
            self.idle_counter = add(w!("\\PhysicalDisk(*)\\% Idle Time"));
            self.queue_counter = add(w!("\\PhysicalDisk(*)\\Avg. Disk Queue Length"));
            if self.idle_counter.is_none() && self.queue_counter.is_none() {
                // SAFETY: query came from a successful PdhOpenQueryW.
                unsafe { PdhCloseQuery(query) };
                return Vec::new();
            }
            self.query = Some(query.0 as isize);
            self.primed = false;
        }
        let query = PDH_HQUERY(self.query.unwrap() as *mut core::ffi::c_void);
        // SAFETY: query/counters are live handles owned by this sampler.
        if unsafe { PdhCollectQueryData(query) } != 0 {
            return Vec::new();
        }
        if !self.primed {
            // First sample is only a baseline for the interval calculation.
            self.primed = true;
            return Vec::new();
        }
        let activity = self
            .idle_counter
            .map(|c| read_counter(PDH_HCOUNTER(c as *mut core::ffi::c_void)))
            .unwrap_or_default()
            .into_iter()
            .map(|(name, idle)| (name, (100.0 - idle).clamp(0.0, 100.0) as f32))
            .collect();
        let queue = self
            .queue_counter
            .map(|c| read_counter(PDH_HCOUNTER(c as *mut core::ffi::c_void)))
            .unwrap_or_default()
            .into_iter()
            .map(|(name, value)| (name, value.max(0.0) as f32))
            .collect();
        merge_disk_pdh(activity, queue)
    }

    #[cfg(not(windows))]
    pub fn poll(&mut self) -> Vec<DiskPdhReading> {
        Vec::new()
    }
}

#[cfg(windows)]
impl Drop for DiskActivitySampler {
    fn drop(&mut self) {
        if let Some(query) = self.query.take() {
            // SAFETY: query came from PdhOpenQueryW and is closed once.
            unsafe {
                windows::Win32::System::Performance::PdhCloseQuery(
                    windows::Win32::System::Performance::PDH_HQUERY(
                        query as *mut core::ffi::c_void,
                    ),
                )
            };
        }
    }
}

/// Match a mount point such as `C:\` to a PhysicalDisk instance such as
/// `0 C:` or `1 D: E:` (one physical disk can host several drive letters,
/// which then share the same values). Returns `None` when the mount point
/// has no drive letter or no instance contains it.
pub fn match_physical_disk<'a>(
    mount_point: &str,
    readings: &'a [DiskPdhReading],
) -> Option<&'a DiskPdhReading> {
    let mut chars = mount_point.chars();
    let letter = chars.next()?;
    if !letter.is_ascii_alphabetic() || chars.next() != Some(':') {
        return None;
    }
    let token = format!("{}:", letter.to_ascii_uppercase());
    readings.iter().find(|reading| {
        reading
            .instance
            .split_whitespace()
            .any(|part| part.eq_ignore_ascii_case(&token))
    })
}

/// Optional external sensor bridge. HWiNFO/LibreHardwareMonitor exporters or a
/// user script can atomically write JSON: {"sensors":[{id,name,category,value,unit,source}]}.
/// This is deliberately read-only and never fabricates values when absent.
pub fn sensor_bridge(path: &str) -> Vec<SensorReading> {
    if path.trim().is_empty() {
        return Vec::new();
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    if text.len() > 4 * 1024 * 1024 {
        return Vec::new();
    }
    #[derive(serde::Deserialize)]
    struct Bridge {
        #[serde(default)]
        sensors: Vec<BridgeSensor>,
    }
    #[derive(serde::Deserialize)]
    struct BridgeSensor {
        id: String,
        name: String,
        #[serde(default = "default_category")]
        category: String,
        value: Option<f64>,
        #[serde(default)]
        unit: String,
        #[serde(default = "default_source")]
        source: String,
    }
    fn default_category() -> String {
        "external".into()
    }
    fn default_source() -> String {
        "sensor bridge".into()
    }
    let Ok(bridge) = serde_json::from_str::<Bridge>(&text) else {
        return Vec::new();
    };
    bridge
        .sensors
        .into_iter()
        .take(4096)
        .map(|s| {
            SensorReading::new(
                s.id,
                s.name,
                &s.category,
                s.value,
                &s.unit,
                &s.source,
                Confidence::Medium,
            )
        })
        .collect()
}

pub struct PresentMon {
    child: Option<Child>,
    latest: FpsInfo,
    started: Option<Instant>,
    executable: Option<PathBuf>,
}
impl Default for PresentMon {
    fn default() -> Self {
        Self {
            child: None,
            latest: FpsInfo {
                source: "PresentMon".into(),
                message: "disabled".into(),
                ..Default::default()
            },
            started: None,
            executable: None,
        }
    }
}
impl PresentMon {
    pub fn poll(&mut self, enabled: bool, configured_path: &str) -> FpsInfo {
        if !enabled {
            self.stop();
            self.latest.message = "disabled".into();
            return self.latest.clone();
        }
        if self.child.is_none() {
            self.executable = find_presentmon(configured_path);
            let Some(exe) = self.executable.clone() else {
                self.latest = FpsInfo{available:false,source:"PresentMon".into(),message:"PresentMon.exe not found; install Intel PresentMon or set its path. Administrator or Performance Log Users permission may be required.".into(),..Default::default()};
                return self.latest.clone();
            };
            // PresentMon console CSV mode. Arguments are kept conservative for
            // compatibility; stdout is parsed below on a helper thread.
            match Command::new(&exe)
                .args([
                    "--output_stdout",
                    "--terminate_after_timed",
                    "86400",
                    "--timed",
                    "1",
                ])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(mut child) => {
                    if let Some(stdout) = child.stdout.take() {
                        let shared = FPS_SHARED.clone();
                        std::thread::spawn(move || parse_presentmon(stdout, shared));
                    }
                    self.child = Some(child);
                    self.started = Some(Instant::now());
                    self.latest.message = "PresentMon starting".into();
                }
                Err(e) => {
                    self.latest.message = format!("failed to start PresentMon: {e}");
                }
            }
        }
        if let Some(child) = &mut self.child
            && let Ok(Some(status)) = child.try_wait()
        {
            self.child = None;
            self.latest.available = false;
            self.latest.message = format!(
                "PresentMon exited ({status}); check administrator/Performance Log Users permission"
            );
        }
        if let Ok(shared) = FPS_SHARED.lock()
            && shared.fps.is_some()
        {
            self.latest = shared.clone();
        }
        self.latest.clone()
    }
    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
impl Drop for PresentMon {
    fn drop(&mut self) {
        self.stop();
    }
}
static FPS_SHARED: std::sync::LazyLock<std::sync::Arc<Mutex<FpsInfo>>> =
    std::sync::LazyLock::new(|| {
        std::sync::Arc::new(Mutex::new(FpsInfo {
            source: "PresentMon".into(),
            message: "waiting for frames".into(),
            ..Default::default()
        }))
    });
fn find_presentmon(configured: &str) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if !configured.trim().is_empty() {
        candidates.push(PathBuf::from(configured));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("PresentMon.exe"));
        candidates.push(dir.join("tools").join("PresentMon.exe"));
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            candidates.push(dir.join("PresentMon.exe"));
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}
fn parse_presentmon(stdout: std::process::ChildStdout, shared: std::sync::Arc<Mutex<FpsInfo>>) {
    use std::io::{BufRead, BufReader};
    let reader = BufReader::new(stdout);
    let mut headers: Vec<String> = Vec::new();
    let mut frame_times: Vec<f32> = Vec::new();
    for line in reader.lines().map_while(Result::ok) {
        let cols: Vec<String> = line
            .split(',')
            .map(|s| s.trim().trim_matches('"').to_string())
            .collect();
        if headers.is_empty()
            && cols.iter().any(|c| {
                c.to_lowercase().contains("frametime")
                    || c.to_lowercase().contains("msbetweenpresents")
            })
        {
            headers = cols;
            continue;
        }
        if headers.is_empty() || cols.len() != headers.len() {
            continue;
        }
        let get = |names: &[&str]| {
            headers
                .iter()
                .position(|h| {
                    names
                        .iter()
                        .any(|n| h.to_lowercase().replace(' ', "") == *n)
                })
                .and_then(|i| cols.get(i))
        };
        let frame_ms = get(&[
            "msbetweenpresents",
            "frametime",
            "frame_time_ms",
            "msbetweenpresent",
        ])
        .and_then(|v| v.parse::<f32>().ok());
        if let Some(ms) = frame_ms.filter(|v| *v > 0.0 && *v < 1000.0) {
            frame_times.push(ms);
            if frame_times.len() > 240 {
                frame_times.remove(0);
            }
            let avg = frame_times.iter().sum::<f32>() / frame_times.len() as f32;
            let mut sorted = frame_times.clone();
            sorted.sort_by(|a, b| a.total_cmp(b));
            let p99 = sorted[((sorted.len() as f32 * 0.99) as usize).min(sorted.len() - 1)];
            if let Ok(mut fps) = shared.lock() {
                fps.available = true;
                fps.fps = Some(1000.0 / avg);
                fps.frame_time_ms = Some(avg);
                fps.one_percent_low = Some(1000.0 / p99);
                fps.process_name = get(&["application", "processname", "process"]).cloned();
                fps.pid = get(&["processid", "pid"]).and_then(|v| v.parse().ok());
                fps.message = "live".into();
            }
        }
    }
}

#[cfg(windows)]
pub fn set_auto_start(enabled: bool) -> Result<(), String> {
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW,
        RegOpenKeyExW, RegSetValueExW,
    };
    use windows::core::w;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut key = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            None,
            KEY_SET_VALUE,
            &mut key,
        )
    };
    if status.is_err() {
        return Err(format!("open Run key failed: {status:?}"));
    }
    let result = if enabled {
        let command = format!("\"{}\" --minimized", exe.display());
        let wide: Vec<u16> = command.encode_utf16().chain([0]).collect();
        let bytes: Vec<u8> = wide.iter().flat_map(|v| v.to_le_bytes()).collect();
        unsafe { RegSetValueExW(key, w!("ResourcesMonitor"), None, REG_SZ, Some(&bytes)) }
    } else {
        unsafe { RegDeleteValueW(key, w!("ResourcesMonitor")) }
    };
    unsafe {
        let _ = RegCloseKey(key);
    }
    // ERROR_FILE_NOT_FOUND (2) is success when disabling an absent value.
    if result.is_ok() || (!enabled && result.0 == 2) {
        Ok(())
    } else {
        Err(format!("registry update failed: {result:?}"))
    }
}
#[cfg(not(windows))]
pub fn set_auto_start(_enabled: bool) -> Result<(), String> {
    Err("auto-start is only supported on Windows".into())
}

#[cfg(windows)]
pub fn clean_memory(process_ids: &[u32]) -> Result<String, String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
    };
    let own = std::process::id();
    let mut ok = 0usize;
    let mut skipped = 0usize;
    for &pid in process_ids {
        if pid <= 4 || pid == own {
            skipped += 1;
            continue;
        }
        let handle = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA,
                false,
                pid,
            )
        };
        match handle {
            Ok(handle) => {
                if unsafe { EmptyWorkingSet(handle) }.is_ok() {
                    ok += 1;
                } else {
                    skipped += 1;
                }
                unsafe {
                    let _ = CloseHandle(handle);
                }
            }
            Err(_) => skipped += 1,
        }
    }
    Ok(format!(
        "Trimmed working sets for {ok} processes; skipped {skipped}. This moves pages to standby/pagefile and does not truly free RAM."
    ))
}
#[cfg(not(windows))]
pub fn clean_memory(_process_ids: &[u32]) -> Result<String, String> {
    Err("EmptyWorkingSet memory cleaning is only supported on Windows".into())
}

pub fn open_task_manager() -> Result<(), String> {
    #[cfg(windows)]
    {
        Command::new("taskmgr.exe")
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        Err("only supported on Windows".into())
    }
}
pub fn restart_explorer() -> Result<(), String> {
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill.exe")
            .args(["/f", "/im", "explorer.exe"])
            .status();
        Command::new("explorer.exe")
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        Err("only supported on Windows".into())
    }
}
/// Argument for `explorer.exe /select,<path>`: opens the containing folder
/// with the file itself selected. Paths containing spaces need no extra
/// quoting here because the whole argument is passed as a single argv entry.
#[cfg(any(windows, test))]
pub fn explorer_select_arg(path: &Path) -> String {
    format!("/select,{}", path.display())
}

/// Reveal a process executable in the system file manager. An empty path
/// (executable unknown, e.g. a protected system process) or a file that has
/// since been deleted is reported as an error instead of opening some
/// unrelated default folder.
pub fn open_file_location(path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err("process executable path is unavailable".into());
    }
    if !path.exists() {
        return Err(format!("file no longer exists: {}", path.display()));
    }
    #[cfg(windows)]
    {
        // explorer.exe exits with code 1 even on success, so only spawn it.
        Command::new("explorer.exe")
            .arg(explorer_select_arg(path))
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let dir = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or(path);
        Command::new("xdg-open")
            .arg(dir)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}
pub fn clean_temp() -> Result<String, String> {
    let temp = std::env::temp_dir();
    let mut files = 0u64;
    let mut bytes = 0u64;
    fn walk(dir: &Path, files: &mut u64, bytes: &mut u64, depth: usize) {
        if depth > 4 {
            return;
        }
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, files, bytes, depth + 1);
                    let _ = std::fs::remove_dir(&path);
                } else if let Ok(meta) = entry.metadata()
                    && std::fs::remove_file(&path).is_ok()
                {
                    *files += 1;
                    *bytes += meta.len();
                }
            }
        }
    }
    walk(&temp, &mut files, &mut bytes, 0);
    Ok(format!(
        "Removed {files} temporary files ({}) from {}",
        crate::util::format_bytes(bytes),
        temp.display()
    ))
}
#[cfg(windows)]
pub fn set_prevent_sleep(enabled: bool) {
    use windows::Win32::System::Power::{
        ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
    };
    let flags = if enabled {
        ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    unsafe {
        let _ = SetThreadExecutionState(flags);
    }
}
#[cfg(not(windows))]
pub fn set_prevent_sleep(_enabled: bool) {}
pub fn turn_off_display() -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{
            HWND_BROADCAST, SC_MONITORPOWER, SendMessageW, WM_SYSCOMMAND,
        };
        unsafe {
            let _ = SendMessageW(
                HWND_BROADCAST,
                WM_SYSCOMMAND,
                Some(WPARAM(SC_MONITORPOWER as usize)),
                Some(LPARAM(2)),
            );
        }
        let _ = HWND::default();
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Err("only supported on Windows".into())
    }
}
pub fn schedule_shutdown(minutes: u64) -> Result<(), String> {
    #[cfg(windows)]
    {
        Command::new("shutdown.exe")
            .args(["/s", "/t", &(minutes * 60).to_string()])
            .status()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        let _ = minutes;
        Err("only supported on Windows".into())
    }
}
pub fn cancel_shutdown() -> Result<(), String> {
    #[cfg(windows)]
    {
        Command::new("shutdown.exe")
            .arg("/a")
            .status()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        Err("only supported on Windows".into())
    }
}
pub fn check_update(current_version: &str) -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(8)))
        .build()
        .into();
    let mut response = agent
        .get("https://api.github.com/repos/S842155114/ResourcesMonitor/releases/latest")
        .header("User-Agent", "ResourcesMonitor")
        .call()
        .map_err(|e| e.to_string())?;
    let value: serde_json::Value = response.body_mut().read_json().map_err(|e| e.to_string())?;
    let tag = value
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    let url = value
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or("https://github.com/S842155114/ResourcesMonitor/releases");
    if tag.trim_start_matches('v') == current_version {
        Ok(format!("Already up to date ({current_version})."))
    } else {
        Ok(format!(
            "Latest release: {tag} (current {current_version})\n{url}"
        ))
    }
}

#[cfg(windows)]
pub fn acquire_single_instance() -> bool {
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::core::w;
    match unsafe { CreateMutexW(None, false, w!("Local\\ResourcesMonitor.SingleInstance")) } {
        Ok(_handle) => {
            // HANDLE is Copy and has no Drop impl; deliberately never close it,
            // so the named mutex lives for the whole process lifetime.
            unsafe { GetLastError() != ERROR_ALREADY_EXISTS }
        }
        Err(_) => true,
    }
}
#[cfg(not(windows))]
pub fn acquire_single_instance() -> bool {
    true
}

/// Whether the app's own window is currently shown (not hidden to tray,
/// not minimized). Queried from the collector thread because egui runs no
/// UI pass while a window is minimized/occluded, so UI-side state alone
/// cannot observe those transitions. `None` when unknown (no handle yet,
/// or non-Windows), in which case callers fall back to UI-tracked state.
#[cfg(windows)]
pub fn window_is_visible(hwnd: isize) -> Option<bool> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible};
    if hwnd == 0 {
        return None;
    }
    let hwnd = HWND(hwnd as *mut core::ffi::c_void);
    // SAFETY: IsWindowVisible/IsIconic accept any handle value and simply
    // report false for a stale/invalid one; the handle is only read.
    Some(unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() })
}
#[cfg(not(windows))]
pub fn window_is_visible(_hwnd: isize) -> Option<bool> {
    None
}

#[cfg(test)]
mod battery_tests {
    use super::{battery_percent_from_capacity, battery_rate_watts};

    #[test]
    fn rate_converts_signed_milliwatts() {
        assert_eq!(battery_rate_watts(12_500), Some(12.5));
        assert_eq!(battery_rate_watts(-8_250), Some(-8.25));
        assert_eq!(battery_rate_watts(0), Some(0.0));
    }

    #[test]
    fn unknown_rate_sentinel_is_unavailable() {
        assert_eq!(battery_rate_watts(i32::MIN), None);
    }

    #[test]
    fn percent_from_capacity() {
        assert_eq!(battery_percent_from_capacity(25_000, 50_000), Some(50.0));
        // Remaining above the reported max (calibration drift) clamps.
        assert_eq!(battery_percent_from_capacity(55_000, 50_000), Some(100.0));
        assert_eq!(battery_percent_from_capacity(u32::MAX, 50_000), None);
        assert_eq!(battery_percent_from_capacity(25_000, u32::MAX), None);
        assert_eq!(battery_percent_from_capacity(25_000, 0), None);
    }
}

#[cfg(test)]
mod disk_activity_tests {
    use super::{DiskPdhReading, match_physical_disk, merge_disk_pdh};

    fn readings() -> Vec<DiskPdhReading> {
        vec![
            DiskPdhReading {
                instance: "0 C:".to_string(),
                activity_percent: Some(42.0),
                queue_length: Some(1.5),
            },
            DiskPdhReading {
                instance: "1 D: E:".to_string(),
                activity_percent: Some(7.5),
                queue_length: None,
            },
        ]
    }

    #[test]
    fn matches_drive_letter() {
        let data = readings();
        let c = match_physical_disk("C:\\", &data).unwrap();
        assert_eq!(c.activity_percent, Some(42.0));
        assert_eq!(c.queue_length, Some(1.5));
        assert_eq!(
            match_physical_disk("e:\\", &data).map(|v| v.activity_percent),
            Some(Some(7.5))
        );
    }

    #[test]
    fn no_match_is_none() {
        let data = readings();
        assert!(match_physical_disk("F:\\", &data).is_none());
        assert!(match_physical_disk("/", &data).is_none());
        assert!(match_physical_disk("", &data).is_none());
    }

    #[test]
    fn merge_combines_counters_by_instance() {
        let merged = merge_disk_pdh(
            vec![("0 C:".to_string(), 42.0), ("1 D:".to_string(), 7.5)],
            vec![("0 c:".to_string(), 1.5), ("2 F:".to_string(), 0.25)],
        );
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].activity_percent, Some(42.0));
        assert_eq!(merged[0].queue_length, Some(1.5));
        // Activity-only and queue-only instances keep the other side None.
        assert_eq!(merged[1].queue_length, None);
        assert_eq!(merged[2].activity_percent, None);
        assert_eq!(merged[2].queue_length, Some(0.25));
    }
}

#[cfg(test)]
mod open_file_location_tests {
    use super::{explorer_select_arg, open_file_location};
    use std::path::Path;

    #[test]
    fn select_arg_keeps_spaces_in_one_argument() {
        assert_eq!(
            explorer_select_arg(Path::new(r"C:\Program Files\App\app.exe")),
            r"/select,C:\Program Files\App\app.exe"
        );
    }

    #[test]
    fn empty_and_missing_paths_are_errors() {
        assert!(open_file_location(Path::new("")).is_err());
        assert!(open_file_location(Path::new("/definitely/not/here/app.exe")).is_err());
    }
}
