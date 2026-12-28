use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Read;
use std::net::ToSocketAddrs;
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginTemplate {
    pub id: String,
    #[serde(default)]
    pub meta: PluginMeta,
    #[serde(default)]
    pub inputs: Vec<PluginInput>,
    pub execution: Execution,
    #[serde(default)]
    pub outputs: Vec<PluginOutput>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PluginMeta {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginInput {
    pub key: String,
    #[serde(default)]
    pub label: String,
    #[serde(default = "default_input_type", rename = "type")]
    pub input_type: String,
    #[serde(default)]
    pub default: String,
    #[serde(default)]
    pub placeholder: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub options: Vec<String>,
}
fn default_input_type() -> String {
    "text".into()
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Execution {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub url: String,
    #[serde(default = "default_method")]
    pub method: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub interval: u64,
    #[serde(default)]
    pub steps: Vec<PluginStep>,
    #[serde(default)]
    pub extract: BTreeMap<String, String>,
    #[serde(default)]
    pub process: Vec<ProcessStep>,
    #[serde(default, alias = "responseType")]
    pub response_format: String,
    #[serde(default)]
    pub timeout_seconds: u64,
}
fn default_method() -> String {
    "GET".into()
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginStep {
    #[serde(default)]
    pub id: String,
    pub url: String,
    #[serde(default = "default_method")]
    pub method: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub extract: BTreeMap<String, String>,
    #[serde(default)]
    pub process: Vec<ProcessStep>,
    #[serde(default)]
    pub response_format: String,
    #[serde(default)]
    pub continue_on_error: bool,
    #[serde(default)]
    pub skip_if_set: String,
    #[serde(default)]
    pub proxy: String,
    #[serde(default)]
    pub cache_minutes: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProcessStep {
    pub var: String,
    #[serde(default)]
    pub source: String,
    pub function: String,
    #[serde(default)]
    pub pattern: String,
    #[serde(default)]
    pub to: String,
    #[serde(default)]
    pub value_map: BTreeMap<String, String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginOutput {
    pub key: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub short_label: String,
    #[serde(default)]
    pub format_val: String,
    #[serde(default)]
    pub unit: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub fallback: String,
}

#[derive(Clone, Debug, Default)]
pub struct PluginResult {
    pub metrics: BTreeMap<String, String>,
    pub labels: BTreeMap<String, String>,
    pub error: Option<String>,
    pub latency_ms: u128,
}

pub struct PluginEngine {
    pub templates: Vec<PluginTemplate>,
    last_run: BTreeMap<String, Instant>,
    /// Response cache keyed by a hash of the fully rendered request,
    /// storing the expiry instant (not the fetch time): a hit must not
    /// extend the entry's life, or a step polled more often than its
    /// `cache_minutes` would serve the first response forever.
    cache: BTreeMap<u64, (Instant, String)>,
    pub results: BTreeMap<String, PluginResult>,
}
impl PluginEngine {
    pub fn load(dirs: &[&Path]) -> Self {
        let mut templates: Vec<PluginTemplate> = Vec::new();
        for dir in dirs {
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|s| s.to_str()) == Some("json")
                        && let Ok(text) = std::fs::read_to_string(&path)
                        && let Ok(template) = serde_json::from_str::<PluginTemplate>(&text)
                    {
                        if let Some(existing) = templates.iter_mut().find(|t| t.id == template.id) {
                            *existing = template;
                        } else {
                            templates.push(template);
                        }
                    }
                }
            }
        }
        templates.sort_by(|a, b| a.meta.name.cmp(&b.meta.name));
        Self {
            templates,
            last_run: BTreeMap::new(),
            cache: BTreeMap::new(),
            results: BTreeMap::new(),
        }
    }
    pub fn poll(
        &mut self,
        enabled: &BTreeMap<String, bool>,
        inputs: &BTreeMap<String, BTreeMap<String, String>>,
        intervals: &BTreeMap<String, u64>,
    ) -> BTreeMap<String, String> {
        let mut metrics = BTreeMap::new();
        for template in self.templates.clone() {
            if !enabled.get(&template.id).copied().unwrap_or(false) {
                continue;
            }
            let interval = intervals
                .get(&template.id)
                .copied()
                .unwrap_or(if template.execution.interval == 0 {
                    60
                } else {
                    template.execution.interval
                })
                .clamp(5, 86400);
            let due = self
                .last_run
                .get(&template.id)
                .map(|t| t.elapsed() >= Duration::from_secs(interval))
                .unwrap_or(true);
            if due {
                self.last_run.insert(template.id.clone(), Instant::now());
                let mut vars: BTreeMap<String, String> = template
                    .inputs
                    .iter()
                    .map(|i| (i.key.clone(), i.default.clone()))
                    .collect();
                if let Some(user) = inputs.get(&template.id) {
                    vars.extend(user.clone());
                }
                for (key, value) in vars.clone() {
                    vars.insert(format!("input.{key}"), value);
                }
                let result = self.execute(&template, vars);
                self.results.insert(template.id.clone(), result);
            }
            if let Some(result) = self.results.get(&template.id) {
                metrics.extend(result.metrics.clone());
            }
        }
        metrics
    }
    fn execute(
        &mut self,
        template: &PluginTemplate,
        mut vars: BTreeMap<String, String>,
    ) -> PluginResult {
        let started = Instant::now();
        let result = (|| -> Result<(), String> {
            match template.execution.kind.as_str() {
                "api_json" | "api_text" | "http" => {
                    let mut extract = template.execution.extract.clone();
                    if extract.is_empty() {
                        for output in &template.outputs {
                            if !output.path.is_empty() {
                                extract.insert(
                                    output.key.clone(),
                                    output.path.trim_start_matches("$.").to_string(),
                                );
                            }
                        }
                    }
                    let step = PluginStep {
                        id: "main".into(),
                        url: template.execution.url.clone(),
                        method: template.execution.method.clone(),
                        headers: template.execution.headers.clone(),
                        body: template.execution.body.clone(),
                        extract,
                        process: template.execution.process.clone(),
                        response_format: if template.execution.kind == "api_text" {
                            "text".into()
                        } else {
                            template.execution.response_format.clone()
                        },
                        continue_on_error: false,
                        skip_if_set: String::new(),
                        proxy: String::new(),
                        cache_minutes: 0,
                    };
                    self.run_step(&step, &mut vars)?;
                }
                "chain" => {
                    for step in &template.execution.steps {
                        if !step.skip_if_set.is_empty()
                            && vars
                                .get(&step.skip_if_set)
                                .map(|v| !v.is_empty())
                                .unwrap_or(false)
                        {
                            continue;
                        }
                        let before = vars.clone();
                        if let Err(e) = self.run_step(step, &mut vars) {
                            if step.continue_on_error {
                                vars = before;
                            } else {
                                return Err(e);
                            }
                        }
                    }
                }
                other => return Err(format!("unsupported execution type: {other}")),
            }
            Ok(())
        })();
        let mut output = PluginResult {
            latency_ms: started.elapsed().as_millis(),
            ..Default::default()
        };
        vars.insert("__latency__".into(), output.latency_ms.to_string());
        match result {
            Ok(()) => {
                for item in &template.outputs {
                    let raw = if item.format_val.is_empty() {
                        vars.get(&item.key)
                            .cloned()
                            .unwrap_or_else(|| item.fallback.clone())
                    } else {
                        render_template(&item.format_val, &vars)
                    };
                    let key = format!("plugin.{}.{}", template.id, item.key);
                    output.metrics.insert(key.clone(), raw);
                    output.labels.insert(
                        key,
                        if item.label.is_empty() {
                            item.key.clone()
                        } else {
                            render_template(&item.label, &vars)
                        },
                    );
                }
            }
            Err(e) => output.error = Some(e),
        }
        output
    }
    fn run_step(
        &mut self,
        step: &PluginStep,
        vars: &mut BTreeMap<String, String>,
    ) -> Result<(), String> {
        let url = render_template(&step.url, vars);
        let cache_key = request_cache_key(step, &url, vars);
        let cached = if step.cache_minutes > 0 {
            cache_lookup(&self.cache, cache_key, Instant::now())
        } else {
            None
        };
        let text = match cached {
            Some(text) => text,
            None => {
                let text = fetch(step, &url, vars)?;
                if step.cache_minutes > 0 {
                    // Only a real fetch (re)arms the expiry. Storing on
                    // every hit — the previous behaviour — refreshed
                    // the timestamp each poll, so with the usual
                    // interval (60 s) far below cache_minutes the entry
                    // never expired and the plugin showed its first
                    // response for the life of the process.
                    let ttl = Duration::from_secs(step.cache_minutes.saturating_mul(60));
                    cache_store(
                        &mut self.cache,
                        cache_key,
                        text.clone(),
                        Instant::now(),
                        ttl,
                    );
                }
                text
            }
        };
        let mut extracted = BTreeMap::new();
        if step.response_format == "text" {
            for (key, path) in &step.extract {
                extracted.insert(
                    key.clone(),
                    if path == "$" {
                        text.clone()
                    } else {
                        return Err("text response only supports $ extract".into());
                    },
                );
            }
        } else {
            let json: serde_json::Value =
                serde_json::from_str(&text).map_err(|e| format!("invalid JSON response: {e}"))?;
            for (key, path) in &step.extract {
                let rendered_path = render_template(path, vars);
                let value = extract_json(&json, &rendered_path)
                    .ok_or_else(|| format!("extract path not found: {rendered_path}"))?;
                extracted.insert(key.clone(), value_to_string(&value));
            }
        }
        vars.extend(extracted);
        for process in &step.process {
            apply_process(process, vars)?;
        }
        Ok(())
    }
}
/// Identity of one rendered plugin request for the response cache.
///
/// The key covers the method, rendered URL, rendered body and rendered
/// headers, hashed so credential header values are not retained as
/// plaintext map keys. Keying on the raw body template (the previous
/// behaviour) collided across inputs: two steps — or one step whose
/// token input changed — hitting the same URL with different
/// `Authorization` headers or templated bodies shared one cached
/// response, i.e. one account's data was shown for another.
fn request_cache_key(step: &PluginStep, url: &str, vars: &BTreeMap<String, String>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    step.method.hash(&mut hasher);
    url.hash(&mut hasher);
    render_template(&step.body, vars).hash(&mut hasher);
    for (key, value) in &step.headers {
        key.hash(&mut hasher);
        render_template(value, vars).hash(&mut hasher);
    }
    hasher.finish()
}
/// Fresh cached response for `key`, if any. Expiry is absolute: hits
/// do not extend it (see `run_step`).
fn cache_lookup(
    cache: &BTreeMap<u64, (Instant, String)>,
    key: u64,
    now: Instant,
) -> Option<String> {
    cache
        .get(&key)
        .filter(|(expiry, _)| now < *expiry)
        .map(|(_, text)| text.clone())
}
/// Store a freshly fetched response expiring `ttl` from `now`,
/// dropping already-expired entries so unique URLs (timestamps,
/// rotating tokens in the query) cannot accumulate without bound.
fn cache_store(
    cache: &mut BTreeMap<u64, (Instant, String)>,
    key: u64,
    text: String,
    now: Instant,
    ttl: Duration,
) {
    cache.retain(|_, (expiry, _)| now < *expiry);
    cache.insert(key, (now + ttl, text));
}

fn fetch(step: &PluginStep, url: &str, vars: &BTreeMap<String, String>) -> Result<String, String> {
    // Redirects are followed manually (max_redirects(0)) so every hop
    // goes through validate_public_url again. Letting ureq follow them
    // internally would let a public plugin URL 302 straight into
    // localhost / the LAN, defeating the SSRF guard below.
    let mut builder = ureq::Agent::config_builder()
        .tls_config(crate::util::tls_config())
        .timeout_global(Some(Duration::from_secs(10)))
        .max_redirects(0);
    if !step.proxy.trim().is_empty() {
        let proxy = render_template(&step.proxy, vars);
        let proxy = ureq::Proxy::new(&proxy).map_err(|e| e.to_string())?;
        builder = builder.proxy(Some(proxy));
    }
    let agent: ureq::Agent = builder.build().into();
    let mut method = step.method.to_uppercase();
    let mut body = render_template(&step.body, vars);
    let mut headers: Vec<(String, String)> = step
        .headers
        .iter()
        .map(|(k, v)| (k.clone(), render_template(v, vars)))
        .filter(|(_, v)| !v.trim().is_empty() && v.trim() != "Bearer")
        .collect();
    let mut current = url.to_string();
    for hop in 0..=3 {
        validate_public_url(&current)?;
        let mut response = match method.as_str() {
            "GET" | "DELETE" => {
                let mut request = if method == "GET" {
                    agent.get(&current)
                } else {
                    agent.delete(&current)
                }
                .header("User-Agent", "ResourcesMonitor-Plugin/0.1");
                for (key, value) in &headers {
                    request = request.header(key, value);
                }
                request.call()
            }
            "POST" | "PUT" => {
                let mut request = if method == "POST" {
                    agent.post(&current)
                } else {
                    agent.put(&current)
                }
                .header("User-Agent", "ResourcesMonitor-Plugin/0.1");
                for (key, value) in &headers {
                    request = request.header(key, value);
                }
                request.send(body.as_str())
            }
            other => return Err(format!("unsupported HTTP method {other}")),
        }
        .map_err(|e| e.to_string())?;
        let status = response.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let location = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string);
            if let Some(location) = location {
                if hop == 3 {
                    return Err("plugin request exceeded 3 redirects".into());
                }
                let base = url::Url::parse(&current).map_err(|e| e.to_string())?;
                let next = base
                    .join(&location)
                    .map_err(|e| format!("invalid redirect location: {e}"))?;
                // Plugin headers routinely carry credentials
                // (Authorization: Bearer {{input.token}}, X-Api-Key).
                // Forwarding them across a redirect would hand those
                // secrets to whatever public host the first server
                // points at — the SSRF guard allows public hosts, so
                // a compromised or malicious endpoint could 302 the
                // token straight to an attacker. On an origin change
                // (scheme, host or port — an https→http downgrade
                // included) only content-negotiation headers survive;
                // anything else, whatever its name, is dropped for
                // this and every later hop.
                strip_headers_for_redirect(&mut headers, &base, &next);
                current = next.to_string();
                if redirect_drops_body(status, &method) {
                    method = "GET".into();
                    body.clear();
                    headers.retain(|(k, _)| {
                        !k.eq_ignore_ascii_case("content-type")
                            && !k.eq_ignore_ascii_case("content-length")
                    });
                }
                continue;
            }
        }
        let mut bytes = Vec::new();
        response
            .body_mut()
            .as_reader()
            .take(2 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() > 2 * 1024 * 1024 {
            return Err("plugin response exceeds 2 MiB limit".into());
        }
        return Ok(String::from_utf8_lossy(&bytes).into_owned());
    }
    unreachable!("redirect loop returns or errors within 4 hops")
}
/// Whether following this redirect converts the request to a bodyless
/// GET: 303 always (except HEAD, unsupported here), 301/302 only for
/// POST per long-standing client behaviour; 307/308 preserve method
/// and body exactly.
fn redirect_drops_body(status: u16, method: &str) -> bool {
    status == 303 || (matches!(status, 301 | 302) && method == "POST")
}
/// Whether two URLs share an origin (scheme + host + effective port).
/// A redirect that changes any of the three — a different host, a
/// subdomain, another port, or an https→http downgrade on the same
/// host — must not inherit the original request's custom headers,
/// which may carry plugin credentials under arbitrary names.
fn same_origin(a: &url::Url, b: &url::Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}
/// Drop credential-bearing custom headers when a redirect leaves the
/// original origin, keeping only content negotiation. Dropping by
/// allowlist rather than by known-sensitive names matters: a plugin
/// may carry its key in any header name it invents.
fn strip_headers_for_redirect(headers: &mut Vec<(String, String)>, from: &url::Url, to: &url::Url) {
    if !same_origin(from, to) {
        headers.retain(|(k, _)| {
            k.eq_ignore_ascii_case("accept") || k.eq_ignore_ascii_case("accept-language")
        });
    }
}
pub fn validate_public_url(url: &str) -> Result<(), String> {
    let parsed = url::Url::parse(url).map_err(|e| e.to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("only http/https plugin URLs are allowed".into());
    }
    let host = parsed.host_str().ok_or("URL has no host")?;
    if host.trim_end_matches('.').eq_ignore_ascii_case("localhost") {
        return Err("plugin access to localhost is blocked".into());
    }
    let port = parsed.port_or_known_default().unwrap_or(443);
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|e| e.to_string())?
        .collect();
    if addrs.is_empty() {
        return Err("plugin host did not resolve".into());
    }
    if addrs.iter().any(|addr| ip_is_blocked(addr.ip())) {
        return Err("plugin access to private/link-local addresses is blocked".into());
    }
    Ok(())
}
/// Non-public addresses a plugin must never reach. Beyond the obvious
/// private/loopback/link-local ranges this covers the encodings that
/// used to slip past the `is_private` checks: IPv4-mapped IPv6
/// (`::ffff:127.0.0.1` is not `is_loopback`), NAT64 well-known prefix
/// embedding a private IPv4, CGNAT shared space (100.64/10, where ISP
/// and some LAN gear lives), 0.0.0.0/8, and the reserved/documentation/
/// benchmarking ranges that are never a real public API endpoint.
fn ip_is_blocked(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || o[0] == 0
                || (o[0] == 100 && (64..=127).contains(&o[1]))
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
                || o[0] >= 240
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return ip_is_blocked(std::net::IpAddr::V4(v4));
            }
            let seg = v6.segments();
            // NAT64 64:ff9b::/96 carries the IPv4 in the last 32 bits.
            if seg[0] == 0x0064 && seg[1] == 0xff9b && seg[2..6] == [0, 0, 0, 0] {
                let v4 = std::net::Ipv4Addr::new(
                    (seg[6] >> 8) as u8,
                    seg[6] as u8,
                    (seg[7] >> 8) as u8,
                    seg[7] as u8,
                );
                return ip_is_blocked(std::net::IpAddr::V4(v4));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
                || (seg[0] == 0x2001 && seg[1] == 0x0db8)
                || (seg[0] == 0x0100 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0)
                || (seg[0] == 0x0064 && seg[1] == 0xff9b && seg[2] == 1)
        }
    }
}
pub fn render_template(template: &str, vars: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let expr = after[..end].trim();
        let mut value = None;
        for candidate in expr.split("??") {
            let candidate = candidate.trim().trim_matches(['"', '\'']);
            if let Some(v) = vars.get(candidate) {
                if !v.is_empty() {
                    value = Some(v.clone());
                    break;
                }
            } else if !candidate.is_empty()
                && !candidate
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
            {
                value = Some(candidate.to_string());
                break;
            }
        }
        out.push_str(&value.unwrap_or_default());
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}
pub fn extract_json(value: &serde_json::Value, path: &str) -> Option<serde_json::Value> {
    if path == "$" || path.is_empty() {
        return Some(value.clone());
    }
    let mut current = value.clone();
    for part in path.split('.') {
        let mut name = part;
        let mut indexes = Vec::new();
        while let Some(start) = name.find('[') {
            let end = name.find(']')?;
            indexes.push(name[start + 1..end].parse::<usize>().ok()?);
            name = &name[..start];
        }
        if !name.is_empty() {
            current = current.get(name)?.clone();
        }
        for index in indexes {
            current = current.get(index)?.clone();
        }
    }
    Some(current)
}
fn value_to_string(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    }
}
fn apply_process(step: &ProcessStep, vars: &mut BTreeMap<String, String>) -> Result<(), String> {
    let source = vars.get(&step.source).cloned().unwrap_or_default();
    let value = match step.function.as_str() {
        "regex_replace" => {
            let regex = regex::Regex::new(&step.pattern).map_err(|e| e.to_string())?;
            regex.replace_all(&source, step.to.as_str()).into_owned()
        }
        "regex_match" => {
            let regex = regex::Regex::new(&step.pattern).map_err(|e| e.to_string())?;
            let group = step.to.parse::<usize>().unwrap_or(0);
            regex
                .captures(&source)
                .and_then(|c| c.get(group))
                .map(|m| m.as_str().to_string())
                .unwrap_or_default()
        }
        "map" => step.value_map.get(&source).cloned().unwrap_or(source),
        "threshold_switch" => {
            let numeric = source.parse::<f64>().unwrap_or(0.0);
            let mut chosen = "0".to_string();
            let mut best = f64::MIN;
            for (threshold, mapped) in &step.value_map {
                if let Ok(t) = threshold.parse::<f64>()
                    && numeric >= t
                    && t >= best
                {
                    best = t;
                    chosen = mapped.clone();
                }
            }
            chosen
        }
        "resolve_template" => render_template(&step.to, vars),
        other => return Err(format!("unsupported process function {other}")),
    };
    vars.insert(step.var.clone(), value);
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn template_and_extract() {
        let vars = BTreeMap::from([("city".into(), "Shanghai".into())]);
        assert_eq!(render_template("{{missing??city}}", &vars), "Shanghai");
        let json = serde_json::json!({"a":[{"b":3}]});
        assert_eq!(extract_json(&json, "a[0].b").unwrap(), 3);
        assert!(validate_public_url("http://127.0.0.1/x").is_err());
    }
    #[test]
    fn blocked_ip_classification() {
        let blocked = [
            "127.0.0.1",
            "10.0.0.5",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.1.1",
            "100.64.0.1",
            "100.127.255.1",
            "0.0.0.1",
            "192.0.0.1",
            "198.18.0.1",
            "192.0.2.1",
            "240.0.0.1",
            "255.255.255.255",
            "224.0.0.1",
            "::1",
            "fe80::1",
            "fd00::1",
            "ff02::1",
            "2001:db8::1",
            "100::1",
            // Encodings of private IPv4 that are not themselves
            // loopback/private by the std checks.
            "::ffff:127.0.0.1",
            "::ffff:192.168.1.1",
            "64:ff9b::a9fe:a9fe", // NAT64 embedding 169.254.169.254
            "64:ff9b:1::1",
        ];
        for ip in blocked {
            assert!(ip_is_blocked(ip.parse().unwrap()), "{ip} must be blocked");
        }
        let public = [
            "8.8.8.8",
            "1.1.1.1",
            "100.63.255.1",
            "100.128.0.1",
            "172.32.0.1",
            "192.0.1.1",
            "2606:4700:4700::1111",
            "::ffff:8.8.8.8",
            "64:ff9b::808:808", // NAT64 embedding 8.8.8.8
        ];
        for ip in public {
            assert!(!ip_is_blocked(ip.parse().unwrap()), "{ip} must be allowed");
        }
        // Literal-URL forms of the bypasses (no DNS involved).
        assert!(validate_public_url("http://[::ffff:127.0.0.1]/x").is_err());
        assert!(validate_public_url("http://100.64.0.1/x").is_err());
        assert!(validate_public_url("http://0.0.0.1/x").is_err());
        assert!(validate_public_url("http://localhost./x").is_err());
    }
    #[test]
    fn response_cache_expires_despite_hits() {
        let mut cache = BTreeMap::new();
        let t0 = Instant::now();
        let ttl = Duration::from_secs(30 * 60);
        cache_store(&mut cache, 7, "first".into(), t0, ttl);
        // Polls every minute keep hitting the entry…
        for minute in 1..30 {
            assert_eq!(
                cache_lookup(&cache, 7, t0 + Duration::from_secs(minute * 60)).as_deref(),
                Some("first")
            );
        }
        // …but the hits must not have extended its life: at the TTL
        // boundary the response is stale and the step refetches.
        assert_eq!(cache_lookup(&cache, 7, t0 + ttl), None);
        // Storing a fresh response prunes expired entries instead of
        // letting unique request keys accumulate forever.
        cache_store(&mut cache, 8, "second".into(), t0 + ttl, ttl);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache_lookup(&cache, 8, t0 + ttl).as_deref(), Some("second"));
    }
    #[test]
    fn response_cache_key_covers_rendered_body_and_headers() {
        let step = |body: &str, token: &str| PluginStep {
            id: String::new(),
            url: "https://api.example.com/me".into(),
            method: "POST".into(),
            headers: BTreeMap::from([("Authorization".into(), format!("Bearer {{{{{token}}}}}"))]),
            body: body.into(),
            extract: BTreeMap::new(),
            process: Vec::new(),
            response_format: String::new(),
            continue_on_error: false,
            skip_if_set: String::new(),
            proxy: String::new(),
            cache_minutes: 30,
        };
        let vars = |token: &str, city: &str| {
            BTreeMap::from([
                ("input.token".into(), token.into()),
                ("input.city".into(), city.into()),
            ])
        };
        let url = "https://api.example.com/me";
        let a = request_cache_key(
            &step("{{input.city}}", "input.token"),
            url,
            &vars("alice", "SH"),
        );
        // Identical rendered request: same key, cache may be shared.
        assert_eq!(
            a,
            request_cache_key(
                &step("{{input.city}}", "input.token"),
                url,
                &vars("alice", "SH")
            )
        );
        // A different account's token, or a different templated body,
        // must never be served the first response from cache.
        assert_ne!(
            a,
            request_cache_key(
                &step("{{input.city}}", "input.token"),
                url,
                &vars("bob", "SH")
            )
        );
        assert_ne!(
            a,
            request_cache_key(
                &step("{{input.city}}", "input.token"),
                url,
                &vars("alice", "BJ")
            )
        );
    }

    #[test]
    fn redirect_body_rules() {
        assert!(redirect_drops_body(303, "POST"));
        assert!(redirect_drops_body(303, "PUT"));
        assert!(redirect_drops_body(301, "POST"));
        assert!(redirect_drops_body(302, "POST"));
        assert!(!redirect_drops_body(301, "PUT"));
        assert!(!redirect_drops_body(307, "POST"));
        assert!(!redirect_drops_body(308, "POST"));
        assert!(!redirect_drops_body(200, "POST"));
    }
    #[test]
    fn cross_origin_redirect_strips_credential_headers() {
        let headers = || {
            vec![
                ("Accept".to_string(), "application/json".to_string()),
                ("Authorization".to_string(), "Bearer secret".to_string()),
                ("X-Api-Key".to_string(), "secret".to_string()),
                ("X-Custom-Auth".to_string(), "secret".to_string()),
            ]
        };
        let from = url::Url::parse("https://api.example.com/v1").unwrap();
        // Same origin (explicit default port included): headers kept,
        // the declared endpoint still receives its credentials.
        let mut kept = headers();
        strip_headers_for_redirect(
            &mut kept,
            &from,
            &url::Url::parse("https://api.example.com:443/v2").unwrap(),
        );
        assert_eq!(kept.len(), 4);
        // Any origin change — other host, subdomain, port, or an
        // https→http downgrade — drops everything but Accept, so a
        // 302 cannot hand the plugin token to a third party.
        for target in [
            "https://attacker.example.net/collect",
            "https://sub.api.example.com/v1",
            "https://api.example.com:8443/v1",
            "http://api.example.com/v1",
        ] {
            let mut stripped = headers();
            strip_headers_for_redirect(&mut stripped, &from, &url::Url::parse(target).unwrap());
            assert_eq!(
                stripped,
                vec![("Accept".to_string(), "application/json".to_string())],
                "redirect to {target} must not carry credentials"
            );
        }
    }
}
