use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Debug)]
pub struct I18n {
    pub language: String,
    values: BTreeMap<String, String>,
    fallback: BTreeMap<String, String>,
}
/// Canonical form of a configured language code.
///
/// The code is matched exactly against the bundled packs and used
/// as a file name (`assets/lang/<code>.json`), so a hand-edited
/// settings value like `"ZH"`, `" zh "`, `"zh-CN"` or `"en_US"`
/// used to miss both the builtin table and the pack file and
/// silently render the whole UI in English (with the settings
/// dropdown showing a code no entry matches). Known spellings and
/// region variants of a bundled language fold to its pack code;
/// an unknown but filename-safe code is kept as-is so a user-added
/// pack (`pt-br.json`) still loads; anything else (empty, or
/// containing path separators / dots, which would read outside
/// the language directory) falls back to the default.
pub fn normalize_language(input: &str) -> String {
    let code = input.trim().to_ascii_lowercase().replace('_', "-");
    match code.as_str() {
        "zh" | "zh-cn" | "zh-hans" | "zh-hans-cn" | "zh-sg" | "zh-my" => return "zh".into(),
        "zh-tw" | "zh-hk" | "zh-mo" | "zh-hant" | "zh-hant-tw" | "zh-hant-hk" => {
            return "zh-tw".into();
        }
        _ => {}
    }
    if LANGUAGES.iter().any(|(known, _)| *known == code) {
        return code;
    }
    // Region variant of a bundled language (`en-us`, `ja-jp`, …):
    // the pack is per language, not per region. `zh-*` is excluded
    // above because its variants split across two packs.
    if let Some((base, _)) = code.split_once('-')
        && base != "zh"
        && LANGUAGES.iter().any(|(known, _)| *known == base)
    {
        return base.to_string();
    }
    let safe = !code.is_empty()
        && code.len() <= 35
        && !code.starts_with('-')
        && !code.ends_with('-')
        && !code.contains("--")
        && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if safe { code } else { "zh".into() }
}

/// Merge one language-pack file into `target`, entry by entry.
///
/// The pack used to deserialize as `BTreeMap<String, String>` in
/// one shot, so a single malformed entry — a number, a `null`, a
/// nested object from a hand edit — failed the whole parse and
/// every custom translation in the file was silently dropped.
/// Now only the malformed entries are skipped; blank values are
/// skipped too, instead of blanking the label they override.
fn merge_pack(text: &str, target: &mut BTreeMap<String, String>) {
    let Some(serde_json::Value::Object(object)) = crate::util::parse_json_value(text) else {
        return;
    };
    let entries: BTreeMap<String, String> = object
        .into_iter()
        .filter_map(|(key, value)| {
            let value = value.as_str()?;
            let key = key.trim();
            (!key.is_empty() && !value.trim().is_empty())
                .then(|| (key.to_string(), value.to_string()))
        })
        .collect();
    // Packs key some strings by dotted name (`settings.title`)
    // while the UI asks for the short alias (`settings`); derive
    // the alias unless the pack defines it explicitly.
    for (alias, key) in [
        ("confirm", "action.confirm"),
        ("cancel", "action.cancel"),
        ("save", "action.save"),
        ("exit", "action.exit"),
        ("export_csv", "action.export"),
        ("unavailable", "state.unavailable"),
        ("settings", "settings.title"),
        ("language", "settings.language"),
        ("theme", "settings.theme"),
        ("opacity", "settings.opacity"),
        ("refresh", "settings.refresh_interval"),
        ("always_on_top", "settings.always_on_top"),
        ("auto_start", "settings.start_with_windows"),
        ("processes", "process.title"),
        ("search", "process.search_placeholder"),
        ("kill_process", "process.end"),
        ("kill_process_tree", "process.end_tree"),
        ("plugins", "plugin.title"),
    ] {
        if let Some(value) = entries.get(key) {
            target.insert(alias.into(), value.clone());
        }
    }
    target.extend(entries);
}

impl I18n {
    pub fn load(language: &str, dir: &Path) -> Self {
        let language = normalize_language(language);
        let mut fallback = builtin("en");
        // A user-added pack for an unknown code starts empty so
        // missing keys reach the English fallback below instead of
        // the builtin English table shadowing it.
        let mut values = if LANGUAGES.iter().any(|(known, _)| *known == language) {
            builtin(&language)
        } else {
            BTreeMap::new()
        };
        // The English pack is the fallback for every other
        // language, not just a pack of its own: the load loop used
        // to read `en.json` and then discard it unless English was
        // selected, so edits to it never showed for keys the
        // selected pack is missing.
        if language != "en"
            && let Ok(text) = crate::util::read_text_file_bounded(&dir.join("en.json"), 1024 * 1024)
        {
            merge_pack(&text, &mut fallback);
        }
        if let Ok(text) =
            crate::util::read_text_file_bounded(&dir.join(format!("{language}.json")), 1024 * 1024)
        {
            merge_pack(&text, &mut values);
        }
        Self {
            language,
            values,
            fallback,
        }
    }
    pub fn t<'a>(&'a self, key: &'a str) -> &'a str {
        self.values
            .get(key)
            .map(|s| s.as_str())
            .or_else(|| self.fallback.get(key).map(|s| s.as_str()))
            .unwrap_or(key)
    }
}
pub const LANGUAGES: [(&str, &str); 9] = [
    ("zh", "简体中文"),
    ("en", "English"),
    ("zh-tw", "繁體中文"),
    ("ja", "日本語"),
    ("ko", "한국어"),
    ("de", "Deutsch"),
    ("fr", "Français"),
    ("es", "Español"),
    ("ru", "Русский"),
];
fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}
fn builtin(language: &str) -> BTreeMap<String, String> {
    match language {
        "zh" => map(&[
            ("dashboard", "仪表盘"),
            ("panel", "竖屏"),
            ("horizontal", "横条"),
            ("taskbar", "任务栏"),
            ("settings", "设置"),
            ("processes", "进程"),
            ("history", "历史"),
            ("plugins", "插件"),
            ("tools", "工具箱"),
            ("sensors", "传感器"),
            ("events", "事件"),
            ("speedtest", "网络测速"),
            ("memory_clean", "内存清理"),
            ("unavailable", "不可用"),
            ("confirm", "确认"),
            ("cancel", "取消"),
            ("save", "保存"),
            ("apply", "应用"),
            ("language", "语言"),
            ("theme", "主题"),
            ("refresh", "刷新间隔"),
            ("hidden_refresh", "隐藏时采集间隔"),
            (
                "hidden_refresh_hint",
                "窗口隐藏到托盘或最小化时按此间隔采集以降低占用（不快于刷新间隔）；重新显示时立即采集。开启网页监控时不降频。",
            ),
            ("opacity", "透明度"),
            ("scale", "界面缩放"),
            ("always_on_top", "置顶"),
            ("click_through", "鼠标穿透"),
            ("auto_hide", "靠边自动隐藏"),
            ("auto_start", "开机自启"),
            ("web_server", "网页监控"),
            ("update_check", "检查更新"),
            ("about", "关于"),
            ("exit", "退出"),
            ("show", "显示"),
            ("hide", "隐藏"),
            ("search", "搜索"),
            ("kill_process", "结束进程"),
            ("kill_process_tree", "结束进程树"),
            ("copy_pid", "复制 PID"),
            ("copy_path", "复制路径"),
            ("copy_command_line", "复制命令行"),
            ("open_file_location", "打开文件位置"),
            ("set_priority", "设置优先级"),
            ("priority_idle", "低"),
            ("priority_below_normal", "低于正常"),
            ("priority_normal", "正常"),
            ("priority_above_normal", "高于正常"),
            ("priority_high", "高"),
            ("priority_realtime", "实时（当前）"),
            ("set_affinity", "设置亲和性"),
            ("affinity_all_cores", "全部核心"),
            ("affinity_unavailable", "亲和性不可用"),
            ("copied", "已复制"),
            ("export_csv", "导出 CSV"),
            ("replay", "回放"),
            ("traffic", "流量统计"),
            ("per_core", "每核 CPU"),
            ("disks", "磁盘"),
            ("networks", "网络"),
            ("traffic_today", "今日流量"),
            ("traffic_session", "本次运行"),
            ("live", "实时"),
            ("samples_retention", "个样本 · 保留 7 天"),
            ("no_events", "暂无异常事件。"),
            (
                "sensor_note",
                "未知数值显示为不可用，并标注来源与置信度，不编造零值。",
            ),
            ("col_name", "名称"),
            ("col_runtime", "运行时长"),
            ("col_sensor", "传感器"),
            ("col_value", "数值"),
            ("col_category", "类别"),
            ("col_source", "来源"),
            ("col_confidence", "置信度"),
            ("col_max_critical", "最大/临界"),
            (
                "plugins_note",
                "仅声明式 JSON 插件。私网地址、超大响应与长时间请求会被拦截。密码类输入会遮罩且仅保存在会话中，不写入 settings.json。",
            ),
            ("plugin_invalid", "插件文件无效，未加载"),
            ("enabled", "启用"),
            ("interval_s", "间隔（秒）"),
            ("run_speedtest", "运行测速（消耗流量）"),
            ("speedtest_running", "测速中…"),
            ("latency", "延迟"),
            ("jitter", "抖动"),
            ("download", "下载"),
            ("upload", "上传"),
            ("task_manager", "任务管理器"),
            ("restart_explorer", "重启资源管理器…"),
            ("clean_temp", "清理临时文件…"),
            ("prevent_sleep", "禁止休眠/关屏"),
            ("display_off", "关闭显示器"),
            ("schedule_shutdown", "定时关机…"),
            ("cancel_shutdown", "取消关机"),
            ("open_github", "打开 GitHub"),
            ("hide_tray", "隐藏到托盘"),
            ("hide_tray_icon", "隐藏托盘图标"),
            ("hotkey_toggle", "全局快捷键显示/隐藏"),
            (
                "hotkey_hint",
                "如 Ctrl+Alt+M，失焦后生效；被其他程序占用时会在状态栏提示",
            ),
            ("hotkey_active", "全局快捷键已启用"),
            ("hotkey_invalid", "全局快捷键无效"),
            ("about_line", "MIT 许可 · 默认普通用户权限"),
            ("panel_width", "面板宽度"),
            ("animation", "动画平滑"),
            ("clamp_screen", "限制在屏幕内"),
            ("taskbar_single", "任务栏单行"),
            ("taskbar_offset", "任务栏偏移"),
            (
                "taskbar_offset_hint",
                "任务栏模式下距屏幕底部的距离：0 贴屏幕底部（与任务栏重叠），设为任务栏高度可贴在其上方。",
            ),
            ("horizontal_single", "横条单行"),
            ("memory_percent", "内存按百分比显示"),
            ("ignore_smb", "忽略 SMB 流量（参考）"),
            ("fps_presentmon", "FPS（PresentMon）"),
            ("auto_update", "自动检查更新"),
            ("presentmon_path", "PresentMon.exe 路径"),
            ("sensor_bridge", "传感器桥 JSON"),
            ("preferred_network", "首选网卡"),
            ("preferred_disk", "首选磁盘"),
            ("preferred_gpu", "首选 GPU"),
            ("web_enabled", "启用（只读 API）"),
            ("bind", "绑定"),
            ("port", "端口"),
            (
                "web_note",
                "默认绑定 127.0.0.1。绑定 0.0.0.0 会把指标暴露到局域网，仍需 token。",
            ),
            ("web_start", "启动/重启网页服务"),
            ("web_stop", "停止网页服务"),
            ("web_open", "打开网页监控"),
            ("web_stopped", "网页服务已停止"),
            ("thresholds_alerts", "阈值与告警"),
            ("temp_alert", "高温告警"),
            ("load_warn_crit", "负载 警告/严重"),
            ("temp_warn_crit", "温度 警告/严重"),
            ("disk_warn_crit", "磁盘速率 警告/严重"),
            ("net_down_warn_crit", "下载速率 警告/严重"),
            ("net_up_warn_crit", "上传速率 警告/严重"),
            ("for_duration", "持续"),
            ("rule_cooldown", "冷却"),
            ("rule_add", "添加告警规则"),
            ("rule_new_name", "新告警规则"),
            ("metrics_config", "监控项（可见性、别名、单位、排序）"),
            ("group_aliases", "进程别名"),
            (
                "group_aliases_hint",
                "给进程起一个显示名（如 chrome → 浏览器），进程列表与搜索按别名显示；匹配不区分大小写，可省略 .exe。",
            ),
            ("alias_process_name", "进程名"),
            ("alias_display_name", "显示名"),
            ("alias_add", "添加"),
            ("visible_panel", "面板"),
            ("visible_taskbar", "任务栏"),
            ("theme_editor", "主题编辑器"),
            ("theme_name", "名称"),
            ("color_background", "背景"),
            ("color_panel", "面板"),
            ("color_text", "文字"),
            ("color_muted", "次要文字"),
            ("color_accent", "强调"),
            ("color_safe", "正常"),
            ("color_warn", "警告"),
            ("color_crit", "严重"),
            ("color_bar", "进度条底"),
            ("corner_radius", "圆角"),
            ("row_height", "行高"),
            ("font_size", "字号"),
            ("save_theme", "保存主题 JSON"),
            ("click_through_hint", "鼠标穿透（用托盘/设置恢复）"),
            ("clean_memory_menu", "清理内存…"),
            ("confirm_end_process", "结束进程？"),
            ("confirm_end_process_tree", "结束进程树？"),
            ("confirm_restart_explorer", "重启资源管理器？"),
            ("confirm_clean_temp", "清理临时文件？"),
            ("confirm_shutdown", "定时关机？"),
            ("confirm_clean_memory", "清理内存？"),
            ("uptime", "已运行"),
            ("collecting", "采集中…"),
            ("started_minimized", "已最小化启动"),
            ("settings_saved", "设置已保存"),
            ("save_failed", "保存失败"),
            ("group_cpu", "处理器"),
            ("group_gpu", "显卡"),
            ("group_mem", "内存"),
            ("group_disk", "磁盘"),
            ("group_net", "网络"),
            ("group_battery", "电池"),
            ("group_fps", "帧率"),
            ("group_mobo", "主板"),
            ("group_case", "机箱"),
            ("group_plugins", "插件"),
            ("group_sys", "系统"),
            ("metric.cpu.load", "CPU 使用率"),
            ("metric.cpu.temp", "CPU 温度"),
            ("metric.cpu.clock", "CPU 频率"),
            ("metric.cpu.power", "CPU 功耗"),
            ("metric.cpu.fan", "CPU 风扇"),
            ("metric.cpu.pump", "水泵"),
            ("metric.gpu.load", "GPU 使用率"),
            ("metric.gpu.temp", "GPU 温度"),
            ("metric.gpu.vram", "显存"),
            ("metric.gpu.clock", "GPU 频率"),
            ("metric.gpu.power", "GPU 功耗"),
            ("metric.gpu.fan", "GPU 风扇"),
            ("metric.mem.load", "内存"),
            ("metric.mem.committed", "已提交内存"),
            ("metric.sys.processes", "进程数"),
            ("metric.sys.threads", "线程数"),
            ("metric.sys.handles", "句柄数"),
            ("metric.disk.read", "磁盘读取"),
            ("metric.disk.write", "磁盘写入"),
            ("metric.disk.temp", "磁盘温度"),
            ("metric.disk.activity", "磁盘活动率"),
            ("metric.disk.queue", "磁盘队列长度"),
            ("metric.net.down", "下载"),
            ("metric.net.up", "上传"),
            ("metric.battery.percent", "电池"),
            ("metric.battery.power", "电池功耗"),
            ("metric.battery.health", "电池健康度"),
            ("metric.battery.cycles", "电池循环次数"),
            ("metric.battery.voltage", "电池电压"),
            ("metric.battery.current", "电池电流"),
            ("battery_health", "健康度"),
            ("battery_cycles", "循环"),
            ("metric.fps", "帧率"),
            ("metric.mobo.temp", "主板温度"),
            ("metric.case.fan", "机箱风扇"),
        ]),
        "zh-tw" => map(&[
            ("dashboard", "儀表板"),
            ("panel", "直式"),
            ("horizontal", "橫條"),
            ("taskbar", "工作列"),
            ("taskbar_offset", "工作列偏移"),
            (
                "taskbar_offset_hint",
                "工作列模式下距螢幕底部的距離：0 貼螢幕底部（與工作列重疊），設為工作列高度可貼在其上方。",
            ),
            ("rule_cooldown", "冷卻"),
            ("rule_add", "新增告警規則"),
            ("rule_new_name", "新告警規則"),
            ("settings", "設定"),
            ("processes", "處理程序"),
            ("history", "歷史"),
            ("plugins", "外掛"),
            ("tools", "工具箱"),
            ("sensors", "感測器"),
            ("events", "事件"),
            ("speedtest", "網路測速"),
            ("memory_clean", "記憶體清理"),
            ("unavailable", "不可用"),
            ("confirm", "確認"),
            ("cancel", "取消"),
            ("save", "儲存"),
            ("apply", "套用"),
            ("language", "語言"),
            ("theme", "主題"),
            ("refresh", "重新整理間隔"),
            ("hidden_refresh", "隱藏時採集間隔"),
            (
                "hidden_refresh_hint",
                "視窗隱藏到系統匣或最小化時按此間隔採集以降低佔用（不快於重新整理間隔）；重新顯示時立即採集。開啟網頁監控時不降頻。",
            ),
            ("opacity", "透明度"),
            ("scale", "介面縮放"),
            ("always_on_top", "置頂"),
            ("click_through", "滑鼠穿透"),
            ("auto_hide", "靠邊自動隱藏"),
            ("auto_start", "開機自啟"),
            ("web_server", "網頁監控"),
            ("update_check", "檢查更新"),
            ("about", "關於"),
            ("exit", "結束"),
            ("show", "顯示"),
            ("hide", "隱藏"),
            ("search", "搜尋"),
            ("kill_process", "結束處理程序"),
            ("kill_process_tree", "結束處理程序樹"),
            ("copy_pid", "複製 PID"),
            ("copy_path", "複製路徑"),
            ("copy_command_line", "複製命令列"),
            ("open_file_location", "開啟檔案位置"),
            ("set_priority", "設定優先順序"),
            ("priority_idle", "低"),
            ("priority_below_normal", "低於正常"),
            ("priority_normal", "正常"),
            ("priority_above_normal", "高於正常"),
            ("priority_high", "高"),
            ("priority_realtime", "即時（目前）"),
            ("set_affinity", "設定親和性"),
            ("affinity_all_cores", "全部核心"),
            ("affinity_unavailable", "親和性無法取得"),
            ("copied", "已複製"),
            ("export_csv", "匯出 CSV"),
            ("replay", "回放"),
            ("traffic", "流量統計"),
        ]),
        "ja" => map(&[
            ("dashboard", "ダッシュボード"),
            ("settings", "設定"),
            ("processes", "プロセス"),
            ("history", "履歴"),
            ("plugins", "プラグイン"),
            ("tools", "ツール"),
            ("sensors", "センサー"),
            ("events", "イベント"),
            ("unavailable", "利用不可"),
            ("confirm", "確認"),
            ("cancel", "キャンセル"),
            ("save", "保存"),
            ("language", "言語"),
            ("theme", "テーマ"),
            ("exit", "終了"),
            ("search", "検索"),
        ]),
        "ko" => map(&[
            ("dashboard", "대시보드"),
            ("settings", "설정"),
            ("processes", "프로세스"),
            ("history", "기록"),
            ("plugins", "플러그인"),
            ("tools", "도구"),
            ("sensors", "센서"),
            ("events", "이벤트"),
            ("unavailable", "사용 불가"),
            ("confirm", "확인"),
            ("cancel", "취소"),
            ("save", "저장"),
            ("language", "언어"),
            ("theme", "테마"),
            ("exit", "종료"),
            ("search", "검색"),
        ]),
        "de" => map(&[
            ("dashboard", "Übersicht"),
            ("settings", "Einstellungen"),
            ("processes", "Prozesse"),
            ("history", "Verlauf"),
            ("plugins", "Plugins"),
            ("tools", "Werkzeuge"),
            ("sensors", "Sensoren"),
            ("events", "Ereignisse"),
            ("unavailable", "Nicht verfügbar"),
            ("confirm", "Bestätigen"),
            ("cancel", "Abbrechen"),
            ("save", "Speichern"),
            ("language", "Sprache"),
            ("theme", "Design"),
            ("exit", "Beenden"),
            ("search", "Suchen"),
        ]),
        "fr" => map(&[
            ("dashboard", "Tableau de bord"),
            ("settings", "Paramètres"),
            ("processes", "Processus"),
            ("history", "Historique"),
            ("plugins", "Plugins"),
            ("tools", "Outils"),
            ("sensors", "Capteurs"),
            ("events", "Événements"),
            ("unavailable", "Indisponible"),
            ("confirm", "Confirmer"),
            ("cancel", "Annuler"),
            ("save", "Enregistrer"),
            ("language", "Langue"),
            ("theme", "Thème"),
            ("exit", "Quitter"),
            ("search", "Rechercher"),
        ]),
        "es" => map(&[
            ("dashboard", "Panel"),
            ("settings", "Configuración"),
            ("processes", "Procesos"),
            ("history", "Historial"),
            ("plugins", "Complementos"),
            ("tools", "Herramientas"),
            ("sensors", "Sensores"),
            ("events", "Eventos"),
            ("unavailable", "No disponible"),
            ("confirm", "Confirmar"),
            ("cancel", "Cancelar"),
            ("save", "Guardar"),
            ("language", "Idioma"),
            ("theme", "Tema"),
            ("exit", "Salir"),
            ("search", "Buscar"),
        ]),
        "ru" => map(&[
            ("dashboard", "Панель"),
            ("settings", "Настройки"),
            ("processes", "Процессы"),
            ("history", "История"),
            ("plugins", "Плагины"),
            ("tools", "Инструменты"),
            ("sensors", "Датчики"),
            ("events", "События"),
            ("unavailable", "Недоступно"),
            ("confirm", "Подтвердить"),
            ("cancel", "Отмена"),
            ("save", "Сохранить"),
            ("language", "Язык"),
            ("theme", "Тема"),
            ("exit", "Выход"),
            ("search", "Поиск"),
        ]),
        _ => map(&[
            ("dashboard", "Dashboard"),
            ("panel", "Panel"),
            ("horizontal", "Horizontal"),
            ("taskbar", "Taskbar"),
            ("settings", "Settings"),
            ("processes", "Processes"),
            ("history", "History"),
            ("plugins", "Plugins"),
            ("tools", "Toolbox"),
            ("sensors", "Sensors"),
            ("events", "Events"),
            ("speedtest", "Speed Test"),
            ("memory_clean", "Memory Clean"),
            ("unavailable", "Unavailable"),
            ("confirm", "Confirm"),
            ("cancel", "Cancel"),
            ("save", "Save"),
            ("apply", "Apply"),
            ("language", "Language"),
            ("theme", "Theme"),
            ("refresh", "Refresh interval"),
            ("hidden_refresh", "Hidden collection interval"),
            (
                "hidden_refresh_hint",
                "While hidden to tray or minimized, collect at this interval to save CPU (never faster than the refresh interval); showing the window collects immediately. No throttling while the web monitor is enabled.",
            ),
            ("opacity", "Opacity"),
            ("scale", "UI scale"),
            ("always_on_top", "Always on top"),
            ("click_through", "Click through"),
            ("auto_hide", "Auto-hide at edge"),
            ("auto_start", "Start with Windows"),
            ("web_server", "Web monitor"),
            ("update_check", "Check for updates"),
            ("about", "About"),
            ("exit", "Exit"),
            ("show", "Show"),
            ("hide", "Hide"),
            ("search", "Search"),
            ("kill_process", "End process"),
            ("kill_process_tree", "End process tree"),
            ("copy_pid", "Copy PID"),
            ("copy_path", "Copy path"),
            ("copy_command_line", "Copy command line"),
            ("open_file_location", "Open file location"),
            ("set_priority", "Set priority"),
            ("priority_idle", "Idle"),
            ("priority_below_normal", "Below normal"),
            ("priority_normal", "Normal"),
            ("priority_above_normal", "Above normal"),
            ("priority_high", "High"),
            ("priority_realtime", "Realtime (current)"),
            ("set_affinity", "Set affinity"),
            ("affinity_all_cores", "All cores"),
            ("affinity_unavailable", "Affinity unavailable"),
            ("copied", "Copied"),
            ("export_csv", "Export CSV"),
            ("replay", "Replay"),
            ("traffic", "Traffic"),
            ("per_core", "Per-core CPU"),
            ("disks", "Disks"),
            ("networks", "Networks"),
            ("traffic_today", "Traffic today"),
            ("traffic_session", "session"),
            ("live", "Live"),
            ("samples_retention", "samples · 7-day retention"),
            ("no_events", "No anomaly events yet."),
            (
                "sensor_note",
                "Unknown values stay unavailable; source and confidence are shown instead of fabricated zeroes.",
            ),
            ("col_name", "Name"),
            ("col_runtime", "Runtime"),
            ("col_sensor", "Sensor"),
            ("col_value", "Value"),
            ("col_category", "Category"),
            ("col_source", "Source"),
            ("col_confidence", "Confidence"),
            ("col_max_critical", "Max/Critical"),
            (
                "plugins_note",
                "Declarative JSON plugins only. Private-network URLs, oversized responses and long requests are blocked. Password/secret inputs are masked and session-only (not written to settings.json).",
            ),
            ("plugin_invalid", "Invalid plugin file, not loaded"),
            ("enabled", "Enabled"),
            ("interval_s", "interval s"),
            ("run_speedtest", "Run speed test (uses data)"),
            ("speedtest_running", "speed test running…"),
            ("latency", "Latency"),
            ("jitter", "jitter"),
            ("download", "download"),
            ("upload", "upload"),
            ("task_manager", "Task Manager"),
            ("restart_explorer", "Restart Explorer…"),
            ("clean_temp", "Clean Temp…"),
            ("prevent_sleep", "Prevent sleep/display off"),
            ("display_off", "Turn off display"),
            ("schedule_shutdown", "Schedule shutdown…"),
            ("cancel_shutdown", "Cancel shutdown"),
            ("open_github", "Open GitHub"),
            ("hide_tray", "Hide to tray"),
            ("hide_tray_icon", "Hide tray icon"),
            ("hotkey_toggle", "Global hotkey show/hide"),
            (
                "hotkey_hint",
                "e.g. Ctrl+Alt+M; applies on focus loss, conflicts are reported in the status line",
            ),
            ("hotkey_active", "Global hotkey active"),
            ("hotkey_invalid", "Invalid global hotkey"),
            (
                "about_line",
                "MIT License · ordinary-user permissions by default",
            ),
            ("panel_width", "Panel width"),
            ("animation", "Animation smoothing"),
            ("clamp_screen", "Clamp to screen"),
            ("taskbar_single", "Taskbar single line"),
            ("taskbar_offset", "Taskbar offset"),
            (
                "taskbar_offset_hint",
                "Distance from the screen bottom in taskbar mode: 0 sits at the very bottom (over the taskbar); set it to the taskbar height to sit just above it.",
            ),
            ("horizontal_single", "Horizontal single line"),
            ("memory_percent", "Memory as percent"),
            ("ignore_smb", "Ignore SMB traffic (advisory)"),
            ("fps_presentmon", "FPS via PresentMon"),
            ("auto_update", "Auto-check updates"),
            ("presentmon_path", "PresentMon.exe path"),
            ("sensor_bridge", "Sensor bridge JSON"),
            ("preferred_network", "Preferred network"),
            ("preferred_disk", "Preferred disk"),
            ("preferred_gpu", "Preferred GPU"),
            ("web_enabled", "Enabled (read-only API)"),
            ("bind", "Bind"),
            ("port", "Port"),
            (
                "web_note",
                "Default bind is 127.0.0.1. Binding 0.0.0.0 exposes metrics to your LAN; token is still required.",
            ),
            ("web_start", "Start/restart web"),
            ("web_stop", "Stop web"),
            ("web_open", "Open web monitor"),
            ("web_stopped", "web server stopped"),
            ("thresholds_alerts", "Thresholds & alerts"),
            ("temp_alert", "High-temperature alert"),
            ("load_warn_crit", "Load warn/crit"),
            ("temp_warn_crit", "Temp warn/crit"),
            ("disk_warn_crit", "Disk rate warn/crit"),
            ("net_down_warn_crit", "Download rate warn/crit"),
            ("net_up_warn_crit", "Upload rate warn/crit"),
            ("for_duration", "for"),
            ("rule_cooldown", "cooldown"),
            ("rule_add", "Add alert rule"),
            ("rule_new_name", "New alert rule"),
            ("metrics_config", "Metrics (visibility, alias, unit, order)"),
            ("group_aliases", "Process aliases"),
            (
                "group_aliases_hint",
                "Give a process a display name (e.g. chrome -> Browser); the process list and search use it. Matching ignores case and an optional .exe.",
            ),
            ("alias_process_name", "Process name"),
            ("alias_display_name", "Display name"),
            ("alias_add", "Add"),
            ("visible_panel", "panel"),
            ("visible_taskbar", "taskbar"),
            ("theme_editor", "Theme editor"),
            ("theme_name", "Name"),
            ("color_background", "Background"),
            ("color_panel", "Panel"),
            ("color_text", "Text"),
            ("color_muted", "Muted"),
            ("color_accent", "Accent"),
            ("color_safe", "Safe"),
            ("color_warn", "Warn"),
            ("color_crit", "Crit"),
            ("color_bar", "Bar"),
            ("corner_radius", "Corner radius"),
            ("row_height", "Row height"),
            ("font_size", "Font size"),
            ("save_theme", "Save theme JSON"),
            (
                "click_through_hint",
                "Click through (use tray/settings to undo)",
            ),
            ("clean_memory_menu", "Clean memory…"),
            ("confirm_end_process", "End process?"),
            ("confirm_end_process_tree", "End process tree?"),
            ("confirm_restart_explorer", "Restart Explorer?"),
            ("confirm_clean_temp", "Clean Temp?"),
            ("confirm_shutdown", "Schedule shutdown?"),
            ("confirm_clean_memory", "Clean memory?"),
            ("uptime", "up"),
            ("collecting", "collecting…"),
            ("started_minimized", "started minimized"),
            ("settings_saved", "settings saved"),
            ("save_failed", "save failed"),
            ("group_cpu", "CPU"),
            ("group_gpu", "GPU"),
            ("group_mem", "MEMORY"),
            ("group_disk", "DISK"),
            ("group_net", "NETWORK"),
            ("group_battery", "BATTERY"),
            ("group_fps", "FPS"),
            ("group_mobo", "MOTHERBOARD"),
            ("group_case", "CASE"),
            ("group_plugins", "PLUGINS"),
            ("group_sys", "SYSTEM"),
            ("metric.cpu.load", "CPU Load"),
            ("metric.cpu.temp", "CPU Temperature"),
            ("metric.cpu.clock", "CPU Clock"),
            ("metric.cpu.power", "CPU Power"),
            ("metric.cpu.fan", "CPU Fan"),
            ("metric.cpu.pump", "Pump"),
            ("metric.gpu.load", "GPU Load"),
            ("metric.gpu.temp", "GPU Temperature"),
            ("metric.gpu.vram", "VRAM"),
            ("metric.gpu.clock", "GPU Clock"),
            ("metric.gpu.power", "GPU Power"),
            ("metric.gpu.fan", "GPU Fan"),
            ("metric.mem.load", "Memory"),
            ("metric.mem.committed", "Committed Memory"),
            ("metric.sys.processes", "Processes"),
            ("metric.sys.threads", "Threads"),
            ("metric.sys.handles", "Handles"),
            ("metric.disk.read", "Disk Read"),
            ("metric.disk.write", "Disk Write"),
            ("metric.disk.temp", "Disk Temperature"),
            ("metric.disk.activity", "Disk Activity"),
            ("metric.disk.queue", "Disk Queue Length"),
            ("metric.net.down", "Download"),
            ("metric.net.up", "Upload"),
            ("metric.battery.percent", "Battery"),
            ("metric.battery.power", "Battery Power"),
            ("metric.battery.health", "Battery Health"),
            ("metric.battery.cycles", "Battery Cycles"),
            ("metric.battery.voltage", "Battery Voltage"),
            ("metric.battery.current", "Battery Current"),
            ("battery_health", "Health"),
            ("battery_cycles", "Cycles"),
            ("metric.fps", "FPS"),
            ("metric.mobo.temp", "Motherboard"),
            ("metric.case.fan", "Case Fan"),
        ]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("rm-i18n-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn language_codes_normalize_to_a_pack() {
        for (input, want) in [
            ("zh", "zh"),
            ("ZH", "zh"),
            (" zh ", "zh"),
            ("zh-CN", "zh"),
            ("zh_Hans", "zh"),
            ("zh-TW", "zh-tw"),
            ("zh-HK", "zh-tw"),
            ("en_US", "en"),
            ("ja-JP", "ja"),
            ("pt-br", "pt-br"),
            ("", "zh"),
            ("../en", "zh"),
            ("a/b", "zh"),
        ] {
            assert_eq!(normalize_language(input), want, "{input:?}");
        }
    }

    #[test]
    fn malformed_pack_entries_degrade_individually() {
        let dir = pack_dir("malformed");
        // One number, one null, one blank and one overflow
        // number (1e999, which used to fail the Value parse and
        // drop the whole pack) among real entries:
        // the whole file used to fail to parse, dropping every
        // custom translation with it.
        std::fs::write(
            dir.join("zh.json"),
            r#"{"settings.title":"我的设置","dashboard":42,"panel":null,"history":"  ","opacity":1e999}"#,
        )
        .unwrap();
        let i18n = I18n::load("ZH", &dir);
        assert_eq!(i18n.language, "zh");
        // Dotted key resolves through its derived alias too.
        assert_eq!(i18n.t("settings"), "我的设置");
        // Malformed/blank entries keep the builtin text.
        assert_eq!(i18n.t("dashboard"), "仪表盘");
        assert_eq!(i18n.t("history"), "历史");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn english_pack_is_the_fallback_for_other_languages() {
        let dir = pack_dir("fallback");
        std::fs::write(
            dir.join("en.json"),
            r#"{"only.in.english":"Custom fallback","settings.opacity":"My Opacity"}"#,
        )
        .unwrap();
        let i18n = I18n::load("ja", &dir);
        assert_eq!(i18n.t("only.in.english"), "Custom fallback");
        // Alias derivation applies to the fallback pack as well
        // (the ja builtin has no "opacity" entry of its own).
        assert_eq!(i18n.t("opacity"), "My Opacity");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
