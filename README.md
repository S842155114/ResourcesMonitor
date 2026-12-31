# ResourcesMonitor

> Windows 资源监控与管理器 · A Windows resource monitor and manager, written in Rust.
>
> [English documentation](README.en.md) · [架构 / Architecture](docs/ARCHITECTURE.md) ·
> [插件开发 / Plugin guide](docs/PLUGIN_DEV_GUIDE.md) · [功能对照 / Feature parity](docs/FEATURE_PARITY.md)

ResourcesMonitor 是一个用 Rust 编写的 Windows 桌面资源监控工具：把 CPU、内存、GPU、
磁盘、网络等指标放进一个轻量、可定制、可扩展的悬浮面板里，并提供进程查看与管理能力。
它的设计目标不是堆功能，而是三件事：**读数可信、开销可控、扩展不执行任意代码**。

## 功能概览

- **核心指标**：CPU 总占用与每核占用、频率；内存、交换空间与已提交内存（提交量/提交上限，Windows `GetPerformanceInfo`、Linux `/proc/meminfo`）；系统进程/线程/句柄总数（Windows `GetPerformanceInfo`，Linux 线程数取 `/proc/loadavg`、文件句柄取 `/proc/sys/fs/file-nr` 并标注来源差异，未上报时显示不可用）；磁盘容量与读写速率；
  网络上下行速率与累计流量；GPU 占用与显存（取决于驱动与接口可用性）。
- **进程归因**：按 CPU / 内存 / 磁盘排序、按名称/PID 搜索进程，查看 PID、运行时间与 exe 路径（悬停）；右键可复制 PID/路径/命令行（命令行仅本地界面可见，不进网页 API 与导出）、打开文件位置、设置优先级（Idle–High，当前等级高亮，实时等级只显示不提供设置）与 CPU 亲和性（逐核勾选或全部核心，最后一个核心不可取消）；结束进程/进程树需二次确认（进程树会注明子进程数，子进程先于根进程结束，父 PID 被复用留下的孤儿进程不误杀，系统进程与 ResourcesMonitor 自身不可结束、对应按钮禁用），结束、改优先级与改亲和性都以 PID + 启动时间校验身份。
- **四种界面**：竖屏面板、横条、贴任务栏上方/覆盖位置的任务栏条、完整仪表盘；支持置顶、拖动、透明度、缩放、点击穿透、靠边自动隐藏、位置记忆、三色阈值与平滑动画。任务栏条不是 Shell 子窗口内嵌。
- **历史与事件**：7 天历史采样、趋势图、回放滑杆、CSV 导出、流量日统计；异常检测、持续阈值/突增规则、冷却、事件时间线与根因提示。
- **低占用**：窗口隐藏到托盘或最小化时自动降频采集（默认 5 秒，可在设置中调整），重新显示时立即采集刷新；开启网页监控时保持正常频率供远程查看。
- **外观**：极简扁平设计——中性底色、单一强调色、细分割线与大留白。内置 Minimal System（跟随系统深浅色，默认）/ Minimal Light / Minimal Dark，强调色可在设置中自选。
- **多语言**：JSON 语言包，内置简体中文、繁體中文、English、日本語、한국어、Deutsch、
  Français、Español、Русский（`assets/lang/`）。
- **声明式插件**：用 JSON 描述「请求什么、如何提取字段、如何展示」，宿主执行，
  插件本身不携带可执行代码。示例见 `assets/plugins/`，格式见
  [插件开发指南](docs/PLUGIN_DEV_GUIDE.md)。
- **工具与接口**：网络测速（延迟/抖动/下载/上传）、只读网页监控与 JSON/Prometheus/SSE API（默认 `127.0.0.1` + token）、系统工具箱、内存工作集整理（明确说明并非真释放 RAM）、开机自启、GitHub release 更新检查。
- **传感器诚实标注**：sysinfo Components、NVIDIA NVML 与可选 JSON 传感器桥（HWiNFO/LibreHardwareMonitor 导出器等）统一标注来源与置信度；未知值显示不可用，不造数。FPS 检测外部 `PresentMon.exe` 并解析 CSV，无则明确不可用。

## 诚实的限制（请先读这一节）

有些能力在 Windows 上没有稳定、免驱动的公开接口。本项目选择**降级并明确标注**，
而不是伪造读数。完整对照见 [docs/FEATURE_PARITY.md](docs/FEATURE_PARITY.md)，要点：

| 能力 | 现状 | 原因 |
| --- | --- | --- |
| 硬件传感器（CPU/GPU 温度、风扇转速、电压） | **部分可用 / 可能缺失** | 多数主板传感器需要厂商驱动或内核级访问；无驱动时只显示能从公开接口拿到的子集，缺失项显示为「不可用」而非 0。 |
| 游戏 FPS / 帧时间 | **需外部 PresentMon** | 本项目不打包 PresentMon；检测配置路径、exe 同目录、`tools/PresentMon.exe` 或 PATH，解析其 CSV。无 PresentMon、权限不足（管理员或 Performance Log Users）或被拦截时显示不可用。 |
| 任务栏内嵌显示 | **降级为置顶任务栏条** | Windows 11 不提供受支持的任务栏嵌入 API；本项目不使用未公开 Shell 子窗口结构，而是把无边框置顶条贴到任务栏上方/覆盖位置，并保留托盘菜单。 |
| 磁盘活动率 / SMART / 电池电气量 | **活动率已接 PDH，其余部分不可用** | 磁盘活动率来自 Windows PDH `\PhysicalDisk(*)\% Idle Time`（100 − 空闲率），按实例名中的驱动器字母匹配卷，同一物理磁盘的多个分区共享同一数值；首个采样仅作基线，PDH 失败或非 Windows 时显示不可用。SMART/NVMe IOCTL 未实现；磁盘温度仅来自 Components/传感器桥。Windows 电池在 `GetSystemPowerStatus` 基础字段之外，经 `CallNtPowerInformation(SystemBatteryState)` 提供带符号充放电功耗（正=充电、负=放电，未知哨兵值显示不可用），并经电池设备 `IOCTL_BATTERY_QUERY_INFORMATION` 提供健康度（满充容量/设计容量）、设计/满充容量与循环次数（5 分钟缓存；相对容量只给健康度不标 mWh，未上报的 0/未知哨兵显示不可用，驱动不支持时整体降级）；电压经 `IOCTL_BATTERY_QUERY_STATUS` 的 `BATTERY_STATUS.Voltage`（mV，未知哨兵/0 显示不可用，设备路径缓存、失败自动重新枚举），电流由带符号 Rate（mW）÷ 电压派生（相对容量驱动的 Rate 单位为 units/hour，此时电流/功耗不派生、只显示电压）。 |

如果某个指标在你的机器上显示「不可用」，那是刻意为之：宁可缺失，也不显示编造的数字。

## 快速开始

### 下载运行

从 Releases 下载 `ResourcesMonitor-<version>-windows-x64.zip`，可用同名 `.sha256` 校验，解压后运行可执行文件即可。
配置与历史写在用户配置/数据目录；不写注册表（开机自启选项除外，且可随时关闭）。插件 `password`/`secret` 输入与自动生成的网页 token 仅保存在当前会话内存，不写入 `settings.json`；若自己在 `settings.json` 里设置 `web_token`（至少 16 个字符），则按该值使用并保留在文件中，书签与 Prometheus 抓取配置跨重启保持有效。若 `settings.json`/`history.json` 整体损坏无法解析（不是 JSON 对象），原文件会先改名为同目录下的 `.corrupt` 后缀保留（不覆盖之前保留的副本），再以默认配置启动，不会被后续保存销毁；只是个别字段/条目畸形时则逐字段、逐条降级，其余设置与历史正常加载。

### 从源码构建

需要 Rust（版本由仓库根目录 `rust-toolchain.toml` 固定，rustup 会自动安装）与
MSVC 构建工具（Windows 上为 Visual Studio Build Tools）。

```powershell
git clone https://github.com/S842155114/ResourcesMonitor.git
cd ResourcesMonitor
cargo build --release --target x86_64-pc-windows-msvc
# 产物：target\x86_64-pc-windows-msvc\release\
```

开发常用命令：

```powershell
cargo run                 # 调试运行
cargo test                # 单元与集成测试
cargo fmt --all           # 格式化
cargo clippy --all-targets -- -D warnings
```

## 配置

- **主题**：设置中可选 Minimal System / Light / Dark 并自选强调色，也可在主题
  编辑器里改全部配色与圆角/行高/字号并保存——保存在用户配置目录 `themes/`
  的自有主题重启后按保存的样子加载。旧版/内置主题 JSON 放进 `assets/themes/`
  加载时仍会被映射到简约风格：只保留名称、深浅色与强调色，其余采用中性配色。
- **语言**：`assets/lang/<locale>.json`，键缺失时回退到英文，再缺失时显示键名本身，
  方便发现漏译。
- **插件**：把声明式插件 JSON 放进 `assets/plugins/`，重启或在设置中刷新后生效。
  插件只能访问其声明的 HTTP URL；命令执行未实现。私网/本地地址、超大响应与长请求会被拦截，详见插件指南。
- **刷新间隔、面板位置、阈值**等在设置界面修改并持久化。

## 项目结构

```
ResourcesMonitor/
├─ src/                  # Rust 源码（采样、渲染、插件宿主、平台层）
├─ assets/
│  ├─ themes/            # 内置原创主题（JSON）
│  ├─ lang/              # 语言包（JSON）
│  └─ plugins/           # 声明式插件示例（JSON）
├─ docs/
│  ├─ ARCHITECTURE.md    # 架构与设计取舍
│  ├─ PLUGIN_DEV_GUIDE.md# 插件格式与安全模型
│  └─ FEATURE_PARITY.md  # 与同类工具的能力对照及降级说明
├─ docs/github-actions-ci.yml  # CI 模板（复制到 .github/workflows/ci.yml 启用）
│  ├─ github-actions-release.yml # Release 模板（复制到 .github/workflows/release.yml 启用）
├─ rust-toolchain.toml   # 固定工具链版本
└─ Cargo.toml
```

## 设计原则

1. **不伪造数据**：拿不到的指标明确显示为不可用，并说明原因。
2. **插件不执行代码**：声明式 JSON + 宿主执行，权限在声明中可见、可审计。
3. **采样与渲染解耦**：采样线程只产出快照，UI 只消费快照；慢采样不卡界面。
4. **平台差异收敛在一层**：Windows 专有 API 只出现在平台层，核心逻辑可跨平台测试。
5. **原创资产**：主题、语言包、插件示例均为本项目原创，不复制其他项目的代码与资产。

## 参与贡献

欢迎 Issue 与 PR。提交前请确保 `cargo fmt`、`cargo clippy -- -D warnings`、`cargo test`
全部通过。CI 模板在 `docs/github-actions-ci.yml`，复制到 `.github/workflows/ci.yml` 后启用（fmt / clippy / test / Windows 构建，并校验 `assets/` 下所有 JSON）。

### 发布

Release 模板在 `docs/github-actions-release.yml`，复制到
`.github/workflows/release.yml` 后启用。之后打 tag 即自动发版：

```powershell
git tag v0.1.0
git push origin v0.1.0
```

workflow 会在 Windows 上构建 MSVC release 二进制，打包
`ResourcesMonitor-v0.1.0-windows-x64.zip`（exe、assets、双语 README、LICENSE）
并生成 `.sha256` 校验文件，创建或更新对应 GitHub Release 并上传两者，
Release notes 自动生成。也可以在 Actions 页面手动触发 Release workflow，
输入版本号（如 `v0.1.0`）发版。
新增指标时请同时更新 [docs/FEATURE_PARITY.md](docs/FEATURE_PARITY.md)，
并注明数据来源接口与降级行为。

## 许可证

[MIT](LICENSE)

---

## English summary

ResourcesMonitor is a Windows resource monitor and manager written in Rust. It shows
CPU (total and per-core), memory, disk, network and GPU metrics in a lightweight,
customisable floating panel, with process inspection/management, history charts,
JSON themes (4 original built-ins), 9 bundled languages, threshold notifications,
and **declarative JSON plugins** — plugins describe what to fetch and how to display
it, while the host performs execution, so a plugin never ships executable code.

Some capabilities have no stable, driver-free public API on Windows. This project
degrades explicitly instead of fabricating numbers: hardware sensors (temperatures,
fans, voltages) are partial without vendor drivers, FPS/frame-time capture is
requires an external PresentMon executable, and taskbar embedding is replaced by an always-on-top taskbar strip (not a Shell child window) plus tray/panel modes because Windows 11 offers no supported taskbar-embedding API. See [docs/FEATURE_PARITY.md](docs/FEATURE_PARITY.md) for the
full, honest matrix, and [README.en.md](README.en.md) for the full English docs.

Build: `cargo build --release --target x86_64-pc-windows-msvc`
(toolchain pinned by `rust-toolchain.toml`). License: MIT.
