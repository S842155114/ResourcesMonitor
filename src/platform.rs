use crate::model::{BatteryInfo, Confidence, FpsInfo, GpuInfo, ProcessPriority, SensorReading};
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

/// System-wide process/thread/handle totals plus the commit charge.
/// Every field is optional: a platform that cannot report a value
/// leaves it `None` (unavailable) instead of estimating it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SystemCounts {
    pub process_count: Option<u32>,
    pub thread_count: Option<u32>,
    pub handle_count: Option<u32>,
    pub committed_bytes: Option<u64>,
    pub commit_limit_bytes: Option<u64>,
    pub source: &'static str,
}

/// Normalize raw `PERFORMANCE_INFORMATION` values. Commit figures are
/// in pages, so they are scaled by the reported page size; a zero page
/// size or an overflowing product stays unavailable. Zero counts are
/// not plausible on a running system and also stay unavailable.
pub fn system_counts_from_raw(
    process_count: u32,
    thread_count: u32,
    handle_count: u32,
    commit_total_pages: usize,
    commit_limit_pages: usize,
    page_size: usize,
) -> SystemCounts {
    let pages_to_bytes = |pages: usize| -> Option<u64> {
        if pages == 0 || page_size == 0 {
            None
        } else {
            (pages as u64).checked_mul(page_size as u64)
        }
    };
    let count = |value: u32| (value > 0).then_some(value);
    SystemCounts {
        process_count: count(process_count),
        thread_count: count(thread_count),
        handle_count: count(handle_count),
        committed_bytes: pages_to_bytes(commit_total_pages),
        commit_limit_bytes: pages_to_bytes(commit_limit_pages),
        source: "GetPerformanceInfo",
    }
}

/// Total thread count from `/proc/loadavg`: the fourth field is
/// `running/total` scheduling entities.
pub fn parse_loadavg_thread_count(loadavg: &str) -> Option<u32> {
    let field = loadavg.split_whitespace().nth(3)?;
    let total: u32 = field.split('/').nth(1)?.parse().ok()?;
    (total > 0).then_some(total)
}

/// Allocated file handles from `/proc/sys/fs/file-nr` (first field).
/// This counts open file descriptions system-wide, which is the Linux
/// analogue of — not identical to — the Windows handle total; the
/// source label says so.
pub fn parse_file_nr_handle_count(file_nr: &str) -> Option<u32> {
    let allocated: u64 = file_nr.split_whitespace().next()?.parse().ok()?;
    u32::try_from(allocated).ok().filter(|v| *v > 0)
}

/// `(Committed_AS, CommitLimit)` from `/proc/meminfo`, converted from
/// kibibytes to bytes. Either value may be missing independently.
pub fn parse_meminfo_commit(meminfo: &str) -> (Option<u64>, Option<u64>) {
    let mut committed = None;
    let mut limit = None;
    for line in meminfo.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let target = match key {
            "Committed_AS" => &mut committed,
            "CommitLimit" => &mut limit,
            _ => continue,
        };
        if let Some(kib) = rest
            .split_whitespace()
            .next()
            .and_then(|v| v.parse::<u64>().ok())
        {
            *target = kib.checked_mul(1024).filter(|v| *v > 0);
        }
    }
    (committed, limit)
}

#[cfg(windows)]
pub fn system_counts() -> SystemCounts {
    use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
    let mut info = PERFORMANCE_INFORMATION {
        cb: std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32,
        ..Default::default()
    };
    // SAFETY: `info` is a correctly sized, initialized struct and the
    // size argument matches it; the call only writes into `info`.
    let ok = unsafe { GetPerformanceInfo(&mut info, info.cb) }.is_ok();
    if !ok {
        return SystemCounts {
            source: "GetPerformanceInfo (unavailable)",
            ..Default::default()
        };
    }
    system_counts_from_raw(
        info.ProcessCount,
        info.ThreadCount,
        info.HandleCount,
        info.CommitTotal,
        info.CommitLimit,
        info.PageSize,
    )
}

#[cfg(target_os = "linux")]
pub fn system_counts() -> SystemCounts {
    let read = |path: &str| std::fs::read_to_string(path).unwrap_or_default();
    let (committed_bytes, commit_limit_bytes) = parse_meminfo_commit(&read("/proc/meminfo"));
    SystemCounts {
        // The process total comes from the collector's sysinfo list;
        // procfs has no single authoritative counter for it.
        process_count: None,
        thread_count: parse_loadavg_thread_count(&read("/proc/loadavg")),
        handle_count: parse_file_nr_handle_count(&read("/proc/sys/fs/file-nr")),
        committed_bytes,
        commit_limit_bytes,
        source: "procfs (loadavg/file-nr/meminfo)",
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn system_counts() -> SystemCounts {
    SystemCounts {
        source: "unavailable on this platform",
        ..Default::default()
    }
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

/// Battery health derived from designed/full-charged capacities.
/// Capacities are only exposed as mWh when the source actually reports
/// milliwatt-hours; relative or charge-based (mAh) capacities still yield a
/// valid health ratio but must not be mislabeled.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BatteryHealth {
    pub health_percent: Option<f32>,
    pub designed_capacity_mwh: Option<u32>,
    pub full_charged_capacity_mwh: Option<u32>,
    pub cycle_count: Option<u32>,
}

impl BatteryHealth {
    pub fn is_empty(&self) -> bool {
        self.health_percent.is_none()
            && self.designed_capacity_mwh.is_none()
            && self.full_charged_capacity_mwh.is_none()
            && self.cycle_count.is_none()
    }
}

/// Normalize raw battery health values. Zero and `u32::MAX`
/// (`BATTERY_UNKNOWN_CAPACITY`) mean "not reported" and stay unavailable.
/// A cycle count of zero is likewise treated as unreported: many drivers
/// return 0 when they do not track cycles, and showing "0 cycles" on a worn
/// battery would be misleading. Health above 100% (full capacity exceeding
/// the design rating on a new battery) is kept as reported.
pub fn battery_health_from_raw(
    designed_capacity: u32,
    full_charged_capacity: u32,
    cycle_count: u32,
    capacities_are_mwh: bool,
) -> BatteryHealth {
    let valid = |v: u32| v != 0 && v != u32::MAX;
    BatteryHealth {
        health_percent: if valid(designed_capacity) && valid(full_charged_capacity) {
            Some(full_charged_capacity as f32 * 100.0 / designed_capacity as f32)
        } else {
            None
        },
        designed_capacity_mwh: if capacities_are_mwh && valid(designed_capacity) {
            Some(designed_capacity)
        } else {
            None
        },
        full_charged_capacity_mwh: if capacities_are_mwh && valid(full_charged_capacity) {
            Some(full_charged_capacity)
        } else {
            None
        },
        cycle_count: if valid(cycle_count) {
            Some(cycle_count)
        } else {
            None
        },
    }
}

/// Live electrical readings from `BATTERY_STATUS`
/// (`IOCTL_BATTERY_QUERY_STATUS`). Current is not reported directly; it is
/// derived as rate ÷ voltage, so it is only present when both inputs are.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BatteryElectrical {
    pub voltage_v: Option<f32>,
    pub current_a: Option<f32>,
    pub power_w: Option<f32>,
}

impl BatteryElectrical {
    pub fn is_empty(&self) -> bool {
        self.voltage_v.is_none() && self.current_a.is_none() && self.power_w.is_none()
    }
}

/// Normalize raw `BATTERY_STATUS` values. Voltage is millivolts, with zero
/// and `u32::MAX` (`BATTERY_UNKNOWN_VOLTAGE`) meaning "not reported". Rate
/// is signed milliwatts (positive charging, negative discharging) only when
/// the driver reports absolute capacity; with relative capacity it is in
/// units per hour, so neither power nor the derived current
/// (mW ÷ mV = A) may be computed from it. `i32::MIN`
/// (`BATTERY_UNKNOWN_RATE`) likewise stays unavailable.
pub fn battery_electrical_from_raw(
    voltage_mv: u32,
    rate: i32,
    rate_is_milliwatts: bool,
) -> BatteryElectrical {
    let voltage_v = if voltage_mv == 0 || voltage_mv == u32::MAX {
        None
    } else {
        Some(voltage_mv as f32 / 1000.0)
    };
    let power_w = if rate_is_milliwatts {
        battery_rate_watts(rate)
    } else {
        None
    };
    BatteryElectrical {
        voltage_v,
        current_a: match (power_w, voltage_v) {
            (Some(watts), Some(volts)) => Some(watts / volts),
            _ => None,
        },
        power_w,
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
        health_percent: None,
        designed_capacity_mwh: None,
        full_charged_capacity_mwh: None,
        cycle_count: None,
        source: "GetSystemPowerStatus".into(),
    };
    if no_battery {
        return info;
    }
    // GetSystemPowerStatus has no electrical readings; SystemBatteryState
    // adds the signed charge/discharge rate (mW) plus capacities. Voltage
    // and current come from the battery device status IOCTL below.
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
    // Designed/full-charged capacity and cycle count only come from the
    // battery device IOCTL; neither power-status API exposes them.
    let health = battery_health_cached();
    if !health.is_empty() {
        info.health_percent = health.health_percent;
        info.designed_capacity_mwh = health.designed_capacity_mwh;
        info.full_charged_capacity_mwh = health.full_charged_capacity_mwh;
        info.cycle_count = health.cycle_count;
        info.source.push_str(" + IOCTL_BATTERY_QUERY_INFORMATION");
    }
    // Voltage (and current, derived as rate ÷ voltage) only come from
    // IOCTL_BATTERY_QUERY_STATUS; its rate also backfills power when
    // SystemBatteryState reported the unknown-rate sentinel.
    let electrical = query_battery_electrical();
    if !electrical.is_empty() {
        info.voltage_v = electrical.voltage_v;
        info.current_a = electrical.current_a;
        if info.power_w.is_none() {
            info.power_w = electrical.power_w;
        }
        info.source.push_str(" + IOCTL_BATTERY_QUERY_STATUS");
    }
    info
}

/// Health values change slowly, while enumerating battery devices every
/// collection tick would be wasteful; cache the IOCTL result for 5 minutes.
#[cfg(windows)]
fn battery_health_cached() -> BatteryHealth {
    static CACHE: Mutex<Option<(Instant, BatteryHealth)>> = Mutex::new(None);
    if let Ok(cache) = CACHE.lock()
        && let Some((at, health)) = *cache
        && at.elapsed() < Duration::from_secs(300)
    {
        return health;
    }
    let health = query_battery_health().unwrap_or_default();
    if let Ok(mut cache) = CACHE.lock() {
        *cache = Some((Instant::now(), health));
    }
    health
}

/// Enumerate present battery device interface paths (NUL-terminated wide
/// strings). Enumeration is comparatively expensive, so callers cache:
/// health for minutes, the electrical query caches the working path.
#[cfg(windows)]
fn battery_device_paths() -> Vec<Vec<u16>> {
    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, GUID_DEVCLASS_BATTERY, SP_DEVICE_INTERFACE_DATA,
        SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList,
        SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
    };
    use windows::core::PCWSTR;

    // SAFETY: GUID_DEVCLASS_BATTERY is a valid class GUID; the returned set
    // is destroyed on every path below.
    let Ok(dev_info) = (unsafe {
        SetupDiGetClassDevsW(
            Some(&GUID_DEVCLASS_BATTERY),
            PCWSTR::null(),
            None,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    }) else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for index in 0..16u32 {
        let mut interface_data = SP_DEVICE_INTERFACE_DATA {
            cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: dev_info is a live device info set and interface_data is a
        // valid out-buffer with cbSize set.
        if unsafe {
            SetupDiEnumDeviceInterfaces(
                dev_info,
                None,
                &GUID_DEVCLASS_BATTERY,
                index,
                &mut interface_data,
            )
        }
        .is_err()
        {
            break;
        }
        let mut required = 0u32;
        // SAFETY: probing call with no detail buffer; required receives the
        // needed size. The error return is expected here.
        let _ = unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                dev_info,
                &interface_data,
                None,
                0,
                Some(&mut required),
                None,
            )
        };
        if required == 0 {
            continue;
        }
        let mut buffer = vec![0u8; required as usize];
        let detail = buffer.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
        // SAFETY: buffer holds `required` bytes as probed; cbSize must be the
        // fixed struct size per the API contract, and the device path is
        // copied out while buffer is alive.
        unsafe {
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
        }
        if unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                dev_info,
                &interface_data,
                Some(detail),
                required,
                None,
                None,
            )
        }
        .is_err()
        {
            continue;
        }
        // SAFETY: DevicePath is a NUL-terminated wide string inside buffer;
        // copy it (including the terminator) before buffer is dropped.
        let mut path = Vec::new();
        let mut ptr = unsafe { (*detail).DevicePath.as_ptr() };
        for _ in 0..1024 {
            let unit = unsafe { *ptr };
            path.push(unit);
            if unit == 0 {
                break;
            }
            ptr = unsafe { ptr.add(1) };
        }
        if path.last() == Some(&0) && path.len() > 1 {
            paths.push(path);
        }
    }
    // SAFETY: dev_info came from SetupDiGetClassDevsW and is destroyed once.
    let _ = unsafe { SetupDiDestroyDeviceInfoList(dev_info) };
    paths
}

/// Query the first battery device that reports health data via
/// `IOCTL_BATTERY_QUERY_INFORMATION` (`BatteryInformation` level).
/// Any failure (no device, access denied, unsupported driver) degrades to
/// `None` so health simply stays unavailable.
#[cfg(windows)]
fn query_battery_health() -> Option<BatteryHealth> {
    for path in battery_device_paths() {
        if let Some(health) = query_battery_device(windows::core::PCWSTR(path.as_ptr()))
            && !health.is_empty()
        {
            return Some(health);
        }
    }
    None
}

/// Open one battery device. Some drivers require write access for the
/// queries; fall back to read-only so they still work where write is denied.
#[cfg(windows)]
fn open_battery_device(path: windows::core::PCWSTR) -> Option<windows::Win32::Foundation::HANDLE> {
    use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };

    let open = |access: u32| {
        // SAFETY: path is a valid NUL-terminated device path from SetupDi.
        unsafe {
            CreateFileW(
                path,
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .ok()
    };
    open(GENERIC_READ.0 | GENERIC_WRITE.0).or_else(|| open(GENERIC_READ.0))
}

/// Read the current battery tag, required by every other battery IOCTL.
/// A zero tag means no battery is installed in the device.
#[cfg(windows)]
fn battery_device_tag(handle: windows::Win32::Foundation::HANDLE) -> Option<u32> {
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Power::IOCTL_BATTERY_QUERY_TAG;

    let wait_ms = 0u32;
    let mut tag = 0u32;
    let mut returned = 0u32;
    // SAFETY: handle is an open battery device; in/out buffers match the
    // documented ULONG shapes for IOCTL_BATTERY_QUERY_TAG.
    unsafe {
        DeviceIoControl(
            handle,
            IOCTL_BATTERY_QUERY_TAG,
            Some(&wait_ms as *const u32 as *const core::ffi::c_void),
            std::mem::size_of::<u32>() as u32,
            Some(&mut tag as *mut u32 as *mut core::ffi::c_void),
            std::mem::size_of::<u32>() as u32,
            Some(&mut returned),
            None,
        )
    }
    .ok()?;
    (tag != 0).then_some(tag)
}

/// Read `BATTERY_INFORMATION` for an open device with a known tag.
#[cfg(windows)]
fn query_battery_information(
    handle: windows::Win32::Foundation::HANDLE,
    tag: u32,
) -> Option<windows::Win32::System::Power::BATTERY_INFORMATION> {
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Power::{
        BATTERY_INFORMATION, BATTERY_QUERY_INFORMATION, BatteryInformation,
        IOCTL_BATTERY_QUERY_INFORMATION,
    };

    let query = BATTERY_QUERY_INFORMATION {
        BatteryTag: tag,
        InformationLevel: BatteryInformation,
        AtRate: 0,
    };
    let mut info = BATTERY_INFORMATION::default();
    let mut returned = 0u32;
    // SAFETY: query/info are valid BATTERY_QUERY_INFORMATION /
    // BATTERY_INFORMATION buffers with matching sizes.
    unsafe {
        DeviceIoControl(
            handle,
            IOCTL_BATTERY_QUERY_INFORMATION,
            Some(&query as *const BATTERY_QUERY_INFORMATION as *const core::ffi::c_void),
            std::mem::size_of::<BATTERY_QUERY_INFORMATION>() as u32,
            Some(&mut info as *mut BATTERY_INFORMATION as *mut core::ffi::c_void),
            std::mem::size_of::<BATTERY_INFORMATION>() as u32,
            Some(&mut returned),
            None,
        )
    }
    .ok()?;
    Some(info)
}

/// Open one battery device and read its health from `BATTERY_INFORMATION`.
#[cfg(windows)]
fn query_battery_device(path: windows::core::PCWSTR) -> Option<BatteryHealth> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Power::BATTERY_CAPACITY_RELATIVE;

    let handle = open_battery_device(path)?;
    let health = (|| {
        let tag = battery_device_tag(handle)?;
        let info = query_battery_information(handle, tag)?;
        Some(battery_health_from_raw(
            info.DesignedCapacity,
            info.FullChargedCapacity,
            info.CycleCount,
            info.Capabilities & BATTERY_CAPACITY_RELATIVE == 0,
        ))
    })();
    // SAFETY: handle came from a successful CreateFileW and is closed once.
    let _ = unsafe { CloseHandle(handle) };
    health
}

/// Live voltage/current via `IOCTL_BATTERY_QUERY_STATUS`. Unlike health,
/// these change every tick, so the working device path is cached and only
/// re-enumerated when querying it fails (battery removed/swapped, driver
/// reset). Any failure degrades to empty: voltage/current stay unavailable.
#[cfg(windows)]
fn query_battery_electrical() -> BatteryElectrical {
    static PATH_CACHE: Mutex<Option<Vec<u16>>> = Mutex::new(None);
    let cached = PATH_CACHE.lock().ok().and_then(|cache| cache.clone());
    if let Some(path) = &cached
        && let Some(electrical) =
            query_battery_electrical_device(windows::core::PCWSTR(path.as_ptr()))
    {
        return electrical;
    }
    if cached.is_some()
        && let Ok(mut cache) = PATH_CACHE.lock()
    {
        *cache = None;
    }
    for path in battery_device_paths() {
        if let Some(electrical) =
            query_battery_electrical_device(windows::core::PCWSTR(path.as_ptr()))
        {
            if let Ok(mut cache) = PATH_CACHE.lock() {
                *cache = Some(path);
            }
            return electrical;
        }
    }
    BatteryElectrical::default()
}

/// Open one battery device and read its `BATTERY_STATUS`. `Some` means the
/// status IOCTL succeeded (values may still be individually unavailable);
/// the capabilities query only decides whether Rate is milliwatts, so its
/// failure keeps voltage and drops current/power instead of failing all.
#[cfg(windows)]
fn query_battery_electrical_device(path: windows::core::PCWSTR) -> Option<BatteryElectrical> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Power::{
        BATTERY_CAPACITY_RELATIVE, BATTERY_STATUS, BATTERY_WAIT_STATUS, IOCTL_BATTERY_QUERY_STATUS,
    };

    let handle = open_battery_device(path)?;
    let electrical = (|| {
        let tag = battery_device_tag(handle)?;
        let rate_is_milliwatts = query_battery_information(handle, tag)
            .is_some_and(|info| info.Capabilities & BATTERY_CAPACITY_RELATIVE == 0);
        // Timeout 0 returns the current status immediately.
        let wait = BATTERY_WAIT_STATUS {
            BatteryTag: tag,
            ..Default::default()
        };
        let mut status = BATTERY_STATUS::default();
        let mut returned = 0u32;
        // SAFETY: wait/status are valid BATTERY_WAIT_STATUS / BATTERY_STATUS
        // buffers with matching sizes.
        unsafe {
            DeviceIoControl(
                handle,
                IOCTL_BATTERY_QUERY_STATUS,
                Some(&wait as *const BATTERY_WAIT_STATUS as *const core::ffi::c_void),
                std::mem::size_of::<BATTERY_WAIT_STATUS>() as u32,
                Some(&mut status as *mut BATTERY_STATUS as *mut core::ffi::c_void),
                std::mem::size_of::<BATTERY_STATUS>() as u32,
                Some(&mut returned),
                None,
            )
        }
        .ok()?;
        Some(battery_electrical_from_raw(
            status.Voltage,
            status.Rate,
            rate_is_milliwatts,
        ))
    })();
    // SAFETY: handle came from a successful CreateFileW and is closed once.
    let _ = unsafe { CloseHandle(handle) };
    electrical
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
                let read_u32 = |name: &str| {
                    std::fs::read_to_string(path.join(name))
                        .ok()
                        .and_then(|s| s.trim().parse::<u64>().ok())
                        .and_then(|v| u32::try_from(v).ok())
                        .unwrap_or(0)
                };
                // energy_* is µWh (convert to mWh); charge_* is µAh, where
                // only the health ratio is meaningful, not an mWh label.
                let health = if read_u32("energy_full_design") > 0 {
                    battery_health_from_raw(
                        read_u32("energy_full_design") / 1000,
                        read_u32("energy_full") / 1000,
                        read_u32("cycle_count"),
                        true,
                    )
                } else {
                    battery_health_from_raw(
                        read_u32("charge_full_design"),
                        read_u32("charge_full"),
                        read_u32("cycle_count"),
                        false,
                    )
                };
                return BatteryInfo {
                    present: true,
                    percent: read("capacity").map(|v| v as f32),
                    charging: Some(status.trim() == "Charging"),
                    ac_online: Some(status.trim() != "Discharging"),
                    seconds_remaining: None,
                    power_w: read("power_now").map(|v| (v / 1_000_000.0) as f32),
                    voltage_v: read("voltage_now").map(|v| (v / 1_000_000.0) as f32),
                    current_a: read("current_now").map(|v| (v / 1_000_000.0) as f32),
                    health_percent: health.health_percent,
                    designed_capacity_mwh: health.designed_capacity_mwh,
                    full_charged_capacity_mwh: health.full_charged_capacity_mwh,
                    cycle_count: health.cycle_count,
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
/// Largest sensor-bridge file accepted, in bytes.
const SENSOR_BRIDGE_MAX_BYTES: u64 = 4 * 1024 * 1024;

/// A path the user typed or pasted into Settings. Explorer's
/// "Copy as path" wraps the result in double quotes
/// (`"C:\tools\PresentMon.exe"`), and a paste can carry stray
/// surrounding whitespace; both used to name a file that does not
/// exist, so the bridge silently read nothing and PresentMon was
/// "not found" with no hint the path itself was the problem.
/// Double quotes cannot appear in a Windows file name, so a
/// surrounding pair is never part of the real path. Cleaning at
/// use time (not in the settings text box) keeps what the user
/// sees exactly what they pasted.
fn configured_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .map(str::trim)
        .unwrap_or(trimmed);
    if unquoted.is_empty() {
        None
    } else {
        Some(PathBuf::from(unquoted))
    }
}

pub fn sensor_bridge(path: &str) -> Vec<SensorReading> {
    let Some(path) = configured_path(path) else {
        return Vec::new();
    };
    // The bridge is re-read on every sample, and the path is user
    // configuration: pointing it at a huge file (a growing exporter
    // log, the wrong file entirely) must not load that file into
    // memory once per sample. The previous code read the whole file
    // with `read_to_string` and only then compared its length to the
    // cap, so the "size capped" guarantee bounded nothing — the
    // allocation had already happened. Read at most cap + 1 bytes:
    // one byte past the cap proves the file is oversized without
    // ever holding more than the cap in memory.
    let Ok(file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let mut bytes = Vec::new();
    use std::io::Read;
    if file
        .take(SENSOR_BRIDGE_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() as u64 > SENSOR_BRIDGE_MAX_BYTES
    {
        return Vec::new();
    }
    let Ok(text) = String::from_utf8(bytes) else {
        return Vec::new();
    };
    parse_bridge_sensors(&text)
}

/// Parse the bridge document entry by entry. The bridge is written
/// by an external exporter script (HWiNFO/LibreHardwareMonitor
/// shims, PowerShell), and entries routinely arrive imperfect: one
/// sensor missing its `name`, a value quoted as a string
/// (`"52.5"` — PowerShell's JSON writer does this for some types),
/// a placeholder object where a number belongs. Deserializing the
/// whole document at once made any single such entry fail the
/// entire parse, so every bridge-only metric (CPU temperature and
/// power, fans, motherboard) silently went unavailable because of
/// one unrelated sensor. Now a malformed entry is skipped, a
/// missing id/name falls back to the other, and a numeric string
/// is read as the number it names; the rest still land. A sensor
/// with no usable value is reported unavailable, not medium
/// confidence in nothing.
fn parse_bridge_sensors(text: &str) -> Vec<SensorReading> {
    #[derive(serde::Deserialize)]
    struct BridgeSensor {
        #[serde(default)]
        id: String,
        #[serde(default)]
        name: String,
        #[serde(default = "default_category")]
        category: String,
        #[serde(default, deserialize_with = "bridge_value")]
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
    fn bridge_value<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = Option::<serde_json::Value>::deserialize(deserializer)?;
        Ok(match value {
            Some(serde_json::Value::Number(n)) => n.as_f64(),
            Some(serde_json::Value::String(s)) => s.trim().parse::<f64>().ok(),
            _ => None,
        }
        .filter(|v| v.is_finite()))
    }
    use serde::Deserialize;
    let Some(document) = crate::util::parse_json_value(text) else {
        return Vec::new();
    };
    let Some(entries) = document.get("sensors").and_then(|s| s.as_array()) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| BridgeSensor::deserialize(entry).ok())
        .filter_map(|s| {
            let id = s.id.trim();
            let name = s.name.trim();
            if id.is_empty() && name.is_empty() {
                return None;
            }
            let confidence = if s.value.is_some() {
                Confidence::Medium
            } else {
                Confidence::Unavailable
            };
            Some(SensorReading::new(
                if id.is_empty() { name } else { id },
                if name.is_empty() { id } else { name },
                &s.category,
                s.value,
                &s.unit,
                &s.source,
                confidence,
            ))
        })
        .take(4096)
        .collect()
}

/// How long a captured FPS value may be shown after the last frame
/// line arrived. The parser thread updates continuously while frames
/// flow, so a value older than this means the game stopped presenting
/// (closed, minimized, paused) — showing it as live would fabricate
/// data, so it degrades to unavailable instead.
const FPS_STALE_AFTER: Duration = Duration::from_secs(5);
/// Minimum gap before respawning PresentMon after it exits or fails to
/// start. Without it, a permission failure (the common case) respawned
/// the process on every sample, forever.
const PRESENTMON_RETRY_AFTER: Duration = Duration::from_secs(30);

fn fps_is_fresh(updated_at: Option<Instant>, now: Instant) -> bool {
    updated_at.is_some_and(|t| now.saturating_duration_since(t) <= FPS_STALE_AFTER)
}

fn presentmon_may_retry(retry_at: Option<Instant>, now: Instant) -> bool {
    retry_at.is_none_or(|t| now >= t)
}

fn fps_unavailable(message: impl Into<String>) -> FpsInfo {
    FpsInfo {
        available: false,
        source: "PresentMon".into(),
        message: message.into(),
        ..Default::default()
    }
}

/// Latest parsed FPS plus when the parser last saw a frame. The
/// timestamp is what lets `poll` tell live capture from a leftover
/// value; previously the bare `FpsInfo` was never cleared, so after
/// PresentMon exited (or FPS was disabled) the last value kept being
/// reported as live in the panel, history, metrics and Prometheus.
struct SharedFps {
    info: FpsInfo,
    updated_at: Option<Instant>,
}

fn clear_shared_fps(message: &str) {
    if let Ok(mut shared) = FPS_SHARED.lock() {
        shared.info = fps_unavailable(message);
        shared.updated_at = None;
    }
}

pub struct PresentMon {
    child: Option<Child>,
    latest: FpsInfo,
    retry_at: Option<Instant>,
    executable: Option<PathBuf>,
}
impl Default for PresentMon {
    fn default() -> Self {
        Self {
            child: None,
            latest: fps_unavailable("disabled"),
            retry_at: None,
            executable: None,
        }
    }
}
impl PresentMon {
    pub fn poll(&mut self, enabled: bool, configured_path: &str) -> FpsInfo {
        if !enabled {
            self.stop();
            self.retry_at = None;
            self.latest = fps_unavailable("disabled");
            return self.latest.clone();
        }
        if let Some(child) = &mut self.child
            && let Ok(Some(status)) = child.try_wait()
        {
            self.child = None;
            self.retry_at = Some(Instant::now() + PRESENTMON_RETRY_AFTER);
            let message = format!(
                "PresentMon exited ({status}); check administrator/Performance Log Users permission"
            );
            clear_shared_fps(&message);
            self.latest = fps_unavailable(message);
            return self.latest.clone();
        }
        if self.child.is_none() {
            if !presentmon_may_retry(self.retry_at, Instant::now()) {
                return self.latest.clone();
            }
            self.executable = find_presentmon(configured_path);
            let Some(exe) = self.executable.clone() else {
                clear_shared_fps("PresentMon.exe not found");
                self.latest = fps_unavailable(
                    "PresentMon.exe not found; install Intel PresentMon or set its path. Administrator or Performance Log Users permission may be required.",
                );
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
                    // A new capture session must not inherit the
                    // previous session's last value.
                    clear_shared_fps("waiting for frames");
                    if let Some(stdout) = child.stdout.take() {
                        let shared = FPS_SHARED.clone();
                        std::thread::spawn(move || parse_presentmon(stdout, shared));
                    }
                    self.child = Some(child);
                    self.retry_at = None;
                    self.latest = fps_unavailable("PresentMon starting");
                }
                Err(e) => {
                    self.retry_at = Some(Instant::now() + PRESENTMON_RETRY_AFTER);
                    let message = format!("failed to start PresentMon: {e}");
                    clear_shared_fps(&message);
                    self.latest = fps_unavailable(message);
                    return self.latest.clone();
                }
            }
        }
        if let Ok(mut shared) = FPS_SHARED.lock() {
            if fps_is_fresh(shared.updated_at, Instant::now()) {
                self.latest = shared.info.clone();
            } else if shared.updated_at.is_some() {
                // Frames stopped: the captured value is stale, not live.
                shared.info = fps_unavailable("waiting for frames");
                shared.updated_at = None;
                self.latest = shared.info.clone();
            }
        }
        self.latest.clone()
    }
    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        clear_shared_fps("disabled");
    }
}
impl Drop for PresentMon {
    fn drop(&mut self) {
        self.stop();
    }
}
static FPS_SHARED: std::sync::LazyLock<std::sync::Arc<Mutex<SharedFps>>> =
    std::sync::LazyLock::new(|| {
        std::sync::Arc::new(Mutex::new(SharedFps {
            info: fps_unavailable("waiting for frames"),
            updated_at: None,
        }))
    });
fn find_presentmon(configured: &str) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(path) = configured_path(configured) {
        // The setting names the executable, but pointing it at the
        // folder that holds PresentMon.exe is the other natural
        // reading of "PresentMon path"; try both, the `is_file`
        // filter below picks whichever exists.
        candidates.push(path.join("PresentMon.exe"));
        candidates.push(path);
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
fn parse_presentmon(stdout: std::process::ChildStdout, shared: std::sync::Arc<Mutex<SharedFps>>) {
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
            if let Ok(mut shared) = shared.lock() {
                shared.info.available = true;
                shared.info.source = "PresentMon".into();
                shared.info.fps = Some(1000.0 / avg);
                shared.info.frame_time_ms = Some(avg);
                shared.info.one_percent_low = Some(1000.0 / p99);
                shared.info.process_name = get(&["application", "processname", "process"]).cloned();
                shared.info.pid = get(&["processid", "pid"]).and_then(|v| v.parse().ok());
                shared.info.message = "live".into();
                shared.updated_at = Some(Instant::now());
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

/// Re-assert an enabled auto-start at launch, returning the write
/// result when one was attempted. The Run value embeds the exe path
/// from the moment the checkbox was ticked, and nothing rewrote it
/// afterwards: move or update the exe and the ticked checkbox
/// silently pointed at a path that no longer exists (or an old
/// copy), so auto-start just stopped happening. Only the enabled
/// direction is refreshed — a copy whose setting is off must not
/// delete the entry an installed copy registered. `None` when
/// disabled or off Windows, so callers stay silent there.
pub fn refresh_auto_start(enabled: bool) -> Option<Result<(), String>> {
    #[cfg(windows)]
    {
        if enabled {
            return Some(set_auto_start(true));
        }
    }
    let _ = enabled;
    None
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

/// `GetPriorityClass` return value → priority class. The constants are the
/// documented `*_PRIORITY_CLASS` values; anything else (including 0, the
/// error return) is unknown rather than guessed as Normal.
pub fn priority_from_class(class: u32) -> Option<ProcessPriority> {
    Some(match class {
        0x0000_0040 => ProcessPriority::Idle, // IDLE_PRIORITY_CLASS
        0x0000_4000 => ProcessPriority::BelowNormal, // BELOW_NORMAL_PRIORITY_CLASS
        0x0000_0020 => ProcessPriority::Normal, // NORMAL_PRIORITY_CLASS
        0x0000_8000 => ProcessPriority::AboveNormal, // ABOVE_NORMAL_PRIORITY_CLASS
        0x0000_0080 => ProcessPriority::High, // HIGH_PRIORITY_CLASS
        0x0000_0100 => ProcessPriority::Realtime, // REALTIME_PRIORITY_CLASS
        _ => return None,
    })
}
/// Priority class → `SetPriorityClass` argument. Inverse of
/// [`priority_from_class`].
pub fn priority_class(priority: ProcessPriority) -> u32 {
    match priority {
        ProcessPriority::Idle => 0x0000_0040,
        ProcessPriority::BelowNormal => 0x0000_4000,
        ProcessPriority::Normal => 0x0000_0020,
        ProcessPriority::AboveNormal => 0x0000_8000,
        ProcessPriority::High => 0x0000_0080,
        ProcessPriority::Realtime => 0x0000_0100,
    }
}

/// Current priority class of a process, queried on demand (context menu)
/// rather than for every process on every tick. `None` when the process
/// cannot be opened (protected/exited) or the platform has no priority
/// classes — the UI then shows no current selection instead of guessing.
#[cfg(windows)]
pub fn process_priority(pid: u32) -> Option<ProcessPriority> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        GetPriorityClass, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    if pid <= 4 {
        return None;
    }
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let class = unsafe { GetPriorityClass(handle) };
    unsafe {
        let _ = CloseHandle(handle);
    }
    priority_from_class(class)
}
#[cfg(not(windows))]
pub fn process_priority(_pid: u32) -> Option<ProcessPriority> {
    None
}

/// Set a process's priority class. The caller is responsible for the
/// PID + start-time identity check (see `Collector::set_process_priority`);
/// this only refuses the idle/system pseudo-processes and reports the OS
/// error verbatim (typically access denied for elevated/protected targets).
#[cfg(windows)]
pub fn set_process_priority(pid: u32, priority: ProcessPriority) -> Result<(), String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_CREATION_FLAGS, PROCESS_SET_INFORMATION, SetPriorityClass,
    };
    if pid <= 4 {
        return Err("cannot change the priority of a system process".into());
    }
    let handle = unsafe { OpenProcess(PROCESS_SET_INFORMATION, false, pid) }
        .map_err(|e| format!("failed to open process {pid}: {e}"))?;
    let result =
        unsafe { SetPriorityClass(handle, PROCESS_CREATION_FLAGS(priority_class(priority))) }
            .map_err(|e| format!("failed to set priority of process {pid}: {e}"));
    unsafe {
        let _ = CloseHandle(handle);
    }
    result
}
#[cfg(not(windows))]
pub fn set_process_priority(_pid: u32, _priority: ProcessPriority) -> Result<(), String> {
    Err("setting process priority is only supported on Windows".into())
}

/// Logical CPUs present in an affinity mask, ascending. Bit `n` of a
/// Windows affinity mask is logical processor `n` of the process's
/// processor group.
pub fn affinity_cpus(mask: u64) -> Vec<u32> {
    (0..64).filter(|cpu| mask & (1u64 << cpu) != 0).collect()
}

/// Toggle one CPU in an affinity mask. Returns `None` when the CPU is not
/// in the system mask (the OS would reject the result) or when toggling
/// would leave the process with no CPU to run on — a process must always
/// keep at least one.
pub fn toggle_affinity(mask: u64, system_mask: u64, cpu: u32) -> Option<u64> {
    if cpu >= 64 || system_mask & (1u64 << cpu) == 0 {
        return None;
    }
    let next = mask ^ (1u64 << cpu);
    (next != 0).then_some(next)
}

/// "0, 2, 3" for status messages; empty mask formats as "none" rather
/// than an empty string that reads like a formatting bug.
pub fn format_affinity_cpus(mask: u64) -> String {
    let cpus = affinity_cpus(mask);
    if cpus.is_empty() {
        return "none".into();
    }
    cpus.iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Current affinity of a process as `(process_mask, system_mask)`,
/// queried on demand (context menu). `None` when the process cannot be
/// opened (protected/exited) or the platform has no affinity masks —
/// the UI then says unavailable instead of guessing. On machines with
/// more than 64 logical processors the masks cover the process's
/// processor group, which is all `GetProcessAffinityMask` reports.
#[cfg(windows)]
pub fn process_affinity(pid: u32) -> Option<(u64, u64)> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        GetProcessAffinityMask, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    if pid <= 4 {
        return None;
    }
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let (mut process_mask, mut system_mask) = (0usize, 0usize);
    let result = unsafe { GetProcessAffinityMask(handle, &mut process_mask, &mut system_mask) };
    unsafe {
        let _ = CloseHandle(handle);
    }
    result.ok()?;
    (process_mask != 0 && system_mask != 0).then_some((process_mask as u64, system_mask as u64))
}
#[cfg(not(windows))]
pub fn process_affinity(_pid: u32) -> Option<(u64, u64)> {
    None
}

/// Set a process's affinity mask. The caller is responsible for the
/// PID + start-time identity check (see `Collector::set_process_affinity`);
/// this refuses the idle/system pseudo-processes, an empty mask (no CPU
/// left to run on) and reports the OS error verbatim (typically access
/// denied for elevated/protected targets, or a mask outside the system
/// mask).
#[cfg(windows)]
pub fn set_process_affinity(pid: u32, mask: u64) -> Result<(), String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_SET_INFORMATION, SetProcessAffinityMask,
    };
    if pid <= 4 {
        return Err("cannot change the affinity of a system process".into());
    }
    if mask == 0 {
        return Err("affinity mask must keep at least one CPU".into());
    }
    let handle = unsafe { OpenProcess(PROCESS_SET_INFORMATION, false, pid) }
        .map_err(|e| format!("failed to open process {pid}: {e}"))?;
    let result = unsafe { SetProcessAffinityMask(handle, mask as usize) }
        .map_err(|e| format!("failed to set affinity of process {pid}: {e}"));
    unsafe {
        let _ = CloseHandle(handle);
    }
    result
}
#[cfg(not(windows))]
pub fn set_process_affinity(_pid: u32, _mask: u64) -> Result<(), String> {
    Err("setting process affinity is only supported on Windows".into())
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
/// Outcome of a Restart Explorer attempt from its two halves: stopping
/// the running shell (`taskkill.exe` exit code, or why it could not
/// run) and launching `explorer.exe` again. The stop result used to
/// be discarded, so a refused kill (access denied on an elevated or
/// protected instance, taskkill itself failing to launch) still
/// claimed "Explorer restarted" — spawning explorer.exe while the
/// shell is alive just opens a folder window. Launching is still
/// attempted after a failed stop: `taskkill /im` can kill the shell
/// and then fail on another explorer.exe instance, and leaving the
/// user with no taskbar to preserve a tidy error would be worse than
/// an extra window. Exit code 128 is taskkill's "process not found":
/// the shell was already gone, so the launch is a start, not a
/// restart. A failed launch after a successful stop is the one case
/// that strands the user without a shell, so it carries the manual
/// recovery steps instead of a bare OS error.
#[cfg(any(windows, test))]
fn restart_explorer_outcome(
    stop: Result<Option<i32>, String>,
    launch: Result<(), String>,
) -> Result<String, String> {
    match (stop, launch) {
        (Ok(Some(0)), Ok(())) => Ok("Explorer restarted".into()),
        (Ok(Some(128)), Ok(())) => Ok("Explorer was not running; started it".into()),
        (Ok(Some(0 | 128)), Err(e)) => Err(format!(
            "Explorer stopped but could not be restarted: {e}. \
             Press Ctrl+Shift+Esc, choose Run new task, and run explorer.exe"
        )),
        (Ok(Some(code)), Ok(())) => Err(format!(
            "taskkill.exe failed with exit code {code}; launched Explorer, \
             but it may not have restarted"
        )),
        (Ok(None), Ok(())) => Err(
            "taskkill.exe was terminated abnormally; launched Explorer, \
             but it may not have restarted"
                .into(),
        ),
        (Err(e), Ok(())) => Err(format!(
            "could not run taskkill.exe to stop Explorer ({e}); launched Explorer, \
             but it may not have restarted"
        )),
        (Ok(Some(code)), Err(e)) => Err(format!(
            "taskkill.exe failed with exit code {code} and launching Explorer \
             also failed: {e}"
        )),
        (Ok(None), Err(e)) => Err(format!(
            "taskkill.exe was terminated abnormally and launching Explorer \
             also failed: {e}"
        )),
        (Err(stop_err), Err(e)) => Err(format!(
            "could not run taskkill.exe to stop Explorer ({stop_err}) and \
             launching Explorer also failed: {e}"
        )),
    }
}
pub fn restart_explorer() -> Result<String, String> {
    #[cfg(windows)]
    {
        let stop = Command::new("taskkill.exe")
            .args(["/f", "/im", "explorer.exe"])
            .status()
            .map(|status| status.code())
            .map_err(|e| e.to_string());
        let launch = Command::new("explorer.exe")
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string());
        restart_explorer_outcome(stop, launch)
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
    let (files, bytes, skipped_links) = clean_temp_dir(&temp)?;
    let mut message = format!(
        "Removed {files} temporary files ({}) from {}",
        crate::util::format_bytes(bytes),
        temp.display()
    );
    if skipped_links > 0 {
        message.push_str(&format!(
            "; skipped {skipped_links} symbolic link(s)/junction(s) instead of following them"
        ));
    }
    Ok(message)
}

/// Delete regular files under `temp` (bounded depth), returning
/// `(files, bytes, skipped_links)`.
///
/// Symbolic links and Windows directory junctions are never followed
/// or deleted: `Path::is_dir` and `DirEntry::metadata` resolve links,
/// so the previous walk happily descended through a junction planted
/// (or legitimately created) inside Temp and deleted files in the
/// target directory — potentially the user's documents — four levels
/// deep. Entry types come from `DirEntry::file_type`, which does not
/// follow links. A root-like temp path (`/`, `C:\`, …) is refused
/// outright: `TEMP` misconfigured to a drive root must not turn this
/// toolbox button into a drive wipe.
fn clean_temp_dir(temp: &Path) -> Result<(u64, u64, u64), String> {
    if temp.parent().is_none() || temp.components().count() <= 1 {
        return Err(format!(
            "refusing to clean suspicious temp directory: {}",
            temp.display()
        ));
    }
    let mut files = 0u64;
    let mut bytes = 0u64;
    let mut skipped_links = 0u64;
    fn walk(dir: &Path, files: &mut u64, bytes: &mut u64, skipped_links: &mut u64, depth: usize) {
        if depth > 4 {
            return;
        }
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if file_type.is_symlink() {
                    *skipped_links += 1;
                    continue;
                }
                let path = entry.path();
                if file_type.is_dir() {
                    walk(&path, files, bytes, skipped_links, depth + 1);
                    let _ = std::fs::remove_dir(&path);
                } else if file_type.is_file()
                    && let Ok(meta) = entry.metadata()
                    && std::fs::remove_file(&path).is_ok()
                {
                    *files += 1;
                    *bytes += meta.len();
                }
            }
        }
    }
    walk(temp, &mut files, &mut bytes, &mut skipped_links, 0);
    Ok((files, bytes, skipped_links))
}
/// Interpret the `SetThreadExecutionState` return value: it is the
/// previous execution state, and 0 means the call failed. The
/// result used to be discarded (and the non-Windows build was a
/// silent no-op), so the toolbox checkbox stayed ticked claiming
/// sleep/display-off was prevented when nothing had been applied —
/// the machine then slept mid-presentation with no hint why.
#[cfg(any(windows, test))]
fn prevent_sleep_result(enabled: bool, previous_state: u32) -> Result<(), String> {
    if previous_state != 0 {
        return Ok(());
    }
    Err(if enabled {
        "could not prevent sleep/display off (SetThreadExecutionState failed)".into()
    } else {
        "could not release prevent-sleep (SetThreadExecutionState failed); \
         it may still be active"
            .into()
    })
}
#[cfg(windows)]
pub fn set_prevent_sleep(enabled: bool) -> Result<(), String> {
    use windows::Win32::System::Power::{
        ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
    };
    let flags = if enabled {
        ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    let previous = unsafe { SetThreadExecutionState(flags) };
    prevent_sleep_result(enabled, previous.0)
}
#[cfg(not(windows))]
pub fn set_prevent_sleep(_enabled: bool) -> Result<(), String> {
    Err("preventing sleep/display off is only supported on Windows".into())
}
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
/// Interpret a `shutdown.exe` exit code. The command reports refusal
/// through its exit code, not by failing to launch: scheduling while a
/// shutdown is already pending exits 1190
/// (ERROR_SHUTDOWN_IS_SCHEDULED) and cancelling with nothing pending
/// exits 1116 (ERROR_NO_SHUTDOWN_IN_PROGRESS). Ignoring the status —
/// as this code used to — told the user "shutdown scheduled in N
/// minutes" / "shutdown cancelled" when Windows had done neither,
/// which for a shutdown timer is exactly the wrong thing to misreport.
#[cfg(any(windows, test))]
fn shutdown_command_result(action: &str, code: Option<i32>) -> Result<(), String> {
    match code {
        Some(0) => Ok(()),
        Some(1190) => {
            Err("a shutdown is already scheduled; cancel it before scheduling another".into())
        }
        Some(1116) => Err("no shutdown is in progress, so there is nothing to cancel".into()),
        Some(code) => Err(format!(
            "shutdown.exe {action} failed with exit code {code}"
        )),
        None => Err(format!("shutdown.exe {action} was terminated abnormally")),
    }
}
pub fn schedule_shutdown(minutes: u64) -> Result<(), String> {
    // Zero minutes would mean "shut down now", which the Toolbox UI
    // never offers (its range starts at 1); refuse it here too so no
    // caller can turn a timer into an immediate shutdown by accident.
    let seconds = minutes
        .checked_mul(60)
        .filter(|_| minutes >= 1)
        .ok_or("shutdown delay must be at least 1 minute")?;
    #[cfg(windows)]
    {
        let status = Command::new("shutdown.exe")
            .args(["/s", "/t", &seconds.to_string()])
            .status()
            .map_err(|e| e.to_string())?;
        shutdown_command_result("schedule", status.code())
    }
    #[cfg(not(windows))]
    {
        let _ = seconds;
        Err("only supported on Windows".into())
    }
}
pub fn cancel_shutdown() -> Result<(), String> {
    #[cfg(windows)]
    {
        let status = Command::new("shutdown.exe")
            .arg("/a")
            .status()
            .map_err(|e| e.to_string())?;
        shutdown_command_result("cancel", status.code())
    }
    #[cfg(not(windows))]
    {
        Err("only supported on Windows".into())
    }
}
/// Parse a release version (`v1.2.3`, `1.2`, `1.2.3-beta.1+build`) into
/// comparable core numbers plus prerelease identifiers. `None` for
/// anything that is not a plain numeric version, so a malformed or
/// missing tag is reported as such instead of as an available update.
fn parse_version(version: &str) -> Option<(Vec<u64>, Vec<String>)> {
    let version = version.trim();
    let version = version
        .strip_prefix('v')
        .or_else(|| version.strip_prefix('V'))
        .unwrap_or(version);
    // Build metadata never affects precedence.
    let (version, build) = match version.split_once('+') {
        Some((version, build)) => (version, Some(build)),
        None => (version, None),
    };
    if build == Some("") {
        return None;
    }
    let (core, prerelease) = match version.split_once('-') {
        Some((core, pre)) if !pre.is_empty() => (core, pre),
        Some(_) => return None,
        None => (version, ""),
    };
    if core.is_empty() {
        return None;
    }
    let mut numbers = Vec::new();
    for part in core.split('.') {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        numbers.push(part.parse().ok()?);
    }
    let prerelease = if prerelease.is_empty() {
        Vec::new()
    } else {
        prerelease.split('.').map(str::to_string).collect()
    };
    if prerelease.iter().any(|part| part.is_empty()) {
        return None;
    }
    Some((numbers, prerelease))
}

/// Semver precedence: numeric core (missing components count as 0, so
/// `v0.1` equals `0.1.0`), a release outranks its own prereleases, and
/// prerelease identifiers compare numerically when both are numeric.
fn compare_versions(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    use std::cmp::Ordering;
    let (a_core, a_pre) = parse_version(a)?;
    let (b_core, b_pre) = parse_version(b)?;
    for i in 0..a_core.len().max(b_core.len()) {
        let ord = a_core
            .get(i)
            .copied()
            .unwrap_or(0)
            .cmp(&b_core.get(i).copied().unwrap_or(0));
        if ord != Ordering::Equal {
            return Some(ord);
        }
    }
    match (a_pre.is_empty(), b_pre.is_empty()) {
        (true, true) => Some(Ordering::Equal),
        (true, false) => Some(Ordering::Greater),
        (false, true) => Some(Ordering::Less),
        (false, false) => {
            for (x, y) in a_pre.iter().zip(b_pre.iter()) {
                let ord = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(xn), Ok(yn)) => xn.cmp(&yn),
                    // Numeric identifiers rank below alphanumeric ones.
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => x.cmp(y),
                };
                if ord != Ordering::Equal {
                    return Some(ord);
                }
            }
            Some(a_pre.len().cmp(&b_pre.len()))
        }
    }
}

/// What to tell the user about the latest release tag. Only a strictly
/// newer tag is an update: string equality used to announce the older
/// published release as "latest" to anyone running a newer build (and
/// `v0.1` vs `0.1.0` as an update to the same version), inviting a
/// downgrade on every startup auto-check.
fn update_message(current_version: &str, tag: &str, url: &str) -> Result<String, String> {
    use std::cmp::Ordering;
    match compare_versions(tag, current_version) {
        Some(Ordering::Greater) => Ok(format!(
            "Latest release: {tag} (current {current_version})\n{url}"
        )),
        Some(Ordering::Equal) => Ok(format!("Already up to date ({current_version}).")),
        Some(Ordering::Less) => Ok(format!(
            "Already up to date ({current_version}; latest release is {tag})."
        )),
        None => Err(format!("unexpected release tag: {tag}")),
    }
}
pub fn check_update(current_version: &str) -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(crate::util::tls_config())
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
        .ok_or("latest release has no tag_name")?;
    let url = value
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or("https://github.com/S842155114/ResourcesMonitor/releases");
    update_message(current_version, tag, url)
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

/// Ask the already-running instance to show its window. A second
/// launch used to print "already running" and exit — invisible in
/// the Windows release build, which has no console — so
/// double-clicking the shortcut while the panel sat hidden in the
/// tray did nothing at all and read as the app being dead. The
/// running instance listens on this named event (see
/// `spawn_show_window_listener`) and brings its window forward,
/// the same as a tray click. Creating the event here (rather than
/// only opening it) also covers the race where the first instance
/// holds the mutex but has not created its listener yet: the
/// signaled manual-reset event is still there when it does.
#[cfg(windows)]
pub fn signal_existing_instance() {
    use windows::Win32::System::Threading::{CreateEventW, SetEvent};
    use windows::core::w;
    if let Ok(event) =
        unsafe { CreateEventW(None, true, false, w!("Local\\ResourcesMonitor.ShowWindow")) }
    {
        let _ = unsafe { SetEvent(event) };
        // HANDLE is Copy with no Drop; closing is left to process
        // exit, which is immediate for the second instance.
    }
}
#[cfg(not(windows))]
pub fn signal_existing_instance() {}

/// Listen for `signal_existing_instance` from a later launch;
/// each signal arrives as one `()` on the returned receiver.
/// `None` when the event could not be created (or non-Windows),
/// in which case a second launch simply does nothing, as before.
#[cfg(windows)]
pub fn spawn_show_window_listener() -> Option<std::sync::mpsc::Receiver<()>> {
    use windows::Win32::Foundation::WAIT_OBJECT_0;
    use windows::Win32::System::Threading::{
        CreateEventW, INFINITE, ResetEvent, WaitForSingleObject,
    };
    use windows::core::w;
    let event =
        unsafe { CreateEventW(None, true, false, w!("Local\\ResourcesMonitor.ShowWindow")) }
            .ok()?;
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    // HANDLE is a raw pointer wrapper and not Send; carry the
    // address across and rebuild it on the listener thread.
    let event_addr = event.0 as usize;
    std::thread::spawn(move || {
        let event = windows::Win32::Foundation::HANDLE(event_addr as *mut core::ffi::c_void);
        loop {
            if unsafe { WaitForSingleObject(event, INFINITE) } != WAIT_OBJECT_0 {
                return;
            }
            // Manual-reset: clear before reporting so one launch
            // is one signal, and a launch that raced listener
            // creation is reported once, not on every wait.
            let _ = unsafe { ResetEvent(event) };
            if tx.send(()).is_err() {
                return;
            }
        }
    });
    Some(rx)
}
#[cfg(not(windows))]
pub fn spawn_show_window_listener() -> Option<std::sync::mpsc::Receiver<()>> {
    None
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

/// Bounds of the virtual screen — the union of every attached monitor —
/// in physical pixels as `(left, top, right, bottom)`. `left`/`top` are
/// negative when a monitor sits left of or above the primary. This is
/// what "clamp to screen" must clamp against: egui only reports the
/// current monitor's size, and clamping into `[0, monitor_size]` would
/// yank a window legitimately placed on a secondary monitor back to the
/// primary. `None` when unknown (non-Windows, or the OS reports no
/// virtual screen), in which case callers must not guess bounds.
#[cfg(windows)]
pub fn virtual_screen_bounds() -> Option<(i32, i32, i32, i32)> {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    };
    // SAFETY: GetSystemMetrics only reads system metrics.
    let (x, y, width, height) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    if width <= 0 || height <= 0 {
        return None;
    }
    Some((x, y, x + width, y + height))
}
#[cfg(not(windows))]
pub fn virtual_screen_bounds() -> Option<(i32, i32, i32, i32)> {
    None
}

#[cfg(test)]
mod battery_tests {
    use super::{
        Duration, FPS_STALE_AFTER, Instant, PRESENTMON_RETRY_AFTER, battery_electrical_from_raw,
        battery_health_from_raw, battery_percent_from_capacity, battery_rate_watts, fps_is_fresh,
        fps_unavailable, presentmon_may_retry,
    };

    #[test]
    fn fps_value_goes_stale_without_new_frames() {
        let now = Instant::now();
        assert!(!fps_is_fresh(None, now));
        assert!(fps_is_fresh(Some(now), now));
        assert!(fps_is_fresh(Some(now - Duration::from_secs(4)), now));
        // Past the stale window the last captured value must degrade
        // to unavailable instead of being shown as live forever.
        assert!(!fps_is_fresh(
            Some(now - FPS_STALE_AFTER - Duration::from_millis(1)),
            now
        ));
    }
    #[test]
    fn presentmon_respawn_waits_out_the_retry_gap() {
        let now = Instant::now();
        assert!(presentmon_may_retry(None, now));
        assert!(!presentmon_may_retry(
            Some(now + PRESENTMON_RETRY_AFTER),
            now
        ));
        assert!(presentmon_may_retry(Some(now), now));
    }
    #[test]
    fn unavailable_fps_carries_no_value() {
        let info = fps_unavailable("disabled");
        assert!(!info.available);
        assert_eq!(info.fps, None);
        assert_eq!(info.frame_time_ms, None);
        assert_eq!(info.one_percent_low, None);
    }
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

    #[test]
    fn health_from_capacities() {
        let health = battery_health_from_raw(50_000, 42_500, 312, true);
        assert_eq!(health.health_percent, Some(85.0));
        assert_eq!(health.designed_capacity_mwh, Some(50_000));
        assert_eq!(health.full_charged_capacity_mwh, Some(42_500));
        assert_eq!(health.cycle_count, Some(312));
        // New battery whose full capacity exceeds the design rating.
        assert_eq!(
            battery_health_from_raw(50_000, 51_000, 3, true).health_percent,
            Some(102.0)
        );
    }

    #[test]
    fn health_unknown_values_stay_unavailable() {
        // BATTERY_UNKNOWN_CAPACITY / zero capacities and an unreported
        // (zero) cycle count must not fabricate readings.
        let health = battery_health_from_raw(u32::MAX, 0, 0, true);
        assert!(health.is_empty());
        let health = battery_health_from_raw(50_000, u32::MAX, u32::MAX, true);
        assert_eq!(health.health_percent, None);
        assert_eq!(health.designed_capacity_mwh, Some(50_000));
        assert_eq!(health.cycle_count, None);
    }

    #[test]
    fn electrical_from_voltage_and_rate() {
        // 12.5 V discharging at 25 W -> -2 A; charging flips both signs.
        let e = battery_electrical_from_raw(12_500, -25_000, true);
        assert_eq!(e.voltage_v, Some(12.5));
        assert_eq!(e.power_w, Some(-25.0));
        assert_eq!(e.current_a, Some(-2.0));
        let e = battery_electrical_from_raw(12_500, 25_000, true);
        assert_eq!(e.current_a, Some(2.0));
        // Idle on AC: a real zero rate is a real zero current.
        let e = battery_electrical_from_raw(12_500, 0, true);
        assert_eq!(e.current_a, Some(0.0));
    }

    #[test]
    fn electrical_unknown_values_stay_unavailable() {
        // BATTERY_UNKNOWN_VOLTAGE / zero voltage: no voltage, and current
        // cannot be derived without it, but power still reports.
        for voltage_mv in [u32::MAX, 0] {
            let e = battery_electrical_from_raw(voltage_mv, -25_000, true);
            assert_eq!(e.voltage_v, None);
            assert_eq!(e.current_a, None);
            assert_eq!(e.power_w, Some(-25.0));
        }
        // BATTERY_UNKNOWN_RATE: voltage reports, power/current do not.
        let e = battery_electrical_from_raw(12_500, i32::MIN, true);
        assert_eq!(e.voltage_v, Some(12.5));
        assert_eq!(e.power_w, None);
        assert_eq!(e.current_a, None);
    }

    #[test]
    fn electrical_relative_rate_is_not_milliwatts() {
        // Relative-capacity drivers report Rate in units/hour; treating it
        // as mW would fabricate power and current.
        let e = battery_electrical_from_raw(12_500, -25, false);
        assert_eq!(e.voltage_v, Some(12.5));
        assert_eq!(e.power_w, None);
        assert_eq!(e.current_a, None);
    }

    #[test]
    fn relative_capacities_give_ratio_without_mwh() {
        let health = battery_health_from_raw(100, 80, 120, false);
        assert_eq!(health.health_percent, Some(80.0));
        assert_eq!(health.designed_capacity_mwh, None);
        assert_eq!(health.full_charged_capacity_mwh, None);
        assert_eq!(health.cycle_count, Some(120));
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

#[cfg(test)]
mod auto_start_tests {
    use super::refresh_auto_start;

    #[test]
    fn refresh_only_attempts_a_write_when_enabled_on_windows() {
        // Disabled never touches the registry, so a copy with the
        // setting off cannot delete an installed copy's entry.
        assert!(refresh_auto_start(false).is_none());
        // Off Windows there is no Run key to refresh; attempting
        // the write would surface a spurious startup error.
        #[cfg(not(windows))]
        assert!(refresh_auto_start(true).is_none());
    }
}

#[cfg(test)]
mod priority_tests {
    use super::{priority_class, priority_from_class};
    use crate::model::ProcessPriority;

    #[test]
    fn priority_classes_round_trip() {
        for priority in [
            ProcessPriority::Idle,
            ProcessPriority::BelowNormal,
            ProcessPriority::Normal,
            ProcessPriority::AboveNormal,
            ProcessPriority::High,
            ProcessPriority::Realtime,
        ] {
            assert_eq!(
                priority_from_class(priority_class(priority)),
                Some(priority)
            );
        }
        // Documented *_PRIORITY_CLASS values, pinned so a typo in either
        // direction is caught.
        assert_eq!(priority_class(ProcessPriority::Idle), 0x40);
        assert_eq!(priority_class(ProcessPriority::Normal), 0x20);
        assert_eq!(priority_class(ProcessPriority::High), 0x80);
        assert_eq!(priority_class(ProcessPriority::Realtime), 0x100);
    }

    #[test]
    fn unknown_priority_class_is_none_not_normal() {
        assert_eq!(priority_from_class(0), None); // GetPriorityClass error
        assert_eq!(priority_from_class(0x1), None);
        assert_eq!(priority_from_class(u32::MAX), None);
    }

    #[test]
    fn realtime_is_never_offered_as_a_target() {
        assert!(!ProcessPriority::SETTABLE.contains(&ProcessPriority::Realtime));
        assert_eq!(ProcessPriority::SETTABLE.len(), 5);
    }
}

#[cfg(test)]
mod affinity_tests {
    use super::{
        affinity_cpus, format_affinity_cpus, parse_file_nr_handle_count,
        parse_loadavg_thread_count, parse_meminfo_commit, system_counts_from_raw, toggle_affinity,
    };

    #[test]
    fn cpus_listed_ascending_from_mask_bits() {
        assert_eq!(affinity_cpus(0b1011), vec![0, 1, 3]);
        assert_eq!(affinity_cpus(0), Vec::<u32>::new());
        assert_eq!(affinity_cpus(1u64 << 63), vec![63]);
        assert_eq!(format_affinity_cpus(0b101), "0, 2");
        assert_eq!(format_affinity_cpus(0), "none");
    }

    #[test]
    fn toggle_adds_and_removes_within_system_mask() {
        let system = 0b1111;
        assert_eq!(toggle_affinity(0b0001, system, 2), Some(0b0101));
        assert_eq!(toggle_affinity(0b0101, system, 2), Some(0b0001));
        // CPU outside the system mask: the OS would reject the result.
        assert_eq!(toggle_affinity(0b0001, system, 4), None);
        assert_eq!(toggle_affinity(0b0001, system, 64), None);
    }

    #[test]
    fn last_cpu_cannot_be_toggled_off() {
        // A process must always keep at least one CPU to run on.
        assert_eq!(toggle_affinity(0b0010, 0b1111, 1), None);
    }

    #[test]
    fn system_counts_scale_commit_pages() {
        let counts = system_counts_from_raw(210, 3200, 98_000, 1_000_000, 2_000_000, 4096);
        assert_eq!(counts.process_count, Some(210));
        assert_eq!(counts.thread_count, Some(3200));
        assert_eq!(counts.handle_count, Some(98_000));
        assert_eq!(counts.committed_bytes, Some(4_096_000_000));
        assert_eq!(counts.commit_limit_bytes, Some(8_192_000_000));
    }

    #[test]
    fn system_counts_zero_and_overflow_stay_unavailable() {
        let counts = system_counts_from_raw(0, 0, 0, 10, 10, 0);
        assert_eq!(counts.process_count, None);
        assert_eq!(counts.committed_bytes, None);
        let overflow = system_counts_from_raw(1, 1, 1, usize::MAX, usize::MAX, 4096);
        assert_eq!(overflow.committed_bytes, None);
        assert_eq!(overflow.commit_limit_bytes, None);
    }

    #[test]
    fn procfs_parsers_read_counts_and_commit() {
        assert_eq!(
            parse_loadavg_thread_count("0.42 0.35 0.28 2/1843 12345\n"),
            Some(1843)
        );
        assert_eq!(parse_loadavg_thread_count("garbage"), None);
        assert_eq!(
            parse_file_nr_handle_count("12345\t0\t9223372036854775807\n"),
            Some(12345)
        );
        assert_eq!(parse_file_nr_handle_count("0 0 100"), None);
        let (committed, limit) = parse_meminfo_commit(
            "MemTotal:       16384000 kB\nCommitLimit:    8192000 kB\nCommitted_AS:   4096000 kB\n",
        );
        assert_eq!(committed, Some(4096000 * 1024));
        assert_eq!(limit, Some(8192000 * 1024));
        assert_eq!(parse_meminfo_commit("MemTotal: 1 kB\n"), (None, None));
    }
}

#[cfg(test)]
mod clean_temp_tests {
    use super::clean_temp_dir;
    use std::path::Path;

    #[test]
    fn root_like_temp_path_is_refused() {
        // TEMP misconfigured to a filesystem root must not become a
        // drive wipe.
        assert!(clean_temp_dir(Path::new("/")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_not_followed_out_of_temp() {
        let base = std::env::temp_dir().join(format!("rm-clean-temp-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let temp = base.join("temp");
        let outside = base.join("outside");
        std::fs::create_dir_all(temp.join("sub")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(temp.join("a.tmp"), b"12345").unwrap();
        std::fs::write(temp.join("sub").join("b.tmp"), b"123").unwrap();
        std::fs::write(outside.join("keep.txt"), b"important").unwrap();
        // A directory link and a file link pointing outside Temp: the
        // old is_dir()/metadata() walk followed both and deleted the
        // target's files.
        std::os::unix::fs::symlink(&outside, temp.join("linked-dir")).unwrap();
        std::os::unix::fs::symlink(outside.join("keep.txt"), temp.join("linked-file")).unwrap();

        let (files, bytes, skipped_links) = clean_temp_dir(&temp).unwrap();
        assert_eq!((files, bytes, skipped_links), (2, 8, 2));
        assert!(!temp.join("a.tmp").exists());
        assert!(!temp.join("sub").exists());
        // Links and, crucially, their targets survive untouched.
        assert!(temp.join("linked-dir").symlink_metadata().is_ok());
        assert_eq!(
            std::fs::read_to_string(outside.join("keep.txt")).unwrap(),
            "important"
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}

#[cfg(test)]
mod restart_explorer_tests {
    use super::restart_explorer_outcome;

    #[test]
    fn a_refused_kill_is_not_reported_as_a_restart() {
        assert_eq!(
            restart_explorer_outcome(Ok(Some(0)), Ok(())).unwrap(),
            "Explorer restarted"
        );
        // taskkill exit 128: no explorer.exe was running, so the
        // launch started the shell rather than restarting it.
        let started = restart_explorer_outcome(Ok(Some(128)), Ok(())).unwrap();
        assert!(started.contains("not running"), "{started}");
        // A refused kill still launches (the shell may already be
        // gone), but the status must not claim a restart happened.
        let err = restart_explorer_outcome(Ok(Some(1)), Ok(())).unwrap_err();
        assert!(err.contains("exit code 1"), "{err}");
        assert!(err.contains("may not have restarted"), "{err}");
        let err = restart_explorer_outcome(Err("not found".into()), Ok(())).unwrap_err();
        assert!(err.contains("may not have restarted"), "{err}");
        // Stopped but not relaunched strands the user without a
        // shell: the error carries the manual recovery steps.
        let err = restart_explorer_outcome(Ok(Some(0)), Err("denied".into())).unwrap_err();
        assert!(err.contains("Ctrl+Shift+Esc"), "{err}");
        assert!(restart_explorer_outcome(Ok(None), Err("denied".into())).is_err());
    }
}

#[cfg(test)]
mod shutdown_tests {
    use super::{schedule_shutdown, shutdown_command_result};

    #[test]
    fn shutdown_exit_codes_are_not_reported_as_success() {
        assert!(shutdown_command_result("schedule", Some(0)).is_ok());
        // Already scheduled / nothing to cancel: Windows refused, so
        // the UI must not claim the timer was set or cancelled.
        let err = shutdown_command_result("schedule", Some(1190)).unwrap_err();
        assert!(err.contains("already scheduled"), "{err}");
        let err = shutdown_command_result("cancel", Some(1116)).unwrap_err();
        assert!(err.contains("nothing to cancel"), "{err}");
        let err = shutdown_command_result("schedule", Some(5)).unwrap_err();
        assert!(err.contains("exit code 5"), "{err}");
        assert!(shutdown_command_result("cancel", None).is_err());
    }

    #[test]
    fn zero_minute_shutdown_is_refused() {
        // /t 0 would shut down immediately; the timer must never do that.
        let err = schedule_shutdown(0).unwrap_err();
        assert!(err.contains("at least 1 minute"), "{err}");
    }
}

#[cfg(test)]
mod prevent_sleep_tests {
    use super::prevent_sleep_result;

    #[test]
    fn a_zero_previous_state_is_a_failure_not_a_success() {
        // SetThreadExecutionState returns the previous state; any
        // non-zero value means the new state was applied.
        assert!(prevent_sleep_result(true, 0x8000_0001).is_ok());
        assert!(prevent_sleep_result(false, 0x8000_0003).is_ok());
        // 0 is the documented failure return: enabling must not
        // claim sleep is prevented, and a failed release must warn
        // it may still be active.
        let err = prevent_sleep_result(true, 0).unwrap_err();
        assert!(err.contains("could not prevent"), "{err}");
        let err = prevent_sleep_result(false, 0).unwrap_err();
        assert!(err.contains("may still be active"), "{err}");
    }

    #[cfg(not(windows))]
    #[test]
    fn non_windows_reports_unsupported_instead_of_a_silent_no_op() {
        let err = super::set_prevent_sleep(true).unwrap_err();
        assert!(err.contains("only supported on Windows"), "{err}");
    }
}

#[cfg(test)]
mod update_tests {
    use super::{compare_versions, update_message};
    use std::cmp::Ordering;

    #[test]
    fn only_a_strictly_newer_release_is_an_update() {
        let url = "https://example.invalid/releases";
        let newer = update_message("0.1.0", "v0.2.0", url).unwrap();
        assert!(newer.contains("Latest release: v0.2.0"), "{newer}");
        // Same version, spelled differently, is not an update.
        for tag in ["v0.1.0", "0.1.0", "v0.1", "V0.1.0+build"] {
            let msg = update_message("0.1.0", tag, url).unwrap();
            assert!(msg.contains("Already up to date"), "{tag}: {msg}");
        }
        // Running a newer build than the published release must not
        // be announced as an update (i.e. a downgrade).
        let ahead = update_message("0.2.0", "v0.1.0", url).unwrap();
        assert!(ahead.contains("Already up to date"), "{ahead}");
        assert!(ahead.contains("latest release is v0.1.0"), "{ahead}");
        // Numeric, not lexicographic: 0.10 is newer than 0.9.
        assert_eq!(
            compare_versions("v0.10.0", "0.9.0"),
            Some(Ordering::Greater)
        );
    }

    #[test]
    fn prerelease_and_malformed_tags_are_handled() {
        let url = "https://example.invalid/releases";
        // A release outranks its own prerelease, and prerelease
        // numbers compare numerically.
        assert_eq!(
            compare_versions("v1.0.0", "1.0.0-beta.1"),
            Some(Ordering::Greater)
        );
        assert_eq!(
            compare_versions("v1.0.0-beta.10", "1.0.0-beta.2"),
            Some(Ordering::Greater)
        );
        // A tag that is not a version is an error, never an update.
        for tag in ["unknown", "", "v", "release-1", "v1..2", "v1.0-"] {
            assert!(update_message("0.1.0", tag, url).is_err(), "{tag}");
        }
    }
}

#[cfg(test)]
mod sensor_bridge_tests {
    use super::{SENSOR_BRIDGE_MAX_BYTES, configured_path, find_presentmon, sensor_bridge};

    fn bridge_file(name: &str, contents: &[u8]) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("rm-bridge-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bridge.json");
        std::fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn bridge_reads_a_normal_file() {
        let path = bridge_file(
            "normal",
            br#"{"sensors":[{"id":"cpu.temp","name":"CPU Temp","value":61.5,"unit":"C"}]}"#,
        );
        let sensors = sensor_bridge(path.to_str().unwrap());
        assert_eq!(sensors.len(), 1);
        assert_eq!(sensors[0].value, Some(61.5));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn one_malformed_entry_does_not_sink_the_whole_bridge() {
        // Exporter scripts emit imperfect entries: a missing name,
        // a quoted number, a placeholder object as the value, a
        // non-object row. Each used to fail the whole-document
        // parse and take every bridge-only metric with it.
        let path = bridge_file(
            "mixed",
            br#"{"sensors":[
                {"id":"cpu.temp","name":"CPU Temp","value":61.5,"unit":"C"},
                {"id":"cpu.power","value":"95.0","unit":"W"},
                {"name":"Case Fan","value":1200,"unit":"RPM"},
                {"id":"gpu.temp","name":"GPU Temp","value":{"raw":70}},
                {"id":"mobo.temp","name":"Mobo","value":"inf"},
                {"id":"vrm.temp","name":"VRM","value":1e999},
                {"value":42},
                "not an object",
                {"id":"bad","name":"Bad","category":7,"value":1}
            ]}"#,
        );
        let sensors = sensor_bridge(path.to_str().unwrap());
        let by_id = |id: &str| sensors.iter().find(|s| s.id == id);
        assert_eq!(sensors.len(), 6, "{sensors:?}");
        assert_eq!(by_id("cpu.temp").unwrap().value, Some(61.5));
        // Quoted number read as a number; missing name falls back
        // to the id (and vice versa below).
        let power = by_id("cpu.power").unwrap();
        assert_eq!(power.value, Some(95.0));
        assert_eq!(power.name, "cpu.power");
        assert_eq!(by_id("Case Fan").unwrap().value, Some(1200.0));
        // Unusable values stay listed but unavailable, not dropped
        // with the rest of the bridge.
        // A numeric overflow value (1e999) used to fail the
        // Value parse and sink the whole bridge; it now lands
        // unavailable like the other unusable values.
        for id in ["gpu.temp", "mobo.temp", "vrm.temp"] {
            let sensor = by_id(id).unwrap();
            assert_eq!(sensor.value, None, "{id}");
            assert_eq!(sensor.confidence, crate::model::Confidence::Unavailable);
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn oversized_bridge_file_is_rejected() {
        // Valid JSON padded past the cap with trailing whitespace:
        // rejected on size, exactly as before, but now without the
        // whole file being loaded first.
        let mut contents = br#"{"sensors":[]}"#.to_vec();
        contents.resize(SENSOR_BRIDGE_MAX_BYTES as usize + 1, b' ');
        let path = bridge_file("oversized", &contents);
        assert!(sensor_bridge(path.to_str().unwrap()).is_empty());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn non_utf8_bridge_file_is_rejected() {
        let path = bridge_file("utf8", &[0xff, 0xfe, b'{', b'}']);
        assert!(sensor_bridge(path.to_str().unwrap()).is_empty());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn pasted_bridge_path_may_be_quoted_or_padded() {
        // Explorer's "Copy as path" output, pasted as-is.
        let path = bridge_file(
            "quoted",
            br#"{"sensors":[{"id":"cpu.temp","name":"CPU Temp","value":61.5,"unit":"C"}]}"#,
        );
        let raw = path.to_str().unwrap();
        for pasted in [
            format!("\"{raw}\""),
            format!("  {raw}  "),
            format!(" \"{raw}\" "),
        ] {
            let sensors = sensor_bridge(&pasted);
            assert_eq!(sensors.len(), 1, "{pasted:?}");
            assert_eq!(sensors[0].value, Some(61.5));
        }
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn configured_path_rejects_blank_and_bare_quotes() {
        assert_eq!(configured_path(""), None);
        assert_eq!(configured_path("   "), None);
        assert_eq!(configured_path("\"\""), None);
        // A lone quote is not a pair; it stays part of the path.
        assert_eq!(
            configured_path("\"C:\\tools"),
            Some(std::path::PathBuf::from("\"C:\\tools"))
        );
    }

    #[test]
    fn presentmon_path_may_name_the_folder_or_be_quoted() {
        let dir = std::env::temp_dir().join(format!("rm-presentmon-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("PresentMon.exe");
        std::fs::write(&exe, b"").unwrap();
        assert_eq!(find_presentmon(dir.to_str().unwrap()), Some(exe.clone()));
        assert_eq!(
            find_presentmon(&format!("\"{}\"", exe.to_str().unwrap())),
            Some(exe)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
