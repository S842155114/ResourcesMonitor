use std::io::Read;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default)]
pub struct SpeedResult {
    pub latency_ms: Option<f64>,
    pub jitter_ms: Option<f64>,
    pub download_mbps: Option<f64>,
    pub upload_mbps: Option<f64>,
    pub message: String,
}
pub fn run() -> SpeedResult {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(crate::util::tls_config())
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .into();
    // Warm-up request, discarded: the first request on a fresh agent
    // pays DNS + TCP + TLS setup (often 100-300 ms against a ~10 ms
    // round trip), and averaging it into the latency reported the
    // handshake, not the connection. It also leaves a pooled
    // connection for the measured requests and the transfers below.
    // A failed warm-up is not fatal — the measured requests still run
    // and simply include setup if they have to reconnect.
    ping(&agent);
    let mut latencies = Vec::new();
    for _ in 0..5 {
        if let Some(ms) = ping(&agent) {
            latencies.push(ms);
        }
    }
    let (latency, jitter) = latency_stats(&latencies);
    let download = download_test(&agent, 25_000_000);
    let upload = upload_test(&agent, 10_000_000);
    SpeedResult {
        latency_ms: latency,
        jitter_ms: jitter,
        download_mbps: download,
        upload_mbps: upload,
        message: result_message(latency, download, upload),
    }
}
/// Status line for a finished run. Every stage failing (offline,
/// endpoint blocked, captive portal) used to report the same
/// success wording as a clean run, with four dashes as the only
/// hint anything went wrong; a partial run likewise hid which
/// stage failed. Say so plainly instead.
fn result_message(
    latency_ms: Option<f64>,
    download_mbps: Option<f64>,
    upload_mbps: Option<f64>,
) -> String {
    match (latency_ms, download_mbps, upload_mbps) {
        (None, None, None) => "Speed test failed: could not reach the Cloudflare speed endpoints. \
             Check the connection and try again."
            .into(),
        (Some(_), Some(_), Some(_)) => {
            "Cloudflare speed endpoints; traffic counts toward your connection usage.".into()
        }
        _ => {
            let mut failed = Vec::new();
            if latency_ms.is_none() {
                failed.push("latency");
            }
            if download_mbps.is_none() {
                failed.push("download");
            }
            if upload_mbps.is_none() {
                failed.push("upload");
            }
            format!(
                "Speed test partially failed ({}); the other results are shown. \
                 Traffic counts toward your connection usage.",
                failed.join(", ")
            )
        }
    }
}
/// One empty download, timed. The (empty) body is consumed so the
/// connection returns to the agent's pool instead of being dropped
/// and re-handshaken on the next request.
fn ping(agent: &ureq::Agent) -> Option<f64> {
    let start = Instant::now();
    let mut response = agent
        .get("https://speed.cloudflare.com/__down?bytes=0")
        .call()
        .ok()?;
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    let _ = response.body_mut().read_to_string();
    Some(elapsed_ms)
}
/// Mean latency and mean absolute successive difference (jitter).
fn latency_stats(latencies: &[f64]) -> (Option<f64>, Option<f64>) {
    let latency = if latencies.is_empty() {
        None
    } else {
        Some(latencies.iter().sum::<f64>() / latencies.len() as f64)
    };
    let jitter = if latencies.len() > 1 {
        Some(
            latencies
                .windows(2)
                .map(|w| (w[1] - w[0]).abs())
                .sum::<f64>()
                / (latencies.len() - 1) as f64,
        )
    } else {
        None
    };
    (latency, jitter)
}
fn transfer_mbps(bytes: usize, secs: f64) -> Option<f64> {
    if secs <= 0.0 || bytes == 0 {
        None
    } else {
        Some(bytes as f64 * 8.0 / secs / 1_000_000.0)
    }
}
fn download_test(agent: &ureq::Agent, bytes: usize) -> Option<f64> {
    let request_start = Instant::now();
    let mut response = agent
        .get(&format!(
            "https://speed.cloudflare.com/__down?bytes={bytes}"
        ))
        .call()
        .ok()?;
    let mut reader = response.body_mut().as_reader();
    let mut buffer = [0u8; 64 * 1024];
    let mut total = 0usize;
    // Rate is measured from the first chunk onward: the time before
    // it (request, server think time, first-byte latency) is not
    // throughput, and on a fast link it was a large fraction of a
    // short transfer, dragging the result well below the real rate.
    let mut baseline: Option<(Instant, usize)> = None;
    loop {
        let read = reader.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        total += read;
        if baseline.is_none() {
            baseline = Some((Instant::now(), total));
        }
        if request_start.elapsed() > Duration::from_secs(15) {
            break;
        }
    }
    match baseline {
        Some((since, first)) if total > first => {
            transfer_mbps(total - first, since.elapsed().as_secs_f64())
        }
        // Everything arrived in one chunk (a short/error body, not a
        // real transfer): fall back to whole-request timing.
        _ => transfer_mbps(total, request_start.elapsed().as_secs_f64()),
    }
}
fn upload_test(agent: &ureq::Agent, bytes: usize) -> Option<f64> {
    let payload = vec![0u8; bytes];
    let start = Instant::now();
    agent
        .post("https://speed.cloudflare.com/__up")
        .header("Content-Type", "application/octet-stream")
        .send(&payload[..])
        .ok()?;
    transfer_mbps(bytes, start.elapsed().as_secs_f64())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn latency_stats_mean_and_jitter() {
        assert_eq!(latency_stats(&[]), (None, None));
        assert_eq!(latency_stats(&[12.0]), (Some(12.0), None));
        let (latency, jitter) = latency_stats(&[10.0, 14.0, 11.0]);
        assert_eq!(latency, Some(35.0 / 3.0));
        assert_eq!(jitter, Some(3.5));
    }
    #[test]
    fn result_message_reports_failure_and_partial_failure() {
        // All stages failing must not read as success.
        assert!(result_message(None, None, None).contains("failed"));
        let partial = result_message(Some(10.0), None, Some(20.0));
        assert!(partial.contains("partially failed (download)"), "{partial}");
        let clean = result_message(Some(10.0), Some(100.0), Some(20.0));
        assert!(!clean.contains("failed"), "{clean}");
    }
    #[test]
    fn transfer_mbps_rejects_empty_or_instant() {
        assert_eq!(transfer_mbps(0, 1.0), None);
        assert_eq!(transfer_mbps(1_000_000, 0.0), None);
        // 25 MB in 2 s = 100 Mbit/s.
        assert_eq!(transfer_mbps(25_000_000, 2.0), Some(100.0));
    }
}
