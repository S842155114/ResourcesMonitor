use crate::config::AlertRule;
use crate::model::Snapshot;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Event {
    pub timestamp_unix_ms: i64,
    pub severity: String,
    pub title: String,
    pub detail: String,
    pub metric: String,
    pub value: Option<f64>,
}
struct RuleState {
    since_ms: Option<i64>,
    last_fired_ms: i64,
    active: bool,
}
impl Default for RuleState {
    fn default() -> Self {
        Self {
            since_ms: None,
            last_fired_ms: i64::MIN / 2,
            active: false,
        }
    }
}
/// Minimum gap between two "sudden increase" events for the same metric.
/// Without it a download ramping up over several samples fires one event
/// per sample and flushes the bounded event log.
const JUMP_COOLDOWN_MS: i64 = 60_000;
#[derive(Default)]
pub struct AnomalyEngine {
    states: HashMap<String, RuleState>,
    previous: HashMap<String, f64>,
    last_jump_ms: HashMap<String, i64>,
    pub events: Vec<Event>,
}
impl AnomalyEngine {
    pub fn evaluate(
        &mut self,
        snapshot: &Snapshot,
        rules: &[AlertRule],
        temp_threshold: f32,
        temp_enabled: bool,
    ) -> Vec<Event> {
        let mut fired = Vec::new();
        for rule in rules.iter().filter(|r| r.enabled) {
            let Some(value) = snapshot.metric_value(&rule.metric) else {
                // Unavailable is not "still matching": reset the sustained
                // timer so the gap cannot count toward duration_secs when
                // the metric comes back, and clear active so a later match
                // can fire again. last_fired_ms stays for the cooldown.
                if let Some(state) = self.states.get_mut(&rule.id) {
                    state.since_ms = None;
                    state.active = false;
                }
                continue;
            };
            let matched = match rule.operator.as_str() {
                ">" => value > rule.threshold,
                ">=" => value >= rule.threshold,
                "<" => value < rule.threshold,
                "<=" => value <= rule.threshold,
                _ => value >= rule.threshold,
            };
            let state = self.states.entry(rule.id.clone()).or_default();
            if matched {
                let since = *state.since_ms.get_or_insert(snapshot.timestamp_unix_ms);
                let sustained =
                    snapshot.timestamp_unix_ms - since >= (rule.duration_secs as i64) * 1000;
                let cooled = snapshot.timestamp_unix_ms - state.last_fired_ms
                    >= (rule.cooldown_secs as i64) * 1000;
                if sustained && cooled && !state.active {
                    state.active = true;
                    state.last_fired_ms = snapshot.timestamp_unix_ms;
                    let culprit = top_process(snapshot, &rule.metric);
                    fired.push(Event {
                        timestamp_unix_ms: snapshot.timestamp_unix_ms,
                        severity: "warning".into(),
                        title: rule.name.clone(),
                        detail: format!(
                            "{} = {:.1} for at least {}s. {}",
                            rule.metric, value, rule.duration_secs, culprit
                        ),
                        metric: rule.metric.clone(),
                        value: Some(value),
                    });
                }
            } else {
                state.since_ms = None;
                state.active = false;
            }
        }
        if temp_enabled {
            for (metric, value) in [
                ("cpu.temp", snapshot.cpu.temperature_c),
                (
                    "gpu.temp",
                    snapshot.primary_gpu().and_then(|g| g.temperature_c),
                ),
                ("mobo.temp", snapshot.motherboard_temperature_c),
            ] {
                if let Some(value) = value.filter(|v| *v >= temp_threshold) {
                    let id = format!("temp-{metric}");
                    let state = self.states.entry(id).or_default();
                    if snapshot.timestamp_unix_ms - state.last_fired_ms >= 180_000 {
                        state.last_fired_ms = snapshot.timestamp_unix_ms;
                        fired.push(Event{timestamp_unix_ms:snapshot.timestamp_unix_ms,severity:"critical".into(),title:"High temperature".into(),detail:format!("{metric} reached {value:.1}°C (threshold {temp_threshold:.1}°C). Check cooling, dust, fan curves and the top process."),metric:metric.into(),value:Some(value as f64)});
                    }
                }
            }
        }
        for metric in [
            "cpu.load",
            "mem.load",
            "gpu.load",
            "net.down",
            "net.up",
            "disk.read",
            "disk.write",
        ] {
            let Some(value) = snapshot.metric_value(metric) else {
                // Drop the baseline while unavailable; comparing the first
                // value after a gap against a stale one reports a jump that
                // may have happened any time during the gap.
                self.previous.remove(metric);
                continue;
            };
            if let Some(prev) = self.previous.insert(metric.into(), value) {
                let jump = value - prev;
                let threshold = if metric.contains("load") {
                    45.0
                } else {
                    50.0 * 1024.0 * 1024.0
                };
                let cooled = snapshot.timestamp_unix_ms
                    - self
                        .last_jump_ms
                        .get(metric)
                        .copied()
                        .unwrap_or(i64::MIN / 2)
                    >= JUMP_COOLDOWN_MS;
                if jump >= threshold && cooled {
                    self.last_jump_ms
                        .insert(metric.into(), snapshot.timestamp_unix_ms);
                    fired.push(Event {
                        timestamp_unix_ms: snapshot.timestamp_unix_ms,
                        severity: "info".into(),
                        title: "Sudden increase".into(),
                        detail: format!(
                            "{metric} jumped by {jump:.1}. {}",
                            top_process(snapshot, metric)
                        ),
                        metric: metric.into(),
                        value: Some(value),
                    });
                }
            }
        }
        self.events.extend(fired.clone());
        if self.events.len() > 500 {
            let excess = self.events.len() - 500;
            self.events.drain(0..excess);
        }
        fired
    }
}
fn top_process(snapshot: &Snapshot, metric: &str) -> String {
    let process = if metric.starts_with("mem") {
        snapshot.processes.iter().max_by_key(|p| p.memory_bytes)
    } else if metric.starts_with("disk") || metric.starts_with("net") {
        snapshot.processes.iter().max_by(|a, b| {
            (a.disk_read_bytes_per_sec + a.disk_write_bytes_per_sec)
                .total_cmp(&(b.disk_read_bytes_per_sec + b.disk_write_bytes_per_sec))
        })
    } else {
        snapshot.processes.first()
    };
    process
        .map(|p| {
            format!(
                "Likely contributor: {} (PID {}, CPU {:.1}%, RAM {}).",
                p.name,
                p.pid,
                p.cpu_percent,
                crate::util::format_bytes(p.memory_bytes)
            )
        })
        .unwrap_or_else(|| "No process attribution available.".into())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sustained_rule() {
        let mut e = AnomalyEngine::default();
        let mut s = Snapshot::default();
        s.cpu.usage_percent = 99.0;
        s.timestamp_unix_ms = 0;
        let rule = AlertRule {
            duration_secs: 1,
            cooldown_secs: 10,
            ..Default::default()
        };
        assert!(
            e.evaluate(&s, std::slice::from_ref(&rule), 85.0, false)
                .is_empty()
        );
        s.timestamp_unix_ms = 2000;
        assert_eq!(e.evaluate(&s, &[rule], 85.0, false).len(), 1);
    }
    #[test]
    fn unavailable_metric_resets_sustained_timer() {
        let mut e = AnomalyEngine::default();
        let mut s = Snapshot::default();
        let rule = AlertRule {
            id: "temp".into(),
            metric: "cpu.temp".into(),
            threshold: 90.0,
            duration_secs: 10,
            cooldown_secs: 0,
            ..Default::default()
        };
        s.cpu.temperature_c = Some(95.0);
        s.timestamp_unix_ms = 0;
        assert!(
            e.evaluate(&s, std::slice::from_ref(&rule), 85.0, false)
                .is_empty()
        );
        // Sensor drops out, then returns still hot long after duration_secs:
        // the unavailable gap must not count as sustained matching.
        s.cpu.temperature_c = None;
        s.timestamp_unix_ms = 5_000;
        assert!(
            e.evaluate(&s, std::slice::from_ref(&rule), 85.0, false)
                .is_empty()
        );
        s.cpu.temperature_c = Some(95.0);
        s.timestamp_unix_ms = 60_000;
        assert!(
            e.evaluate(&s, std::slice::from_ref(&rule), 85.0, false)
                .is_empty()
        );
        s.timestamp_unix_ms = 71_000;
        assert_eq!(e.evaluate(&s, &[rule], 85.0, false).len(), 1);
    }
    #[test]
    fn sudden_increase_has_cooldown() {
        let mut e = AnomalyEngine::default();
        let mut s = Snapshot::default();
        let jumps = |e: &mut AnomalyEngine, s: &mut Snapshot, t: i64, cpu: f32| {
            s.timestamp_unix_ms = t;
            s.cpu.usage_percent = cpu;
            e.evaluate(s, &[], 85.0, false)
                .iter()
                .filter(|ev| ev.title == "Sudden increase")
                .count()
        };
        assert_eq!(jumps(&mut e, &mut s, 0, 0.0), 0);
        assert_eq!(jumps(&mut e, &mut s, 1_000, 50.0), 1);
        assert_eq!(jumps(&mut e, &mut s, 2_000, 0.0), 0);
        // Second jump inside the cooldown is suppressed, not logged again.
        assert_eq!(jumps(&mut e, &mut s, 3_000, 50.0), 0);
        assert_eq!(jumps(&mut e, &mut s, 62_000, 0.0), 0);
        assert_eq!(jumps(&mut e, &mut s, 63_000, 50.0), 1);
    }
    #[test]
    fn sudden_increase_ignores_stale_baseline_after_gap() {
        use crate::model::NetworkInfo;
        let mut e = AnomalyEngine::default();
        let mut s = Snapshot::default();
        s.networks.push(NetworkInfo {
            download_bytes_per_sec: 0.0,
            ..Default::default()
        });
        s.timestamp_unix_ms = 0;
        assert!(e.evaluate(&s, &[], 85.0, false).is_empty());
        // Adapter disappears, then returns already fast: no baseline, so no
        // jump is reported against the pre-gap value.
        s.networks.clear();
        s.timestamp_unix_ms = 1_000;
        assert!(e.evaluate(&s, &[], 85.0, false).is_empty());
        s.networks.push(NetworkInfo {
            download_bytes_per_sec: 100.0 * 1024.0 * 1024.0,
            ..Default::default()
        });
        s.timestamp_unix_ms = 2_000;
        assert!(e.evaluate(&s, &[], 85.0, false).is_empty());
    }
}
