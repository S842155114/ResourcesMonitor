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
#[derive(Default)]
pub struct AnomalyEngine {
    states: HashMap<String, RuleState>,
    previous: HashMap<String, f64>,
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
            if let Some(value) = snapshot.metric_value(metric)
                && let Some(prev) = self.previous.insert(metric.into(), value)
            {
                let jump = value - prev;
                let threshold = if metric.contains("load") {
                    45.0
                } else {
                    50.0 * 1024.0 * 1024.0
                };
                if jump >= threshold {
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
}
