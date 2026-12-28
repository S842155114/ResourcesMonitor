use crate::model::{HistoryPoint, Snapshot};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TrafficDay {
    pub download_bytes: u64,
    pub upload_bytes: u64,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PersistedState {
    pub history: Vec<HistoryPoint>,
    pub traffic: BTreeMap<String, TrafficDay>,
    pub last_network_totals: BTreeMap<String, (u64, u64)>,
}
pub struct HistoryStore {
    pub state: PersistedState,
    path: PathBuf,
    last_saved: std::time::Instant,
    session_download: u64,
    session_upload: u64,
}
impl HistoryStore {
    pub fn load(data_dir: &Path) -> Self {
        let path = data_dir.join("history.json");
        // Same rule as settings: an unparseable history file is moved
        // aside, not silently replaced by the next periodic save.
        let mut state = match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str(&text) {
                Ok(state) => state,
                Err(_) => {
                    crate::util::preserve_corrupt_file(&path);
                    PersistedState::default()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => PersistedState::default(),
            Err(_) => {
                crate::util::preserve_corrupt_file(&path);
                PersistedState::default()
            }
        };
        // Counter baselines from a previous run must not carry over:
        // the first sample after startup would otherwise attribute
        // every byte transferred while the app was closed (possibly
        // days of other programs' traffic) to "today" and to this
        // session. Gaps are not back-filled — the first sample only
        // re-baselines, exactly like the first sample of a fresh
        // install. The persisted field stays for file compatibility.
        state.last_network_totals.clear();
        Self {
            state,
            path,
            last_saved: std::time::Instant::now(),
            session_download: 0,
            session_upload: 0,
        }
    }
    pub fn record(&mut self, snapshot: &Snapshot) {
        self.state.history.push(HistoryPoint::from(snapshot));
        let cutoff = chrono::Utc::now().timestamp_millis() - 7 * 24 * 60 * 60 * 1000;
        self.state.history.retain(|p| p.timestamp_unix_ms >= cutoff);
        if self.state.history.len() > 100_000 {
            let excess = self.state.history.len() - 100_000;
            self.state.history.drain(0..excess);
        }
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        for network in &snapshot.networks {
            if let Some(prev) = self.state.last_network_totals.get(&network.name).copied() {
                let down = network.received_total_bytes.saturating_sub(prev.0);
                let up = network.transmitted_total_bytes.saturating_sub(prev.1);
                // Ignore counter resets / implausible jumps between samples.
                if down < 10 * 1024 * 1024 * 1024 && up < 10 * 1024 * 1024 * 1024 {
                    let day = self.state.traffic.entry(today.clone()).or_default();
                    day.download_bytes += down;
                    day.upload_bytes += up;
                    self.session_download += down;
                    self.session_upload += up;
                }
            }
            self.state.last_network_totals.insert(
                network.name.clone(),
                (
                    network.received_total_bytes,
                    network.transmitted_total_bytes,
                ),
            );
        }
        // Drop baselines for adapters that are gone. If one later
        // reappears (VPN reconnect, USB NIC replugged), its counters
        // may have kept counting — or reset — in the meantime;
        // differencing against the stale baseline would dump that
        // whole gap into today/session (or hide it behind a reset).
        // Reappearing adapters re-baseline on their first sample,
        // same as at startup.
        self.state
            .last_network_totals
            .retain(|name, _| snapshot.networks.iter().any(|n| &n.name == name));
        if self.last_saved.elapsed() > std::time::Duration::from_secs(30) {
            let _ = self.save();
        }
    }
    pub fn save(&mut self) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(
            &tmp,
            serde_json::to_string(&self.state).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        std::fs::rename(tmp, &self.path).map_err(|e| e.to_string())?;
        self.last_saved = std::time::Instant::now();
        Ok(())
    }
    pub fn today(&self) -> TrafficDay {
        self.state
            .traffic
            .get(&chrono::Local::now().format("%Y-%m-%d").to_string())
            .cloned()
            .unwrap_or_default()
    }
    pub fn session(&self) -> (u64, u64) {
        (self.session_download, self.session_upload)
    }
    pub fn export_csv(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out = String::from(
            "timestamp_unix_ms,cpu_percent,cpu_temp_c,gpu_percent,gpu_temp_c,memory_percent,disk_read_bps,disk_write_bps,net_down_bps,net_up_bps,fps,battery_percent\n",
        );
        for p in &self.state.history {
            out.push_str(&format!(
                "{},{:.2},{},{},{},{:.2},{:.0},{:.0},{:.0},{:.0},{},{}\n",
                p.timestamp_unix_ms,
                p.cpu_percent,
                opt(p.cpu_temp_c),
                opt(p.gpu_percent),
                opt(p.gpu_temp_c),
                p.memory_percent,
                p.disk_read_bps,
                p.disk_write_bps,
                p.net_down_bps,
                p.net_up_bps,
                opt(p.fps),
                opt(p.battery_percent)
            ));
        }
        std::fs::write(path, out).map_err(|e| e.to_string())
    }
}
fn opt(v: Option<f32>) -> String {
    v.map(|x| format!("{x:.2}")).unwrap_or_default()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn corrupt_history_is_preserved_not_overwritten() {
        let dir =
            std::env::temp_dir().join(format!("rm-corrupt-history-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("history.json"), "[{\"timestamp").unwrap();
        let mut h = HistoryStore::load(&dir);
        assert!(h.state.history.is_empty());
        h.save().unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("history.json.corrupt")).unwrap(),
            "[{\"timestamp"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn traffic_before_startup_is_not_back_filled() {
        use crate::model::NetworkInfo;
        let dir = std::env::temp_dir().join(format!("rm-traffic-gap-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Previous run left a baseline of 1_000/500 bytes; while the
        // app was closed the adapter moved megabytes for other
        // programs. None of that may land in today/session.
        std::fs::write(
            dir.join("history.json"),
            r#"{"history":[],"traffic":{},"last_network_totals":{"eth0":[1000,500]}}"#,
        )
        .unwrap();
        let snapshot = |down: u64, up: u64| Snapshot {
            networks: vec![NetworkInfo {
                name: "eth0".into(),
                received_total_bytes: down,
                transmitted_total_bytes: up,
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut h = HistoryStore::load(&dir);
        h.record(&snapshot(5_000_000, 2_000_000));
        assert_eq!(h.session(), (0, 0));
        assert_eq!(h.today().download_bytes, 0);
        assert_eq!(h.today().upload_bytes, 0);
        // Deltas observed while running still count.
        h.record(&snapshot(5_001_000, 2_000_500));
        assert_eq!(h.session(), (1_000, 500));
        assert_eq!(h.today().download_bytes, 1_000);
        // An adapter that disappears and reappears re-baselines
        // instead of dumping the gap into today/session.
        h.record(&Snapshot::default());
        h.record(&snapshot(9_000_000, 4_000_000));
        assert_eq!(h.session(), (1_000, 500));
        h.record(&snapshot(9_002_000, 4_001_000));
        assert_eq!(h.session(), (3_000, 1_500));
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn csv_header() {
        let dir = std::env::temp_dir().join("rm-history-test");
        let mut h = HistoryStore::load(&dir);
        h.state.history.push(HistoryPoint {
            timestamp_unix_ms: 1,
            cpu_percent: 1.0,
            cpu_temp_c: None,
            gpu_percent: None,
            gpu_temp_c: None,
            memory_percent: 2.0,
            disk_read_bps: 0.0,
            disk_write_bps: 0.0,
            net_down_bps: 0.0,
            net_up_bps: 0.0,
            fps: None,
            battery_percent: None,
        });
        let p = dir.join("x.csv");
        h.export_csv(&p).unwrap();
        assert!(std::fs::read_to_string(p).unwrap().contains("cpu_percent"));
    }
}
