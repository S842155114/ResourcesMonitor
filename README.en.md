# ResourcesMonitor

> A Windows resource monitor and manager, written in Rust.
>
> [中文文档](README.md) · [Architecture](docs/ARCHITECTURE.md) ·
> [Plugin guide](docs/PLUGIN_DEV_GUIDE.md) · [Feature parity](docs/FEATURE_PARITY.md)

ResourcesMonitor puts CPU, memory, GPU, disk and network metrics into a lightweight,
customisable, extensible floating panel, and adds process inspection and management.
The design goals are threefold: **trustworthy readings, controlled overhead, and
extensions that never execute arbitrary code**.

## Features

- **Core metrics** — total and per-core CPU usage and frequency; memory and swap;
  disk capacity and read/write throughput; network up/down rates and cumulative
  traffic; GPU utilisation and VRAM where the driver exposes them.
- **Process attribution** — sort by CPU / memory / disk, search by name/PID, inspect PID, runtime and exe path (hover); the row context menu copies PID/path/command line, opens the file location and sets priority (Idle–High, current class highlighted; Realtime is shown when set elsewhere but never offered) and CPU affinity (per-core checkboxes or all cores; the last core cannot be unchecked); ending a process or its whole tree asks for confirmation (the tree variant states the descendant count, ends descendants first, and never adopts orphans left by a reused parent PID), and ending, priority and affinity changes all validate PID + start time.
- **Four surfaces** — vertical panel, horizontal strip, always-on-top taskbar strip positioned above/over the taskbar, and full dashboard; always-on-top, drag, opacity, scale, click-through, edge auto-hide, position memory, three-colour thresholds and smoothing. The taskbar strip is not a Shell child-window embed.
- **History and events** — 7-day samples, trend charts, replay slider, CSV export and daily traffic; anomaly detection, sustained/spike rules, cooldowns, event timeline and likely-contributor hints.
- **Appearance** — minimal flat design: neutral surfaces, one accent colour,
  hairline dividers, generous whitespace. Built-in Minimal System (follows the
  OS light/dark setting, default) / Minimal Light / Minimal Dark, with a
  customisable accent colour in Settings.
- **Localisation** — JSON language packs: Simplified Chinese, Traditional Chinese,
  English, Japanese, Korean, German, French, Spanish and Russian (`assets/lang/`).
- **Declarative plugins** — JSON describes *what to fetch, which fields to extract,
  and how to display them*; the host executes. Plugins carry no executable code.
  See `assets/plugins/` for examples and
  [docs/PLUGIN_DEV_GUIDE.md](docs/PLUGIN_DEV_GUIDE.md) for the format.
- **Tools and APIs** — speed test (latency/jitter/download/upload), read-only web monitor with JSON/Prometheus/SSE APIs (default `127.0.0.1` + token), system toolbox, conservative working-set trimming (explicitly not true RAM freeing), auto-start and GitHub release update checks.
- **Honest sensors** — sysinfo Components, NVIDIA NVML and an optional JSON sensor bridge (HWiNFO/LibreHardwareMonitor exporters, etc.) are labelled with source and confidence; unknown values stay unavailable. FPS detects an external `PresentMon.exe` and parses CSV, otherwise it is explicitly unavailable.

## Honest limitations (read this first)

Some capabilities have no stable, driver-free public API on Windows. This project
**degrades explicitly and labels the degradation** instead of fabricating readings.
The full matrix is in [docs/FEATURE_PARITY.md](docs/FEATURE_PARITY.md); in short:

| Capability | Status | Why |
| --- | --- | --- |
| Hardware sensors (CPU/GPU temperature, fan speed, voltage) | **Partial / may be absent** | Most motherboard sensors need vendor drivers or kernel-level access. Without them only the publicly reachable subset is shown; missing values read "unavailable", never 0. |
| Game FPS / frame time | **External PresentMon required** | PresentMon is not bundled. The app checks the configured path, the exe directory, `tools/PresentMon.exe`, then PATH, and parses CSV. Without it, or without administrator / Performance Log Users permission, FPS is unavailable. |
| Taskbar-embedded display | **Degraded to always-on-top strip** | Windows 11 has no supported taskbar-embedding API, and this project does not use undocumented Shell child-window structures. A borderless topmost strip sits above/over the taskbar, with tray and panel modes retained. |
| Disk activity / SMART / battery electrics | **Activity via PDH, rest partially unavailable** | Disk activity comes from Windows PDH `\PhysicalDisk(*)\% Idle Time` (100 − idle), matched to volumes by drive letter in the instance name; partitions on one physical disk share its value. The first sample is a baseline; PDH failure or non-Windows shows unavailable. SMART/NVMe IOCTL and Battery IOCTL/WMI health are not implemented. Disk temperature comes only from Components/sensor bridge. Beyond the basic `GetSystemPowerStatus` fields, Windows battery power (signed watts, positive charging / negative discharging, unknown sentinel shown as unavailable) comes from `CallNtPowerInformation(SystemBatteryState)`; voltage/current remain unavailable. |

If a metric shows "unavailable" on your machine, that is deliberate: missing data
beats invented data.

## Quick start

### Download

Grab `ResourcesMonitor-<version>-windows-x64.zip` from Releases (verify it
against the matching `.sha256` file), extract, and run the executable. Configuration and history live in the user config/data directories; nothing is written to the registry except the optional "start with Windows" entry. Plugin `password`/`secret` inputs and the generated web token are session-only and are not written to `settings.json`; a `web_token` (16+ characters) you set in `settings.json` yourself is used as-is and kept there, so bookmarks and Prometheus scrape configs stay valid across restarts.

### Build from source

Requires Rust (the version is pinned by `rust-toolchain.toml`; rustup installs it
automatically) and the MSVC build tools (Visual Studio Build Tools on Windows).

```powershell
git clone https://github.com/S842155114/ResourcesMonitor.git
cd ResourcesMonitor
cargo build --release --target x86_64-pc-windows-msvc
# Output: target\x86_64-pc-windows-msvc\release\
```

Day-to-day commands:

```powershell
cargo run                 # debug run
cargo test                # unit and integration tests
cargo fmt --all           # format
cargo clippy --all-targets -- -D warnings
```

## Configuration

- **Themes** — pick Minimal System / Light / Dark and an accent colour in
  Settings. Legacy theme JSON files in `assets/themes/` (or `themes/` in the
  user config directory) still load, but are mapped onto the minimal design:
  only the name, light/dark character and accent colour are kept.
- **Languages** — `assets/lang/<locale>.json`. Missing keys fall back to English,
  then to the key name itself, so untranslated strings are easy to spot.
- **Plugins** — drop a declarative plugin JSON into `assets/plugins/` and restart or
  refresh from Settings. A plugin may only reach the URLs it
  declares; see the security model in the plugin guide.
- **Refresh interval, panel position, thresholds** — edited in Settings and persisted.

## Repository layout

```
ResourcesMonitor/
├─ src/                   # Rust sources (sampling, rendering, plugin host, platform layer)
├─ assets/
│  ├─ themes/             # original built-in themes (JSON)
│  ├─ lang/               # language packs (JSON)
│  └─ plugins/            # declarative plugin examples (JSON)
├─ docs/
│  ├─ ARCHITECTURE.md     # architecture and design trade-offs
│  ├─ PLUGIN_DEV_GUIDE.md # plugin format and security model
│  └─ FEATURE_PARITY.md   # capability matrix and degradation notes
├─ .github/workflows/     # CI (fmt / clippy / test / Windows build)
├─ rust-toolchain.toml    # pinned toolchain
└─ Cargo.toml
```

## Design principles

1. **Never fabricate data** — unavailable metrics say so, with a reason.
2. **Plugins execute no code** — declarative JSON plus host-side execution;
   permissions are visible and auditable in the declaration.
3. **Sampling decoupled from rendering** — sampler threads publish snapshots;
   the UI only consumes them, so slow sampling never janks the interface.
4. **Platform differences contained in one layer** — Windows-specific APIs live in
   the platform layer; core logic stays portable and testable.
5. **Original assets** — themes, language packs and plugin examples are original to
   this project; no code or assets are copied from other projects.

## Contributing

Issues and pull requests are welcome. Before submitting, make sure `cargo fmt`,
`cargo clippy -- -D warnings` and `cargo test` pass (CI runs the same checks and
also validates every JSON file under `assets/`). When adding a metric, update
[docs/FEATURE_PARITY.md](docs/FEATURE_PARITY.md) with its data source and
degradation behaviour.

## License

[MIT](LICENSE)


## Releasing

The release workflow template lives in `docs/github-actions-release.yml`;
copy it to `.github/workflows/release.yml` to enable it. Tagging then
publishes automatically:

```powershell
git tag v0.1.0
git push origin v0.1.0
```

The workflow builds the Windows x64 MSVC release binary, packages
`ResourcesMonitor-v0.1.0-windows-x64.zip` (exe, assets, both READMEs,
LICENSE) with a `.sha256` checksum, and creates or updates the GitHub
Release with auto-generated notes. It can also be run manually from the
Actions tab with a version input such as `v0.1.0`. The CI template in
`docs/github-actions-ci.yml` (copy to `.github/workflows/ci.yml`) covers
fmt/clippy/test and a Windows build on every push.
