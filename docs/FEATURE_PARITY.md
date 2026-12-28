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
| Memory used / available / total | ✅ | sysinfo memory status. Committed charge and commit limit come from `GetPerformanceInfo` on Windows (pages × reported page size) and `/proc/meminfo` (`Committed_AS`/`CommitLimit`) on Linux; unreported or overflowing values stay unavailable. |
| Swap / page file usage | ✅ | sysinfo swap totals. |
| Disk capacity per volume | ✅ | sysinfo disks/volumes. The headline disk metrics (panel, alerts, history, Prometheus) follow the preferred-disk setting when set, otherwise the largest volume. |
| Disk read/write throughput | ✅ | sysinfo cumulative counters differenced over actual elapsed time. |
| Disk activity % / queue length | 🟡 | Windows PDH `\\PhysicalDisk(*)\\% Idle Time` (activity = 100 − idle) and `\\PhysicalDisk(*)\\Avg. Disk Queue Length` in one query, matched to volumes by drive letter in the instance name (e.g. `0 C:`); partitions on one physical disk share its values. First sample is a baseline; either counter failing leaves the other reporting; PDH failure or non-Windows shows unavailable, never estimated. |
| Network up/down throughput | ✅ | sysinfo interface counters differenced over elapsed time. The headline rate follows the preferred-adapter setting when set (pinned, so it does not hop between VPN/Wi-Fi/Ethernet as background traffic fluctuates), otherwise the busiest adapter. |
| Cumulative traffic (session / today) | ✅ | Integrated from counters; resets are detected, not shown as spikes. "Today" requires the app to have been running — gaps are not back-filled: the first sample after startup (and the first sample of an adapter that disappeared and reappeared) only re-baselines, so traffic moved while the app was closed never lands in today/session. |
| GPU utilisation | 🟡 | sysinfo GPU basics (DXGI/PDH on Windows) plus NVML/sensor-bridge enhancement where available. |
| VRAM used / total | 🟡 | sysinfo/NVML where exposed; shared-memory GPUs may report no dedicated VRAM — unavailable, not 0. |
| Battery level / charge state | 🟡 | Windows `GetSystemPowerStatus` basics plus `CallNtPowerInformation(SystemBatteryState)`: signed charge/discharge power in watts (positive charging, negative discharging; the `0x8000_0000` unknown-rate sentinel stays unavailable), capacity-based percent and estimated time as fallbacks. Health (full-charged vs designed capacity, cycle count) comes from `IOCTL_BATTERY_QUERY_INFORMATION`, cached 5 minutes; relative capacities yield the ratio without an mWh label, unreported values stay unavailable. Terminal voltage comes from `IOCTL_BATTERY_QUERY_STATUS` (`BATTERY_STATUS.Voltage`, mV; unknown sentinel/zero stays unavailable, device path cached and re-enumerated on failure); current is derived as signed rate ÷ voltage, and is not derived when a relative-capacity driver reports rate in units/hour. Linux sysfs provides the same fields where present. |
| Hostname / local IP / uptime | ✅ | sysinfo + local interface selection. |

## Hardware sensors — the honest part

| Capability | Status | Notes |
| --- | --- | --- |
| CPU temperature | 🟡 | There is no universal, driver-free, documented Windows API for CPU package temperature. Where a vendor interface or ACPI thermal zone exposes a value, it is shown **with its source named**; ACPI zones on many desktops report a fixed or meaningless value, so implausible readings are marked suspect rather than displayed as fact. Otherwise: unavailable. |
| GPU temperature | 🟡 | Available only when the GPU vendor's driver interface exposes it. Absent driver ⇒ unavailable. |
| Motherboard / chipset temperatures | 🟡 bridge only | No bundled driver. Available only if sysinfo Components or the optional JSON sensor bridge exports a value, with source/confidence shown. |
| Fan / pump speeds | 🟡 bridge/NVML only | GPU fan may come from NVML; CPU/case/pump require the sensor bridge. Never estimated from temperature. |
| Voltages / CPU power | 🟡 bridge only | Requires a driver-backed exporter through the sensor bridge; otherwise unavailable. The CPU/GPU power and FPS bars scale to the highest value actually observed on this machine (persisted in settings, starting from 125 W / 250 W / 144), so high-end hardware does not saturate them permanently; implausible glitch readings are not recorded. |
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
| Behaviour when capture fails | ✅ (degradation) | The FPS tile shows "unavailable" with the reason (no permission / unsupported API / blocked). The rest of the monitor is unaffected. FPS is excluded from threshold alerts while experimental. A captured value is only shown while frames keep arriving: disabling FPS, PresentMon exiting, or 5 s without a frame line clears it to unavailable (panel, history, metrics and Prometheus alike) instead of leaving the last value up as live, and a PresentMon that exits or fails to start is retried at most every 30 s rather than respawned on every sample. |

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
| Clamp to screen | ✅ | Default on. The window is kept inside the virtual screen (union of all monitors, `SM_*VIRTUALSCREEN`), so a position saved on a since-disconnected monitor or before a resolution drop is pulled back on-screen instead of stranding the borderless, taskbar-less panel; placement on a secondary monitor is untouched. Maximised/fullscreen/minimised windows and in-progress drags are left alone (the clamp applies on release); taskbar mode is app-positioned and exempt. Windows only — without known bounds nothing is guessed. |
| Throttled collection while hidden | ✅ | Hidden-to-tray/minimized windows collect at the configurable hidden interval (default 5 s, never faster than the visible rate); showing the window collects immediately, and the web monitor keeps the visible rate. Visibility is checked against the OS window state on Windows, since egui runs no UI pass while minimized. |
| Desktop widget mode (behind icons) | ❌ | No supported API; not emulated via shell hacks. |

## Process management

| Capability | Status | Notes |
| --- | --- | --- |
| System process / thread / handle totals | 🟡 | Windows `GetPerformanceInfo` (`ProcessCount`/`ThreadCount`/`HandleCount`); Linux thread total from `/proc/loadavg`, allocated file handles from `/proc/sys/fs/file-nr` (open file descriptions — the Linux analogue of, not identical to, Windows handles; the source label says which), process total from the enumerated list. Zero/implausible values stay unavailable. Exposed as `sys.processes`/`sys.threads`/`sys.handles` metrics, sensors and Prometheus gauges. |
| Process list with CPU / memory / disk | ✅ | sysinfo processes; sort by CPU/memory/disk, search name/PID, runtime and exe hover. |
| Per-process disk throughput | ✅/🟡 | sysinfo process disk counters differenced over elapsed time; permission-dependent fields may be zero/unavailable by OS policy. |
| Per-process network throughput | ❌ current release | Not collected; adapter totals remain available. No estimated attribution. |
| Per-process GPU usage | ❌ current release | Not collected. |
| End process / process tree | ✅ | Confirmation (the tree variant states the descendant count) plus PID + start-time identity check on the root, re-checked per descendant. Descendants end deepest-first; a child that started before its supposed parent is treated as an orphan of a reused PID and left alone, system processes (PID ≤ 4) refuse tree kill, and ResourcesMonitor itself is never ended as a side effect. Partial failures name the PIDs that could not be ended. Never triggered by plugins or alerts. |
| Open file location, copy PID/path/command line | ✅ | Process row context menu: copy PID, copy exe path, copy command line (Windows quoting rules, so it re-parses identically when pasted), open file location (Explorer select), end process; each action is disabled when its value is unknown. Command lines can contain secrets, so they are local-UI only: never serialized into the web API, history or exports. |
| Set priority | ✅ | Process row context menu submenu (`GetPriorityClass`/`SetPriorityClass`): current class shown selected, queried on menu open; Idle–High offered, Realtime is reported when another tool set it but never offered as a target. Same PID + start-time identity check as end process; access-denied (elevated/protected targets) is reported verbatim. Windows only — the submenu is disabled elsewhere. |
| Set affinity | ✅ | Process row context menu submenu (`GetProcessAffinityMask`/`SetProcessAffinityMask`): current mask queried on menu open, one checkbox per logical CPU in the system mask plus "All cores"; toggles apply immediately and keep the menu open, the last remaining CPU cannot be unchecked. Same PID + start-time identity check as end process; access-denied (elevated/protected targets) is reported verbatim, and an unreadable mask shows unavailable instead of guessing. Windows only — the submenu is disabled elsewhere. On machines with more than 64 logical processors the mask covers the process's processor group, which is all the API reports. |

## Toolbox

| Capability | Status | Notes |
| --- | --- | --- |
| Clean Temp | ✅ | Deletes regular files under the user temp directory (bounded depth, after confirmation). Symbolic links and directory junctions inside Temp are never followed or deleted, so a link pointing at Documents cannot turn the cleanup into deleting the target's files; a root-like `TEMP` value (e.g. `C:\`) is refused outright. |
| Schedule / cancel shutdown | ✅ | Toolbox timer via `shutdown.exe /s /t` and `/a`, after confirmation. The command's exit code is checked: scheduling while a shutdown is already pending (1190) or cancelling with none pending (1116) is reported as refused, never as success; a zero-minute (immediate) shutdown is refused. |

## Presentation and customisation

| Capability | Status | Notes |
| --- | --- | --- |
| Floating panel (drag, lock, opacity, density) | ✅ | See taskbar section for why this is the primary surface. Window geometry is applied only when the target changes (mode switch, panel metric count/collapse, monitor size, taskbar offset), so the decorated dashboard can be resized/maximised and stays that way instead of being forced back to its entry size every frame. |
| History charts + replay | ✅ | Bounded 7-day JSON history, CPU/memory/network charts, replay slider and CSV export. An unparseable `settings.json`/`history.json` is moved aside as `<name>.corrupt` (never clobbering an earlier preserved copy) before defaults load, so the next save cannot destroy the original. |
| Themes | ✅ | Declarative JSON; 4 original built-ins in `assets/themes/`; malformed themes fall back safely (invalid/multi-byte colour strings fall back instead of panicking; `#RGB`/`#RGBA` shorthand accepted). |
| Languages | ✅ | 9 bundled JSON packs in `assets/lang/` (zh, zh-tw, en, ja, ko, de, fr, es, ru); missing keys fall back to English, then to the key name. |
| Declarative plugins | ✅ | JSON only, host-executed, no plugin code. See [PLUGIN_DEV_GUIDE.md](PLUGIN_DEV_GUIDE.md). Original examples in `assets/plugins/`. Plugin HTTP is SSRF-guarded: only public addresses may be reached (private/loopback/link-local/CGNAT/reserved ranges are blocked, including IPv4-mapped IPv6 and NAT64 encodings of them), and redirects are followed manually so every hop is re-validated instead of letting a public URL bounce into the LAN. A redirect that changes origin (scheme/host/port, https→http downgrade included) drops every custom header except `Accept`/`Accept-Language`, so a 302 cannot hand a plugin's `Authorization`/`X-Api-Key` credential to a third-party host. A step's `cache_minutes` response cache expires absolutely (hits do not extend it, so a frequently polled step still refetches) and is keyed by the fully rendered request — method, URL, body and headers, hashed — so different accounts or templated bodies on the same URL never share a cached response; expired entries are pruned on store. |
| Threshold / anomaly events | ✅ | Sustained rules, spike detection, cooldowns, high-temperature alert, event timeline and likely-contributor hints. A metric going unavailable resets its sustained timer (the gap never counts as matching) and drops its spike baseline; spike events cool down 60 s per metric so a ramping download cannot flush the event log. Panel warn/crit colors only apply to metrics whose unit matches a configured threshold (percentage loads, temperatures, disk/network rates, disk queue); clocks, power, fans, FPS and plugin values stay neutral instead of being judged against the 60/85 % load thresholds, and battery charge/health alarm when low, not when full. |
| Data export (CSV/JSON snapshot) | 🟡 | Snapshot export of current values + history where implemented; unavailable metrics export as `null` with reason, preserving honesty in files too. |
| Remote / web dashboard | ✅ opt-in read-only | Default bind `127.0.0.1`, session token (256 bits from the OS CSPRNG, never persisted; if the OS random source fails the server does not start rather than serving with a predictable token), snapshot/history/Prometheus/SSE endpoints, no control endpoints. Simultaneous connections are capped (excess gets 503 before any handler thread is spawned, so unauthenticated slow connections cannot exhaust threads), the request head is read in full (TCP-segmented headers no longer cause spurious 401s; oversized heads get 431, drip-fed heads hit a 5-second overall deadline), the `X-Resources-Token` value is compared case-sensitively so user-chosen mixed-case tokens work via header, the `?token=` value is percent-decoded (the index page sends `encodeURIComponent(token)`, so user-chosen tokens containing `+`/`/`/`=`/`&` no longer load the page only to 401 on every fetch; a literal `+` stays a plus), and reads/writes time out. Stopping releases the port synchronously (the accept thread is joined), so restarting on the same port immediately succeeds instead of racing the old listener. The shared snapshot/history is only copied while the server is running (not on every sample with the monitor disabled), the history is shared by reference, and each request clones only what its endpoint serves instead of the whole state. Stopping the server also ends existing SSE streams promptly (handlers watch the stop flag) instead of leaving connected clients streaming the last snapshot for up to an hour. Binding beyond loopback is an explicit user choice. |

## Performance and footprint

| Aspect | Commitment |
| --- | --- |
| Idle overhead | Refresh interval is configurable; hidden/minimized windows collect at the slower hidden interval (see taskbar section). |
| Memory | History is capped and pruned to 7 days; plugin responses are size-capped. Per-process/disk/adapter counter baselines are pruned to the current sample, so short-lived processes and removed devices do not accumulate entries (or report a false throughput spike when they return). The collector-to-UI snapshot hand-off is a bounded queue (newest 16 samples): while the window is minimized/hidden and the UI does not poll, snapshots no longer accumulate without bound or burst-process on restore — a long hidden period leaves a history gap instead (traffic totals are cumulative counters, so dropped samples still count). |
| Elevation | Runs unelevated by default; no whole-app administrator requirement. External PresentMon may need separate permission. |
| Drivers | None. No kernel component is installed, ever, by this project as currently scoped. |
| Network | No telemetry. Traffic only from user-enabled plugins, user-started speed test, update check, and opt-in read-only web server. The speed test discards a warm-up request so latency does not include DNS/TCP/TLS setup, consumes response bodies so the pooled connection is reused, and measures download rate from the first chunk so request/first-byte time is not counted as throughput. The update check compares versions numerically (semver precedence, prereleases included): only a strictly newer release is announced, so running a build newer than the published release never prompts a downgrade, and a malformed tag is reported as an error rather than an update. |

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
