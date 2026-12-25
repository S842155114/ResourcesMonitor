use crate::model::{HistoryPoint, Snapshot};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Default)]
pub struct SharedState {
    pub snapshot: Option<Snapshot>,
    pub history: Vec<HistoryPoint>,
}
pub type Shared = Arc<Mutex<SharedState>>;

pub struct WebServer {
    stop: Arc<std::sync::atomic::AtomicBool>,
    pub address: String,
}
impl WebServer {
    pub fn start(bind: &str, port: u16, token: String, shared: Shared) -> Result<Self, String> {
        let listener = TcpListener::bind((bind, port)).map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let address = format!("http://{}:{}/?token={}", bind, port, token);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_thread = stop.clone();
        std::thread::spawn(move || {
            while !stop_thread.load(std::sync::atomic::Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let shared = shared.clone();
                        let token = token.clone();
                        std::thread::spawn(move || handle(stream, &token, shared));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(100))
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self { stop, address })
    }
}
impl Drop for WebServer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

fn handle(mut stream: TcpStream, token: &str, shared: Shared) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buffer = [0u8; 8192];
    let Ok(read) = stream.read(&mut buffer) else {
        return;
    };
    let request = String::from_utf8_lossy(&buffer[..read]);
    let first = request.lines().next().unwrap_or_default();
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let target = parts.next().unwrap_or("/");
    if method != "GET" {
        respond(&mut stream, 405, "text/plain", "method not allowed");
        return;
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let supplied = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("token="))
        .unwrap_or("");
    let header_token = request
        .lines()
        .find_map(|line| {
            line.to_lowercase()
                .strip_prefix("x-resources-token:")
                .map(|v| v.trim().to_string())
        })
        .unwrap_or_default();
    if !crate::util::constant_time_eq(supplied, token)
        && !crate::util::constant_time_eq(&header_token, token)
    {
        respond(
            &mut stream,
            401,
            "text/plain",
            "unauthorized: append ?token=... or send X-Resources-Token",
        );
        return;
    }
    let state = shared.lock().map(|s| s.clone()).unwrap_or_default();
    match path {
        "/" | "/index.html" => respond(
            &mut stream,
            200,
            "text/html; charset=utf-8",
            &index_html(token),
        ),
        "/api/snapshot" => respond_json(&mut stream, &state.snapshot),
        "/api/history" => respond_json(&mut stream, &state.history),
        "/api/prometheus" | "/metrics" => respond(
            &mut stream,
            200,
            "text/plain; version=0.0.4",
            &prometheus(state.snapshot.as_ref()),
        ),
        "/api/stream" => stream_sse(stream, shared),
        _ => respond(&mut stream, 404, "text/plain", "not found"),
    }
}
fn respond(stream: &mut TcpStream, status: u16, content_type: &str, body: &str) {
    let reason = match status {
        200 => "OK",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "OK",
    };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    let _ = stream.write_all(response.as_bytes());
}
fn respond_json<T: serde::Serialize>(stream: &mut TcpStream, value: &T) {
    respond(
        stream,
        200,
        "application/json",
        &serde_json::to_string(value).unwrap_or_else(|_| "null".into()),
    );
}
fn stream_sse(mut stream: TcpStream, shared: Shared) {
    let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n";
    if stream.write_all(header.as_bytes()).is_err() {
        return;
    }
    for _ in 0..3600 {
        let snapshot = shared.lock().ok().and_then(|s| s.snapshot.clone());
        let data = serde_json::to_string(&snapshot).unwrap_or_else(|_| "null".into());
        if stream
            .write_all(format!("data: {data}\n\n").as_bytes())
            .is_err()
        {
            break;
        }
        let _ = stream.flush();
        std::thread::sleep(Duration::from_secs(1));
    }
}
pub fn prometheus(snapshot: Option<&Snapshot>) -> String {
    let Some(s) = snapshot else {
        return "# no snapshot yet\n".into();
    };
    let mut out = String::new();
    let mut gauge = |name: &str, help: &str, value: Option<f64>| {
        if let Some(value) = value.filter(|v| v.is_finite()) {
            out.push_str(&format!(
                "# HELP {name} {help}\n# TYPE {name} gauge\n{name} {value}\n"
            ));
        }
    };
    gauge(
        "resources_cpu_usage_percent",
        "CPU usage percent",
        Some(s.cpu.usage_percent as f64),
    );
    gauge(
        "resources_cpu_temperature_celsius",
        "CPU temperature",
        s.cpu.temperature_c.map(|v| v as f64),
    );
    gauge(
        "resources_memory_usage_percent",
        "Memory usage percent",
        Some(s.memory.usage_percent() as f64),
    );
    gauge(
        "resources_memory_used_bytes",
        "Memory used bytes",
        Some(s.memory.used_bytes as f64),
    );
    gauge(
        "resources_gpu_usage_percent",
        "GPU usage percent",
        s.primary_gpu()
            .and_then(|g| g.usage_percent)
            .map(|v| v as f64),
    );
    gauge(
        "resources_gpu_temperature_celsius",
        "GPU temperature",
        s.primary_gpu()
            .and_then(|g| g.temperature_c)
            .map(|v| v as f64),
    );
    gauge(
        "resources_disk_read_bytes_per_second",
        "Disk read rate",
        s.primary_disk().map(|d| d.read_bytes_per_sec),
    );
    gauge(
        "resources_disk_write_bytes_per_second",
        "Disk write rate",
        s.primary_disk().map(|d| d.write_bytes_per_sec),
    );
    gauge(
        "resources_network_download_bytes_per_second",
        "Network download rate",
        s.primary_network().map(|n| n.download_bytes_per_sec),
    );
    gauge(
        "resources_network_upload_bytes_per_second",
        "Network upload rate",
        s.primary_network().map(|n| n.upload_bytes_per_sec),
    );
    gauge(
        "resources_battery_percent",
        "Battery percent",
        s.battery.percent.map(|v| v as f64),
    );
    gauge(
        "resources_battery_power_watts",
        "Battery power watts (positive charging, negative discharging)",
        s.battery.power_w.map(|v| v as f64),
    );
    gauge(
        "resources_fps",
        "Frames per second",
        s.fps.fps.map(|v| v as f64),
    );
    out
}
fn index_html(token: &str) -> String {
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>ResourcesMonitor</title><style>body{{font-family:system-ui;background:#0f172a;color:#e5e7eb;margin:24px}}.grid{{display:grid;grid-template-columns:repeat(auto-fit,minmax(180px,1fr));gap:12px}}.card{{background:#1e293b;border-radius:14px;padding:16px}}.v{{font-size:32px;font-weight:700}}small{{color:#94a3b8}}</style></head><body><h1>ResourcesMonitor</h1><p id="host"></p><div class="grid" id="grid"></div><script>
const token={token:?};const grid=document.getElementById('grid');
function card(label,value,unit){{const d=document.createElement('div');d.className='card';const s=document.createElement('small');s.textContent=label;const v=document.createElement('div');v.className='v';v.textContent=value==null?'—':value;const u=document.createElement('small');u.textContent=unit||'';d.append(s,v,u);return d}}
async function tick(){{try{{const r=await fetch('/api/snapshot?token='+encodeURIComponent(token));const s=await r.json();document.getElementById('host').textContent=s.hostname+' · '+s.os_name;grid.replaceChildren(card('CPU',s.cpu.usage_percent.toFixed(1),'%'),card('Memory',(100*s.memory.used_bytes/s.memory.total_bytes).toFixed(1),'%'),card('GPU',s.gpus[0]?.usage_percent?.toFixed(1),'%'),card('FPS',s.fps.fps?.toFixed(0),''),card('Battery',s.battery.percent?.toFixed(0),'%'),card('Processes',s.processes.length,''));}}catch(e){{document.getElementById('host').textContent='disconnected';}}}}
tick();setInterval(tick,1000);</script></body></html>"#
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prom() {
        let s = Snapshot::default();
        assert!(prometheus(Some(&s)).contains("resources_cpu_usage_percent"));
    }
}
