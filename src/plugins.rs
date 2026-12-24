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
    cache: BTreeMap<String, (Instant, String)>,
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
        let cache_key = format!("{} {} {}", step.method, url, step.body);
        let text = if step.cache_minutes > 0 {
            if let Some((at, cached)) = self.cache.get(&cache_key) {
                if at.elapsed() < Duration::from_secs(step.cache_minutes * 60) {
                    cached.clone()
                } else {
                    fetch(step, &url, vars)?
                }
            } else {
                fetch(step, &url, vars)?
            }
        } else {
            fetch(step, &url, vars)?
        };
        if step.cache_minutes > 0 {
            self.cache.insert(cache_key, (Instant::now(), text.clone()));
        }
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
fn fetch(step: &PluginStep, url: &str, vars: &BTreeMap<String, String>) -> Result<String, String> {
    validate_public_url(url)?;
    let mut builder = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(10)))
        .max_redirects(3);
    if !step.proxy.trim().is_empty() {
        let proxy = render_template(&step.proxy, vars);
        let proxy = ureq::Proxy::new(&proxy).map_err(|e| e.to_string())?;
        builder = builder.proxy(Some(proxy));
    }
    let agent: ureq::Agent = builder.build().into();
    let body = render_template(&step.body, vars);
    let headers: Vec<(String, String)> = step
        .headers
        .iter()
        .map(|(k, v)| (k.clone(), render_template(v, vars)))
        .filter(|(_, v)| !v.trim().is_empty() && v.trim() != "Bearer")
        .collect();
    let mut response = match step.method.to_uppercase().as_str() {
        "GET" | "DELETE" => {
            let mut request = if step.method.eq_ignore_ascii_case("GET") {
                agent.get(url)
            } else {
                agent.delete(url)
            }
            .header("User-Agent", "ResourcesMonitor-Plugin/0.1");
            for (key, value) in &headers {
                request = request.header(key, value);
            }
            request.call()
        }
        "POST" | "PUT" => {
            let mut request = if step.method.eq_ignore_ascii_case("POST") {
                agent.post(url)
            } else {
                agent.put(url)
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
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
pub fn validate_public_url(url: &str) -> Result<(), String> {
    let parsed = url::Url::parse(url).map_err(|e| e.to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("only http/https plugin URLs are allowed".into());
    }
    let host = parsed.host_str().ok_or("URL has no host")?;
    if host.eq_ignore_ascii_case("localhost") {
        return Err("plugin access to localhost is blocked".into());
    }
    let port = parsed.port_or_known_default().unwrap_or(443);
    let addrs = (host, port).to_socket_addrs().map_err(|e| e.to_string())?;
    for addr in addrs {
        let ip = addr.ip();
        let private = match ip {
            std::net::IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
            std::net::IpAddr::V6(v6) => v6.is_unique_local() || v6.is_unicast_link_local(),
        };
        if ip.is_loopback() || private || ip.is_unspecified() || ip.is_multicast() {
            return Err("plugin access to private/link-local addresses is blocked".into());
        }
    }
    Ok(())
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
}
