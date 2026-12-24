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
        let state = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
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
