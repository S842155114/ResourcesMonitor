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
        .timeout_global(Some(Duration::from_secs(20)))
        .build()
        .into();
    let mut latencies = Vec::new();
    for _ in 0..5 {
        let start = Instant::now();
        if agent
            .get("https://speed.cloudflare.com/__down?bytes=0")
            .call()
            .is_ok()
        {
            latencies.push(start.elapsed().as_secs_f64() * 1000.0);
        }
    }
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
    let download = download_test(&agent, 25_000_000);
    let upload = upload_test(&agent, 10_000_000);
    SpeedResult {
        latency_ms: latency,
        jitter_ms: jitter,
        download_mbps: download,
        upload_mbps: upload,
        message: "Cloudflare speed endpoints; traffic counts toward your connection usage.".into(),
    }
}
fn download_test(agent: &ureq::Agent, bytes: usize) -> Option<f64> {
    let start = Instant::now();
    let mut response = agent
        .get(&format!(
            "https://speed.cloudflare.com/__down?bytes={bytes}"
        ))
        .call()
        .ok()?;
    let mut reader = response.body_mut().as_reader();
    let mut buffer = [0u8; 64 * 1024];
    let mut total = 0usize;
    loop {
        let read = reader.read(&mut buffer).ok()?;
        if read == 0 {
            break;
        }
        total += read;
        if start.elapsed() > Duration::from_secs(15) {
            break;
        }
    }
    let secs = start.elapsed().as_secs_f64();
    if secs <= 0.0 || total == 0 {
        None
    } else {
        Some(total as f64 * 8.0 / secs / 1_000_000.0)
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
    let secs = start.elapsed().as_secs_f64();
    if secs <= 0.0 {
        None
    } else {
        Some(bytes as f64 * 8.0 / secs / 1_000_000.0)
    }
}
