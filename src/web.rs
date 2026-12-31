use crate::model::{HistoryPoint, Snapshot};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Default)]
pub struct SharedState {
    pub snapshot: Option<Snapshot>,
    /// Behind an `Arc` so cloning the shared state (or serving
    /// `/api/history`) never copies the history itself: it holds up
    /// to 100k points, and the old plain `Vec` was deep-cloned into
    /// this struct on every sample and again on every web request,
    /// including requests for `/` and `/api/snapshot` that never
    /// look at it — even while the web server was disabled.
    pub history: Arc<Vec<HistoryPoint>>,
}
pub type Shared = Arc<Mutex<SharedState>>;

/// Hard cap on simultaneous web connections. Each connection runs on
/// its own thread and an SSE stream can hold one for an hour, so
/// without a cap anyone who can reach the bind address (explicitly
/// possible when the user binds beyond loopback) could exhaust
/// threads/memory with slow or idle connections — no token needed,
/// the thread is spawned before authentication. Excess connections
/// get an immediate 503 instead of a thread.
const MAX_CONNECTIONS: usize = 32;

/// Upper bound on the request head (request line + headers). Real
/// clients send well under this; anything larger is refused with
/// 431 instead of being buffered without limit.
const MAX_REQUEST_BYTES: usize = 16 * 1024;

#[derive(Clone, Default)]
struct ConnectionLimiter {
    active: Arc<std::sync::atomic::AtomicUsize>,
}
struct ConnectionGuard {
    active: Arc<std::sync::atomic::AtomicUsize>,
}
impl ConnectionLimiter {
    /// Reserve a connection slot, or `None` when at the cap. The
    /// slot is released when the returned guard is dropped, so a
    /// handler thread that panics cannot leak it.
    fn try_acquire(&self) -> Option<ConnectionGuard> {
        use std::sync::atomic::Ordering;
        let mut current = self.active.load(Ordering::Relaxed);
        loop {
            if current >= MAX_CONNECTIONS {
                return None;
            }
            match self.active.compare_exchange_weak(
                current,
                current + 1,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    return Some(ConnectionGuard {
                        active: self.active.clone(),
                    });
                }
                Err(actual) => current = actual,
            }
        }
    }
}
impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.active
            .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

pub struct WebServer {
    stop: Arc<std::sync::atomic::AtomicBool>,
    accept_thread: Option<std::thread::JoinHandle<()>>,
    pub address: String,
    /// The bind/port actually being served (bind normalized), so
    /// the settings page can tell when an edit has left the
    /// running server on the old endpoint.
    bind: String,
    port: u16,
}

/// The bind as the listener sees it: trimmed, with the brackets a
/// user may type around an IPv6 address removed.
fn normalize_bind(bind: &str) -> &str {
    let bind = bind.trim();
    bind.strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(bind)
}
/// The URL shown in the status line and handed to the browser.
///
/// Two inputs used to produce an unusable URL even though the
/// server itself started fine: an IPv6 bind (`::1`) needs brackets
/// in a URL authority or the port cannot be told apart from the
/// address, and a user-chosen token containing `&`, `#`, `+` or
/// spaces was interpolated raw, so the link truncated the token
/// (or split it into extra query parameters) and the page it
/// opened could only 401. The token is percent-encoded here and
/// percent-decoded by [`query_token`] on the way back in, so the
/// round trip is exact. A bind already typed with brackets
/// (`[::1]`) is accepted and not double-bracketed.
///
/// A wildcard bind (`0.0.0.0` / `::`, the LAN-exposure choice) is
/// not a destination: `http://[::]:8765/…` cannot be opened at
/// all, and `http://0.0.0.0:8765/…` only works where the browser
/// happens to treat it as loopback. The displayed/opened link
/// therefore names the loopback address of the same family,
/// which the wildcard listener always serves; reaching it from
/// another device still means substituting this machine's LAN
/// address, exactly as with any bind.
fn web_address(bind: &str, port: u16, token: &str) -> String {
    let host = match normalize_bind(bind).parse::<std::net::IpAddr>() {
        Ok(ip) if ip.is_unspecified() => {
            if ip.is_ipv6() {
                "::1"
            } else {
                "127.0.0.1"
            }
        }
        _ => normalize_bind(bind),
    };
    let authority = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    let mut encoded = String::with_capacity(token.len());
    for byte in token.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char)
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    format!("http://{authority}:{port}/?token={encoded}")
}

impl WebServer {
    pub fn start(bind: &str, port: u16, token: String, shared: Shared) -> Result<Self, String> {
        // Accept a bracketed IPv6 bind as typed for the URL; the
        // listener wants the bare address.
        let bind = normalize_bind(bind);
        let listener = TcpListener::bind((bind, port)).map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let address = web_address(bind, port, &token);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_thread = stop.clone();
        let limiter = ConnectionLimiter::default();
        let accept_thread = std::thread::spawn(move || {
            while !stop_thread.load(std::sync::atomic::Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let Some(guard) = limiter.try_acquire() else {
                            // Bound the write: shutdown joins this
                            // thread, so a client that never reads
                            // must not stall it.
                            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                            respond(&mut stream, 503, "text/plain", "too many connections");
                            continue;
                        };
                        let shared = shared.clone();
                        let token = token.clone();
                        let stop = stop_thread.clone();
                        std::thread::spawn(move || {
                            let _guard = guard;
                            handle(stream, &token, shared, stop)
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(100))
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            stop,
            accept_thread: Some(accept_thread),
            address,
            bind: bind.to_string(),
            port,
        })
    }
    /// Whether this server is already serving the given endpoint.
    /// The bind is compared normalized, so re-typing the same
    /// address with brackets or stray spaces is not a change.
    pub fn serves(&self, bind: &str, port: u16) -> bool {
        self.bind == normalize_bind(bind) && self.port == port
    }
    /// The bind the listener actually holds, normalized. The
    /// status line names it when it is a wildcard: `address`
    /// points at loopback then (see [`web_address`]), and the
    /// status must not read as loopback-only while the server
    /// is reachable from the LAN.
    pub fn bind(&self) -> &str {
        &self.bind
    }
    pub fn is_wildcard_bind(&self) -> bool {
        self.bind
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_unspecified())
    }
}
impl Drop for WebServer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        // Join the accept thread so the listener (and its port) is
        // actually released before drop returns. Merely setting the
        // flag left the port bound until the thread's next 100 ms
        // poll, so the settings "start" button — which drops the old
        // server and immediately rebinds the same port — raced the
        // old listener and usually failed with address-in-use. The
        // wait is bounded by that poll interval (plus a timed-out
        // 503 write at worst); in-flight handler threads are
        // detached, but SSE handlers watch the same stop flag and
        // disconnect promptly instead of streaming on for up to an
        // hour after the user stopped the server.
        if let Some(thread) = self.accept_thread.take() {
            let _ = thread.join();
        }
    }
}

/// True once the blank line ending the request head has arrived.
fn request_head_complete(buffer: &[u8]) -> bool {
    buffer.windows(4).any(|w| w == b"\r\n\r\n") || buffer.windows(2).any(|w| w == b"\n\n")
}

/// Read the request head. A single `read` is not enough: TCP may
/// deliver the request line and the headers (including the auth
/// header) in separate segments, and parsing a partial head would
/// spuriously reject valid clients with 401. Reads until the head
/// terminator, EOF, the size cap, or a 5-second overall deadline —
/// the deadline is for the whole head, so drip-feeding one byte at
/// a time cannot hold a connection slot indefinitely. A partial
/// head at EOF/deadline is still returned and parsed (a client
/// that half-closes after the request line keeps working); `None`
/// means nothing usable arrived, `Err(())` means the head exceeded
/// [`MAX_REQUEST_BYTES`] without terminating.
fn read_request_head(stream: &mut TcpStream) -> Option<Result<Vec<u8>, ()>> {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if request_head_complete(&buffer) {
            return Some(Ok(buffer));
        }
        if buffer.len() > MAX_REQUEST_BYTES {
            return Some(Err(()));
        }
        let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) else {
            break;
        };
        let _ = stream.set_read_timeout(Some(remaining));
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
            Err(_) => break,
        }
    }
    if buffer.is_empty() {
        None
    } else {
        Some(Ok(buffer))
    }
}

/// Value of the `X-Resources-Token` header, if present. Header
/// names are case-insensitive, but the token value is not: a
/// user-chosen token may contain uppercase, so only the name is
/// compared case-insensitively and the value is returned verbatim.
fn header_token(request: &str) -> &str {
    request
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("x-resources-token"))
        .map(|(_, value)| value.trim())
        .unwrap_or("")
}

/// Value of the `token` query parameter, percent-decoded.
///
/// The index page fetches `/api/snapshot?token=` +
/// `encodeURIComponent(token)`, so a user-chosen token containing
/// characters that get encoded (`+`, `/`, `=` in a base64-style
/// token, `&`, spaces, …) arrived still-encoded and never matched
/// the raw token: the page loaded, then every fetch 401'd. The
/// generated `rm-<hex>` token is unaffected, which hid this.
/// Only `%XX` sequences are decoded; a literal `+` stays a `+`
/// (encodeURIComponent emits `%2B` for a plus and `%20` for a
/// space, and a hand-typed raw token keeps working as before).
/// Malformed `%` sequences are left literal rather than rejected.
fn query_token(query: &str) -> String {
    let raw = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("token="))
        .unwrap_or("");
    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            decoded.push((hi * 16 + lo) as u8);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn handle(
    mut stream: TcpStream,
    token: &str,
    shared: Shared,
    stop: Arc<std::sync::atomic::AtomicBool>,
) {
    // A client that stops reading must not pin its connection slot
    // (and thread) forever on a blocked write, SSE included.
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let buffer = match read_request_head(&mut stream) {
        Some(Ok(buffer)) => buffer,
        Some(Err(())) => {
            respond(&mut stream, 431, "text/plain", "request head too large");
            return;
        }
        None => return,
    };
    let request = String::from_utf8_lossy(&buffer);
    let first = request.lines().next().unwrap_or_default();
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let target = parts.next().unwrap_or("/");
    if method != "GET" {
        respond(&mut stream, 405, "text/plain", "method not allowed");
        return;
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let supplied = query_token(query);
    if !crate::util::constant_time_eq(&supplied, token)
        && !crate::util::constant_time_eq(header_token(&request), token)
    {
        respond(
            &mut stream,
            401,
            "text/plain",
            "unauthorized: append ?token=... or send X-Resources-Token",
        );
        return;
    }
    // Clone only what the requested endpoint serves, and drop the
    // lock before serializing: cloning the whole shared state up
    // front copied the (up to 100k-point) history for every
    // request, including the index page and 404s.
    match path {
        "/" | "/index.html" => respond(
            &mut stream,
            200,
            "text/html; charset=utf-8",
            &index_html(token),
        ),
        "/api/snapshot" => {
            let snapshot = shared.lock().ok().and_then(|s| s.snapshot.clone());
            respond_json(&mut stream, &snapshot)
        }
        "/api/history" => {
            let history = shared.lock().map(|s| s.history.clone()).unwrap_or_default();
            respond_json(&mut stream, &*history)
        }
        "/api/prometheus" | "/metrics" => {
            let snapshot = shared.lock().ok().and_then(|s| s.snapshot.clone());
            respond(
                &mut stream,
                200,
                "text/plain; version=0.0.4",
                &prometheus(snapshot.as_ref()),
            )
        }
        "/api/stream" => stream_sse(stream, shared, stop),
        _ => respond(&mut stream, 404, "text/plain", "not found"),
    }
}
fn respond(stream: &mut TcpStream, status: u16, content_type: &str, body: &str) {
    let reason = match status {
        200 => "OK",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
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
fn stream_sse(mut stream: TcpStream, shared: Shared, stop: Arc<std::sync::atomic::AtomicBool>) {
    let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n";
    if stream.write_all(header.as_bytes()).is_err() {
        return;
    }
    // One frame per second for at most an hour — but stopping the
    // server must end existing streams too. The handler thread is
    // detached (drop only joins the accept thread), so without the
    // stop check a client that connected before the user pressed
    // Stop kept its stream — and its connection slot — for the rest
    // of the hour, receiving the last snapshot on repeat.
    for _ in 0..3600 {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        let snapshot = shared.lock().ok().and_then(|s| s.snapshot.clone());
        let data = serde_json::to_string(&snapshot).unwrap_or_else(|_| "null".into());
        if stream
            .write_all(format!("data: {data}\n\n").as_bytes())
            .is_err()
        {
            break;
        }
        let _ = stream.flush();
        // Sleep in short chunks so a stop disconnects within
        // ~100 ms instead of after the full frame interval.
        for _ in 0..10 {
            if stop.load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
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
        "resources_battery_health_percent",
        "Battery health percent (full-charged vs designed capacity)",
        s.battery.health_percent.map(|v| v as f64),
    );
    gauge(
        "resources_battery_cycle_count",
        "Battery charge/discharge cycle count",
        s.battery.cycle_count.map(|v| v as f64),
    );
    gauge(
        "resources_battery_designed_capacity_mwh",
        "Battery designed capacity in milliwatt-hours",
        s.battery.designed_capacity_mwh.map(|v| v as f64),
    );
    gauge(
        "resources_battery_full_charged_capacity_mwh",
        "Battery full-charged capacity in milliwatt-hours",
        s.battery.full_charged_capacity_mwh.map(|v| v as f64),
    );
    gauge(
        "resources_battery_voltage_volts",
        "Battery terminal voltage in volts",
        s.battery.voltage_v.map(|v| v as f64),
    );
    gauge(
        "resources_battery_current_amperes",
        "Battery current amperes (positive charging, negative discharging)",
        s.battery.current_a.map(|v| v as f64),
    );
    gauge(
        "resources_memory_committed_bytes",
        "Committed memory bytes (commit charge)",
        s.memory.committed_bytes.map(|v| v as f64),
    );
    gauge(
        "resources_memory_commit_limit_bytes",
        "Commit limit bytes",
        s.memory.commit_limit_bytes.map(|v| v as f64),
    );
    gauge(
        "resources_processes",
        "System-wide process count",
        s.process_count.map(|v| v as f64),
    );
    gauge(
        "resources_threads",
        "System-wide thread count",
        s.thread_count.map(|v| v as f64),
    );
    gauge(
        "resources_handles",
        "System-wide handle count",
        s.handle_count.map(|v| v as f64),
    );
    gauge(
        "resources_fps",
        "Frames per second",
        s.fps
            .available
            .then_some(s.fps.fps)
            .flatten()
            .map(|v| v as f64),
    );
    out
}
/// The token as a JavaScript string literal safe to embed in the
/// index page's `<script>` block.
///
/// Rust's `{:?}` (the old interpolation) escapes quotes and
/// backslashes, but not `<`: a user-chosen token containing
/// `</script>` terminated the script element early, so the page
/// loaded with a truncated script and never fetched — the same
/// class of breakage as the unencoded `&`/`#` tokens in the URL.
/// JSON string syntax is valid JavaScript here; additionally
/// escaping `<`, `>` and `&` as `\uXXXX` keeps the literal from
/// ever closing the script element (or opening an HTML comment),
/// and the JS engine decodes them back to the exact token.
fn js_string_literal(value: &str) -> String {
    serde_json::to_string(value)
        .unwrap_or_else(|_| "\"\"".into())
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
}

fn index_html(token: &str) -> String {
    let token = js_string_literal(token);
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>ResourcesMonitor</title><style>body{{font-family:system-ui;background:#0f172a;color:#e5e7eb;margin:24px}}.grid{{display:grid;grid-template-columns:repeat(auto-fit,minmax(180px,1fr));gap:12px}}.card{{background:#1e293b;border-radius:14px;padding:16px}}.v{{font-size:32px;font-weight:700}}small{{color:#94a3b8}}</style></head><body><h1>ResourcesMonitor</h1><p id="host"></p><div class="grid" id="grid"></div><script>
const token={token};const grid=document.getElementById('grid');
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
        // Unavailable counts are omitted, never exported as zero.
        assert!(!prometheus(Some(&s)).contains("resources_handles"));
        let s = Snapshot {
            process_count: Some(210),
            thread_count: Some(3200),
            handle_count: Some(98_000),
            ..Default::default()
        };
        let out = prometheus(Some(&s));
        assert!(out.contains("resources_processes 210"), "{out}");
        assert!(out.contains("resources_threads 3200"), "{out}");
        assert!(out.contains("resources_handles 98000"), "{out}");
    }
    #[test]
    fn serves_reports_the_running_endpoint() {
        // The settings page restarts a running server when an
        // edited bind/port no longer matches what it serves;
        // brackets/spaces around the same address are not a move.
        let server = WebServer::start(
            "127.0.0.1",
            0,
            "test-token".into(),
            Arc::new(Mutex::new(SharedState::default())),
        )
        .unwrap();
        assert!(server.serves("127.0.0.1", 0));
        assert!(server.serves(" 127.0.0.1 ", 0));
        assert!(!server.serves("0.0.0.0", 0));
        assert!(!server.serves("127.0.0.1", 8765));
    }
    #[test]
    fn connection_limiter_caps_and_releases() {
        let limiter = ConnectionLimiter::default();
        let mut guards = Vec::new();
        for _ in 0..MAX_CONNECTIONS {
            guards.push(limiter.try_acquire().expect("under the cap"));
        }
        // At the cap, further connections are refused (503) rather
        // than spawning unbounded handler threads.
        assert!(limiter.try_acquire().is_none());
        // Dropping a guard frees its slot for the next connection.
        guards.pop();
        let freed = limiter.try_acquire().expect("slot freed on drop");
        assert!(limiter.try_acquire().is_none());
        drop(freed);
        drop(guards);
        assert!(limiter.try_acquire().is_some());
    }
    #[test]
    fn header_token_preserves_value_case() {
        // A user-chosen token may contain uppercase; lowercasing the
        // whole header line (the old parse) made header auth always
        // fail for such tokens while query auth kept working.
        let request =
            "GET /api/snapshot HTTP/1.1\r\nHost: x\r\nX-Resources-Token: AbC-Token-123456\r\n\r\n";
        assert_eq!(header_token(request), "AbC-Token-123456");
        // Header names themselves are case-insensitive.
        let request = "GET / HTTP/1.1\r\nx-resources-token:AbC\r\n\r\n";
        assert_eq!(header_token(request), "AbC");
        // Absent or unrelated headers yield no token.
        assert_eq!(header_token("GET / HTTP/1.1\r\nHost: x\r\n\r\n"), "");
        assert_eq!(
            header_token("GET / HTTP/1.1\r\nX-Other-Token: AbC\r\n\r\n"),
            ""
        );
    }
    #[test]
    fn query_token_is_percent_decoded() {
        // The index page sends encodeURIComponent(token); a
        // user-chosen token with encodable characters must still
        // match after decoding.
        assert_eq!(query_token("token=a%2Bb%2Fc%3D%20d%26e"), "a+b/c= d&e");
        // Generated hex tokens and hand-typed raw tokens are
        // unchanged; a literal '+' is a plus, not a space.
        assert_eq!(query_token("token=rm-0123abcd"), "rm-0123abcd");
        assert_eq!(query_token("token=a+b"), "a+b");
        // Other parameters may surround it; absent token is empty.
        assert_eq!(query_token("x=1&token=abc&y=2"), "abc");
        assert_eq!(query_token("x=1"), "");
        assert_eq!(query_token(""), "");
        // Malformed percent sequences stay literal, never panic.
        assert_eq!(query_token("token=100%"), "100%");
        assert_eq!(query_token("token=%zz%2"), "%zz%2");
        // Percent-encoded UTF-8 decodes back to the token text.
        assert_eq!(query_token("token=%E4%B8%AD%E6%96%87"), "中文");
    }
    #[test]
    fn web_address_brackets_ipv6_and_encodes_token() {
        // The common cases are unchanged.
        assert_eq!(
            web_address("127.0.0.1", 8765, "rm-0123abcd"),
            "http://127.0.0.1:8765/?token=rm-0123abcd"
        );
        assert_eq!(
            web_address("localhost", 8765, "rm-0123abcd"),
            "http://localhost:8765/?token=rm-0123abcd"
        );
        // An IPv6 bind needs brackets or the port merges into the
        // address and the status-line / "open" link is unusable,
        // even though the server bound successfully. Brackets typed
        // by the user are not doubled.
        assert_eq!(
            web_address("::1", 8765, "rm-0123abcd"),
            "http://[::1]:8765/?token=rm-0123abcd"
        );
        assert_eq!(
            web_address("[::1]", 8765, "rm-0123abcd"),
            "http://[::1]:8765/?token=rm-0123abcd"
        );
        // A wildcard bind is not a destination: the link names
        // the loopback address the listener also serves, in
        // whichever spelling the wildcard was typed.
        assert_eq!(
            web_address("0.0.0.0", 8765, "rm-0123abcd"),
            "http://127.0.0.1:8765/?token=rm-0123abcd"
        );
        assert_eq!(
            web_address("::", 8765, "rm-0123abcd"),
            "http://[::1]:8765/?token=rm-0123abcd"
        );
        assert_eq!(
            web_address("[0:0:0:0:0:0:0:0]", 8765, "rm-0123abcd"),
            "http://[::1]:8765/?token=rm-0123abcd"
        );
        // A specific LAN address is shown as typed.
        assert_eq!(
            web_address("192.168.1.20", 8765, "rm-0123abcd"),
            "http://192.168.1.20:8765/?token=rm-0123abcd"
        );
        // A user-chosen token with query-significant characters is
        // percent-encoded so the link carries it whole, and the
        // server's own decoder recovers it exactly.
        let token = "a+b/c=&d#e f";
        let address = web_address("127.0.0.1", 8765, token);
        assert_eq!(
            address,
            "http://127.0.0.1:8765/?token=a%2Bb%2Fc%3D%26d%23e%20f"
        );
        let query = address.split_once('?').unwrap().1;
        assert_eq!(query_token(query), token);
    }
    #[test]
    fn index_html_token_cannot_close_the_script_element() {
        // Ordinary tokens embed unchanged.
        assert!(index_html("rm-0123abcd").contains("const token=\"rm-0123abcd\";"));
        // A user-chosen token containing `</script>` used to
        // terminate the script element early (Rust `{:?}` does not
        // escape `<`), leaving a page whose script never ran.
        // The literal must carry it escaped; the JS engine decodes
        // `\u003c` back to the exact token for the fetch.
        let html = index_html("x</script><script>alert(1)</script>");
        assert!(
            html.contains("const token=\"x\\u003c/script\\u003e\\u003cscript\\u003ealert(1)\\u003c/script\\u003e\";"),
            "{html}"
        );
        assert_eq!(html.matches("</script>").count(), 1, "{html}");
        // Quotes and backslashes stay escaped as before.
        assert_eq!(js_string_literal("a\"b\\c"), "\"a\\\"b\\\\c\"");
    }
    #[test]
    fn request_head_completion_detection() {
        assert!(request_head_complete(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n"));
        assert!(request_head_complete(b"GET / HTTP/1.1\nHost: x\n\n"));
        // A head split across TCP segments is not complete until
        // the blank line arrives; parsing it early dropped the
        // auth header and produced spurious 401s.
        assert!(!request_head_complete(b"GET / HTTP/1.1\r\n"));
        assert!(!request_head_complete(
            b"GET / HTTP/1.1\r\nX-Resources-Token: AbC\r\n"
        ));
        assert!(!request_head_complete(b""));
    }
    #[test]
    fn shared_history_clone_shares_the_points() {
        // History can hold 100k points; cloning the shared state
        // (or taking the history for /api/history) must share the
        // allocation, not deep-copy it per sample/request.
        let point = HistoryPoint::from(&Snapshot::default());
        let state = SharedState {
            snapshot: None,
            history: Arc::new(vec![point]),
        };
        let cloned = state.clone();
        assert!(Arc::ptr_eq(&state.history, &cloned.history));
        assert_eq!(cloned.history.len(), 1);
        // The Arc still serializes as the plain JSON array the
        // /api/history endpoint has always returned.
        let json = serde_json::to_string(&*cloned.history).unwrap();
        assert!(
            json.starts_with("[{") && json.contains("timestamp_unix_ms"),
            "{json}"
        );
    }
    #[test]
    fn restart_on_same_port_immediately_after_drop() {
        // Reserve a free port, then release it for the server.
        let port = TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let shared: Shared = Arc::new(Mutex::new(SharedState::default()));
        // The settings start button drops the old server and
        // immediately rebinds the same port in the same frame.
        // Drop must release the listener synchronously (join the
        // accept thread); when it only set a stop flag, the old
        // thread still held the port for up to its 100 ms poll
        // interval and the rebind failed with address-in-use.
        for _ in 0..5 {
            let server = WebServer::start(
                "127.0.0.1",
                port,
                "test-token-123456".into(),
                shared.clone(),
            )
            .expect("rebind after drop must succeed");
            drop(server);
        }
    }
    #[test]
    fn stopping_the_server_ends_existing_sse_streams() {
        // Reserve a free port, then release it for the server.
        let port = TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let shared: Shared = Arc::new(Mutex::new(SharedState::default()));
        let server =
            WebServer::start("127.0.0.1", port, "test-token-123456".into(), shared).unwrap();
        let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        client
            .write_all(b"GET /api/stream?token=test-token-123456 HTTP/1.1\r\nHost: x\r\n\r\n")
            .unwrap();
        // Wait for the first frame so the stream is established.
        let mut received = Vec::new();
        let mut chunk = [0u8; 4096];
        while !String::from_utf8_lossy(&received).contains("data:") {
            let read = client.read(&mut chunk).unwrap();
            assert!(read > 0, "stream closed before the first frame");
            received.extend_from_slice(&chunk[..read]);
        }
        // Stopping the server (the settings Stop button drops it)
        // must disconnect the existing stream promptly. The handler
        // thread is detached, so this only happens if it watches the
        // stop flag; previously it streamed the last snapshot once a
        // second for up to an hour after Stop.
        drop(server);
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            match client.read(&mut chunk) {
                Ok(0) => break, // EOF: server closed the stream.
                Ok(_) => {
                    assert!(
                        std::time::Instant::now() < deadline,
                        "SSE stream still open 3s after the server stopped"
                    );
                }
                Err(e) => panic!("reading stopped stream failed: {e}"),
            }
        }
    }
}
