# Feature Parity and Degradation Notes

This document is an honest capability matrix for ResourcesMonitor relative to
what users generally expect from a modern Windows resource monitor (the class
of tools exemplified by LiteMonitor and similar utilities). It exists so that
nobody — user or contributor — has to guess whether a missing number is a bug,
a platform limit, or a deliberate refusal to fabricate data.

**Originality note:** ResourcesMonitor is an independent implementation. No
code, themes, language packs, plugin definitions, or other assets are copied
from LiteMonitor or any other project; bundled themes, languages and plugin
examples in `assets/` are original to this repository. "Parity" here means
covering the same *user needs*, not cloning another product's implementation
or appearance.

Status legend:

- ✅ **Supported** — implemented via a documented/public interface.
- 🟡 **Partial / best effort** — works when the required driver, counter,
  permission or service is present; degrades to "unavailable" otherwise.
- 🟠 **Degraded by design** — the expected form is not available on supported
  Windows APIs, so a documented substitute is provided.
- ❌ **Not supported** — deliberately out of scope; reason given.
- 🔬 **Experimental** — may work, may silently be unavailable; never relied on
  for alerts.

## Core metrics

| Capability | Status | Data source / notes |
| --- | --- | --- |
| CPU total utilisation | ✅ | sysinfo; per-core values shown as reported. |
| Per-core CPU utilisation | ✅ | sysinfo per-core list; no invented P/E-core labelling. |
| CPU frequency | 🟡 | sysinfo-reported frequency where available; may be nominal/capped on some systems. |
| Memory used / available / total | ✅ | sysinfo memory status. |
| Swap / page file usage | ✅ | sysinfo swap totals. |
| Disk capacity per volume | ✅ | sysinfo disks/volumes. |
| Disk read/write throughput | ✅ | sysinfo cumulative counters differenced over actual elapsed time. |
| Disk activity % / queue length | 🟡 | Windows PDH `\\PhysicalDisk(*)\\% Idle Time` (activity = 100 − idle) and `\\PhysicalDisk(*)\\Avg. Disk Queue Length` in one query, matched to volumes by drive letter in the instance name (e.g. `0 C:`); partitions on one physical disk share its values. First sample is a baseline; either counter failing leaves the other reporting; PDH failure or non-Windows shows unavailable, never estimated. |
| Network up/down throughput | ✅ | sysinfo interface counters differenced over elapsed time; preferred adapter setting. |
| Cumulative traffic (session / today) | ✅ | Integrated from counters; resets are detected, not shown as spikes. "Today" requires the app (or its counter history) to have been running — gaps are labelled, not back-filled. |
| GPU utilisation | 🟡 | sysinfo GPU basics (DXGI/PDH on Windows) plus NVML/sensor-bridge enhancement where available. |
| VRAM used / total | 🟡 | sysinfo/NVML where exposed; shared-memory GPUs may report no dedicated VRAM — unavailable, not 0. |
| Battery level / charge state | 🟡 | Windows `GetSystemPowerStatus` basics plus `CallNtPowerInformation(SystemBatteryState)`: signed charge/discharge power in watts (positive charging, negative discharging; the `0x8000_0000` unknown-rate sentinel stays unavailable), capacity-based percent and estimated time as fallbacks. Voltage/current remain `None` on Windows (Linux sysfs may provide some). Battery IOCTL/WMI health is not implemented. |
| Hostname / local IP / uptime | ✅ | sysinfo + local interface selection. Thread/handle totals are not claimed. |

## Hardware sensors — the honest part

| Capability | Status | Notes |
| --- | --- | --- |
| CPU temperature | 🟡 | There is no universal, driver-free, documented Windows API for CPU package temperature. Where a vendor interface or ACPI thermal zone exposes a value, it is shown **with its source named**; ACPI zones on many desktops report a fixed or meaningless value, so implausible readings are marked suspect rather than displayed as fact. Otherwise: unavailable. |
| GPU temperature | 🟡 | Available only when the GPU vendor's driver interface exposes it. Absent driver ⇒ unavailable. |
| Motherboard / chipset temperatures | 🟡 bridge only | No bundled driver. Available only if sysinfo Components or the optional JSON sensor bridge exports a value, with source/confidence shown. |
| Fan / pump speeds | 🟡 bridge/NVML only | GPU fan may come from NVML; CPU/case/pump require the sensor bridge. Never estimated from temperature. |
| Voltages / CPU power | 🟡 bridge only | Requires a driver-backed exporter through the sensor bridge; otherwise unavailable. |
| Disk temperature / SMART health | 🟡 / ❌ | Temperature only from Components/sensor bridge inference. SMART/NVMe IOCTL health and attributes are not implemented. |
| Sensor history / alerts | 🟡 | Works for whichever sensors are actually available; alerts cannot be armed on an unavailable sensor (the UI says why). |

Rule: a missing sensor renders as **"Unavailable" with a reason**, never `0`,
never a plausible-looking guess. If you need full sensor coverage, a
driver-based tool is the right choice; this project trades that coverage for
running unelevated with no kernel component.

## FPS / frame time — experimental

| Capability | Status | Notes |
| --- | --- | --- |
| Foreground-app FPS | 🔬 external | Detects an external `PresentMon.exe` (configured path, exe dir, `tools/`, PATH) and parses console CSV. Not bundled; may need administrator or Performance Log Users permission. |
| Frame time / 1% lows | 🔬 | Derived only when frame timestamps are actually captured; never synthesised from FPS. |
| Behaviour when capture fails | ✅ (degradation) | The FPS tile shows "unavailable" with the reason (no permission / unsupported API / blocked). The rest of the monitor is unaffected. FPS is excluded from threshold alerts while experimental. |

This project does not inject into games or attempt to evade anti-cheat. If FPS
capture cannot be done through a permitted, documented path on a given
system, it stays off.

## Taskbar and shell integration — degraded by design

| Capability | Status | Notes |
| --- | --- | --- |
| Metrics embedded inside the Windows taskbar | 🟠 | Windows 11 provides **no supported API** for third-party taskbar embedding. Achieving it requires undocumented window manipulation/injection that breaks across shell updates. ResourcesMonitor does not do this. |
| Substitute: tray icon + menu | ✅ | Windows tray menu switches modes, opens dashboard/settings/tools, cleans memory with confirmation, hides or quits. |
| Substitute: taskbar strip + panel | ✅ | Borderless always-on-top strip positioned above/over the taskbar, plus vertical/horizontal/dashboard modes, opacity/scale/click-through/edge auto-hide. Not a Shell child window. |
| Start with Windows | ✅ | Opt-in; the only registry write the app performs, removable in settings. |
| Global hotkey to show/hide panel | ✅ | `RegisterHotKey`, default `Ctrl+Alt+M`, configurable/disableable in Settings; conflicts reported in the status line, tray remains the fallback. |
| Throttled collection while hidden | ✅ | Hidden-to-tray/minimized windows collect at the configurable hidden interval (default 5 s, never faster than the visible rate); showing the window collects immediately, and the web monitor keeps the visible rate. Visibility is checked against the OS window state on Windows, since egui runs no UI pass while minimized. |
| Desktop widget mode (behind icons) | ❌ | No supported API; not emulated via shell hacks. |

## Process management

| Capability | Status | Notes |
| --- | --- | --- |
| Process list with CPU / memory / disk | ✅ | sysinfo processes; sort by CPU/memory/disk, search name/PID, runtime and exe hover. |
| Per-process disk throughput | ✅/🟡 | sysinfo process disk counters differenced over elapsed time; permission-dependent fields may be zero/unavailable by OS policy. |
| Per-process network throughput | ❌ current release | Not collected; adapter totals remain available. No estimated attribution. |
| Per-process GPU usage | ❌ current release | Not collected. |
| End process | ✅ | Confirmation plus PID + start-time identity check. Process-tree kill is not implemented. Never triggered by plugins or alerts. |
| Open file location, copy PID/path | ✅ | Process row context menu: copy PID, copy exe path, open file location (Explorer select), end process; path actions disabled when the exe path is unknown. Copy command line is not implemented. |
| Set priority / affinity | ❌ current release | Not implemented. |

## Presentation and customisation

| Capability | Status | Notes |
| --- | --- | --- |
| Floating panel (drag, lock, opacity, density) | ✅ | See taskbar section for why this is the primary surface. |
| History charts + replay | ✅ | Bounded 7-day JSON history, CPU/memory/network charts, replay slider and CSV export. |
| Themes | ✅ | Declarative JSON; 4 original built-ins in `assets/themes/`; malformed themes fall back safely. |
| Languages | ✅ | 9 bundled JSON packs in `assets/lang/` (zh, zh-tw, en, ja, ko, de, fr, es, ru); missing keys fall back to English, then to the key name. |
| Declarative plugins | ✅ | JSON only, host-executed, no plugin code. See [PLUGIN_DEV_GUIDE.md](PLUGIN_DEV_GUIDE.md). Original examples in `assets/plugins/`. |
| Threshold / anomaly events | ✅ | Sustained rules, spike detection, cooldowns, high-temperature alert, event timeline and likely-contributor hints. |
| Data export (CSV/JSON snapshot) | 🟡 | Snapshot export of current values + history where implemented; unavailable metrics export as `null` with reason, preserving honesty in files too. |
| Remote / web dashboard | ✅ opt-in read-only | Default bind `127.0.0.1`, session token, snapshot/history/Prometheus/SSE endpoints, no control endpoints. Binding beyond loopback is an explicit user choice. |

## Performance and footprint

| Aspect | Commitment |
| --- | --- |
| Idle overhead | Refresh interval is configurable; no visibility-aware throttling claim is made for this release. |
| Memory | History is capped and pruned to 7 days; plugin responses are size-capped. |
| Elevation | Runs unelevated by default; no whole-app administrator requirement. External PresentMon may need separate permission. |
| Drivers | None. No kernel component is installed, ever, by this project as currently scoped. |
| Network | No telemetry. Traffic only from user-enabled plugins, user-started speed test, update check, and opt-in read-only web server. |

## How to read a missing value

Every unavailable metric carries a reason category: `no-driver`,
`no-permission`, `counter-missing`, `unsupported-platform`, `plugin-error`, or
`not-configured`. The UI shows the category in plain language on hover, and
exports preserve it. If a value you expect is missing, check the reason first —
it distinguishes "this machine cannot provide it" from "this is a bug worth
filing". Bug reports that include the reason string and Windows/driver versions
are the most actionable.

## Changing this matrix

Adding a metric or upgrading a status requires, in the same PR: the data
source named, the degradation behaviour implemented (not just documented), and
this table updated. Downgrading a status when a Windows update breaks an
interface is equally welcome — honesty here is a feature, not an admission of
defeat.
