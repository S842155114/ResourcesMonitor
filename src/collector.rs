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
    prev_process_disk: HashMap<String, (u64, u64)>,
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
                    .with_exe(sysinfo::UpdateKind::OnlyIfNotSet),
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
            };
            let mut processes: Vec<ProcessInfo> = sys
                .processes()
                .values()
                .map(|p| {
                    let usage = p.disk_usage();
                    let identity = format!("{}:{}", p.pid().as_u32(), p.start_time());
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
            if !settings.preferred_disk.is_empty() {
                snap.disks.sort_by_key(|d| {
                    if d.mount_point == settings.preferred_disk || d.name == settings.preferred_disk
                    {
                        0
                    } else {
                        1
                    }
                });
            }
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
            snap.networks.sort_by(|a, b| {
                let preferred = |n: &NetworkInfo| {
                    if !settings.preferred_network.is_empty()
                        && n.name == settings.preferred_network
                    {
                        1.0
                    } else {
                        0.0
                    }
                };
                (preferred(b) + b.download_bytes_per_sec + b.upload_bytes_per_sec)
                    .total_cmp(&(preferred(a) + a.download_bytes_per_sec + a.upload_bytes_per_sec))
            });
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
            if !settings.preferred_gpu.is_empty() {
                snap.gpus.sort_by_key(|g| {
                    if g.name == settings.preferred_gpu || g.id == settings.preferred_gpu {
                        0
                    } else {
                        1
                    }
                });
            }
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
        snap.battery = platform::battery();
        snap.fps = self
            .presentmon
            .poll(settings.fps_enabled, &settings.presentmon_path);
        add_derived_sensors(&mut snap);
        snap
    }
    pub fn kill_process(&mut self, pid: u32, start_time: u64) -> Result<(), String> {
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
            return Err("PID was reused; refusing to end a different process".into());
        }
        if process.kill() {
            Ok(())
        } else {
            Err("failed to end process (permission denied or already exited)".into())
        }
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
        "fps",
        "FPS",
        "fps",
        snap.fps.fps.map(|v| v as f64),
        "FPS",
        &snap.fps.source,
    );
}
