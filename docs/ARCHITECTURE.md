# Architecture

ResourcesMonitor is a Windows-first desktop resource monitor written in Rust.
This document describes the intended structure, the boundaries between layers,
and the trade-offs behind them. It is a design contract: code that violates a
boundary here should either be changed or update this document in the same PR.

## Goals and non-goals

Goals:

1. **Trustworthy readings.** Every displayed number traces back to a named OS
   interface. Unavailable data is shown as unavailable, with a reason — never
   as `0`, never interpolated, never estimated silently.
2. **Controlled overhead.** A monitor must not become the load it measures.
   Sampling cost is budgeted, visibility-aware, and measured.
3. **Safe extensibility.** Third-party extensions are declarative data, not
   code. The host executes; the declaration is auditable.
4. **Portable core, Windows shell.** Metric math, history buffers, plugin
   parsing, theming and i18n are platform-independent and unit-tested on any
   OS. Windows APIs are confined to a platform layer.

Non-goals: kernel drivers, undocumented shell injection (e.g. forcing content
into the Windows 11 taskbar), anti-cheat-evading frame capture, and replicating
any other product's code, themes, or plugin assets. See
[FEATURE_PARITY.md](FEATURE_PARITY.md) for what this means capability by
capability.

## Layered structure

```
┌──────────────────────────────────────────────────────────────┐
│ UI shell (panel, tray, settings, charts)                     │
│   consumes snapshots + theme + language pack; renders only   │
├──────────────────────────────────────────────────────────────┤
│ Application core (platform-independent)                      │
│   metric model · history ring buffers · rate calculation     │
│   threshold alerts · plugin host · theme/i18n loading        │
├──────────────────────────────────────────────────────────────┤
│ Platform layer (Windows)                                     │
│   sysinfo · Win32 APIs · NVML · PresentMon · sensor bridge   │
│   process enumeration · GPU/driver interfaces · tray/window  │
└──────────────────────────────────────────────────────────────┘
```

Rules:

- Dependencies point **down only**. The platform layer knows nothing about
  widgets; the UI knows nothing about PDH counter paths.
- The core defines its own metric types (`CpuSample`, `MemorySample`, …) with
  explicit `Option<T>` / availability states. Platform code translates OS
  results into those types, including "this source is unavailable because …".
- Anything that can block (HTTP plugin fetches, PresentMon, speed tests, update checks) runs off the UI thread.

## Sampling pipeline

```
sampler threads ──► Snapshot (immutable, timestamped) ──► UI frame
                         │
                         └──► history ring buffers ──► charts / alerts
```

- A collector thread refreshes the core snapshot at the configured cadence; plugin polling runs in that thread at per-plugin intervals, while speed tests and update checks use their own threads.
- The collector sends owned `Snapshot` values over a channel. The UI drains the latest snapshot per frame and also publishes shared state for the read-only web API.
- Rates (network B/s, disk B/s, CPU %) are computed in the core from
  consecutive counters and their **actual elapsed time**, not the nominal
  interval, so scheduler jitter does not distort readings. Counter resets and
  wraparound are detected and produce "unavailable for this tick" instead of a
  spike.
- History is bounded (7-day retention, capped sample count) and persisted as JSON; traffic is aggregated by day.
- The refresh interval is user-configurable (200–5000 ms). This release does not claim visibility-aware sampler throttling.

## Availability model

Every metric value is one of:

| State | Meaning | UI |
| --- | --- | --- |
| `Value(x)` | Read successfully from a named source | number + unit |
| `Unavailable(reason)` | Source exists in principle but not here/now (no driver, no permission, counter missing) | "Unavailable" + reason on hover |
| `Unsupported` | Platform/feature not present at all | row hidden or greyed, per settings |

This model is the backbone of the honesty policy: degradation is data, flowing
through the same pipeline as values, so the UI cannot accidentally render a
missing sensor as `0 °C`. [FEATURE_PARITY.md](FEATURE_PARITY.md) lists which
capabilities land in which state and why.

## Platform layer (Windows)

Data sources, in order of preference (most stable/public first):

1. **sysinfo** for CPU, memory, disks, networks, processes, components and GPU basics (DXGI/PDH internally on Windows).
2. **Win32 APIs** for battery status, single-instance mutex, HKCU auto-start, working-set trimming, Explorer/temp/shutdown toolbox actions, and tray/window integration.
3. **NVIDIA NVML** (optional, dynamically loaded) for GPU temperature, power, fan, clocks and utilisation; absence degrades only those fields.
4. **Optional JSON sensor bridge** for driver-backed values exported by tools such as HWiNFO or LibreHardwareMonitor. The bridge is read-only and size/count capped — the read itself is bounded at 4 MiB (it re-runs every sample, so an oversized or mis-pointed file is rejected without being loaded whole) — and every value keeps its source label. Entries are parsed one by one: a malformed sensor (missing id/name, a quoted number, a placeholder value) is skipped or degraded on its own instead of failing the whole document and taking every bridge-only metric with it.
5. **External PresentMon** for FPS/frame time via CSV. It is not bundled; absence or insufficient permission makes FPS unavailable.

Elevation: the app runs unelevated by default and does not install a driver or silently re-launch itself elevated. PresentMon may separately require administrator or Performance Log Users permission.

Taskbar: Windows 11 exposes no supported API for embedding third-party content in the taskbar. ResourcesMonitor therefore provides panel, horizontal, dashboard and **always-on-top taskbar-strip** modes; the strip is positioned above/over the taskbar and is not a Shell child window. This is a deliberate, documented degradation.

## Plugin host

Plugins are declarative JSON documents (`assets/plugins/*.json`) with
`id` / `meta` / `inputs` / `execution` / `outputs` sections. The host:

- validates the declaration against the schema in
  [PLUGIN_DEV_GUIDE.md](PLUGIN_DEV_GUIDE.md) and rejects unknown execution
  types;
- executes only the declared operation (HTTP request to a declared URL
  template) on a worker
  thread with timeout, response-size cap, and per-plugin refresh interval;
- extracts fields via declared JSON paths and formats them via declared output
  specs;
- surfaces failures as `Unavailable(reason)` tiles, exactly like built-in
  metrics.

No plugin-supplied code is ever executed: no scripts, no DLLs, no shell strings.
Secrets (API keys) are user-supplied `inputs` of type `secret`/`password`, masked in the UI, kept only in memory for the current session (never written to `settings.json`), and only substituted into the declared request. Command execution is not implemented.

## Theming and i18n

- Themes are JSON (`assets/themes/*.json`): colour palette, typography, spacing,
  chart styling, panel effects. Loading is **total**: every field has a default,
  unknown fields are ignored, malformed files fall back to the built-in default
  theme with a visible warning. A bad theme can never crash the app.
- Language packs are JSON dictionaries (`assets/lang/<locale>.json`) keyed by
  stable dotted keys (`panel.cpu`, `settings.refresh_interval`, …). Lookup
  falls back: selected locale → English → the key itself, so missing
  translations are visible rather than blank.
- Both are hot-swappable at runtime; switching re-renders from the current
  snapshot without restarting samplers.

## Configuration and persistence

- User configuration (panel position, refresh interval, theme, language, thresholds, non-secret plugin inputs) lives in the user config directory. Writes are atomic (write-temp-then-rename). A generated web token and credential-like plugin inputs are stripped before writing; a `web_token` the user set in `settings.json` themselves is kept, so it stays stable across restarts.
- No registry writes except the opt-in "start with Windows" entry.
- Plugin response caches, if any, are disposable and excluded from version
  control (see `.gitignore`).

## Error handling

- Sampler errors degrade the affected metric to `Unavailable(reason)` and are
  logged with the source name; they never panic the process.
- `unwrap`/`expect` are banned on paths reachable from OS/plugin/theme input.
  Clippy runs with `-D warnings` in CI.
- No telemetry is sent. Update checks only query GitHub releases and open the official release page; binaries are never auto-replaced without verification.

## Testing strategy

- **Core logic** (rate math, ring buffers, threshold logic, plugin schema
  validation, theme/i18n fallback) is unit-tested with synthetic inputs,
  including counter reset/wraparound and malformed JSON.
- **Platform layer** is tested where possible against recorded fixtures; live
  counter tests are marked and skipped in CI if the counters are absent.
- **Assets** are validated in CI: every JSON file under `assets/` must parse.
  Theme/language/plugin schema checks belong in core tests so a broken bundled
  asset fails CI, not a user's first launch.
- CI runs fmt + clippy + tests on Windows and Linux (Linux proves the core is
  portable), then builds the Windows x64 release binary. See
  `.github/workflows/ci.yml`.

## Toolchain policy

`rust-toolchain.toml` pins an exact compiler version plus `rustfmt`/`clippy`
components and the `x86_64-pc-windows-msvc` target. Bumping the pin is a
deliberate, reviewable change (its own commit, CI green), so "works on my
machine" cannot drift from CI. MSVC is the supported Windows ABI; GNU/MinGW
builds are not supported.

## Security posture

- No telemetry or analytics. Network traffic is limited to user-enabled plugins, the user-started speed test, update checks, and the opt-in read-only web server (default `127.0.0.1` + session token, no control endpoints).
- Plugins cannot execute code, read arbitrary files, or reach undeclared URLs.
- Destructive process actions require confirmation and are never triggered by
  plugins or alerts.
- Dependencies are kept minimal and audited; adding a dependency needs a
  justification in the PR description.
