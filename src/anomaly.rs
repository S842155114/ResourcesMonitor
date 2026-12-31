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
/// Longest plausible gap between two samples. Collection runs at
/// most every 60 s (the hidden-window refresh clamp), so a larger
/// gap — or time going backwards — means the machine slept, the
/// process was paused, or the clock jumped: the interval was not
/// observed and must not count as sustained matching, nor may the
/// first value after it be spike-compared against the stale
/// pre-gap baseline.
const SAMPLE_GAP_MS: i64 = 120_000;
#[derive(Default)]
pub struct AnomalyEngine {
    states: HashMap<String, RuleState>,
    previous: HashMap<String, f64>,
    last_jump_ms: HashMap<String, i64>,
    last_timestamp_ms: Option<i64>,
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
        // An unobserved interval (sleep/pause/clock jump) breaks
        // continuity exactly like an unavailable metric: restart
        // sustained timers, clear already-fired flags so a rule can
        // fire again after the gap, and drop spike baselines.
        // Cooldown timestamps stay, so alerts cannot spam across
        // the gap. Without this, a rule matching before sleep fired
        // instantly on wake however long the machine was asleep,
        // and any change during sleep reported as a sudden jump.
        if let Some(previous_ms) = self.last_timestamp_ms {
            let gap_ms = snapshot.timestamp_unix_ms - previous_ms;
            if !(0..=SAMPLE_GAP_MS).contains(&gap_ms) {
                for state in self.states.values_mut() {
                    state.since_ms = None;
                    state.active = false;
                }
                self.previous.clear();
            }
        }
        self.last_timestamp_ms = Some(snapshot.timestamp_unix_ms);
        // Drop state for rules that are disabled or gone. Keeping it
        // meant the disabled gap counted toward duration_secs (a rule
        // re-enabled while still matching fired instantly, however
        // long it had been off), an already-fired rule stayed
        // `active` across the toggle and never fired again until an
        // unmatched sample, and deleted rules leaked entries (a new
        // rule reusing the id inherited the old state). Rule states
        // are namespaced so a hand-edited rule id cannot collide
        // with the `temp-*` temperature-alert states, which are kept
        // across toggles so their cooldown still suppresses spam.
        self.states.retain(|id, _| {
            id.starts_with("temp-")
                || id
                    .strip_prefix("rule:")
                    .is_some_and(|rule_id| rules.iter().any(|r| r.enabled && r.id == rule_id))
        });
        for rule in rules.iter().filter(|r| r.enabled) {
            let Some(value) = snapshot.metric_value(&rule.metric) else {
                // Unavailable is not "still matching": reset the sustained
                // timer so the gap cannot count toward duration_secs when
                // the metric comes back, and clear active so a later match
                // can fire again. last_fired_ms stays for the cooldown.
                if let Some(state) = self.states.get_mut(&format!("rule:{}", rule.id)) {
                    state.since_ms = None;
                    state.active = false;
                }
                continue;
            };
            // An unrecognised operator never matches. It used to
            // fall back to `>=`, so a hand-edited `=<` or `==` in
            // settings.json silently inverted the comparison;
            // `Settings::normalize` canonicalizes the known
            // spellings and disables the rest, and this is the
            // second line of defence for rules built without it.
            let matched = match rule.operator.as_str() {
                ">" => value > rule.threshold,
                ">=" => value >= rule.threshold,
                "<" => value < rule.threshold,
                "<=" => value <= rule.threshold,
                _ => false,
            };
            let state = self.states.entry(format!("rule:{}", rule.id)).or_default();
            if matched {
                let since = *state.since_ms.get_or_insert(snapshot.timestamp_unix_ms);
                let sustained =
                    snapshot.timestamp_unix_ms - since >= secs_to_ms(rule.duration_secs);
                let cooled = snapshot.timestamp_unix_ms - state.last_fired_ms
                    >= secs_to_ms(rule.cooldown_secs);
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
            // Through metric_value, not the raw fields: a glitching
            // sensor (or a bridge value of 1e999) reporting infinity
            // must read as unavailable, not as a critical
            // "reached inf°C" temperature alert.
            for metric in ["cpu.temp", "gpu.temp", "mobo.temp"] {
                if let Some(value) = snapshot
                    .metric_value(metric)
                    .filter(|v| *v >= temp_threshold as f64)
                {
                    let id = format!("temp-{metric}");
                    let state = self.states.entry(id).or_default();
                    if snapshot.timestamp_unix_ms - state.last_fired_ms >= 180_000 {
                        state.last_fired_ms = snapshot.timestamp_unix_ms;
                        fired.push(Event{timestamp_unix_ms:snapshot.timestamp_unix_ms,severity:"critical".into(),title:"High temperature".into(),detail:format!("{metric} reached {value:.1}°C (threshold {temp_threshold:.1}°C). Check cooling, dust, fan curves and the top process."),metric:metric.into(),value:Some(value)});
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
/// Seconds to milliseconds without overflow. A plain
/// `(secs as i64) * 1000` wraps for absurd hand-edited durations
/// (u64::MAX becomes a negative span), which made a rule fire
/// immediately instead of effectively never. Settings normalize
/// caps durations at a week; this keeps the engine safe regardless.
fn secs_to_ms(secs: u64) -> i64 {
    i64::try_from(secs)
        .unwrap_or(i64::MAX / 1000)
        .saturating_mul(1000)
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
    fn unknown_rule_operator_never_matches() {
        // An unrecognised operator used to fall back to `>=`, so a
        // hand-edited `==` (or a `=<` that reached the engine
        // without normalize) fired on high values the user never
        // asked to watch. It must match nothing instead.
        let mut e = AnomalyEngine::default();
        let mut s = Snapshot::default();
        s.cpu.usage_percent = 99.0;
        let rule = AlertRule {
            operator: "==".into(),
            duration_secs: 0,
            cooldown_secs: 0,
            ..Default::default()
        };
        for t in [0, 60_000] {
            s.timestamp_unix_ms = t;
            assert!(
                e.evaluate(&s, std::slice::from_ref(&rule), 85.0, false)
                    .is_empty(),
                "must not fire at t={t}"
            );
        }
    }
    #[test]
    fn absurd_rule_duration_never_fires_immediately() {
        // (u64::MAX as i64) * 1000 wraps negative, which used to make
        // the sustained check pass on the first matching sample.
        let mut e = AnomalyEngine::default();
        let mut s = Snapshot::default();
        s.cpu.usage_percent = 99.0;
        let rule = AlertRule {
            duration_secs: u64::MAX,
            cooldown_secs: u64::MAX,
            ..Default::default()
        };
        for t in [0, 60_000, 3_600_000] {
            s.timestamp_unix_ms = t;
            assert!(
                e.evaluate(&s, std::slice::from_ref(&rule), 85.0, false)
                    .is_empty(),
                "must not fire at t={t}"
            );
        }
        assert_eq!(secs_to_ms(2), 2000);
        assert!(secs_to_ms(u64::MAX) > 0);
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

    #[test]
    fn disabling_a_rule_resets_its_sustained_timer() {
        let mut e = AnomalyEngine::default();
        let mut s = Snapshot::default();
        s.cpu.usage_percent = 99.0;
        let mut rule = AlertRule {
            duration_secs: 10,
            cooldown_secs: 0,
            ..Default::default()
        };
        s.timestamp_unix_ms = 0;
        assert!(
            e.evaluate(&s, std::slice::from_ref(&rule), 85.0, false)
                .is_empty()
        );
        // Disabled while still matching, then re-enabled long after
        // duration_secs: the disabled gap must not count as sustained
        // matching, so the timer restarts at re-enable.
        rule.enabled = false;
        s.timestamp_unix_ms = 5_000;
        assert!(
            e.evaluate(&s, std::slice::from_ref(&rule), 85.0, false)
                .is_empty()
        );
        rule.enabled = true;
        s.timestamp_unix_ms = 60_000;
        assert!(
            e.evaluate(&s, std::slice::from_ref(&rule), 85.0, false)
                .is_empty()
        );
        s.timestamp_unix_ms = 71_000;
        assert_eq!(e.evaluate(&s, &[rule], 85.0, false).len(), 1);
    }
    #[test]
    fn reenabled_rule_can_fire_again_after_firing() {
        let mut e = AnomalyEngine::default();
        let mut s = Snapshot::default();
        s.cpu.usage_percent = 99.0;
        let mut rule = AlertRule {
            duration_secs: 1,
            cooldown_secs: 0,
            ..Default::default()
        };
        s.timestamp_unix_ms = 0;
        assert!(
            e.evaluate(&s, std::slice::from_ref(&rule), 85.0, false)
                .is_empty()
        );
        s.timestamp_unix_ms = 2_000;
        assert_eq!(
            e.evaluate(&s, std::slice::from_ref(&rule), 85.0, false)
                .len(),
            1
        );
        // Toggle off/on while the metric never stops matching: the
        // stale `active` flag must not suppress the rule forever.
        rule.enabled = false;
        s.timestamp_unix_ms = 3_000;
        assert!(
            e.evaluate(&s, std::slice::from_ref(&rule), 85.0, false)
                .is_empty()
        );
        rule.enabled = true;
        s.timestamp_unix_ms = 4_000;
        assert!(
            e.evaluate(&s, std::slice::from_ref(&rule), 85.0, false)
                .is_empty()
        );
        s.timestamp_unix_ms = 6_000;
        assert_eq!(e.evaluate(&s, &[rule], 85.0, false).len(), 1);
    }
    #[test]
    fn sample_gap_restarts_sustained_timer_and_drops_spike_baseline() {
        let mut e = AnomalyEngine::default();
        let mut s = Snapshot::default();
        s.cpu.usage_percent = 99.0;
        let rule = AlertRule {
            duration_secs: 10,
            cooldown_secs: 0,
            ..Default::default()
        };
        s.timestamp_unix_ms = 0;
        assert!(
            e.evaluate(&s, std::slice::from_ref(&rule), 85.0, false)
                .is_empty()
        );
        // The machine sleeps for an hour while still matching: the
        // unobserved gap must not count toward duration_secs, so
        // waking does not fire instantly; the timer restarts here.
        s.timestamp_unix_ms = 3_600_000;
        assert!(
            e.evaluate(&s, std::slice::from_ref(&rule), 85.0, false)
                .is_empty()
        );
        s.timestamp_unix_ms = 3_611_000;
        assert_eq!(
            e.evaluate(&s, std::slice::from_ref(&rule), 85.0, false)
                .len(),
            1
        );
        // A value that changed during a gap is not a sudden jump:
        // the pre-gap baseline is dropped, not compared against.
        let mut e = AnomalyEngine::default();
        s.cpu.usage_percent = 0.0;
        s.timestamp_unix_ms = 0;
        assert!(e.evaluate(&s, &[], 85.0, false).is_empty());
        s.cpu.usage_percent = 99.0;
        s.timestamp_unix_ms = 3_600_000;
        assert!(e.evaluate(&s, &[], 85.0, false).is_empty());
        // A backwards clock jump likewise restarts the timer
        // instead of leaving since_ms in the future.
        let mut e = AnomalyEngine::default();
        s.timestamp_unix_ms = 100_000;
        assert!(
            e.evaluate(&s, std::slice::from_ref(&rule), 85.0, false)
                .is_empty()
        );
        s.timestamp_unix_ms = 0;
        assert!(
            e.evaluate(&s, std::slice::from_ref(&rule), 85.0, false)
                .is_empty()
        );
        s.timestamp_unix_ms = 11_000;
        assert_eq!(e.evaluate(&s, &[rule], 85.0, false).len(), 1);
    }

    #[test]
    fn non_finite_temperature_never_fires_the_temp_alert() {
        // A glitching sensor reporting infinity (e.g. a bridge
        // value of 1e999) is unavailable, not "reached inf°C"; a
        // genuinely hot finite reading still alerts.
        let mut e = AnomalyEngine::default();
        let mut s = Snapshot::default();
        s.cpu.temperature_c = Some(f32::INFINITY);
        s.motherboard_temperature_c = Some(f32::NAN);
        assert!(e.evaluate(&s, &[], 85.0, true).is_empty());
        s.cpu.temperature_c = Some(95.0);
        s.timestamp_unix_ms = 1_000;
        let fired = e.evaluate(&s, &[], 85.0, true);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].value, Some(95.0));
    }
}
