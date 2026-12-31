use crate::config::Settings;
use crate::model::*;
use crate::platform::{self, DiskActivitySampler, PresentMon};
use std::collections::HashMap;
use std::time::Instant;
use sysinfo::{Components, Disks, Gpus, Networks, ProcessRefreshKind, ProcessesToUpdate, System};

pub struct Collector {
    system: Option<System>,
    disks: Option<Disks>,
    networks: Option<Networks>,
    components: Option<Components>,
    gpus: Option<Gpus>,
    presentmon: PresentMon,
    disk_activity: DiskActivitySampler,
    last: Instant,
    prev_disk: HashMap<String, (u64, u64)>,
    prev_network: HashMap<String, (u64, u64)>,
    /// Per-process disk counter baselines keyed by (pid, start_time);
    /// pruned to live processes every sample (see `prune_stale`).
    prev_process_disk: HashMap<(u32, u64), (u64, u64)>,
    warnings: Vec<String>,
}
impl Default for Collector {
    fn default() -> Self {
        Self::new()
    }
}
impl Collector {
    pub fn new() -> Self {
        let mut warnings = Vec::new();
        let mut system = match System::new_all() {
            Ok(s) => Some(s),
            Err(e) => {
                warnings.push(format!("sysinfo system unavailable: {e}"));
                None
            }
        };
        if let Some(sys) = &mut system {
            sys.refresh_cpu_all();
            sys.refresh_memory();
        }
        Self {
            system,
            disks: Disks::new_with_refreshed_list().ok(),
            networks: Networks::new_with_refreshed_list().ok(),
            components: Components::new_with_refreshed_list().ok(),
            gpus: Gpus::new_with_refreshed_list().ok(),
            presentmon: PresentMon::default(),
            disk_activity: DiskActivitySampler::default(),
            last: Instant::now(),
            prev_disk: HashMap::new(),
            prev_network: HashMap::new(),
            prev_process_disk: HashMap::new(),
            warnings,
        }
    }
    pub fn collect(&mut self, settings: &Settings) -> Snapshot {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last).as_secs_f64().max(0.001);
        self.last = now;
        let mut snap = Snapshot {
            warnings: self.warnings.clone(),
            hostname: System::host_name().unwrap_or_else(|_| "unknown".into()),
            os_name: System::long_os_version()
                .or_else(|_| System::name())
                .unwrap_or_else(|_| std::env::consts::OS.into()),
            uptime_secs: System::uptime().unwrap_or(0),
            local_ip: platform::local_ip(),
            ..Default::default()
        };
        if let Some(sys) = &mut self.system {
            sys.refresh_cpu_all();
            sys.refresh_memory();
            sys.refresh_processes_specifics(
                ProcessesToUpdate::All,
                true,
                ProcessRefreshKind::nothing()
                    .with_cpu()
                    .with_memory()
                    .with_disk_usage()
                    .with_exe(sysinfo::UpdateKind::OnlyIfNotSet)
                    .with_cmd(sysinfo::UpdateKind::OnlyIfNotSet),
            );
            snap.cpu.brand = sys
                .cpus()
                .first()
                .map(|c| c.brand().to_string())
                .unwrap_or_default();
            snap.cpu.usage_percent = sys.global_cpu_usage();
            snap.cpu.per_core_percent = sys.cpus().iter().map(|c| c.usage()).collect();
            snap.cpu.frequency_mhz = sys
                .cpus()
                .iter()
                .map(|c| c.frequency())
                .filter(|v| *v > 0)
                .max();
            snap.cpu.physical_cores = System::physical_core_count().ok();
            snap.memory = MemoryInfo {
                total_bytes: sys.total_memory(),
                used_bytes: sys.used_memory(),
                available_bytes: sys.available_memory(),
                free_bytes: sys.free_memory(),
                swap_total_bytes: sys.total_swap(),
                swap_used_bytes: sys.used_swap(),
                ..Default::default()
            };
            let mut processes: Vec<ProcessInfo> = sys
                .processes()
                .values()
                .map(|p| {
                    let usage = p.disk_usage();
                    let identity = (p.pid().as_u32(), p.start_time());
                    let prev = self
                        .prev_process_disk
                        .get(&identity)
                        .copied()
                        .unwrap_or((usage.total_read_bytes, usage.total_written_bytes));
                    self.prev_process_disk.insert(
                        identity,
                        (usage.total_read_bytes, usage.total_written_bytes),
                    );
                    ProcessInfo {
                        pid: p.pid().as_u32(),
                        start_time: p.start_time(),
                        name: p.name().to_string_lossy().into_owned(),
                        exe: p.exe().map(|v| v.display().to_string()),
                        command_line: crate::util::format_command_line(p.cmd()),
                        parent_pid: p.parent().map(|v| v.as_u32()),
                        cpu_percent: p.cpu_usage(),
                        memory_bytes: p.memory(),
                        virtual_memory_bytes: p.virtual_memory(),
                        disk_read_bytes_per_sec: usage.total_read_bytes.saturating_sub(prev.0)
                            as f64
                            / elapsed,
                        disk_write_bytes_per_sec: usage.total_written_bytes.saturating_sub(prev.1)
                            as f64
                            / elapsed,
                        run_time_secs: p.run_time(),
                        status: format!("{:?}", p.status()),
                    }
                })
                .collect();
            processes.sort_by(|a, b| b.cpu_percent.total_cmp(&a.cpu_percent));
            // Drop baselines of exited processes: a (pid, start_time)
            // identity never recurs, so keeping it only leaks one entry
            // per short-lived process for the life of the monitor.
            let live: std::collections::HashSet<(u32, u64)> =
                processes.iter().map(|p| (p.pid, p.start_time)).collect();
            prune_stale(&mut self.prev_process_disk, |key| live.contains(key));
            snap.processes = processes;
        }
        let disk_activity = self.disk_activity.poll();
        if let Some(disks) = &mut self.disks {
            disks.refresh(true);
            for disk in disks.iter() {
                let usage = disk.usage();
                let id = disk.mount_point().display().to_string();
                let prev = self
                    .prev_disk
                    .get(&id)
                    .copied()
                    .unwrap_or((usage.total_read_bytes, usage.total_written_bytes));
                self.prev_disk.insert(
                    id.clone(),
                    (usage.total_read_bytes, usage.total_written_bytes),
                );
                let read = usage.total_read_bytes.saturating_sub(prev.0) as f64 / elapsed;
                let write = usage.total_written_bytes.saturating_sub(prev.1) as f64 / elapsed;
                let pdh = platform::match_physical_disk(&id, &disk_activity);
                snap.disks.push(DiskInfo {
                    id: id.clone(),
                    name: disk.name().to_string_lossy().into_owned(),
                    mount_point: id,
                    file_system: disk.file_system().to_string_lossy().into_owned(),
                    kind: format!("{:?}", disk.kind()),
                    total_bytes: disk.total_space(),
                    available_bytes: disk.available_space(),
                    read_bytes_per_sec: read,
                    write_bytes_per_sec: write,
                    activity_percent: pdh.and_then(|v| v.activity_percent),
                    queue_length: pdh.and_then(|v| v.queue_length),
                    activity_source: pdh
                        .map(|v| {
                            let counters = match (v.activity_percent, v.queue_length) {
                                (Some(_), Some(_)) => "% Idle Time + Avg. Disk Queue Length",
                                (Some(_), None) => "% Idle Time",
                                (None, Some(_)) => "Avg. Disk Queue Length",
                                (None, None) => "unavailable",
                            };
                            format!("PDH PhysicalDisk({}) {}", v.instance, counters)
                        })
                        .unwrap_or_default(),
                    temperature_c: None,
                    removable: disk.is_removable(),
                });
            }
            // A removed volume's baseline must not survive: if it
            // reappears later, differencing against the stale counters
            // over one sample interval would report a false spike.
            let current: std::collections::HashSet<&str> =
                snap.disks.iter().map(|d| d.id.as_str()).collect();
            prune_stale(&mut self.prev_disk, |key| current.contains(key.as_str()));
            sort_disks(&mut snap.disks, &settings.preferred_disk);
        }
        if let Some(networks) = &mut self.networks {
            networks.refresh(true);
            for (name_os, network) in networks.iter() {
                let name = &name_os.to_string_lossy().into_owned();
                let total_rx = network.total_received();
                let total_tx = network.total_transmitted();
                let prev = self
                    .prev_network
                    .get(name)
                    .copied()
                    .unwrap_or((total_rx, total_tx));
                self.prev_network.insert(name.clone(), (total_rx, total_tx));
                snap.networks.push(NetworkInfo {
                    name: name.clone(),
                    mac_address: network.mac_address().to_string(),
                    ip_addresses: network
                        .ip_networks()
                        .iter()
                        .map(|n| n.addr.to_string())
                        .collect(),
                    received_total_bytes: total_rx,
                    transmitted_total_bytes: total_tx,
                    download_bytes_per_sec: total_rx.saturating_sub(prev.0) as f64 / elapsed,
                    upload_bytes_per_sec: total_tx.saturating_sub(prev.1) as f64 / elapsed,
                    errors_received: network.total_errors_on_received(),
                    errors_transmitted: network.total_errors_on_transmitted(),
                    link_speed_bps: network
                        .receive_link_speed()
                        .or_else(|| network.transmit_link_speed()),
                });
            }
            // Same stale-baseline spike guard as disks, for adapters
            // that disappear (VPN, dock, USB tethering) and return.
            let current: std::collections::HashSet<&str> =
                snap.networks.iter().map(|n| n.name.as_str()).collect();
            prune_stale(&mut self.prev_network, |key| current.contains(key.as_str()));
            sort_networks(&mut snap.networks, &settings.preferred_network);
        }
        if let Some(gpus) = &mut self.gpus {
            gpus.refresh(true);
            for gpu in gpus.iter() {
                snap.gpus.push(GpuInfo {
                    id: gpu.pci().to_string(),
                    name: gpu.model().unwrap_or("GPU").to_string(),
                    vendor: gpu.vendor().map(|v| v.to_string()),
                    usage_percent: gpu.usage(),
                    vram_used_bytes: gpu.used_memory(),
                    vram_total_bytes: gpu.total_memory(),
                    source: "sysinfo (DXGI/PDH on Windows)".into(),
                    ..Default::default()
                });
            }
            sort_gpus(&mut snap.gpus, &settings.preferred_gpu);
        }
        platform::enrich_nvidia_gpus(&mut snap.gpus);
        if let Some(components) = &mut self.components {
            components.refresh(true);
            for component in components.iter() {
                let label = component.label().to_string();
                let lower = label.to_lowercase();
                let temp = component.temperature();
                let mut reading = SensorReading::new(
                    component.id().unwrap_or(&label),
                    label.clone(),
                    "temperature",
                    temp.map(|v| v as f64),
                    "°C",
                    "sysinfo Components",
                    if temp.is_some() {
                        Confidence::Medium
                    } else {
                        Confidence::Unavailable
                    },
                );
                reading.max = component.max().map(|v| v as f64);
                reading.critical = component.critical().map(|v| v as f64);
                snap.sensors.push(reading);
                if (lower.contains("cpu")
                    || lower.contains("core")
                    || lower.contains("package")
                    || lower.contains("computer"))
                    && snap.cpu.temperature_c.is_none()
                {
                    snap.cpu.temperature_c = temp;
                }
                if (lower.contains("motherboard")
                    || lower.contains("system")
                    || lower.contains("acpi"))
                    && snap.motherboard_temperature_c.is_none()
                {
                    snap.motherboard_temperature_c = temp;
                }
                if (lower.contains("disk") || lower.contains("nvme") || lower.contains("ssd"))
                    && let Some(disk) = snap.disks.first_mut()
                    && disk.temperature_c.is_none()
                {
                    disk.temperature_c = temp;
                }
            }
        }
        let bridge = platform::sensor_bridge(&settings.sensor_bridge_path);
        for sensor in bridge {
            apply_bridge_sensor(&mut snap, &sensor);
            snap.sensors.push(sensor);
        }
        let counts = platform::system_counts();
        // Windows reports the authoritative total; elsewhere fall back
        // to the enumerated process list (labelled via the source).
        snap.process_count = counts.process_count.or_else(|| {
            u32::try_from(snap.processes.len())
                .ok()
                .filter(|value| *value > 0)
        });
        snap.thread_count = counts.thread_count;
        snap.handle_count = counts.handle_count;
        snap.memory.committed_bytes = counts.committed_bytes;
        snap.memory.commit_limit_bytes = counts.commit_limit_bytes;
        snap.system_counts_source = counts.source.into();
        snap.battery = platform::battery();
        snap.fps = self
            .presentmon
            .poll(settings.fps_enabled, &settings.presentmon_path);
        add_derived_sensors(&mut snap);
        snap
    }
    /// PID + start-time identity check shared by every process action, so
    /// a reused PID is never retargeted. `refusal` completes the error
    /// message ("PID was reused; refusing to …").
    fn verify_process(&mut self, pid: u32, start_time: u64, refusal: &str) -> Result<(), String> {
        let Some(sys) = &mut self.system else {
            return Err("process collector unavailable".into());
        };
        sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing(),
        );
        let process = sys
            .process(sysinfo::Pid::from_u32(pid))
            .ok_or("process no longer exists")?;
        if process.start_time() != start_time {
            return Err(format!("PID was reused; refusing to {refusal}"));
        }
        Ok(())
    }
    pub fn kill_process(&mut self, pid: u32, start_time: u64) -> Result<(), String> {
        if let Some(refusal) = end_process_refusal(pid, std::process::id()) {
            return Err(refusal.into());
        }
        self.verify_process(pid, start_time, "end a different process")?;
        let Some(sys) = &mut self.system else {
            return Err("process collector unavailable".into());
        };
        let process = sys
            .process(sysinfo::Pid::from_u32(pid))
            .ok_or("process no longer exists")?;
        if process.kill() {
            Ok(())
        } else {
            Err("failed to end process (permission denied or already exited)".into())
        }
    }
    /// End a process and every descendant, deepest first so children are
    /// not reparented (or respawned) before they are reached. The root
    /// gets the same PID + start-time identity check as ending a single
    /// process, and each descendant is re-checked against the snapshot
    /// it was discovered in before it is ended. ResourcesMonitor itself
    /// is never ended, neither as the root nor as a side effect of
    /// being inside the tree.
    /// Returns how many processes were ended; partial failures name the
    /// PIDs that could not be ended.
    pub fn kill_process_tree(&mut self, pid: u32, start_time: u64) -> Result<usize, String> {
        if let Some(refusal) = end_process_refusal(pid, std::process::id()) {
            return Err(refusal.into());
        }
        self.verify_process(pid, start_time, "end a different process tree")?;
        let Some(sys) = &mut self.system else {
            return Err("process collector unavailable".into());
        };
        let index: Vec<(u32, Option<u32>, u64)> = sys
            .processes()
            .values()
            .map(|p| {
                (
                    p.pid().as_u32(),
                    p.parent().map(|v| v.as_u32()),
                    p.start_time(),
                )
            })
            .collect();
        let order = process_tree_order(pid, &index);
        if order.is_empty() {
            return Err("process no longer exists".into());
        }
        let own_pid = std::process::id();
        let mut ended = 0usize;
        let mut failed: Vec<u32> = Vec::new();
        for (target, target_start) in &order {
            if *target == own_pid && *target != pid {
                continue;
            }
            let killed = sys
                .process(sysinfo::Pid::from_u32(*target))
                .filter(|p| p.start_time() == *target_start)
                .is_some_and(|p| p.kill());
            if killed {
                ended += 1;
            } else {
                failed.push(*target);
            }
        }
        if failed.is_empty() {
            Ok(ended)
        } else {
            Err(format!(
                "ended {ended} of {} processes in the tree; failed PID(s): {} (permission denied or already exited)",
                order.len(),
                failed
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        }
    }
    /// Change a process's priority class with the same PID + start-time
    /// identity check as ending it, so a reused PID is never retargeted.
    pub fn set_process_priority(
        &mut self,
        pid: u32,
        start_time: u64,
        priority: ProcessPriority,
    ) -> Result<(), String> {
        self.verify_process(pid, start_time, "change a different process")?;
        platform::set_process_priority(pid, priority)
    }
    /// Change a process's CPU affinity mask with the same PID + start-time
    /// identity check as ending it, so a reused PID is never retargeted.
    pub fn set_process_affinity(
        &mut self,
        pid: u32,
        start_time: u64,
        mask: u64,
    ) -> Result<(), String> {
        self.verify_process(pid, start_time, "change a different process")?;
        platform::set_process_affinity(pid, mask)
    }
}
fn apply_bridge_sensor(snap: &mut Snapshot, sensor: &SensorReading) {
    let Some(value) = sensor.value else { return };
    let id = sensor.id.to_lowercase();
    let name = sensor.name.to_lowercase();
    let key = format!("{id} {name}");
    if key.contains("cpu") && key.contains("temp") {
        snap.cpu.temperature_c = Some(value as f32);
    } else if key.contains("cpu") && (key.contains("power") || key.contains("package")) {
        snap.cpu.power_w = Some(value as f32);
    } else if key.contains("cpu") && key.contains("voltage") {
        snap.cpu.voltage_v = Some(value as f32);
    } else if key.contains("cpu") && key.contains("fan") {
        snap.cpu.fan_rpm = Some(value as f32);
    } else if key.contains("pump") {
        snap.cpu.pump_rpm = Some(value as f32);
    } else if key.contains("motherboard") || key.contains("mainboard") {
        snap.motherboard_temperature_c = Some(value as f32);
    } else if key.contains("case") && key.contains("fan") {
        snap.case_fan_rpm = Some(value as f32);
    } else if key.contains("gpu")
        && let Some(gpu) = snap.gpus.first_mut()
    {
        if key.contains("temp") {
            gpu.temperature_c = Some(value as f32);
        } else if key.contains("power") {
            gpu.power_w = Some(value as f32);
        } else if key.contains("fan") {
            gpu.fan_rpm = Some(value as f32);
        } else if key.contains("clock") {
            gpu.clock_mhz = Some(value as u32);
        }
        gpu.source = "sysinfo + sensor bridge".into();
    }
}
fn add_derived_sensors(snap: &mut Snapshot) {
    let primary_gpu = snap.primary_gpu().cloned();
    let mut add =
        |id: &str, name: &str, cat: &str, value: Option<f64>, unit: &str, source: &str| {
            if !snap.sensors.iter().any(|s| s.id == id) {
                snap.sensors.push(SensorReading::new(
                    id,
                    name,
                    cat,
                    value,
                    unit,
                    source,
                    if value.is_some() {
                        Confidence::High
                    } else {
                        Confidence::Unavailable
                    },
                ));
            }
        };
    add(
        "cpu.load",
        "CPU Load",
        "cpu",
        Some(snap.cpu.usage_percent as f64),
        "%",
        "sysinfo",
    );
    add(
        "cpu.temp",
        "CPU Temperature",
        "cpu",
        snap.cpu.temperature_c.map(|v| v as f64),
        "°C",
        "sysinfo Components / sensor bridge",
    );
    add(
        "cpu.power",
        "CPU Power",
        "cpu",
        snap.cpu.power_w.map(|v| v as f64),
        "W",
        "sensor bridge (driver-backed source required)",
    );
    add(
        "cpu.fan",
        "CPU Fan",
        "fan",
        snap.cpu.fan_rpm.map(|v| v as f64),
        "RPM",
        "sensor bridge (Super I/O source required)",
    );
    if let Some(gpu) = primary_gpu {
        add(
            "gpu.load",
            "GPU Load",
            "gpu",
            gpu.usage_percent.map(|v| v as f64),
            "%",
            &gpu.source,
        );
        add(
            "gpu.temp",
            "GPU Temperature",
            "gpu",
            gpu.temperature_c.map(|v| v as f64),
            "°C",
            &gpu.source,
        );
        add(
            "gpu.power",
            "GPU Power",
            "gpu",
            gpu.power_w.map(|v| v as f64),
            "W",
            &gpu.source,
        );
        add(
            "gpu.fan",
            "GPU Fan",
            "fan",
            gpu.fan_rpm.map(|v| v as f64),
            "RPM",
            &gpu.source,
        );
    }
    if let Some(disk) = snap.disks.first() {
        add(
            "disk.activity",
            "Disk Activity",
            "disk",
            disk.activity_percent.map(|v| v as f64),
            "%",
            if disk.activity_source.is_empty() {
                "PDH PhysicalDisk (unavailable)"
            } else {
                &disk.activity_source
            },
        );
        add(
            "disk.queue",
            "Disk Queue Length",
            "disk",
            disk.queue_length.map(|v| v as f64),
            "requests",
            if disk.activity_source.is_empty() {
                "PDH PhysicalDisk (unavailable)"
            } else {
                &disk.activity_source
            },
        );
    }
    add(
        "battery.percent",
        "Battery",
        "battery",
        snap.battery.percent.map(|v| v as f64),
        "%",
        &snap.battery.source,
    );
    add(
        "battery.power",
        "Battery Power",
        "battery",
        snap.battery.power_w.map(|v| v as f64),
        "W",
        &snap.battery.source,
    );
    add(
        "battery.health",
        "Battery Health",
        "battery",
        snap.battery.health_percent.map(|v| v as f64),
        "%",
        &snap.battery.source,
    );
    add(
        "battery.cycles",
        "Battery Cycles",
        "battery",
        snap.battery.cycle_count.map(|v| v as f64),
        "cycles",
        &snap.battery.source,
    );
    add(
        "battery.voltage",
        "Battery Voltage",
        "battery",
        snap.battery.voltage_v.map(|v| v as f64),
        "V",
        &snap.battery.source,
    );
    add(
        "battery.current",
        "Battery Current",
        "battery",
        snap.battery.current_a.map(|v| v as f64),
        "A",
        &snap.battery.source,
    );
    add(
        "mem.committed",
        "Committed Memory",
        "memory",
        snap.memory.committed_bytes.map(|v| v as f64),
        "bytes",
        &snap.system_counts_source,
    );
    add(
        "sys.processes",
        "Processes",
        "system",
        snap.process_count.map(|v| v as f64),
        "processes",
        &snap.system_counts_source,
    );
    add(
        "sys.threads",
        "Threads",
        "system",
        snap.thread_count.map(|v| v as f64),
        "threads",
        &snap.system_counts_source,
    );
    add(
        "sys.handles",
        "Handles",
        "system",
        snap.handle_count.map(|v| v as f64),
        "handles",
        &snap.system_counts_source,
    );
    add(
        "fps",
        "FPS",
        "fps",
        snap.fps
            .available
            .then_some(snap.fps.fps)
            .flatten()
            .map(|v| v as f64),
        "FPS",
        &snap.fps.source,
    );
}

/// Whether a free-text preferred-device setting names `candidate`.
/// The three preferred fields are plain text boxes, so what the user
/// types rarely matches the reported name byte for byte: `wi-fi`
/// for `Wi-Fi`, a trailing space from a paste, `c:` for the mount
/// point `C:\`. Exact matching made those settings silently do
/// nothing — the headline disk/adapter/GPU kept following the
/// largest/busiest/first device with no hint why. Compare trimmed
/// and case-insensitively, ignoring trailing path separators so a
/// drive letter matches with or without its backslash (a bare `/`
/// root still matches only itself). The comparison trims rather
/// than `Settings::normalize`, which runs on every settings-page
/// keystroke and would eat the space inside a name being typed
/// (`Local Area Connection`, `NVIDIA GeForce ...`).
fn preferred_matches(preferred: &str, candidate: &str) -> bool {
    fn key(value: &str) -> String {
        let trimmed = value.trim();
        let stripped = trimmed.trim_end_matches(['/', '\\']);
        if stripped.is_empty() {
            trimmed.to_lowercase()
        } else {
            stripped.to_lowercase()
        }
    }
    !preferred.trim().is_empty() && key(preferred) == key(candidate)
}

/// Order GPUs so the primary GPU (head of the list) is the user's
/// preferred GPU when one is set and present, matched by name or id
/// under the same forgiving comparison as disks and adapters.
fn sort_gpus(gpus: &mut [GpuInfo], preferred: &str) {
    gpus.sort_by_key(|g| {
        if preferred_matches(preferred, &g.name) || preferred_matches(preferred, &g.id) {
            0
        } else {
            1
        }
    });
}

/// Order disks so the primary disk (`Snapshot::primary_disk`, the head
/// of the list) is the user's preferred disk when one is set and
/// present, otherwise the largest volume. The previous code sorted the
/// preferred disk first but `primary_disk` then re-picked by capacity,
/// so the setting changed only the list order, never the headline
/// read/write/activity metrics, alerts or history.
fn sort_disks(disks: &mut [DiskInfo], preferred: &str) {
    let is_preferred = |d: &DiskInfo| {
        preferred_matches(preferred, &d.mount_point) || preferred_matches(preferred, &d.name)
    };
    disks.sort_by(|a, b| {
        is_preferred(b)
            .cmp(&is_preferred(a))
            .then_with(|| b.total_bytes.cmp(&a.total_bytes))
            .then_with(|| a.mount_point.cmp(&b.mount_point))
    });
}

/// Order adapters so the primary network is the user's preferred
/// adapter when one is set and present, otherwise the busiest. The
/// previous code added a flat 1.0 B/s bonus for the preferred adapter
/// and `primary_network` re-picked by throughput, so the setting had
/// no effect at all and the headline rate hopped between adapters
/// (VPN vs Wi-Fi vs Ethernet) from sample to sample.
fn sort_networks(networks: &mut [NetworkInfo], preferred: &str) {
    let is_preferred = |n: &NetworkInfo| preferred_matches(preferred, &n.name);
    networks.sort_by(|a, b| {
        is_preferred(b)
            .cmp(&is_preferred(a))
            .then_with(|| {
                (b.download_bytes_per_sec + b.upload_bytes_per_sec)
                    .total_cmp(&(a.download_bytes_per_sec + a.upload_bytes_per_sec))
            })
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// Why ending `pid` must be refused outright, if it must.
///
/// The tree kill always refused system processes (PID ≤ 4: Idle,
/// System), but the single-process kill had no such guard, and
/// neither path refused ResourcesMonitor itself — yet the process
/// list offers "end process" on every row, including its own.
/// Ending System is at best an access-denied error and at worst a
/// bugcheck on an elevated run; ending itself skips the save-on-exit
/// path, losing settings/history changes since the last periodic
/// save, when closing the window does the same job cleanly. The UI
/// disables the buttons on the same predicate; this is the
/// enforcement behind it.
pub(crate) fn end_process_refusal(pid: u32, own_pid: u32) -> Option<&'static str> {
    if pid <= 4 {
        Some("cannot end a system process (PID ≤ 4)")
    } else if pid == own_pid {
        Some("cannot end ResourcesMonitor itself; close the window instead")
    } else {
        None
    }
}

/// Keep only the counter baselines whose key is still present in the
/// current sample. Baselines are differenced over the elapsed time
/// since the previous sample, so a stale entry is wrong twice over: it
/// is never read again while its owner is gone (unbounded growth over
/// weeks of uptime), and if the owner returns, the accumulated delta
/// divided by one interval reads as a throughput spike. A pruned
/// owner simply restarts from a fresh baseline (rate 0 for one
/// sample), exactly like the first sample after launch.
fn prune_stale<K, V>(map: &mut HashMap<K, V>, mut is_current: impl FnMut(&K) -> bool) {
    map.retain(|key, _| is_current(key));
}

/// Kill order for a process tree: descendants deepest-first, root last,
/// as `(pid, start_time)` pairs. `processes` is `(pid, parent_pid,
/// start_time)` for every known process.
///
/// A child that started before its supposed parent is not adopted: that
/// is the signature of a reused parent PID whose original children were
/// orphaned, and ending them would hit processes the user never picked.
/// One second of slack covers start-time granularity. Cycles in the
/// parent links (corrupt or racing snapshots) terminate via the visited
/// set instead of looping.
pub(crate) fn process_tree_order(
    root: u32,
    processes: &[(u32, Option<u32>, u64)],
) -> Vec<(u32, u64)> {
    use std::collections::{HashMap, HashSet};
    let starts: HashMap<u32, u64> = processes
        .iter()
        .map(|&(pid, _, start)| (pid, start))
        .collect();
    let Some(&root_start) = starts.get(&root) else {
        return Vec::new();
    };
    let mut children: HashMap<u32, Vec<(u32, u64)>> = HashMap::new();
    for &(pid, parent, start) in processes {
        if pid == root {
            continue;
        }
        if let Some(parent) = parent
            && let Some(&parent_start) = starts.get(&parent)
            && start + 1 >= parent_start
        {
            children.entry(parent).or_default().push((pid, start));
        }
    }
    let mut order = Vec::new();
    let mut visited: HashSet<u32> = HashSet::from([root]);
    // Iterative post-order DFS: (pid, start, children_expanded).
    let mut stack = vec![(root, root_start, false)];
    while let Some((pid, start, expanded)) = stack.pop() {
        if expanded {
            order.push((pid, start));
            continue;
        }
        stack.push((pid, start, true));
        if let Some(kids) = children.get(&pid) {
            for &(kid, kid_start) in kids {
                if visited.insert(kid) {
                    stack.push((kid, kid_start, false));
                }
            }
        }
    }
    order
}

#[cfg(test)]
mod process_tree_tests {
    use super::{
        end_process_refusal, process_tree_order, prune_stale, sort_disks, sort_gpus, sort_networks,
    };
    use crate::model::{DiskInfo, GpuInfo, NetworkInfo, Snapshot};
    use std::collections::{HashMap, HashSet};

    #[test]
    fn end_process_refuses_system_and_self_only() {
        // Idle/System and anything in the reserved low range.
        for pid in [0, 4] {
            assert!(end_process_refusal(pid, 1234).is_some(), "pid {pid}");
        }
        // ResourcesMonitor's own row is in the list like any other;
        // ending it would skip the save-on-exit path.
        assert!(end_process_refusal(1234, 1234).is_some());
        // Ordinary processes are endable, including PID 5 (just above
        // the system range) and other instances of the app.
        assert_eq!(end_process_refusal(5, 1234), None);
        assert_eq!(end_process_refusal(4321, 1234), None);
    }

    #[test]
    fn prune_stale_drops_exited_processes_keeps_live_ones() {
        // (pid, start_time) baselines: 11 exited, 10 was reused by a
        // new process with a later start time.
        let mut baselines: HashMap<(u32, u64), (u64, u64)> =
            HashMap::from([((10, 100), (1, 2)), ((11, 100), (3, 4))]);
        let live: HashSet<(u32, u64)> = HashSet::from([(10, 500), (12, 500)]);
        baselines.insert((10, 500), (5, 6));
        prune_stale(&mut baselines, |key| live.contains(key));
        assert_eq!(baselines, HashMap::from([((10, 500), (5, 6))]));
    }

    #[test]
    fn prune_stale_drops_removed_disks_and_adapters() {
        let mut baselines: HashMap<String, (u64, u64)> =
            HashMap::from([("C:\\".to_string(), (1, 2)), ("E:\\".to_string(), (3, 4))]);
        let current: HashSet<&str> = HashSet::from(["C:\\"]);
        prune_stale(&mut baselines, |key| current.contains(key.as_str()));
        assert_eq!(baselines, HashMap::from([("C:\\".to_string(), (1, 2))]));
        // Nothing present: every baseline goes, next sample re-baselines.
        prune_stale(&mut baselines, |_| false);
        assert!(baselines.is_empty());
    }

    #[test]
    fn preferred_disk_is_primary_even_when_smaller() {
        let disk = |mount: &str, total: u64| DiskInfo {
            mount_point: mount.into(),
            total_bytes: total,
            ..Default::default()
        };
        let mut disks = vec![disk("D:\\", 2_000), disk("C:\\", 500)];
        // No preference: largest volume leads, as before.
        sort_disks(&mut disks, "");
        assert_eq!(disks[0].mount_point, "D:\\");
        // A preferred disk leads even though it is smaller, and
        // primary_disk (head of list) follows the setting.
        sort_disks(&mut disks, "C:\\");
        let snap = Snapshot {
            disks,
            ..Default::default()
        };
        assert_eq!(snap.primary_disk().unwrap().mount_point, "C:\\");
        // A preference naming a missing disk falls back to largest.
        let mut disks = vec![disk("C:\\", 500), disk("D:\\", 2_000)];
        sort_disks(&mut disks, "Z:\\");
        assert_eq!(disks[0].mount_point, "D:\\");
    }

    #[test]
    fn preferred_network_is_primary_even_when_quieter() {
        let net = |name: &str, down: f64| NetworkInfo {
            name: name.into(),
            download_bytes_per_sec: down,
            ..Default::default()
        };
        let mut nets = vec![net("Wi-Fi", 10.0), net("VPN", 1_000_000.0)];
        // No preference: busiest adapter leads, as before.
        sort_networks(&mut nets, "");
        assert_eq!(nets[0].name, "VPN");
        // The preferred adapter leads despite being far quieter —
        // the old 1.0 B/s bonus could never achieve this — so the
        // headline rate stays pinned instead of hopping adapters.
        sort_networks(&mut nets, "Wi-Fi");
        let snap = Snapshot {
            networks: nets,
            ..Default::default()
        };
        assert_eq!(snap.primary_network().unwrap().name, "Wi-Fi");
        assert_eq!(snap.metric_value("net.down"), Some(10.0));
        // Equal throughput (both idle) orders deterministically by name.
        let mut nets = vec![net("b", 0.0), net("a", 0.0)];
        sort_networks(&mut nets, "");
        assert_eq!(nets[0].name, "a");
    }

    #[test]
    fn preferred_device_matching_forgives_case_spaces_and_drive_slash() {
        // The preferred fields are free-text boxes; exact matching
        // made `wi-fi`, a pasted trailing space, or `c:` for `C:\\`
        // silently name nothing.
        let disk = |mount: &str, total: u64| DiskInfo {
            mount_point: mount.into(),
            total_bytes: total,
            ..Default::default()
        };
        for preferred in ["c:", "C:", " c:\\ ", "C:/"] {
            let mut disks = vec![disk("D:\\", 2_000), disk("C:\\", 500)];
            sort_disks(&mut disks, preferred);
            assert_eq!(disks[0].mount_point, "C:\\", "preferred {preferred:?}");
        }
        // A bare root still matches only itself, not every mount.
        let mut disks = vec![disk("/home", 2_000), disk("/", 500)];
        sort_disks(&mut disks, " / ");
        assert_eq!(disks[0].mount_point, "/");

        let net = |name: &str, down: f64| NetworkInfo {
            name: name.into(),
            download_bytes_per_sec: down,
            ..Default::default()
        };
        let mut nets = vec![net("Wi-Fi", 10.0), net("VPN", 1_000_000.0)];
        sort_networks(&mut nets, " wi-fi ");
        assert_eq!(nets[0].name, "Wi-Fi");
        // Whitespace-only names nothing: busiest still leads.
        sort_networks(&mut nets, "   ");
        assert_eq!(nets[0].name, "VPN");

        let gpu = |id: &str, name: &str| GpuInfo {
            id: id.into(),
            name: name.into(),
            ..Default::default()
        };
        let mut gpus = vec![
            gpu("0000:00:02.0", "Intel UHD Graphics"),
            gpu("0000:01:00.0", "NVIDIA GeForce RTX 4070"),
        ];
        sort_gpus(&mut gpus, "nvidia geforce rtx 4070 ");
        assert_eq!(gpus[0].id, "0000:01:00.0");
        sort_gpus(&mut gpus, "0000:00:02.0");
        assert_eq!(gpus[0].name, "Intel UHD Graphics");
    }

    #[test]
    fn deepest_first_root_last() {
        // 10 -> 11 -> 12, 10 -> 13; 99 unrelated.
        let processes = [
            (10, Some(1), 100),
            (11, Some(10), 101),
            (12, Some(11), 102),
            (13, Some(10), 103),
            (99, Some(1), 100),
        ];
        let order = process_tree_order(10, &processes);
        let pids: Vec<u32> = order.iter().map(|&(pid, _)| pid).collect();
        assert_eq!(pids.len(), 4);
        assert_eq!(pids.last(), Some(&10));
        assert!(pids.iter().position(|&p| p == 12) < pids.iter().position(|&p| p == 11));
        assert!(!pids.contains(&99));
        // Start times travel with the PIDs for the identity re-check.
        assert!(order.contains(&(12, 102)));
    }

    #[test]
    fn orphan_of_reused_parent_pid_is_not_adopted() {
        // Root 10 started at 500; 11 claims parent 10 but started long
        // before it, so it belonged to the previous owner of PID 10.
        // 12 started with the root and is a real child.
        let processes = [
            (10, Some(1), 500),
            (11, Some(10), 100),
            (12, Some(10), 500),
            (13, Some(11), 101),
        ];
        let pids: Vec<u32> = process_tree_order(10, &processes)
            .iter()
            .map(|&(pid, _)| pid)
            .collect();
        assert_eq!(pids, vec![12, 10]);
    }

    #[test]
    fn parent_cycle_terminates_and_missing_root_is_empty() {
        let processes = [(10, Some(11), 100), (11, Some(10), 100)];
        let pids: Vec<u32> = process_tree_order(10, &processes)
            .iter()
            .map(|&(pid, _)| pid)
            .collect();
        assert_eq!(pids, vec![11, 10]);
        assert!(process_tree_order(42, &processes).is_empty());
    }
}
