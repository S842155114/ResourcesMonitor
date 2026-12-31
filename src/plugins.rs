use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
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
    /// Declared as `refreshIntervalSeconds` in plugin JSON (see the
    /// plugin guide and every bundled example: 300–1800 s). Without
    /// the field serde silently dropped it and every plugin polled
    /// at the 60 s fallback, so the bundled GitHub/weather plugins
    /// hit their APIs 15–30x more often than declared.
    #[serde(default, alias = "refreshIntervalSeconds")]
    pub refresh_interval_seconds: u64,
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
    /// Declared in plugin JSON (guide: a required input left unset
    /// means "not configured" instead of fetching). Without the
    /// field serde silently dropped it, so enabling the bundled
    /// weather/universal-api plugins before filling them in fetched
    /// an empty URL — and a required secret, session-only by design,
    /// kept hitting its endpoint unauthenticated after every restart
    /// until re-entered.
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub help: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub options: Vec<String>,
}
fn default_input_type() -> String {
    "text".into()
}
/// Whether a declared input is a credential: masked in the UI and
/// session-only (never written to settings.json), whatever its key
/// is named. Case-insensitive so a template declaring `Secret` does
/// not silently downgrade to a plain, persisted text field.
pub fn is_secret_input(input: &PluginInput) -> bool {
    input.input_type.eq_ignore_ascii_case("secret")
        || input.input_type.eq_ignore_ascii_case("password")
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
    /// Declared as `timeoutSeconds` in plugin JSON (see the plugin
    /// guide and every bundled example). Without the alias serde
    /// silently dropped the value and every fetch used the hardcoded
    /// 10 s, so a plugin asking for 2 s or 25 s got neither.
    #[serde(default, alias = "timeoutSeconds")]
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
    /// Per-step override; 0 inherits the execution-level timeout.
    #[serde(default, alias = "timeoutSeconds")]
    pub timeout_seconds: u64,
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
    /// Declared as `format` in plugin JSON: a value kind (`text`,
    /// `number`, `bytes`, `percent`, `duration`, `date`), not a
    /// template. Without the field serde silently dropped it — and
    /// `unit` below was parsed but never rendered — so the bundled
    /// weather plugin showed a bare `21.5` with no °C and humidity
    /// with no %, and GitHub star counts got no thousands grouping.
    #[serde(default, rename = "format")]
    pub format_kind: String,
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
    /// Raw numeric outputs keyed like `metrics`, for alert rules
    /// and metric tiles: the display strings are formatted
    /// (`1,234,567`, `65%`, `21.5°C`) and no longer parse as
    /// numbers, so a rule on a formatted output never fired.
    pub values: BTreeMap<String, f64>,
    /// Declared output labels keyed like `metrics` (the label
    /// template rendered against the response). Computed on every
    /// successful run but never carried out of the engine, so the
    /// panel showed the raw `plugin.<id>.<key>` identity instead of
    /// the label the plugin declared ("Public IP").
    pub labels: BTreeMap<String, String>,
    pub error: Option<String>,
    pub latency_ms: u128,
}

pub struct PluginEngine {
    pub templates: Vec<PluginTemplate>,
    /// One entry per plugin file that failed to load (`name.json:
    /// reason`), shown in Settings. Loading used to swallow every
    /// read/parse failure, so a typo in a hand-written plugin made
    /// it silently vanish from the list with no hint why — despite
    /// the guide promising invalid files are listed with their
    /// validation error and not executed.
    pub load_errors: Vec<String>,
    last_run: BTreeMap<String, Instant>,
    /// Response cache keyed by a hash of the fully rendered request,
    /// storing the expiry instant (not the fetch time): a hit must not
    /// extend the entry's life, or a step polled more often than its
    /// `cache_minutes` would serve the first response forever.
    cache: BTreeMap<u64, (Instant, String)>,
    pub results: BTreeMap<String, PluginResult>,
}
/// Reject declarations that parse but can never work, at load time
/// instead of as a poll error the user only sees after enabling the
/// plugin (or, for an empty chain, never: it silently produced
/// fallbacks). Deliberately conservative — only shapes the guide
/// already forbids.
fn validate_template(template: &PluginTemplate) -> Result<(), String> {
    if template.id.trim().is_empty() {
        return Err("missing plugin id".into());
    }
    // Input and output keys are identities, not labels: inputs are
    // stored by (plugin, key) and substituted as `{{input.<key>}}`,
    // outputs become the metric `plugin.<id>.<key>` and share the
    // extract-variable namespace. A duplicate therefore cannot
    // both work — the second input overwrote the first in the
    // variable map (two Settings fields editing one stored value,
    // one of them possibly the secret declaration), and the second
    // output overwrote the first in the extract map and the metric
    // map, so one declared output silently never rendered. An
    // empty key is worse: `{{input.}}` / `plugin.<id>.` match
    // nothing a template or rule would name. Reject both at load
    // time, where the file and reason are listed in Settings,
    // instead of letting the plugin run half-declared.
    let mut input_keys = BTreeSet::new();
    for input in &template.inputs {
        if input.key.is_empty() {
            return Err("plugin input with empty key".into());
        }
        if !input_keys.insert(&input.key) {
            return Err(format!("duplicate plugin input key: {}", input.key));
        }
    }
    let mut output_keys = BTreeSet::new();
    for output in &template.outputs {
        if output.key.is_empty() {
            return Err("plugin output with empty key".into());
        }
        if !output_keys.insert(&output.key) {
            return Err(format!("duplicate plugin output key: {}", output.key));
        }
    }
    match template.execution.kind.as_str() {
        "http" | "api_json" | "api_text" => {
            if template.execution.url.trim().is_empty() {
                return Err(format!(
                    "execution type {} needs a url",
                    template.execution.kind
                ));
            }
        }
        "chain" => {
            if template.execution.steps.is_empty() {
                return Err("chain execution has no steps".into());
            }
            if let Some(step) = template
                .execution
                .steps
                .iter()
                .find(|step| step.url.trim().is_empty())
            {
                return Err(format!("chain step {:?} needs a url", step.id));
            }
        }
        other => return Err(format!("unsupported execution type: {other}")),
    }
    Ok(())
}
impl PluginEngine {
    pub fn load(dirs: &[&Path]) -> Self {
        let mut templates: Vec<PluginTemplate> = Vec::new();
        let mut load_errors: Vec<String> = Vec::new();
        for dir in dirs {
            // Ids already provided by this directory, to tell a
            // deliberate override (a later directory shadowed by an
            // earlier one) from two files in the same folder
            // claiming one identity.
            let mut dir_ids: BTreeSet<String> = BTreeSet::new();
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            // Sort for a stable error list; read_dir order is
            // filesystem-dependent.
            let mut paths: Vec<_> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().and_then(|s| s.to_str()) == Some("json"))
                .collect();
            paths.sort();
            for path in paths {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string());
                let template = crate::util::read_text_file_bounded(&path, 1024 * 1024)
                    .map_err(|e| e.to_string())
                    .and_then(|text| {
                        serde_json::from_str::<PluginTemplate>(&text).map_err(|e| e.to_string())
                    })
                    .and_then(|mut template| {
                        // Identity keys are matched exactly (template
                        // expressions are trimmed, stored inputs and
                        // metric keys are not), so a hand-edited
                        // `" city "` would never substitute or match
                        // a rule. Trim before validating, which also
                        // makes `"temp"` vs `" temp "` the duplicate
                        // it effectively is. The plugin id is an
                        // identity too (enabled state, stored inputs
                        // and `plugin.<id>.<key>` metrics key on it),
                        // so it gets the same treatment.
                        template.id = template.id.trim().to_string();
                        for input in &mut template.inputs {
                            input.key = input.key.trim().to_string();
                        }
                        for output in &mut template.outputs {
                            output.key = output.key.trim().to_string();
                        }
                        validate_template(&template).map(|()| template)
                    });
                match template {
                    Ok(template) => {
                        // First directory wins, like themes: callers
                        // pass the user's config directory first and
                        // the bundled asset directories after, so a
                        // plugin the user copied there and edited
                        // shadows the bundled one. Replacing on a
                        // later duplicate — the old behaviour — ran
                        // the bundled declaration instead and the
                        // user's edit silently did nothing. Two
                        // files in the *same* directory claiming one
                        // id are not an override but a mistake (the
                        // alphabetically later file used to win
                        // without a word), so that one is listed as
                        // a load error and the first file stands.
                        if !dir_ids.insert(template.id.clone()) {
                            if load_errors.len() < 50 {
                                load_errors
                                    .push(format!("{name}: duplicate plugin id: {}", template.id));
                            }
                        } else if !templates.iter().any(|t| t.id == template.id) {
                            templates.push(template);
                        }
                    }
                    // Cap the list so a folder full of unrelated JSON
                    // cannot flood the settings page.
                    Err(e) if load_errors.len() < 50 => {
                        load_errors.push(format!("{name}: {e}"));
                    }
                    Err(_) => {}
                }
            }
        }
        templates.sort_by(|a, b| a.meta.name.cmp(&b.meta.name));
        Self {
            templates,
            load_errors,
            last_run: BTreeMap::new(),
            cache: BTreeMap::new(),
            results: BTreeMap::new(),
        }
    }
    /// (plugin id, input key) pairs declared as secret/password
    /// inputs, for `Settings::secret_plugin_inputs`: the save path
    /// strips exactly these values from settings.json.
    pub fn secret_inputs(&self) -> BTreeSet<(String, String)> {
        self.templates
            .iter()
            .flat_map(|template| {
                template
                    .inputs
                    .iter()
                    .filter(|input| is_secret_input(input))
                    .map(|input| (template.id.clone(), input.key.clone()))
            })
            .collect()
    }
    pub fn poll(
        &mut self,
        enabled: &BTreeMap<String, bool>,
        inputs: &BTreeMap<String, BTreeMap<String, String>>,
        intervals: &BTreeMap<String, u64>,
    ) -> (
        BTreeMap<String, String>,
        BTreeMap<String, f64>,
        BTreeMap<String, String>,
    ) {
        let mut metrics = BTreeMap::new();
        let mut values = BTreeMap::new();
        let mut labels = BTreeMap::new();
        for template in self.templates.clone() {
            if !enabled.get(&template.id).copied().unwrap_or(false) {
                // Drop the stale result too: the caller surfaces every
                // result's error as a warning, so a plugin disabled
                // after a failure kept warning forever.
                self.results.remove(&template.id);
                continue;
            }
            let mut vars: BTreeMap<String, String> = template
                .inputs
                .iter()
                .map(|i| (i.key.clone(), i.default.clone()))
                .collect();
            if let Some(user) = inputs.get(&template.id) {
                vars.extend(user.clone());
            }
            let missing = missing_required_inputs(&template, &vars);
            if !missing.is_empty() {
                // Not configured: report it and do not fetch (and do
                // not arm `last_run`, so filling the input in takes
                // effect on the next sample instead of after a full
                // poll interval).
                self.results.insert(
                    template.id.clone(),
                    PluginResult {
                        error: Some(format!(
                            "not configured: missing required input(s): {}",
                            missing.join(", ")
                        )),
                        ..Default::default()
                    },
                );
                continue;
            }
            let interval = effective_interval(&template, intervals.get(&template.id).copied());
            let due = self
                .last_run
                .get(&template.id)
                .map(|t| t.elapsed() >= Duration::from_secs(interval))
                .unwrap_or(true);
            if due {
                self.last_run.insert(template.id.clone(), Instant::now());
                for (key, value) in vars.clone() {
                    vars.insert(format!("input.{key}"), value);
                }
                let result = self.execute(&template, vars);
                self.results.insert(template.id.clone(), result);
            }
            if let Some(result) = self.results.get(&template.id) {
                metrics.extend(result.metrics.clone());
                values.extend(result.values.clone());
                labels.extend(result.labels.clone());
            }
        }
        (metrics, values, labels)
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
                    let response_format = if template.execution.kind == "api_text" {
                        "text".to_string()
                    } else {
                        template.execution.response_format.clone()
                    };
                    let mut extract = template.execution.extract.clone();
                    // Extracts derived from declared outputs are
                    // optional per output: the guide promises a path
                    // that does not resolve shows that output's
                    // fallback while the others still render. They
                    // used to go through the strict path, so one
                    // missing field (e.g. universal-api's
                    // `$.data.value` on an API without it) failed the
                    // whole plugin and no output rendered at all.
                    // An explicit `extract` map stays strict: later
                    // process steps may depend on those variables.
                    let mut optional_extract = BTreeSet::new();
                    if extract.is_empty() {
                        for output in &template.outputs {
                            if !output.path.is_empty() {
                                extract.insert(output.key.clone(), output.path.clone());
                                optional_extract.insert(output.key.clone());
                            } else if response_format == "text" {
                                // Guide: a text output without a path
                                // shows the whole body (trimmed).
                                extract.insert(output.key.clone(), "$".into());
                                optional_extract.insert(output.key.clone());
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
                        response_format,
                        continue_on_error: false,
                        skip_if_set: String::new(),
                        proxy: String::new(),
                        cache_minutes: 0,
                        timeout_seconds: template.execution.timeout_seconds,
                    };
                    self.run_step(
                        &step,
                        &mut vars,
                        template.execution.timeout_seconds,
                        &optional_extract,
                    )?;
                }
                "chain" => {
                    let no_optional = BTreeSet::new();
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
                        if let Err(e) = self.run_step(
                            step,
                            &mut vars,
                            template.execution.timeout_seconds,
                            &no_optional,
                        ) {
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
                    let raw = render_plugin_output(item, &vars);
                    let key = format!("plugin.{}.{}", template.id, item.key);
                    if let Some(value) = numeric_plugin_output(item, &vars, &raw) {
                        output.values.insert(key.clone(), value);
                    }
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
        execution_timeout_seconds: u64,
        optional_extract: &BTreeSet<String>,
    ) -> Result<(), String> {
        let url = render_url_template(&step.url, vars);
        let cache_key = request_cache_key(step, &url, vars);
        let cached = if step.cache_minutes > 0 {
            cache_lookup(&self.cache, cache_key, Instant::now())
        } else {
            None
        };
        let text = match cached {
            Some(text) => text,
            None => {
                let timeout = effective_timeout(step.timeout_seconds, execution_timeout_seconds);
                let text = fetch(step, &url, vars, timeout)?;
                if step.cache_minutes > 0 {
                    // Only a real fetch (re)arms the expiry. Storing on
                    // every hit — the previous behaviour — refreshed
                    // the timestamp each poll, so with the usual
                    // interval (60 s) far below cache_minutes the entry
                    // never expired and the plugin showed its first
                    // response for the life of the process.
                    let ttl = cache_ttl(step.cache_minutes);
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
        let extracted = extract_step_values(step, &text, vars, optional_extract)?;
        vars.extend(extracted);
        for process in &step.process {
            apply_process(process, vars)?;
        }
        Ok(())
    }
}
/// Resolve one step's extracts against its response body.
///
/// Keys in `optional_extract` come from declared outputs (see
/// `execute`): a path that does not resolve, or resolves to JSON
/// `null`, leaves the key unset so that output renders its fallback
/// instead of failing every output of the plugin. Explicit extract
/// keys stay strict — a missing one is an error, because process
/// steps and later chain steps may build on the variable. A `null`
/// explicit extract still yields the empty string, as before.
fn extract_step_values(
    step: &PluginStep,
    text: &str,
    vars: &BTreeMap<String, String>,
    optional_extract: &BTreeSet<String>,
) -> Result<BTreeMap<String, String>, String> {
    let mut extracted = BTreeMap::new();
    if step.response_format == "text" {
        for (key, path) in &step.extract {
            if path == "$" {
                // An output showing the whole body gets it trimmed
                // (per the guide); an explicit extract keeps the
                // body verbatim for process steps. An empty body
                // leaves an output unset so it shows its fallback.
                if optional_extract.contains(key) {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        extracted.insert(key.clone(), trimmed.to_string());
                    }
                } else {
                    extracted.insert(key.clone(), text.to_string());
                }
            } else if !optional_extract.contains(key) {
                return Err("text response only supports $ extract".into());
            }
        }
    } else {
        // One overflow number (`1e999`, valid JSON) anywhere in the
        // response — even in a field no output reads — used to fail
        // the whole-document `Value` parse ("number out of range")
        // before any per-output degrade could run, so every output
        // of the plugin errored instead of just the impossible one.
        // Retry through the shared overflow-neutralizing parser: the
        // overflow field becomes `null`, an output reading it falls
        // back (an explicit extract gets ""), and the rest extract
        // normally. A response that still does not parse reports the
        // original serde error.
        let json: serde_json::Value = match serde_json::from_str(text) {
            Ok(value) => value,
            Err(e) => crate::util::parse_json_value(text)
                .ok_or_else(|| format!("invalid JSON response: {e}"))?,
        };
        for (key, path) in &step.extract {
            let rendered_path = render_template(path, vars);
            match extract_json(&json, &rendered_path) {
                Some(serde_json::Value::Null) if optional_extract.contains(key) => {}
                Some(value) => {
                    extracted.insert(key.clone(), value_to_string(&value));
                }
                None if optional_extract.contains(key) => {}
                None => {
                    return Err(format!("extract path not found: {rendered_path}"));
                }
            }
        }
    }
    Ok(extracted)
}

/// Render one declared output. A missing or empty value (the path
/// did not resolve, was `null`, or the template rendered empty)
/// shows the declared `fallback`, or `—` when none was declared —
/// the guide's default, which the old code rendered as a blank.
/// A `format_val` template is rendered verbatim (its author controls
/// the text); otherwise the declared `format` kind formats the value
/// and the declared `unit` is appended — both used to be dropped, so
/// a temperature showed as a bare number with no °C.
fn render_plugin_output(item: &PluginOutput, vars: &BTreeMap<String, String>) -> String {
    let fallback = || {
        if item.fallback.is_empty() {
            "—".to_string()
        } else {
            item.fallback.clone()
        }
    };
    if !item.format_val.is_empty() {
        let rendered = render_template(&item.format_val, vars);
        return if rendered.trim().is_empty() {
            fallback()
        } else {
            rendered
        };
    }
    let raw = vars.get(&item.key).map(|v| v.trim()).unwrap_or("");
    if raw.is_empty() {
        return fallback();
    }
    let kind = item.format_kind.trim().to_ascii_lowercase();
    let mut rendered = format_output_value(&kind, raw);
    let unit = item.unit.trim();
    // `bytes`/`duration` already carry their own unit, and a value
    // that already ends with the declared unit must not gain it twice
    // (percent humidity extracted as "65%" plus unit "%").
    if !unit.is_empty() && kind != "bytes" && kind != "duration" && !rendered.ends_with(unit) {
        if unit.starts_with('°') || unit.starts_with('%') {
            rendered.push_str(unit);
        } else {
            rendered.push(' ');
            rendered.push_str(unit);
        }
    }
    rendered
}

/// Raw numeric value of one output, for alert rules and metric
/// tiles. Taken from the extracted variable before formatting:
/// parsing the display string back fails for every formatted
/// output (`1,234,567`, `65%`, `21.5°C`, `1.5 KiB`), so rules on
/// the bundled weather/GitHub outputs silently never fired once
/// `format`/`unit` rendering landed. `bytes`/`duration` keep their
/// raw count (bytes / seconds), matching the extracted value a
/// threshold would be written against. A `format_val` template is
/// author-controlled text, so only a plain-number rendering counts
/// (as it did when the display string was parsed); `date`/`text`
/// outputs and fallbacks carry no numeric value.
fn numeric_plugin_output(
    item: &PluginOutput,
    vars: &BTreeMap<String, String>,
    rendered: &str,
) -> Option<f64> {
    if !item.format_val.is_empty() {
        return parse_plain_number(rendered);
    }
    match item.format_kind.trim().to_ascii_lowercase().as_str() {
        "date" | "text" => None,
        _ => vars.get(&item.key).and_then(|v| parse_plain_number(v)),
    }
}

/// Parse a plain number as extracted from an API: surrounding
/// whitespace, thousands separators and one trailing `%` are
/// tolerated (a humidity extracted as `65%` is 65, as displayed);
/// anything else — units, `N/A`, non-finite — is not a number.
fn parse_plain_number(raw: &str) -> Option<f64> {
    let text = raw.trim();
    let text = text.strip_suffix('%').unwrap_or(text).trim_end();
    let cleaned: String = text.chars().filter(|c| *c != ',').collect();
    cleaned.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Format one extracted value by its declared `format` kind. A value
/// that does not parse as the declared kind (a "number" output whose
/// API started returning "N/A") is shown verbatim rather than hidden.
fn format_output_value(kind: &str, raw: &str) -> String {
    match kind {
        "number" => group_number(raw).unwrap_or_else(|| raw.to_string()),
        "percent" => {
            if raw.ends_with('%') {
                raw.to_string()
            } else if let Some(grouped) = group_number(raw) {
                format!("{grouped}%")
            } else {
                raw.to_string()
            }
        }
        "bytes" => parse_non_negative(raw)
            .map(|v| crate::util::format_bytes(v.round() as u64))
            .unwrap_or_else(|| raw.to_string()),
        "duration" => parse_non_negative(raw)
            .map(|v| crate::util::format_duration(v.round() as u64))
            .unwrap_or_else(|| raw.to_string()),
        "date" => format_date_value(raw).unwrap_or_else(|| raw.to_string()),
        _ => raw.to_string(),
    }
}

fn parse_non_negative(raw: &str) -> Option<f64> {
    raw.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
}

/// Thousands-group a plain decimal (`1234567.5` → `1,234,567.5`),
/// preserving the declared fractional digits. Exponent notation that
/// is integral (`1e6`) groups as the integer it denotes.
fn group_number(raw: &str) -> Option<String> {
    let value: f64 = raw.parse().ok()?;
    if !value.is_finite() {
        return None;
    }
    let (sign, digits) = match raw.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", raw.strip_prefix('+').unwrap_or(raw)),
    };
    let (int_part, frac_part) = match digits.split_once('.') {
        Some((int, frac)) => (int, Some(frac)),
        None => (digits, None),
    };
    if int_part.is_empty() || !int_part.bytes().all(|b| b.is_ascii_digit()) {
        // Exponent or other notation: only an integral value within
        // exact-integer range can be grouped faithfully.
        if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
            return group_number(&format!("{}", value as i64));
        }
        return None;
    }
    if let Some(frac) = frac_part
        && (frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let mut grouped = String::with_capacity(int_part.len() + int_part.len() / 3);
    for (i, ch) in int_part.chars().enumerate() {
        if i > 0 && (int_part.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    match frac_part {
        Some(frac) => Some(format!("{sign}{grouped}.{frac}")),
        None => Some(format!("{sign}{grouped}")),
    }
}

/// Render a `date` output readably: an ISO timestamp
/// (`2026-12-28T06:42:44Z`, GitHub's `pushed_at`) as
/// `2026-12-28 06:42`, a bare date unchanged, and an epoch-seconds
/// (or milliseconds) integer as its UTC date/time. Anything else is
/// left for the caller to show verbatim.
fn format_date_value(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let digit = |i: usize| bytes.get(i).is_some_and(|b| b.is_ascii_digit());
    if bytes.len() >= 10
        && [0, 1, 2, 3, 5, 6, 8, 9].iter().all(|&i| digit(i))
        && bytes[4] == b'-'
        && bytes[7] == b'-'
    {
        if bytes.len() == 10 {
            return Some(raw.to_string());
        }
        if (bytes[10] == b'T' || bytes[10] == b' ')
            && bytes.len() >= 16
            && [11, 12, 14, 15].iter().all(|&i| digit(i))
            && bytes[13] == b':'
        {
            return Some(format!("{} {}", &raw[..10], &raw[11..16]));
        }
        return None;
    }
    let epoch: i64 = raw.parse().ok()?;
    let secs = match raw.trim_start_matches('-').len() {
        10 => epoch,
        13 => epoch / 1000,
        _ => return None,
    };
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    // Civil-from-days (Howard Hinnant's algorithm), proleptic Gregorian.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    Some(format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        tod / 3600,
        (tod % 3600) / 60
    ))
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
/// Longest a declared `cache_minutes` may keep a response: a week,
/// already far beyond the one-day poll-interval cap. The declared
/// value is plugin-controlled and was otherwise unbounded — the
/// saturating multiply only moved the overflow into
/// `now + ttl`, which panics on an absurd declaration (a hand-edited
/// `cache_minutes` with a few extra zeros) and takes the poll
/// thread down with it, instead of caching for a long time.
const MAX_CACHE_MINUTES: u64 = 7 * 24 * 60;
fn cache_ttl(cache_minutes: u64) -> Duration {
    Duration::from_secs(cache_minutes.min(MAX_CACHE_MINUTES) * 60)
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
    // `checked_add` as a second line of defence: an expiry that
    // cannot be represented falls back to the cap instead of
    // panicking the poll thread.
    let expiry = now
        .checked_add(ttl)
        .unwrap_or_else(|| now + cache_ttl(MAX_CACHE_MINUTES));
    cache.insert(key, (expiry, text));
}

/// Labels of required inputs with no usable value (defaults count,
/// whitespace does not). The declaration used to be dropped by serde
/// — `PluginInput` had no `required` field — so a plugin enabled
/// before its required endpoint/key was filled in fetched anyway:
/// an empty URL for the bundled weather/universal-api templates, or
/// the real endpoint with an empty credential header after a restart
/// cleared the session-only secret.
fn missing_required_inputs<'a>(
    template: &'a PluginTemplate,
    vars: &BTreeMap<String, String>,
) -> Vec<&'a str> {
    template
        .inputs
        .iter()
        .filter(|input| {
            input.required
                && vars
                    .get(&input.key)
                    .map(|value| value.trim().is_empty())
                    .unwrap_or(true)
        })
        .map(|input| {
            if input.label.is_empty() {
                input.key.as_str()
            } else {
                input.label.as_str()
            }
        })
        .collect()
}

/// Poll interval for one plugin: the user's Settings override wins,
/// then the execution block's `interval`, then the declared
/// `meta.refreshIntervalSeconds`, then the 60 s fallback; clamped to
/// the same 5 s–1 day range the Settings control offers. The meta
/// declaration used to be dropped by serde (no such field), so every
/// bundled plugin — declaring 300–1800 s — actually polled every
/// 60 s, burning API quota (and, for keyless endpoints, goodwill)
/// far faster than its author declared.
pub fn effective_interval(template: &PluginTemplate, user_override: Option<u64>) -> u64 {
    let declared = if template.execution.interval > 0 {
        template.execution.interval
    } else {
        template.meta.refresh_interval_seconds
    };
    user_override
        .unwrap_or(if declared == 0 { 60 } else { declared })
        .clamp(5, 86400)
}

/// Timeout for one plugin step: the step's own declaration wins,
/// then the execution-level one, then the 10 s default; the host
/// caps it at 30 s (per the plugin guide) so a declaration cannot
/// pin the collector thread on a hung endpoint. Previously the
/// declared `timeoutSeconds` never reached the fetch at all — the
/// serde field had no camelCase alias and the agent hardcoded 10 s.
fn effective_timeout(step_seconds: u64, execution_seconds: u64) -> Duration {
    let declared = if step_seconds > 0 {
        step_seconds
    } else {
        execution_seconds
    };
    Duration::from_secs(if declared == 0 {
        10
    } else {
        declared.clamp(1, 30)
    })
}

fn fetch(
    step: &PluginStep,
    url: &str,
    vars: &BTreeMap<String, String>,
    timeout: Duration,
) -> Result<String, String> {
    // Redirects are followed manually (max_redirects(0)) so every hop
    // goes through validate_public_url again. Letting ureq follow them
    // internally would let a public plugin URL 302 straight into
    // localhost / the LAN, defeating the SSRF guard below.
    let proxy = if step.proxy.trim().is_empty() {
        None
    } else {
        let proxy = render_template(&step.proxy, vars);
        Some(ureq::Proxy::new(&proxy).map_err(|e| e.to_string())?)
    };
    // One deadline for the whole step, redirects included: giving
    // each hop a fresh timeout would let a chain of slow redirects
    // hold the step for four times the declared budget.
    let deadline = Instant::now() + timeout;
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
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| format!("plugin request timed out after {}s", timeout.as_secs()))?;
        let mut builder = ureq::Agent::config_builder()
            .tls_config(crate::util::tls_config())
            .timeout_global(Some(remaining))
            // Status handling is manual below: ureq's default turns
            // 4xx/5xx into an error before the body can be read, so
            // the API's own explanation ("Bad credentials", a rate
            // limit reset time, a validation message) was discarded
            // and the user saw only "http status: 401".
            .http_status_as_error(false)
            .max_redirects(0);
        if let Some(proxy) = &proxy {
            builder = builder.proxy(Some(proxy.clone()));
        }
        let agent: ureq::Agent = builder.build().into();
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
        if !(200..300).contains(&status) {
            // An error status (or a redirect with no Location to
            // follow): report it with a short excerpt of the body,
            // which is where APIs put the actual reason. Only the
            // first few KiB are read — the excerpt is truncated far
            // below that, and an error page must not make the step
            // download megabytes just to fail.
            let mut bytes = Vec::new();
            let _ = response
                .body_mut()
                .as_reader()
                .take(4096)
                .read_to_end(&mut bytes);
            return Err(http_error_message(status, &String::from_utf8_lossy(&bytes)));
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
/// Error text for a non-success plugin response: the status plus a
/// one-line excerpt of the body. APIs explain themselves in the
/// body (`{"message":"Bad credentials"}`, a rate-limit notice), and
/// that explanation used to be discarded by ureq's status-as-error
/// default, leaving "http status: 401" as the whole diagnosis.
/// Whitespace is collapsed so an HTML error page stays one line in
/// the warnings list, and the excerpt is capped so it cannot flood
/// the status line (or the snapshot warnings the web API serves).
fn http_error_message(status: u16, body: &str) -> String {
    const MAX_EXCERPT_CHARS: usize = 200;
    let excerpt: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if excerpt.is_empty() {
        return format!("http status: {status}");
    }
    let truncated = excerpt.chars().count() > MAX_EXCERPT_CHARS;
    let mut excerpt: String = excerpt.chars().take(MAX_EXCERPT_CHARS).collect();
    if truncated {
        excerpt.push('…');
    }
    format!("http status: {status}: {excerpt}")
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
    render_template_inner(template, vars, false)
}

/// Render a plugin step URL. The guide promises placeholders are
/// substituted with URL-encoding in the URL (verbatim in headers
/// and body), but the plain renderer was used for all three: an
/// input like a city `New York` made the URL unparseable, and one
/// containing `&`, `#` or `/` silently injected extra query
/// parameters, a fragment, or extra path segments into the
/// declared request (`?city={{input.city}}` with
/// `x&units=imperial`). Embedded placeholder values are now
/// percent-encoded as one URL component. A template that is a
/// single placeholder and nothing else is a whole-URL input (the
/// bundled weather/universal-api `{{input.endpoint}}`), which must
/// stay verbatim or its scheme and query would be encoded away.
fn render_url_template(template: &str, vars: &BTreeMap<String, String>) -> String {
    let trimmed = template.trim();
    let whole_url = trimmed
        .strip_prefix("{{")
        .and_then(|rest| rest.strip_suffix("}}"))
        .is_some_and(|expr| !expr.contains("{{") && !expr.contains("}}"));
    if whole_url {
        render_template(trimmed, vars)
    } else {
        render_template_inner(template, vars, true)
    }
}

/// Percent-encode one substituted value as a single URL component:
/// only RFC 3986 unreserved characters pass through.
fn percent_encode_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn render_template_inner(
    template: &str,
    vars: &BTreeMap<String, String>,
    encode_values: bool,
) -> String {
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
        let value = value.unwrap_or_default();
        if encode_values {
            out.push_str(&percent_encode_component(&value));
        } else {
            out.push_str(&value);
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}
/// Resolve a plugin extract path (`a.b[0]`, `$.a.b`, `matrix[1][2]`,
/// `[0][1]`) against a JSON response.
///
/// The previous parser split on `.` and then looked for a single
/// `[...]` per segment — truncating the segment at the first `[` —
/// so a nested-array path like `matrix[1][2]` silently returned the
/// whole row `matrix[1]` (stringified into the metric) instead of
/// the element, and trailing junk (`a[0]junk`, `a.`) was ignored
/// rather than reported. A `$.` prefix, the spelling every bundled
/// plugin uses for output paths, also failed here when written in an
/// `extract` map. Malformed paths now return `None`, which the
/// caller surfaces as "extract path not found" instead of showing a
/// wrong value. The walk borrows instead of cloning each subtree on
/// the way down (responses may be up to 2 MiB).
pub fn extract_json(value: &serde_json::Value, path: &str) -> Option<serde_json::Value> {
    let mut rest = path.trim();
    if rest.is_empty() || rest == "$" {
        return Some(value.clone());
    }
    if let Some(stripped) = rest.strip_prefix('$') {
        // `$.a` and `$[0]` address the root; `$a` is not a path.
        if let Some(after_dot) = stripped.strip_prefix('.') {
            if after_dot.is_empty() || after_dot.starts_with(['.', '[']) {
                return None;
            }
            rest = after_dot;
        } else if stripped.starts_with('[') {
            rest = stripped;
        } else {
            return None;
        }
    }
    let mut current = value;
    let mut first = true;
    while !rest.is_empty() {
        if !first && let Some(stripped) = rest.strip_prefix('.') {
            // A dot must be followed by a name: `a.` and `a..b` are
            // malformed, not aliases for `a` / `a.b`.
            if stripped.is_empty() || stripped.starts_with(['.', '[']) {
                return None;
            }
            rest = stripped;
        } else if !first && !rest.starts_with('[') {
            // Segments are joined by `.` or `[`: `a[0]junk` used to
            // drop the junk and return `a[0]`.
            return None;
        }
        first = false;
        if let Some(stripped) = rest.strip_prefix('[') {
            let end = stripped.find(']')?;
            let index: usize = stripped[..end].parse().ok()?;
            current = current.get(index)?;
            rest = &stripped[end + 1..];
        } else {
            let end = rest.find(['.', '[', ']']).unwrap_or(rest.len());
            if end == 0 {
                return None;
            }
            current = current.get(&rest[..end])?;
            rest = &rest[end..];
        }
    }
    Some(current.clone())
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
    fn url_placeholders_are_encoded_but_whole_url_inputs_are_not() {
        // The guide promises URL-encoding for placeholders in the
        // URL; the plain renderer let a city with a space break the
        // URL and `&`/`#`/`/` in an input inject query parameters,
        // a fragment, or path segments into the declared request.
        let vars = BTreeMap::from([
            ("input.city".into(), "New York&units=imperial#x".into()),
            ("input.owner".into(), "a/b".into()),
            (
                "input.endpoint".into(),
                "https://api.example.com/v1?city=Beijing&units=metric".into(),
            ),
        ]);
        assert_eq!(
            render_url_template("https://api.example.com/w?city={{input.city}}", &vars),
            "https://api.example.com/w?city=New%20York%26units%3Dimperial%23x"
        );
        assert_eq!(
            render_url_template("https://api.github.com/repos/{{input.owner}}/r", &vars),
            "https://api.github.com/repos/a%2Fb/r"
        );
        // A whole-URL placeholder (bundled weather/universal-api)
        // stays verbatim, as do headers/body via render_template.
        assert_eq!(
            render_url_template("{{input.endpoint}}", &vars),
            "https://api.example.com/v1?city=Beijing&units=metric"
        );
        assert_eq!(
            render_template("{{input.city}}", &vars),
            "New York&units=imperial#x"
        );
        // Non-ASCII encodes as UTF-8 bytes; unreserved stays literal.
        let vars = BTreeMap::from([("input.city".into(), "北京-1_2.3~".into())]);
        assert_eq!(
            render_url_template("https://x.example/?c={{input.city}}", &vars),
            "https://x.example/?c=%E5%8C%97%E4%BA%AC-1_2.3~"
        );
    }
    #[test]
    fn extract_json_nested_indexes_and_malformed_paths() {
        let json = serde_json::json!({"matrix": [[1, 2], [3, 4]], "a": [{"b": 3}]});
        // Consecutive indexes address nested arrays. The old parser
        // kept only the first `[...]` per dot-segment, so
        // `matrix[1][0]` returned the whole row `[3, 4]`.
        assert_eq!(extract_json(&json, "matrix[1][0]").unwrap(), 3);
        assert_eq!(extract_json(&json, "a[0].b").unwrap(), 3);
        // The `$.` spelling bundled plugins use for output paths works
        // in extract maps too, as does a root index.
        assert_eq!(extract_json(&json, "$.matrix[0][1]").unwrap(), 2);
        let rows = serde_json::json!([[1, 2], [3, 4]]);
        assert_eq!(extract_json(&rows, "[1][1]").unwrap(), 4);
        assert_eq!(extract_json(&rows, "$[0][0]").unwrap(), 1);
        assert_eq!(extract_json(&json, "$").unwrap(), json);
        // Malformed paths fail instead of silently returning a
        // neighbouring value.
        for bad in [
            "matrix[1]junk",
            "matrix.",
            "matrix..length",
            ".matrix",
            "matrix[]",
            "matrix[-1]",
            "matrix[1",
            "$matrix",
        ] {
            assert_eq!(extract_json(&json, bad), None, "{bad} must not resolve");
        }
        assert_eq!(extract_json(&json, "matrix[9][0]"), None);
        assert_eq!(extract_json(&json, "missing"), None);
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
    fn absurd_cache_minutes_cannot_panic_the_poll_thread() {
        // cache_minutes is plugin-declared and unbounded in JSON; a
        // huge value used to overflow `now + ttl` and panic instead
        // of caching. It now caps at a week, and even a directly
        // unrepresentable TTL stores a capped expiry.
        assert_eq!(cache_ttl(30), Duration::from_secs(30 * 60));
        assert_eq!(
            cache_ttl(u64::MAX),
            Duration::from_secs(MAX_CACHE_MINUTES * 60)
        );
        let mut cache = BTreeMap::new();
        let t0 = Instant::now();
        cache_store(&mut cache, 7, "first".into(), t0, Duration::MAX);
        assert_eq!(cache_lookup(&cache, 7, t0).as_deref(), Some("first"));
        assert_eq!(
            cache_lookup(&cache, 7, t0 + cache_ttl(MAX_CACHE_MINUTES)),
            None
        );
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
            timeout_seconds: 0,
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
    fn http_error_message_keeps_the_api_explanation() {
        // The body's own reason survives, on one line.
        assert_eq!(
            http_error_message(401, "{\"message\":\"Bad credentials\"}"),
            "http status: 401: {\"message\":\"Bad credentials\"}"
        );
        assert_eq!(
            http_error_message(429, "rate limit\n  exceeded\tfor user"),
            "http status: 429: rate limit exceeded for user"
        );
        // An empty/blank body is just the status, as before.
        assert_eq!(http_error_message(404, ""), "http status: 404");
        assert_eq!(http_error_message(404, "  \n "), "http status: 404");
        // A long error page is capped, multi-byte safe.
        let long = "错".repeat(500);
        let message = http_error_message(500, &long);
        assert!(message.starts_with("http status: 500: "));
        assert!(message.ends_with('…'));
        assert_eq!(
            message.chars().count(),
            "http status: 500: ".chars().count() + 201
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

    #[test]
    fn declared_refresh_interval_is_parsed_and_honored() {
        // Every bundled plugin declares `meta.refreshIntervalSeconds`
        // (600 s public-ip, 900 s github-repo, 1800 s weather). It
        // used to be dropped by serde — PluginMeta had no such field
        // — and poll fell back to 60 s for all of them.
        let template: PluginTemplate = serde_json::from_str(
            r#"{"id":"t","meta":{"name":"T","refreshIntervalSeconds":900},"execution":{"type":"http","url":"https://example.com"},"outputs":[]}"#,
        )
        .unwrap();
        assert_eq!(template.meta.refresh_interval_seconds, 900);
        assert_eq!(effective_interval(&template, None), 900);
        // The user's Settings override still wins over the declaration.
        assert_eq!(effective_interval(&template, Some(120)), 120);
        // An execution-block interval wins over the meta declaration,
        // and no declaration at all keeps the 60 s fallback.
        let template: PluginTemplate = serde_json::from_str(
            r#"{"id":"t","meta":{"refreshIntervalSeconds":900},"execution":{"type":"http","url":"https://example.com","interval":45},"outputs":[]}"#,
        )
        .unwrap();
        assert_eq!(effective_interval(&template, None), 45);
        let template: PluginTemplate = serde_json::from_str(
            r#"{"id":"t","execution":{"type":"http","url":"https://example.com"},"outputs":[]}"#,
        )
        .unwrap();
        assert_eq!(effective_interval(&template, None), 60);
        // Absurd declarations/overrides stay inside the Settings range.
        assert_eq!(effective_interval(&template, Some(0)), 5);
        assert_eq!(effective_interval(&template, Some(u64::MAX)), 86400);
    }

    #[test]
    fn declared_timeout_seconds_is_parsed_and_capped() {
        // Every bundled plugin declares `timeoutSeconds` (camelCase,
        // per the guide). It used to be dropped by serde — the field
        // is `timeout_seconds` with no alias — and the fetch
        // hardcoded 10 s regardless of the declaration.
        let template: PluginTemplate = serde_json::from_str(
            r#"{"id":"t","execution":{"type":"http","url":"https://example.com","timeoutSeconds":3},"outputs":[]}"#,
        )
        .unwrap();
        assert_eq!(template.execution.timeout_seconds, 3);
        // Chain steps may override per step, same spelling.
        let template: PluginTemplate = serde_json::from_str(
            r#"{"id":"t","execution":{"type":"chain","timeoutSeconds":20,"steps":[{"url":"https://example.com","timeoutSeconds":2},{"url":"https://example.com"}]},"outputs":[]}"#,
        )
        .unwrap();
        assert_eq!(template.execution.steps[0].timeout_seconds, 2);
        assert_eq!(template.execution.steps[1].timeout_seconds, 0);
        // Resolution: step wins, then execution, then the 10 s
        // default; the host caps declarations at 30 s so a plugin
        // cannot pin the collector on a hung endpoint.
        assert_eq!(effective_timeout(2, 20), Duration::from_secs(2));
        assert_eq!(effective_timeout(0, 20), Duration::from_secs(20));
        assert_eq!(effective_timeout(0, 0), Duration::from_secs(10));
        assert_eq!(effective_timeout(3600, 0), Duration::from_secs(30));
        assert_eq!(effective_timeout(0, u64::MAX), Duration::from_secs(30));
    }

    #[test]
    fn required_inputs_are_parsed_and_gate_the_fetch() {
        // Bundled weather/universal-api declare required inputs; the
        // flag used to be dropped by serde (no such field), so
        // enabling them unconfigured fetched an empty URL, and a
        // required session-only secret kept hitting its endpoint
        // unauthenticated after restart.
        let template: PluginTemplate = serde_json::from_str(
            r#"{"id":"t","inputs":[
                {"key":"endpoint","label":"Endpoint","required":true,"help":"Full URL"},
                {"key":"api_key","label":"API key","type":"secret","required":true},
                {"key":"owner","label":"Owner","required":true,"default":"octocat"},
                {"key":"token","label":"Token","type":"secret","required":false}
            ],"execution":{"type":"http","url":"{{input.endpoint}}"},"outputs":[]}"#,
        )
        .unwrap();
        assert!(template.inputs[0].required);
        assert_eq!(template.inputs[0].help, "Full URL");
        assert!(!template.inputs[3].required);

        // Defaults satisfy a required input; unset, empty and
        // whitespace-only values do not; optional inputs never gate.
        let mut vars: BTreeMap<String, String> = template
            .inputs
            .iter()
            .map(|i| (i.key.clone(), i.default.clone()))
            .collect();
        assert_eq!(
            missing_required_inputs(&template, &vars),
            vec!["Endpoint", "API key"]
        );
        vars.insert("endpoint".into(), "  ".into());
        vars.insert("api_key".into(), "k".into());
        assert_eq!(missing_required_inputs(&template, &vars), vec!["Endpoint"]);
        vars.insert("endpoint".into(), "https://example.com".into());
        assert!(missing_required_inputs(&template, &vars).is_empty());

        // Poll reports not-configured instead of fetching: the URL
        // here would fail SSRF validation if it were ever fetched,
        // so the error must be the missing-input one, with no
        // metrics and no last_run armed.
        let mut engine = PluginEngine {
            templates: vec![template],
            load_errors: Vec::new(),
            last_run: BTreeMap::new(),
            cache: BTreeMap::new(),
            results: BTreeMap::new(),
        };
        let enabled = BTreeMap::from([("t".to_string(), true)]);
        let (metrics, values, labels) = engine.poll(&enabled, &BTreeMap::new(), &BTreeMap::new());
        assert!(labels.is_empty());
        assert!(metrics.is_empty());
        assert!(values.is_empty());
        assert!(engine.last_run.is_empty());
        let error = engine.results["t"].error.as_deref().unwrap();
        assert!(error.contains("not configured"), "{error}");
        assert!(error.contains("Endpoint"), "{error}");

        // Disabling clears the stale result so its warning does not
        // outlive the plugin being switched off.
        engine.poll(&BTreeMap::new(), &BTreeMap::new(), &BTreeMap::new());
        assert!(engine.results.is_empty());
    }

    #[test]
    fn poll_carries_declared_output_labels() {
        // `execute` rendered each output's declared label into
        // `PluginResult.labels`, but `poll` never carried it out of
        // the engine, so the panel showed the raw
        // `plugin.<id>.<key>` identity instead of e.g. "Public IP".
        // A result already in hand and not yet due again must come
        // back with its labels alongside metrics and values.
        let template: PluginTemplate = serde_json::from_str(
            r#"{"id":"t","execution":{"type":"http","url":"https://example.com"},
                "outputs":[{"key":"ip","label":"Public IP","path":"$.ip"}]}"#,
        )
        .unwrap();
        let mut engine = PluginEngine {
            templates: vec![template],
            load_errors: Vec::new(),
            last_run: BTreeMap::from([("t".to_string(), Instant::now())]),
            cache: BTreeMap::new(),
            results: BTreeMap::from([(
                "t".to_string(),
                PluginResult {
                    metrics: BTreeMap::from([(
                        "plugin.t.ip".to_string(),
                        "203.0.113.7".to_string(),
                    )]),
                    labels: BTreeMap::from([("plugin.t.ip".to_string(), "Public IP".to_string())]),
                    ..Default::default()
                },
            )]),
        };
        let enabled = BTreeMap::from([("t".to_string(), true)]);
        let (metrics, _values, labels) = engine.poll(&enabled, &BTreeMap::new(), &BTreeMap::new());
        assert_eq!(metrics["plugin.t.ip"], "203.0.113.7");
        assert_eq!(labels["plugin.t.ip"], "Public IP");
    }

    fn step_with_extract(response_format: &str, extract: &[(&str, &str)]) -> PluginStep {
        PluginStep {
            id: String::new(),
            url: "https://example.com".into(),
            method: "GET".into(),
            headers: BTreeMap::new(),
            body: String::new(),
            extract: extract
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            process: Vec::new(),
            response_format: response_format.into(),
            continue_on_error: false,
            skip_if_set: String::new(),
            proxy: String::new(),
            cache_minutes: 0,
            timeout_seconds: 0,
        }
    }

    #[test]
    fn missing_output_path_degrades_to_fallback_not_whole_plugin() {
        // The bundled universal-api declares $.value, $.data.value
        // and $.status; a real API rarely has all three. Output
        // extracts used to be strict, so the first missing path
        // failed the whole plugin and no output rendered — the
        // guide promises per-output fallbacks instead.
        let step = step_with_extract(
            "json",
            &[
                ("value_1", "$.value"),
                ("value_2", "$.data.value"),
                ("status", "$.status"),
                ("language", "$.language"),
            ],
        );
        let optional: BTreeSet<String> = ["value_1", "value_2", "status", "language"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let vars = BTreeMap::new();
        let extracted = extract_step_values(
            &step,
            r#"{"value": 42, "status": "ok", "language": null}"#,
            &vars,
            &optional,
        )
        .unwrap();
        assert_eq!(extracted.get("value_1").map(String::as_str), Some("42"));
        assert_eq!(extracted.get("status").map(String::as_str), Some("ok"));
        // Missing and null outputs stay unset for the fallback.
        assert!(!extracted.contains_key("value_2"));
        assert!(!extracted.contains_key("language"));

        // Explicit extracts stay strict: process/chain steps may
        // depend on the variable, and null still yields "".
        let strict = step_with_extract("json", &[("needed", "$.missing")]);
        assert!(extract_step_values(&strict, "{}", &vars, &BTreeSet::new()).is_err());
        let strict_null = step_with_extract("json", &[("needed", "$.language")]);
        let extracted = extract_step_values(
            &strict_null,
            r#"{"language": null}"#,
            &vars,
            &BTreeSet::new(),
        )
        .unwrap();
        assert_eq!(extracted.get("needed").map(String::as_str), Some(""));

        // Text responses: an output without a path shows the whole
        // body trimmed; a JSON-style path on a text output falls
        // back, while an explicit one still errors.
        let text_step = step_with_extract("text", &[("body", "$"), ("field", "$.x")]);
        let optional: BTreeSet<String> = ["body", "field"].iter().map(|s| s.to_string()).collect();
        let extracted = extract_step_values(&text_step, "  hello\n", &vars, &optional).unwrap();
        assert_eq!(extracted.get("body").map(String::as_str), Some("hello"));
        assert!(!extracted.contains_key("field"));
        assert!(extract_step_values(&text_step, "hello", &vars, &BTreeSet::new()).is_err());
    }

    #[test]
    fn overflow_number_in_response_degrades_one_output_not_the_plugin() {
        // `1e999` is valid JSON but overflows f64, so serde's Value
        // parse rejects the whole response ("number out of range")
        // even when the overflow sits in a field nobody extracts.
        // Every output used to error; now the overflow field alone
        // becomes null — its output falls back, the rest extract.
        let step = step_with_extract(
            "json",
            &[
                ("temperature", "$.temperature"),
                ("score", "$.score"),
                ("needed", "$.needed"),
            ],
        );
        let optional: BTreeSet<String> = ["temperature", "score"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let vars = BTreeMap::new();
        let extracted = extract_step_values(
            &step,
            r#"{"temperature": 21.5, "score": 1e999, "needed": "ok", "unread": -1e999}"#,
            &vars,
            &optional,
        )
        .unwrap();
        assert_eq!(
            extracted.get("temperature").map(String::as_str),
            Some("21.5")
        );
        assert!(!extracted.contains_key("score"));
        assert_eq!(extracted.get("needed").map(String::as_str), Some("ok"));

        // A genuinely invalid response still errors as before.
        assert!(extract_step_values(&step, "{broken", &vars, &optional).is_err());
    }

    #[test]
    fn output_fallback_defaults_to_dash() {
        let output = |fallback: &str, format_val: &str| PluginOutput {
            key: "stars".into(),
            label: String::new(),
            short_label: String::new(),
            format_kind: String::new(),
            format_val: format_val.into(),
            unit: String::new(),
            color: String::new(),
            path: "$.stargazers_count".into(),
            fallback: fallback.into(),
        };
        let empty = BTreeMap::new();
        // Declared fallback wins; undeclared means the guide's
        // default "—", not the blank the old code rendered.
        assert_eq!(render_plugin_output(&output("—", ""), &empty), "—");
        assert_eq!(render_plugin_output(&output("n/a", ""), &empty), "n/a");
        assert_eq!(render_plugin_output(&output("", ""), &empty), "—");
        // A real zero is a value, not a missing one.
        let vars = BTreeMap::from([("stars".to_string(), "0".to_string())]);
        assert_eq!(render_plugin_output(&output("n/a", ""), &vars), "0");
        // An empty extracted value and an empty-rendering template
        // both fall back.
        let vars = BTreeMap::from([("stars".to_string(), String::new())]);
        assert_eq!(render_plugin_output(&output("n/a", ""), &vars), "n/a");
        assert_eq!(
            render_plugin_output(&output("n/a", "{{stars}}"), &empty),
            "n/a"
        );
        let vars = BTreeMap::from([("stars".to_string(), "7".to_string())]);
        assert_eq!(
            render_plugin_output(&output("n/a", "{{stars}} stars"), &vars),
            "7 stars"
        );
    }

    #[test]
    fn declared_output_format_and_unit_are_rendered() {
        // The bundled plugins declare `format`/`unit` on every output;
        // both used to be dropped, so temperature/humidity/stars all
        // rendered as bare raw values.
        let render = |json: &str, value: &str| {
            let output: PluginOutput = serde_json::from_str(json).unwrap();
            let vars = BTreeMap::from([(output.key.clone(), value.to_string())]);
            render_plugin_output(&output, &vars)
        };
        assert_eq!(
            render(
                r#"{"key":"temperature","format":"number","unit":"°C"}"#,
                "21.5"
            ),
            "21.5°C"
        );
        assert_eq!(
            render(r#"{"key":"wind","format":"number","unit":"km/h"}"#, "12"),
            "12 km/h"
        );
        assert_eq!(
            render(r#"{"key":"humidity","format":"percent"}"#, "65"),
            "65%"
        );
        // A value already carrying % does not gain a second one.
        assert_eq!(
            render(r#"{"key":"humidity","format":"percent","unit":"%"}"#, "65%"),
            "65%"
        );
        assert_eq!(
            render(r#"{"key":"stars","format":"number"}"#, "1234567"),
            "1,234,567"
        );
        assert_eq!(
            render(r#"{"key":"stars","format":"number"}"#, "-1234.50"),
            "-1,234.50"
        );
        // Non-numeric values under a numeric kind show verbatim.
        assert_eq!(render(r#"{"key":"stars","format":"number"}"#, "N/A"), "N/A");
        assert_eq!(
            render(r#"{"key":"size","format":"bytes"}"#, "1536"),
            "1.5 KiB"
        );
        assert_eq!(
            render(r#"{"key":"uptime","format":"duration"}"#, "3661"),
            "01:01:01"
        );
        assert_eq!(
            render(
                r#"{"key":"updated_at","format":"date"}"#,
                "2026-12-28T06:42:44Z"
            ),
            "2026-12-28 06:42"
        );
        assert_eq!(
            render(r#"{"key":"updated_at","format":"date"}"#, "1798440120"),
            "2026-12-28 06:42 UTC"
        );
        assert_eq!(
            render(r#"{"key":"language","format":"text"}"#, "Rust"),
            "Rust"
        );
        // The fallback never gains the unit.
        let output: PluginOutput =
            serde_json::from_str(r#"{"key":"temperature","format":"number","unit":"°C"}"#).unwrap();
        assert_eq!(render_plugin_output(&output, &BTreeMap::new()), "—");
    }

    #[test]
    fn formatted_outputs_keep_their_raw_numeric_value() {
        // Alert rules read the numeric value, not the display
        // string: once format/unit rendering landed, `21.5°C`,
        // `65%` and `1,234,567` no longer parsed as numbers and a
        // rule on any bundled plugin output silently never fired.
        let numeric = |json: &str, value: &str| {
            let output: PluginOutput = serde_json::from_str(json).unwrap();
            let vars = BTreeMap::from([(output.key.clone(), value.to_string())]);
            let rendered = render_plugin_output(&output, &vars);
            (rendered, numeric_plugin_output(&output, &vars, ""))
        };
        assert_eq!(
            numeric(
                r#"{"key":"temperature","format":"number","unit":"°C"}"#,
                "21.5"
            ),
            ("21.5°C".into(), Some(21.5))
        );
        assert_eq!(
            numeric(r#"{"key":"humidity","format":"percent"}"#, "65%").1,
            Some(65.0)
        );
        assert_eq!(
            numeric(r#"{"key":"stars","format":"number"}"#, "1234567"),
            ("1,234,567".into(), Some(1234567.0))
        );
        // bytes/duration thresholds are written against the raw
        // count, not the humanized display.
        assert_eq!(
            numeric(r#"{"key":"size","format":"bytes"}"#, "1536").1,
            Some(1536.0)
        );
        assert_eq!(
            numeric(r#"{"key":"uptime","format":"duration"}"#, "3661").1,
            Some(3661.0)
        );
        // date/text and non-numeric values carry no numeric value,
        // and a missing value (fallback) is not data either.
        assert_eq!(
            numeric(r#"{"key":"updated_at","format":"date"}"#, "1798440120").1,
            None
        );
        assert_eq!(
            numeric(r#"{"key":"language","format":"text"}"#, "Rust").1,
            None
        );
        assert_eq!(
            numeric(r#"{"key":"stars","format":"number"}"#, "N/A").1,
            None
        );
        let output: PluginOutput =
            serde_json::from_str(r#"{"key":"temperature","format":"number","unit":"°C"}"#).unwrap();
        assert_eq!(numeric_plugin_output(&output, &BTreeMap::new(), "—"), None);
        // A format_val template counts only when it renders a plain
        // number, as when the display string itself was parsed.
        let output: PluginOutput =
            serde_json::from_str(r#"{"key":"stars","format_val":"{{stars}}"}"#).unwrap();
        let vars = BTreeMap::from([("stars".to_string(), "7".to_string())]);
        assert_eq!(numeric_plugin_output(&output, &vars, "7"), Some(7.0));
        assert_eq!(numeric_plugin_output(&output, &vars, "7 stars"), None);
    }

    #[test]
    fn invalid_plugin_files_are_reported_not_silently_dropped() {
        // Loading used to swallow read/parse failures, so a typo in
        // a hand-written plugin made it vanish from Settings with
        // no hint why. The guide promises invalid files are listed
        // with their validation error and not executed.
        let dir = std::env::temp_dir().join(format!("rm-plugin-load-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("good.json"),
            r#"{"id":"good","meta":{"name":"Good"},"execution":{"type":"http","url":"https://example.com"},"outputs":[]}"#,
        )
        .unwrap();
        std::fs::write(dir.join("broken.json"), "{not json").unwrap();
        std::fs::write(
            dir.join("command.json"),
            r#"{"id":"cmd","execution":{"type":"command","url":"calc"},"outputs":[]}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("empty-chain.json"),
            r#"{"id":"chain","execution":{"type":"chain","steps":[]},"outputs":[]}"#,
        )
        .unwrap();
        std::fs::write(dir.join("notes.txt"), "not a plugin").unwrap();
        let engine = PluginEngine::load(&[dir.as_path()]);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(engine.templates.len(), 1);
        assert_eq!(engine.templates[0].id, "good");
        assert_eq!(engine.load_errors.len(), 3, "{:?}", engine.load_errors);
        assert!(
            engine
                .load_errors
                .iter()
                .any(|e| e.starts_with("broken.json: ")),
            "{:?}",
            engine.load_errors
        );
        assert!(
            engine
                .load_errors
                .iter()
                .any(|e| e.contains("unsupported execution type: command")),
            "{:?}",
            engine.load_errors
        );
        assert!(
            engine.load_errors.iter().any(|e| e.contains("no steps")),
            "{:?}",
            engine.load_errors
        );
        // A missing directory is not an error (first run).
        let engine = PluginEngine::load(&[Path::new("/nonexistent-rm-plugins")]);
        assert!(engine.templates.is_empty() && engine.load_errors.is_empty());
    }

    #[test]
    fn duplicate_or_empty_plugin_keys_are_rejected_at_load() {
        // Keys are identities: a duplicate input shares one stored
        // value between two Settings fields, and a duplicate output
        // overwrites the first in the extract/metric maps so it
        // silently never renders. Both must surface as load errors
        // instead. Padded keys are trimmed first (template
        // expressions are trimmed, so `" city "` could never
        // substitute), which also makes `"temp"` vs `" temp "` a
        // duplicate.
        let dir = std::env::temp_dir().join(format!("rm-plugin-keys-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, body: &str| std::fs::write(dir.join(name), body).unwrap();
        write(
            "dup-input.json",
            r#"{"id":"dup-input","execution":{"type":"http","url":"https://example.com"},
                "inputs":[{"key":"city"},{"key":" city "}],"outputs":[]}"#,
        );
        write(
            "dup-output.json",
            r#"{"id":"dup-output","execution":{"type":"http","url":"https://example.com"},
                "outputs":[{"key":"temp","path":"$.a"},{"key":"temp","path":"$.b"}]}"#,
        );
        write(
            "empty-key.json",
            r#"{"id":"empty-key","execution":{"type":"http","url":"https://example.com"},
                "outputs":[{"key":"  ","path":"$.a"}]}"#,
        );
        write(
            "padded.json",
            r#"{"id":"padded","execution":{"type":"http","url":"https://example.com"},
                "inputs":[{"key":" city "}],
                "outputs":[{"key":" temp ","path":"$.a"}]}"#,
        );
        let engine = PluginEngine::load(&[dir.as_path()]);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(engine.templates.len(), 1, "{:?}", engine.load_errors);
        assert_eq!(engine.templates[0].inputs[0].key, "city");
        assert_eq!(engine.templates[0].outputs[0].key, "temp");
        assert_eq!(engine.load_errors.len(), 3, "{:?}", engine.load_errors);
        for expected in [
            "duplicate plugin input key: city",
            "duplicate plugin output key: temp",
            "plugin output with empty key",
        ] {
            assert!(
                engine.load_errors.iter().any(|e| e.contains(expected)),
                "missing {expected:?} in {:?}",
                engine.load_errors
            );
        }
    }

    #[test]
    fn first_plugin_directory_wins_and_same_dir_duplicate_ids_are_reported() {
        // Callers pass the user's config directory first and the
        // bundled asset directories after. A later duplicate used to
        // replace the earlier template, so copying a bundled plugin
        // into the user folder and editing it silently did nothing —
        // the bundled declaration still ran. First directory wins
        // (like themes); two files in the same directory claiming
        // one id are a mistake, not an override, and are listed.
        // The id is trimmed first, so `" weather "` is the same
        // identity as `weather`, not a second plugin whose enabled
        // state and metrics carry spaces.
        let base = std::env::temp_dir().join(format!("rm-plugin-dirs-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let user = base.join("user");
        let bundled = base.join("bundled");
        std::fs::create_dir_all(&user).unwrap();
        std::fs::create_dir_all(&bundled).unwrap();
        let plugin = |name: &str| {
            format!(
                r#"{{"id":" weather ","meta":{{"name":"{name}"}},"execution":{{"type":"http","url":"https://example.com"}},"outputs":[]}}"#
            )
        };
        std::fs::write(user.join("weather.json"), plugin("User weather")).unwrap();
        std::fs::write(bundled.join("weather.json"), plugin("Bundled weather")).unwrap();
        std::fs::write(
            bundled.join("extra.json"),
            r#"{"id":"extra","meta":{"name":"Extra"},"execution":{"type":"http","url":"https://example.com"},"outputs":[]}"#,
        )
        .unwrap();
        // Same-directory duplicate: alphabetically later file loses
        // and is reported instead of silently winning.
        std::fs::write(bundled.join("z-weather-copy.json"), plugin("Copy weather")).unwrap();
        let engine = PluginEngine::load(&[user.as_path(), bundled.as_path()]);
        let _ = std::fs::remove_dir_all(&base);
        assert_eq!(engine.templates.len(), 2, "{:?}", engine.load_errors);
        let weather = engine
            .templates
            .iter()
            .find(|t| t.id == "weather")
            .expect("trimmed id");
        assert_eq!(weather.meta.name, "User weather");
        assert_eq!(engine.load_errors.len(), 1, "{:?}", engine.load_errors);
        assert!(
            engine.load_errors[0].contains("duplicate plugin id: weather"),
            "{:?}",
            engine.load_errors
        );
    }

    #[test]
    fn secret_inputs_are_collected_by_declaration_not_by_name() {
        // The save path strips exactly these pairs from
        // settings.json. A secret input named `key` (no credential
        // word for the name heuristic to catch) and one declaring
        // `Secret` with different casing must both be collected;
        // plain inputs must not be.
        let dir =
            std::env::temp_dir().join(format!("rm-plugin-secret-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("demo.json"),
            r#"{"id":"demo","execution":{"type":"http","url":"https://example.com"},
                "inputs":[
                  {"key":"city","type":"string"},
                  {"key":"key","type":"secret"},
                  {"key":"bearer","type":"Secret"},
                  {"key":"pin","type":"password"}
                ],"outputs":[]}"#,
        )
        .unwrap();
        let engine = PluginEngine::load(&[dir.as_path()]);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            engine.secret_inputs(),
            BTreeSet::from([
                ("demo".to_string(), "key".to_string()),
                ("demo".to_string(), "bearer".to_string()),
                ("demo".to_string(), "pin".to_string()),
            ])
        );
    }
}
