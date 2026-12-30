use crate::model::{HistoryPoint, Snapshot};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TrafficDay {
    pub download_bytes: u64,
    pub upload_bytes: u64,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PersistedState {
    pub history: Vec<HistoryPoint>,
    pub traffic: BTreeMap<String, TrafficDay>,
    pub last_network_totals: BTreeMap<String, (u64, u64)>,
}
/// History retention: 7 days, at most 100k points (the cap binds
/// first at fast refresh rates).
const HISTORY_WINDOW_MS: i64 = 7 * 24 * 60 * 60 * 1000;
const MAX_HISTORY_POINTS: usize = 100_000;
/// Daily traffic totals are kept for a year. They used to be kept
/// forever: one map entry per day, re-serialized on every 30 s save
/// and listed in full on the history page, growing without bound
/// for as long as the app was installed.
const TRAFFIC_RETENTION_DAYS: i64 = 365;
/// Points timestamped further than this into the future are not
/// real samples — the clock was wrong when they were recorded (or
/// the file was hand-edited). Kept, they survive every retention
/// pass until wall-clock time catches up, stretching the history
/// chart's time axis and sitting at the end of the replay range.
const FUTURE_GRACE_MS: i64 = 5 * 60 * 1000;

pub struct HistoryStore {
    pub state: PersistedState,
    path: PathBuf,
    last_saved: std::time::Instant,
    session_download: u64,
    session_upload: u64,
    /// Timestamp of the previous recorded snapshot, for scaling the
    /// plausible-traffic cap to the actual gap between samples.
    last_recorded_ms: Option<i64>,
}
impl HistoryStore {
    pub fn load(data_dir: &Path) -> Self {
        let path = data_dir.join("history.json");
        // Same rule as settings: an unparseable history file is moved
        // aside, not silently replaced by the next periodic save.
        // Bounded well past a full 100k-point history (~25 MiB
        // compact): an oversized file is preserved aside as corrupt
        // below instead of being allocated whole at startup.
        let mut state = match crate::util::read_text_file_bounded(&path, 64 * 1024 * 1024) {
            Ok(text) => match parse_persisted_state(&text) {
                Some(state) => state,
                None => {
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
        sanitize_loaded(&mut state, chrono::Utc::now().timestamp_millis());
        Self {
            state,
            path,
            last_saved: std::time::Instant::now(),
            session_download: 0,
            session_upload: 0,
            last_recorded_ms: None,
        }
    }
    pub fn record(&mut self, snapshot: &Snapshot) {
        // History is kept sorted by timestamp (load sanitizes it,
        // samples append in order), so retention is a prefix drain
        // instead of a full retain scan over up to 100k points on
        // every sample. A backwards clock jump inserts the sample
        // at its sorted position rather than breaking the invariant.
        let point = HistoryPoint::from(snapshot);
        match self.state.history.last() {
            Some(last) if point.timestamp_unix_ms < last.timestamp_unix_ms => {
                let at = self
                    .state
                    .history
                    .partition_point(|p| p.timestamp_unix_ms <= point.timestamp_unix_ms);
                self.state.history.insert(at, point);
            }
            _ => self.state.history.push(point),
        }
        let cutoff = chrono::Utc::now().timestamp_millis() - HISTORY_WINDOW_MS;
        let expired = self
            .state
            .history
            .partition_point(|p| p.timestamp_unix_ms < cutoff);
        self.state.history.drain(0..expired);
        if self.state.history.len() > MAX_HISTORY_POINTS {
            let excess = self.state.history.len() - MAX_HISTORY_POINTS;
            self.state.history.drain(0..excess);
        }
        prune_traffic(&mut self.state.traffic, chrono::Local::now().date_naive());
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        // The plausible-delta cap scales with the gap since the
        // previous recorded sample. A fixed 10 GiB cap silently
        // dropped whole intervals on fast links: hidden collection
        // runs at up to 60 s (2.5 GbE moves ~19 GB in that time),
        // and while the window is minimized the bounded snapshot
        // queue drops samples, so the next recorded one legitimately
        // carries hours of cumulative counters. 2 GiB/s per
        // direction (~16 Gbit/s) is beyond consumer links yet still
        // catches a counter that jumped implausibly in one interval.
        let gap_secs = self
            .last_recorded_ms
            .map(|last| (snapshot.timestamp_unix_ms - last).max(0) as u64 / 1000)
            .unwrap_or(0);
        self.last_recorded_ms = Some(snapshot.timestamp_unix_ms);
        let cap = plausible_delta_cap(gap_secs);
        for network in &snapshot.networks {
            if let Some(prev) = self.state.last_network_totals.get(&network.name).copied() {
                // Each direction is judged on its own: one counter
                // glitching must not discard the other's real bytes.
                // Saturating adds: a hand-edited total near u64::MAX
                // must not overflow-panic (debug) or wrap (release).
                let down = network.received_total_bytes.saturating_sub(prev.0);
                let up = network.transmitted_total_bytes.saturating_sub(prev.1);
                let down = if down <= cap { down } else { 0 };
                let up = if up <= cap { up } else { 0 };
                if down > 0 || up > 0 {
                    let day = self.state.traffic.entry(today.clone()).or_default();
                    day.download_bytes = day.download_bytes.saturating_add(down);
                    day.upload_bytes = day.upload_bytes.saturating_add(up);
                    self.session_download = self.session_download.saturating_add(down);
                    self.session_upload = self.session_upload.saturating_add(up);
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
        let text = serde_json::to_string(&self.state).map_err(|e| e.to_string())?;
        crate::util::write_file_atomically(&self.path, text.as_bytes())
            .map_err(|e| e.to_string())?;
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
/// Parse a persisted state entry by entry. The whole-document
/// deserialize used to make one malformed entry — a point whose
/// field changed type across versions, a `null` where a plain
/// number belongs after a hand edit or a merge, a traffic day
/// written by another tool — fail the entire file, so all 7 days
/// of history and a year of traffic totals reset to defaults
/// (the original survived only as `.corrupt`). Now each history
/// point and traffic day is parsed on its own: malformed entries
/// are dropped, the rest load. A document that is not a JSON
/// object at all is still corrupt as a whole (`None`), so the
/// caller preserves it aside instead of silently replacing it.
/// `last_network_totals` is not read back at all: baselines never
/// carry over a restart (see `load`), so a malformed section
/// there cannot take the history down with it either.
fn parse_persisted_state(text: &str) -> Option<PersistedState> {
    let value = crate::util::parse_json_value(text)?;
    let serde_json::Value::Object(mut root) = value else {
        return None;
    };
    let history = match root.remove("history") {
        Some(serde_json::Value::Array(entries)) => entries
            .into_iter()
            .filter_map(|entry| serde_json::from_value::<HistoryPoint>(entry).ok())
            .collect(),
        _ => Vec::new(),
    };
    let traffic = match root.remove("traffic") {
        Some(serde_json::Value::Object(days)) => days
            .into_iter()
            .filter_map(|(day, value)| {
                serde_json::from_value::<TrafficDay>(value)
                    .ok()
                    .map(|totals| (day, totals))
            })
            .collect(),
        _ => BTreeMap::new(),
    };
    Some(PersistedState {
        history,
        traffic,
        last_network_totals: BTreeMap::new(),
    })
}

/// Bring a loaded state inside the same bounds `record` maintains.
/// A history.json written by an older build, recorded while the
/// system clock was wrong, or hand-edited could otherwise load
/// unsorted (breaking the chart/replay ordering and the prefix
/// retention), over the point cap, or with future-dated points that
/// no retention pass would ever remove.
fn sanitize_loaded(state: &mut PersistedState, now_ms: i64) {
    // Values get the same treatment `HistoryPoint::from` gives a
    // fresh sample. A hand-edited or merged file can carry numbers
    // no sample could produce — `1e300` is a finite `f64` but
    // overflows the `f32` percent fields to infinity, a percent
    // of -5 or 150, a negative rate — and they used to load
    // verbatim: the replay readout showed `inf%`, CSV export
    // wrote `inf`, `/api/history` served `null` for the plain
    // fields, and the next save wrote that `null` back to disk so
    // the point silently dropped on the following start.
    // Non-finite plain fields record 0 and optional fields become
    // unavailable, exactly as at record time; percents clamp to
    // 0–100 and rates/fps cannot be negative. Temperatures only
    // need the finite check (a sub-zero reading is not impossible).
    fn percent(v: f32) -> f32 {
        if v.is_finite() {
            v.clamp(0.0, 100.0)
        } else {
            0.0
        }
    }
    fn opt_percent(v: Option<f32>) -> Option<f32> {
        v.filter(|x| x.is_finite()).map(|x| x.clamp(0.0, 100.0))
    }
    fn rate(v: f64) -> f64 {
        if v.is_finite() && v > 0.0 { v } else { 0.0 }
    }
    for point in &mut state.history {
        point.cpu_percent = percent(point.cpu_percent);
        point.cpu_temp_c = point.cpu_temp_c.filter(|x| x.is_finite());
        point.gpu_percent = opt_percent(point.gpu_percent);
        point.gpu_temp_c = point.gpu_temp_c.filter(|x| x.is_finite());
        point.memory_percent = percent(point.memory_percent);
        point.disk_read_bps = rate(point.disk_read_bps);
        point.disk_write_bps = rate(point.disk_write_bps);
        point.net_down_bps = rate(point.net_down_bps);
        point.net_up_bps = rate(point.net_up_bps);
        point.fps = point.fps.filter(|x| x.is_finite() && *x >= 0.0);
        point.battery_percent = opt_percent(point.battery_percent);
    }
    state
        .history
        .retain(|p| p.timestamp_unix_ms <= now_ms + FUTURE_GRACE_MS);
    state.history.sort_by_key(|p| p.timestamp_unix_ms);
    let cutoff = now_ms - HISTORY_WINDOW_MS;
    let expired = state
        .history
        .partition_point(|p| p.timestamp_unix_ms < cutoff);
    state.history.drain(0..expired);
    if state.history.len() > MAX_HISTORY_POINTS {
        let excess = state.history.len() - MAX_HISTORY_POINTS;
        state.history.drain(0..excess);
    }
    prune_traffic(&mut state.traffic, chrono::Local::now().date_naive());
}

/// Drop daily traffic totals outside the retention year, plus keys
/// that are not dates at all (hand-edited file). One day of future
/// grace: travelling across time zones can make yesterday's "today"
/// briefly tomorrow's date, and that day's totals are real.
fn prune_traffic(traffic: &mut BTreeMap<String, TrafficDay>, today: chrono::NaiveDate) {
    let oldest = today - chrono::Duration::days(TRAFFIC_RETENTION_DAYS);
    let newest = today + chrono::Duration::days(1);
    traffic.retain(|day, _| {
        chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d")
            .is_ok_and(|date| date >= oldest && date <= newest)
    });
}

/// Largest counter delta between two recorded samples that is
/// still counted as traffic: a 10 GiB floor for back-to-back
/// samples, growing at 2 GiB/s of gap (see `record`).
fn plausible_delta_cap(gap_secs: u64) -> u64 {
    const GIB: u64 = 1024 * 1024 * 1024;
    (10 * GIB).saturating_add(gap_secs.saturating_mul(2 * GIB))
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
    fn traffic_cap_scales_with_sample_gap_and_directions_are_independent() {
        use crate::model::NetworkInfo;
        let dir = std::env::temp_dir().join(format!("rm-traffic-cap-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let gib = 1024 * 1024 * 1024u64;
        let base = chrono::Utc::now().timestamp_millis();
        let snapshot = |at_ms: i64, down: u64, up: u64| Snapshot {
            timestamp_unix_ms: at_ms,
            networks: vec![NetworkInfo {
                name: "eth0".into(),
                received_total_bytes: down,
                transmitted_total_bytes: up,
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut h = HistoryStore::load(&dir);
        // Baseline, then a 60 s hidden-collection gap on a fast
        // link: 20 GiB down exceeds the old fixed 10 GiB cap and
        // used to be dropped whole (upload with it).
        h.record(&snapshot(base, 0, 0));
        h.record(&snapshot(base + 60_000, 20 * gib, 5 * gib));
        assert_eq!(h.session(), (20 * gib, 5 * gib));
        // A one-second jump of 100 GiB is a counter glitch, not
        // traffic — but the plausible upload in the same sample
        // still counts.
        h.record(&snapshot(base + 61_000, 120 * gib, 5 * gib + 1_000));
        assert_eq!(h.session(), (20 * gib, 5 * gib + 1_000));
        // The cap itself: floor for immediate samples, growing
        // with the gap, saturating instead of overflowing.
        assert_eq!(plausible_delta_cap(0), 10 * gib);
        assert_eq!(plausible_delta_cap(60), 130 * gib);
        assert_eq!(plausible_delta_cap(u64::MAX), u64::MAX);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn loaded_history_is_sanitized() {
        let now = chrono::Utc::now().timestamp_millis();
        let point = |timestamp_unix_ms: i64| HistoryPoint {
            timestamp_unix_ms,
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
        };
        let today = chrono::Local::now().date_naive();
        let day = |offset: i64| {
            (today + chrono::Duration::days(offset))
                .format("%Y-%m-%d")
                .to_string()
        };
        let mut state = PersistedState {
            // Unsorted, one expired, one far-future (wrong clock),
            // one inside the future grace.
            history: vec![
                point(now - 1_000),
                point(now - HISTORY_WINDOW_MS - 1),
                point(now + 24 * 60 * 60 * 1000),
                point(now - 2_000),
                point(now + 60_000),
            ],
            traffic: BTreeMap::from([
                (day(0), TrafficDay::default()),
                (day(-TRAFFIC_RETENTION_DAYS), TrafficDay::default()),
                (day(-TRAFFIC_RETENTION_DAYS - 1), TrafficDay::default()),
                (day(1), TrafficDay::default()),
                (day(30), TrafficDay::default()),
                ("not-a-date".into(), TrafficDay::default()),
            ]),
            last_network_totals: BTreeMap::new(),
        };
        sanitize_loaded(&mut state, now);
        let stamps: Vec<i64> = state.history.iter().map(|p| p.timestamp_unix_ms).collect();
        assert_eq!(stamps, vec![now - 2_000, now - 1_000, now + 60_000]);
        let days: Vec<&String> = state.traffic.keys().collect();
        assert_eq!(days, vec![&day(-TRAFFIC_RETENTION_DAYS), &day(0), &day(1)]);
    }
    #[test]
    fn partial_nested_fields_do_not_reset_history() {
        // A day missing one direction, a point missing newer
        // fields, or a state missing a whole section must not
        // fail the parse and take all 7 days of history with it.
        let now = chrono::Utc::now().timestamp_millis();
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let text = format!(
            r#"{{"history":[{{"timestamp_unix_ms":{now},"cpu_percent":42.0}}],
                 "traffic":{{"{today}":{{"download_bytes":123}}}}}}"#
        );
        let mut state: PersistedState = serde_json::from_str(&text).unwrap();
        sanitize_loaded(&mut state, now);
        assert_eq!(state.history.len(), 1);
        assert_eq!(state.history[0].cpu_percent, 42.0);
        assert_eq!(state.history[0].memory_percent, 0.0);
        assert_eq!(state.history[0].fps, None);
        let day = &state.traffic[&today];
        assert_eq!(day.download_bytes, 123);
        assert_eq!(day.upload_bytes, 0);
        assert!(state.last_network_totals.is_empty());
    }

    #[test]
    fn malformed_entries_degrade_individually_not_the_whole_history() {
        // One malformed entry used to fail the whole-document
        // parse and reset all 7 days of history plus the traffic
        // totals to defaults. Bad points/days now drop alone;
        // the good entries around them load.
        let now = chrono::Utc::now().timestamp_millis();
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let text = format!(
            r#"{{"history":[
                  {{"timestamp_unix_ms":{now},"cpu_percent":42.0}},
                  {{"timestamp_unix_ms":{now},"cpu_percent":"fast"}},
                  {{"timestamp_unix_ms":{now},"memory_percent":null}},
                  "not-a-point",
                  {{"timestamp_unix_ms":{},"cpu_percent":7.0}}
                ],
                "traffic":{{"{today}":{{"download_bytes":123}},
                            "2026-01-01":{{"download_bytes":"lots"}}}},
                "last_network_totals":{{"eth0":"garbage"}}}}"#,
            now - 1_000
        );
        let mut state = parse_persisted_state(&text).expect("object document loads");
        sanitize_loaded(&mut state, now);
        let cpus: Vec<f32> = state.history.iter().map(|p| p.cpu_percent).collect();
        assert_eq!(cpus, vec![7.0, 42.0]);
        assert_eq!(state.traffic.len(), 1);
        assert_eq!(state.traffic[&today].download_bytes, 123);
        // A document that is not a JSON object is still corrupt
        // as a whole, so the caller preserves it aside.
        assert!(parse_persisted_state("[{\"timestamp").is_none());
        assert!(parse_persisted_state("[1,2,3]").is_none());
        assert!(parse_persisted_state("\"history\"").is_none());
        // An empty object is a valid empty state, as before.
        let empty = parse_persisted_state("{}").unwrap();
        assert!(empty.history.is_empty() && empty.traffic.is_empty());
    }

    #[test]
    fn loaded_history_values_are_sanitized_like_fresh_samples() {
        // One overflow literal (`1e999`) anywhere used to fail
        // the whole-document `Value` parse before the
        // entry-by-entry degrade could run, so all 7 days of
        // history and the traffic totals reset as "corrupt".
        // Now the overflow point drops alone and the rest loads.
        // Values no fresh sample records (`1e300` overflowing an
        // f32 percent to infinity, negative percents/rates,
        // percents past 100) are sanitized instead of showing
        // `inf%` in replay / `inf` in CSV / `null` in
        // /api/history and persisting that `null` on next save.
        let now = chrono::Utc::now().timestamp_millis();
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let text = format!(
            r#"{{"history":[
                  {{"timestamp_unix_ms":{},"cpu_percent":1e999}},
                  {{"timestamp_unix_ms":{now},
                    "cpu_percent":1e300,"cpu_temp_c":-1e300,
                    "gpu_percent":150.0,"gpu_temp_c":61.5,
                    "memory_percent":-5.0,"disk_read_bps":-100.0,
                    "disk_write_bps":1e300,"net_down_bps":2048.0,
                    "net_up_bps":-1.0,"fps":-30.0,
                    "battery_percent":1e300}}
                ],
                "traffic":{{"{today}":{{"download_bytes":123}}}},
                "last_network_totals":{{"eth0":[1e999,0]}}}}"#,
            now - 1_000
        );
        let mut state = parse_persisted_state(&text).expect("overflow does not corrupt the file");
        sanitize_loaded(&mut state, now);
        assert_eq!(state.history.len(), 1, "overflow point drops alone");
        assert_eq!(state.traffic[&today].download_bytes, 123);
        let point = &state.history[0];
        assert_eq!(point.cpu_percent, 0.0);
        assert_eq!(point.cpu_temp_c, None);
        assert_eq!(point.gpu_percent, Some(100.0));
        assert_eq!(point.gpu_temp_c, Some(61.5));
        assert_eq!(point.memory_percent, 0.0);
        assert_eq!(point.disk_read_bps, 0.0);
        // A finite-but-absurd rate is kept as recorded; only
        // non-finite and negative rates are impossible samples.
        assert_eq!(point.disk_write_bps, 1e300);
        assert_eq!(point.net_down_bps, 2048.0);
        assert_eq!(point.net_up_bps, 0.0);
        assert_eq!(point.fps, None);
        assert_eq!(point.battery_percent, None);
        // The sanitized point round-trips through JSON with no
        // `null` in a plain field.
        let json = serde_json::to_string(point).unwrap();
        let back: HistoryPoint = serde_json::from_str(&json).unwrap();
        assert_eq!(back.net_down_bps, 2048.0);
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
