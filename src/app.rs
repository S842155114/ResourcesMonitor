use crate::anomaly::AnomalyEngine;
use crate::collector::Collector;
use crate::config::{DisplayMode, Settings, app_dirs};
use crate::history::HistoryStore;
use crate::hotkey::{self, HotkeyEvent};
use crate::i18n::{I18n, LANGUAGES};
use crate::model::Snapshot;
use crate::platform;
use crate::plugins::PluginEngine;
use crate::speedtest::{self, SpeedResult};
use crate::theme::{Theme, color_to_hex, parse_color};
use crate::util::{format_bytes, format_duration, format_rate, opt_f32};
use crate::web::{Shared, SharedState, WebServer};
use eframe::egui::{self, Color32, RichText, Stroke, Vec2, ViewportCommand, WindowLevel};
use std::collections::HashMap;
use std::path::PathBuf;
#[cfg(windows)]
use std::sync::atomic::AtomicIsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Dashboard,
    Processes,
    History,
    Sensors,
    Plugins,
    Events,
    Tools,
    Settings,
}
#[derive(Clone)]
enum ConfirmAction {
    KillProcess(u32, u64, String),
    RestartExplorer,
    CleanTemp,
    Shutdown(u64),
    CleanMemory,
}

pub struct ResourcesApp {
    settings: Settings,
    settings_path: PathBuf,
    config_dir: PathBuf,
    data_dir: PathBuf,
    themes: Vec<Theme>,
    theme: Theme,
    i18n: I18n,
    snapshot: Snapshot,
    snapshot_rx: mpsc::Receiver<Snapshot>,
    command_tx: mpsc::Sender<CollectorCommand>,
    message_rx: mpsc::Receiver<String>,
    shared_settings: Arc<Mutex<Settings>>,
    history: HistoryStore,
    anomaly: AnomalyEngine,
    page: Page,
    status: String,
    process_search: String,
    process_sort: String,
    sensor_search: String,
    confirm: Option<ConfirmAction>,
    prevent_sleep: bool,
    web: Option<WebServer>,
    shared_web: Shared,
    speed_rx: Option<mpsc::Receiver<SpeedResult>>,
    speed_result: Option<SpeedResult>,
    update_rx: Option<mpsc::Receiver<String>>,
    smoothed: HashMap<String, f64>,
    collapsed: bool,
    last_window_save: Instant,
    replay_index: Option<usize>,
    shutdown_minutes: u64,
    #[cfg(windows)]
    tray: Option<tray_icon::TrayIcon>,
    window_visible: bool,
    /// UI-observed minimized/occluded state (egui viewport info); combined
    /// with `window_visible` into `shared_window_visible` for the
    /// collector thread, which throttles collection while invisible.
    window_minimized: bool,
    window_occluded: bool,
    shared_window_visible: Arc<AtomicBool>,
    /// Native window handle captured on the first frame (Windows only), so
    /// the collector can ask the OS directly — egui runs no UI pass while
    /// minimized, so UI state alone would miss that transition.
    #[cfg(windows)]
    window_hwnd: Arc<AtomicIsize>,
    /// (enabled, combination) waiting to be (re)registered; set on save so
    /// half-typed combinations in the settings field are not applied.
    hotkey_pending: Option<(bool, String)>,
    hotkey_applied: Option<(bool, String)>,
    hotkey_rx: Option<mpsc::Receiver<HotkeyEvent>>,
    #[cfg(windows)]
    hotkey_handle: Option<hotkey::HotkeyHandle>,
}
enum CollectorCommand {
    Kill(u32, u64),
}

/// Window visibility as seen by the collector thread: on Windows the OS
/// answer for the captured handle wins (it also covers minimize, which
/// the UI cannot observe while egui runs no pass); otherwise the
/// UI-tracked flag.
fn collector_window_visible(shared: &AtomicBool, #[cfg(windows)] hwnd: &AtomicIsize) -> bool {
    #[cfg(windows)]
    if let Some(visible) = platform::window_is_visible(hwnd.load(Ordering::Relaxed)) {
        return visible;
    }
    shared.load(Ordering::Relaxed)
}

impl ResourcesApp {
    pub fn new(minimized: bool) -> Self {
        let (config_dir, data_dir) = app_dirs();
        let settings_path = config_dir.join("settings.json");
        let mut settings = Settings::load(&settings_path);
        let asset_dirs = asset_dirs(&config_dir);
        let mut themes = Vec::new();
        for dir in &asset_dirs {
            for theme in Theme::load_dir(&dir.join("themes")) {
                if let Some(existing) = themes
                    .iter_mut()
                    .find(|t: &&mut Theme| t.name == theme.name)
                {
                    *existing = theme;
                } else {
                    themes.push(theme);
                }
            }
        }
        if themes.is_empty() {
            themes = Theme::builtins();
        }
        let theme = themes
            .iter()
            .find(|t| t.name == settings.theme)
            .cloned()
            .unwrap_or_else(|| themes[0].clone());
        let lang_dir = asset_dirs
            .iter()
            .map(|d| d.join("lang"))
            .find(|d| d.exists())
            .unwrap_or_else(|| config_dir.join("lang"));
        let i18n = I18n::load(&settings.language, &lang_dir);
        let shared_settings = Arc::new(Mutex::new(settings.clone()));
        let (snapshot_tx, snapshot_rx) = mpsc::channel();
        let (command_tx, command_rx) = mpsc::channel::<CollectorCommand>();
        let (message_tx, message_rx) = mpsc::channel::<String>();
        let thread_settings = shared_settings.clone();
        let shared_window_visible = Arc::new(AtomicBool::new(!minimized));
        let thread_window_visible = shared_window_visible.clone();
        #[cfg(windows)]
        let window_hwnd = Arc::new(AtomicIsize::new(0));
        #[cfg(windows)]
        let thread_window_hwnd = window_hwnd.clone();
        let plugin_dirs: Vec<PathBuf> = asset_dirs.iter().map(|d| d.join("plugins")).collect();
        std::thread::spawn(move || {
            let mut collector = Collector::new();
            let plugin_refs: Vec<&std::path::Path> =
                plugin_dirs.iter().map(|p| p.as_path()).collect();
            let mut plugins = PluginEngine::load(&plugin_refs);
            // Commands received while sleeping between collections; handled
            // at the top of the next iteration so a queued kill is never
            // delayed by the (possibly throttled) sleep.
            let mut pending: Vec<CollectorCommand> = Vec::new();
            'collect: loop {
                while let Ok(command) = command_rx.try_recv() {
                    pending.push(command);
                }
                for command in pending.drain(..) {
                    match command {
                        CollectorCommand::Kill(pid, start) => {
                            let result = collector
                                .kill_process(pid, start)
                                .map(|_| format!("Ended process {pid}"))
                                .unwrap_or_else(|e| e);
                            let _ = message_tx.send(result);
                        }
                    }
                }
                let current = thread_settings
                    .lock()
                    .map(|s| s.clone())
                    .unwrap_or_default();
                let mut snapshot = collector.collect(&current);
                snapshot.plugin_metrics = plugins.poll(
                    &current.plugin_enabled,
                    &current.plugin_inputs,
                    &current.plugin_intervals,
                );
                for (id, result) in &plugins.results {
                    if let Some(error) = &result.error {
                        snapshot.warnings.push(format!("plugin {id}: {error}"));
                    }
                }
                if snapshot_tx.send(snapshot).is_err() {
                    break;
                }
                // Interruptible sleep: re-check visibility/settings in
                // short chunks so hiding throttles collection promptly,
                // showing the window collects fresh data immediately
                // instead of waiting out the hidden interval, and queued
                // commands are handled without delay.
                let sleep_started = Instant::now();
                let mut was_visible = collector_window_visible(
                    &thread_window_visible,
                    #[cfg(windows)]
                    &thread_window_hwnd,
                );
                loop {
                    match command_rx.try_recv() {
                        Ok(command) => {
                            pending.push(command);
                            break;
                        }
                        Err(mpsc::TryRecvError::Disconnected) => break 'collect,
                        Err(mpsc::TryRecvError::Empty) => {}
                    }
                    let visible = collector_window_visible(
                        &thread_window_visible,
                        #[cfg(windows)]
                        &thread_window_hwnd,
                    );
                    if visible && !was_visible {
                        break;
                    }
                    was_visible = visible;
                    let interval = thread_settings
                        .lock()
                        .map(|s| s.effective_refresh_ms(visible))
                        .unwrap_or(current.refresh_ms);
                    let elapsed = sleep_started.elapsed();
                    if elapsed >= Duration::from_millis(interval) {
                        break;
                    }
                    std::thread::sleep(
                        (Duration::from_millis(interval) - elapsed).min(Duration::from_millis(100)),
                    );
                }
            }
        });
        let shared_web: Shared = Arc::new(Mutex::new(SharedState::default()));
        let initial_status = if minimized {
            i18n.t("started_minimized").to_string()
        } else {
            i18n.t("collecting").to_string()
        };
        let mut app = Self {
            settings: settings.clone(),
            settings_path,
            config_dir: config_dir.clone(),
            data_dir: data_dir.clone(),
            themes,
            theme,
            i18n,
            snapshot: Snapshot::default(),
            snapshot_rx,
            command_tx,
            message_rx,
            shared_settings,
            history: HistoryStore::load(&data_dir),
            anomaly: AnomalyEngine::default(),
            page: Page::Dashboard,
            status: initial_status,
            process_search: String::new(),
            process_sort: "cpu".into(),
            sensor_search: String::new(),
            confirm: None,
            prevent_sleep: false,
            web: None,
            shared_web,
            speed_rx: None,
            speed_result: None,
            update_rx: None,
            smoothed: HashMap::new(),
            collapsed: false,
            last_window_save: Instant::now(),
            replay_index: None,
            shutdown_minutes: 30,
            #[cfg(windows)]
            tray: None,
            window_visible: !minimized,
            window_minimized: false,
            window_occluded: false,
            shared_window_visible,
            #[cfg(windows)]
            window_hwnd,
            hotkey_pending: Some((settings.hotkey_enabled, settings.hotkey.clone())),
            hotkey_applied: None,
            hotkey_rx: None,
            #[cfg(windows)]
            hotkey_handle: None,
        };
        if settings.web_enabled {
            app.start_web();
        }
        if settings.auto_check_update {
            app.check_update();
        }
        #[cfg(windows)]
        {
            if !settings.hide_tray_icon {
                app.tray = create_tray(&app.i18n);
            }
        }
        let _ = &mut settings;
        app
    }
    fn save_settings(&mut self) {
        self.settings.normalize();
        self.hotkey_pending = Some((self.settings.hotkey_enabled, self.settings.hotkey.clone()));
        if let Ok(mut shared) = self.shared_settings.lock() {
            *shared = self.settings.clone();
        }
        match self.settings.save(&self.settings_path) {
            Ok(()) => self.status = self.i18n.t("settings_saved").into(),
            Err(e) => self.status = format!("{}: {e}", self.i18n.t("save_failed")),
        }
        self.theme = self
            .themes
            .iter()
            .find(|t| t.name == self.settings.theme)
            .cloned()
            .unwrap_or_else(|| self.theme.clone());
        let lang_dir = asset_dirs(&self.config_dir)
            .into_iter()
            .map(|d| d.join("lang"))
            .find(|d| d.exists())
            .unwrap_or_else(|| self.config_dir.join("lang"));
        self.i18n = I18n::load(&self.settings.language, &lang_dir);
    }
    fn start_web(&mut self) {
        let token = self.settings.ensure_web_token();
        match WebServer::start(
            &self.settings.web_bind,
            self.settings.web_port,
            token,
            self.shared_web.clone(),
        ) {
            Ok(server) => {
                self.status = format!("web monitor: {}", server.address);
                self.web = Some(server);
            }
            Err(e) => self.status = format!("web server failed: {e}"),
        }
    }
    fn check_update(&mut self) {
        let (tx, rx) = mpsc::channel();
        self.update_rx = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(
                platform::check_update(env!("CARGO_PKG_VERSION"))
                    .unwrap_or_else(|e| format!("update check failed: {e}")),
            );
        });
    }
    fn poll(&mut self, ctx: &egui::Context) {
        // Track minimize/occlusion for collection throttling. On Windows
        // the collector also asks the OS directly, since egui may run no
        // pass at all while minimized; this covers other platforms.
        let viewport = ctx.input(|i| i.viewport().clone());
        if let Some(minimized) = viewport.minimized {
            self.window_minimized = minimized;
        }
        if let Some(occluded) = viewport.occluded {
            self.window_occluded = occluded;
        }
        self.sync_shared_visibility();
        while let Ok(snapshot) = self.snapshot_rx.try_recv() {
            self.history.record(&snapshot);
            let events = self.anomaly.evaluate(
                &snapshot,
                &self.settings.alert_rules,
                self.settings.alert_temp_threshold,
                self.settings.alert_temp_enabled,
            );
            if let Some(event) = events.last() {
                self.status = format!("{}: {}", event.title, event.detail);
            }
            self.snapshot = snapshot;
            if let Ok(mut shared) = self.shared_web.lock() {
                shared.snapshot = Some(self.snapshot.clone());
                shared.history = self.history.state.history.clone();
            }
        }
        while let Ok(message) = self.message_rx.try_recv() {
            self.status = message;
        }
        if let Some(rx) = &self.speed_rx
            && let Ok(result) = rx.try_recv()
        {
            self.status = result.message.clone();
            self.speed_result = Some(result);
            self.speed_rx = None;
        }
        if let Some(rx) = &self.update_rx
            && let Ok(message) = rx.try_recv()
        {
            self.status = message;
            self.update_rx = None;
        }
        #[cfg(windows)]
        self.poll_tray(ctx);
        self.sync_hotkey(ctx);
        self.poll_hotkey(ctx);
        ctx.request_repaint_after(Duration::from_millis(200));
    }
    fn set_visible(&mut self, ctx: &egui::Context, visible: bool) {
        self.window_visible = visible;
        if visible {
            self.window_minimized = false;
        }
        self.sync_shared_visibility();
        ctx.send_viewport_cmd(ViewportCommand::Visible(visible));
        if visible {
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
    }
    fn sync_shared_visibility(&self) {
        self.shared_window_visible.store(
            self.window_visible && !self.window_minimized && !self.window_occluded,
            Ordering::Relaxed,
        );
    }
    fn sync_hotkey(&mut self, _ctx: &egui::Context) {
        let Some(desired) = self.hotkey_pending.clone() else {
            return;
        };
        if self.hotkey_applied.as_ref() == Some(&desired) {
            self.hotkey_pending = None;
            return;
        }
        self.hotkey_pending = None;
        self.hotkey_applied = Some(desired.clone());
        #[cfg(windows)]
        {
            if let Some(handle) = self.hotkey_handle.take() {
                handle.stop();
            }
            self.hotkey_rx = None;
        }
        if !desired.0 {
            return;
        }
        match hotkey::parse_hotkey(&desired.1) {
            Ok(parsed) => {
                #[cfg(windows)]
                {
                    let (tx, rx) = mpsc::channel();
                    let wake_ctx = _ctx.clone();
                    let wake: std::sync::Arc<dyn Fn() + Send + Sync> =
                        std::sync::Arc::new(move || wake_ctx.request_repaint());
                    self.hotkey_handle = Some(hotkey::spawn(parsed, tx, wake));
                    self.hotkey_rx = Some(rx);
                }
                #[cfg(not(windows))]
                {
                    let _ = parsed;
                }
            }
            Err(e) => {
                self.status = format!("{}: {e}", self.i18n.t("hotkey_invalid"));
            }
        }
    }
    fn poll_hotkey(&mut self, ctx: &egui::Context) {
        let mut events = Vec::new();
        if let Some(rx) = &self.hotkey_rx {
            while let Ok(event) = rx.try_recv() {
                events.push(event);
            }
        }
        for event in events {
            match event {
                HotkeyEvent::Pressed => {
                    let visible = !self.window_visible;
                    self.set_visible(ctx, visible);
                }
                HotkeyEvent::Registered(label) => {
                    self.status = format!("{}: {label}", self.i18n.t("hotkey_active"));
                }
                HotkeyEvent::Failed(message) => self.status = message,
            }
        }
    }
    #[cfg(windows)]
    fn poll_tray(&mut self, ctx: &egui::Context) {
        use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent, menu::MenuEvent};
        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                }
            ) {
                self.set_visible(ctx, true);
            }
        }
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            match event.id().0.as_str() {
                "show" => {
                    self.set_visible(ctx, true);
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
                "dashboard" => {
                    self.settings.mode = DisplayMode::Dashboard;
                    self.page = Page::Dashboard;
                    self.set_visible(ctx, true);
                }
                "panel" => {
                    self.settings.mode = DisplayMode::Panel;
                    self.set_visible(ctx, true);
                }
                "taskbar" => {
                    self.settings.mode = DisplayMode::Taskbar;
                    self.set_visible(ctx, true);
                }
                "settings" => {
                    self.settings.mode = DisplayMode::Dashboard;
                    self.page = Page::Settings;
                    self.set_visible(ctx, true);
                }
                "clean" => self.confirm = Some(ConfirmAction::CleanMemory),
                "exit" => ctx.send_viewport_cmd(ViewportCommand::Close),
                _ => {}
            }
        }
    }
    fn apply_window(&mut self, ctx: &egui::Context) {
        ctx.set_pixels_per_point(self.settings.ui_scale);
        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(
            if self.settings.always_on_top {
                WindowLevel::AlwaysOnTop
            } else {
                WindowLevel::Normal
            },
        ));
        ctx.send_viewport_cmd(ViewportCommand::MousePassthrough(
            self.settings.click_through,
        ));
        ctx.send_viewport_cmd(ViewportCommand::Transparent(true));
        let monitor = ctx
            .input(|i| i.viewport().monitor_size)
            .unwrap_or(Vec2::new(1920.0, 1080.0));
        let outer = ctx.input(|i| i.viewport().outer_rect);
        if let Some(rect) = outer
            && self.last_window_save.elapsed() > Duration::from_secs(5)
        {
            self.settings.window_position = Some([rect.min.x, rect.min.y]);
            self.last_window_save = Instant::now();
            let _ = self.settings.save(&self.settings_path);
        }
        match self.settings.mode {
            DisplayMode::Panel => {
                let height = if self.collapsed {
                    28.0
                } else {
                    (self.visible_metrics(false).len() as f32 * self.theme.row_height + 110.0)
                        .clamp(260.0, monitor.y - 40.0)
                };
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(
                    self.settings.panel_width,
                    height,
                )));
                ctx.send_viewport_cmd(ViewportCommand::Decorations(false));
            }
            DisplayMode::Horizontal => {
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(
                    (monitor.x * 0.72).clamp(620.0, 1400.0),
                    if self.settings.horizontal_single_line {
                        64.0
                    } else {
                        96.0
                    },
                )));
                ctx.send_viewport_cmd(ViewportCommand::Decorations(false));
            }
            DisplayMode::Taskbar => {
                let width = (monitor.x * 0.52).clamp(520.0, 1100.0);
                let height = if self.settings.taskbar_single_line {
                    42.0
                } else {
                    58.0
                };
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(width, height)));
                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(egui::pos2(
                    (monitor.x - width) / 2.0,
                    monitor.y - height - self.settings.taskbar_offset.max(0.0),
                )));
                ctx.send_viewport_cmd(ViewportCommand::Decorations(false));
            }
            DisplayMode::Dashboard => {
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(1180.0, 760.0)));
                ctx.send_viewport_cmd(ViewportCommand::Decorations(true));
            }
        }
    }
    fn metric_label(&self, metric: &crate::config::MetricConfig) -> String {
        // Default labels are English in settings; translate them unless the
        // user customized the label.
        let key = format!("metric.{}", metric.key);
        let translated = self.i18n.t(&key);
        if metric.label.is_empty() || translated != key && is_default_metric_label(metric) {
            translated.to_string()
        } else {
            metric.label.clone()
        }
    }
    fn visible_metrics(&self, taskbar: bool) -> Vec<crate::config::MetricConfig> {
        let mut metrics: Vec<_> = self
            .settings
            .metrics
            .iter()
            .filter(|m| {
                if taskbar {
                    m.visible_taskbar
                } else {
                    m.visible_panel
                }
            })
            .cloned()
            .collect();
        metrics.sort_by_key(|m| m.sort_order);
        metrics
    }
    fn metric_display(&mut self, key: &str) -> (String, f32, Color32) {
        let raw = self.snapshot.metric_value(key);
        let smoothed = raw.map(|value| {
            let entry = self.smoothed.entry(key.to_string()).or_insert(value);
            *entry += (value - *entry) * self.settings.animation_speed as f64;
            *entry
        });
        let Some(value) = smoothed else {
            return ("—".into(), 0.0, self.theme.muted_color());
        };
        let (text, fraction) = format_metric(key, value, &self.snapshot, &self.settings);
        (
            text,
            fraction,
            threshold_color(key, value, &self.settings, &self.theme),
        )
    }
}

impl eframe::App for ResourcesApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        #[cfg(windows)]
        if self.window_hwnd.load(Ordering::Relaxed) == 0 {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(handle) = _frame.window_handle()
                && let RawWindowHandle::Win32(win32) = handle.as_raw()
            {
                self.window_hwnd.store(win32.hwnd.get(), Ordering::Relaxed);
            }
        }
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        self.apply_window(&ctx);
        self.apply_style(&ctx);
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let frame = egui::Frame::new()
                .fill(with_opacity(self.theme.bg(), self.settings.opacity))
                .stroke(Stroke::new(1.0, with_alpha(self.theme.muted_color(), 0.35)))
                .corner_radius(self.theme.corner_radius)
                .inner_margin(12.0);
            frame.show(ui, |ui| match self.settings.mode {
                DisplayMode::Panel => self.panel_ui(ui, &ctx, false),
                DisplayMode::Horizontal => self.strip_ui(ui, &ctx, false),
                DisplayMode::Taskbar => self.strip_ui(ui, &ctx, true),
                DisplayMode::Dashboard => self.dashboard_ui(ui, &ctx),
            });
        });
        self.confirm_ui(&ctx);
    }
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let _ = self.history.save();
        let _ = self.settings.save(&self.settings_path);
        platform::set_prevent_sleep(false);
    }
}

impl ResourcesApp {
    fn apply_style(&self, ctx: &egui::Context) {
        let theme = &self.theme;
        let dark = luminance(theme.bg()) < 0.5;
        let mut visuals = if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        let bg = with_opacity(theme.bg(), self.settings.opacity);
        let panel = with_opacity(theme.panel_color(), self.settings.opacity);
        visuals.panel_fill = bg;
        visuals.window_fill = bg;
        visuals.faint_bg_color = panel;
        visuals.extreme_bg_color = blend(panel, theme.bg(), 0.45);
        visuals.override_text_color = Some(theme.text_color());
        visuals.weak_text_color = Some(theme.muted_color());
        visuals.hyperlink_color = theme.accent_color();
        visuals.selection.bg_fill = with_alpha(theme.accent_color(), 0.35);
        visuals.selection.stroke = Stroke::new(1.0, theme.accent_color());
        let radius = theme.corner_radius.clamp(4.0, 16.0);
        visuals.window_corner_radius = radius.into();
        visuals.menu_corner_radius = (radius * 0.75).into();
        visuals.window_stroke = Stroke::new(1.0, with_alpha(theme.muted_color(), 0.35));
        visuals.popup_shadow = egui::Shadow {
            offset: [0, 6],
            blur: 18,
            spread: 0,
            color: Color32::from_black_alpha(90),
        };
        let idle_fill = blend(panel, theme.text_color(), if dark { 0.06 } else { 0.03 });
        let hover_fill = blend(panel, theme.accent_color(), 0.18);
        let active_fill = blend(panel, theme.accent_color(), 0.30);
        for (widget, fill, stroke_alpha) in [
            (&mut visuals.widgets.noninteractive, panel, 0.25),
            (&mut visuals.widgets.inactive, idle_fill, 0.30),
            (&mut visuals.widgets.hovered, hover_fill, 0.55),
            (&mut visuals.widgets.active, active_fill, 0.8),
            (&mut visuals.widgets.open, hover_fill, 0.55),
        ] {
            widget.bg_fill = fill;
            widget.weak_bg_fill = fill;
            widget.bg_stroke = Stroke::new(1.0, with_alpha(theme.muted_color(), stroke_alpha));
            widget.fg_stroke = Stroke::new(1.0, theme.text_color());
            widget.corner_radius = (radius * 0.6).into();
            widget.expansion = 0.0;
        }
        ctx.set_visuals(visuals);
        ctx.global_style_mut(|style| {
            let base = theme.font_size.clamp(11.0, 18.0);
            style
                .text_styles
                .insert(egui::TextStyle::Body, egui::FontId::proportional(base));
            style
                .text_styles
                .insert(egui::TextStyle::Button, egui::FontId::proportional(base));
            style.text_styles.insert(
                egui::TextStyle::Small,
                egui::FontId::proportional((base - 2.0).max(10.0)),
            );
            style.text_styles.insert(
                egui::TextStyle::Heading,
                egui::FontId::proportional(theme.title_size.clamp(15.0, 24.0)),
            );
            style
                .text_styles
                .insert(egui::TextStyle::Monospace, egui::FontId::monospace(base));
            style.spacing.item_spacing = Vec2::new(theme.spacing.max(4.0), 6.0);
            style.spacing.button_padding = Vec2::new(10.0, 5.0);
            style.spacing.interact_size.y = 26.0;
            style.spacing.slider_width = 180.0;
            style.spacing.combo_width = 150.0;
            style.spacing.scroll.bar_width = 8.0;
            style.spacing.scroll.floating = true;
        });
    }
    fn header(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, compact: bool) {
        ui.horizontal(|ui| {
            let title = ui.add(
                egui::Label::new(
                    RichText::new("ResourcesMonitor")
                        .size(self.theme.title_size)
                        .strong()
                        .color(self.theme.text_color()),
                )
                .sense(egui::Sense::click_and_drag()),
            );
            if title.drag_started() {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
            }
            if title.double_clicked() {
                self.settings.mode = match self.settings.mode {
                    DisplayMode::Panel => DisplayMode::Horizontal,
                    DisplayMode::Horizontal => DisplayMode::Taskbar,
                    DisplayMode::Taskbar => DisplayMode::Dashboard,
                    DisplayMode::Dashboard => DisplayMode::Panel,
                };
                self.save_settings();
            }
            title.context_menu(|ui| self.mode_menu(ui, ctx));
            if !compact {
                ui.label(
                    RichText::new(format!(
                        "{} · {} · {} {}",
                        self.snapshot.hostname,
                        self.snapshot.local_ip.clone().unwrap_or_default(),
                        self.i18n.t("uptime"),
                        format_duration(self.snapshot.uptime_secs)
                    ))
                    .color(self.theme.muted_color()),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("✕").clicked() {
                    self.set_visible(ctx, false);
                }
                if ui.small_button("⚙").clicked() {
                    self.settings.mode = DisplayMode::Dashboard;
                    self.page = Page::Settings;
                }
                if ui.small_button("▦").clicked() {
                    self.settings.mode = DisplayMode::Dashboard;
                    self.page = Page::Dashboard;
                }
            });
        });
    }
    fn mode_menu(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        for mode in [
            DisplayMode::Panel,
            DisplayMode::Horizontal,
            DisplayMode::Taskbar,
            DisplayMode::Dashboard,
        ] {
            if ui
                .selectable_label(self.settings.mode == mode, self.i18n.t(mode_key(mode)))
                .clicked()
            {
                self.settings.mode = mode;
                self.save_settings();
                ui.close();
            }
        }
        ui.separator();
        if ui
            .checkbox(
                &mut self.settings.always_on_top,
                self.i18n.t("always_on_top"),
            )
            .changed()
        {
            self.save_settings();
        }
        if ui
            .checkbox(
                &mut self.settings.click_through,
                self.i18n.t("click_through_hint"),
            )
            .changed()
        {
            self.save_settings();
        }
        if ui.button(self.i18n.t("clean_memory_menu")).clicked() {
            self.confirm = Some(ConfirmAction::CleanMemory);
            ui.close();
        }
        if ui.button(self.i18n.t("hide")).clicked() {
            self.set_visible(ctx, false);
        }
        if ui.button(self.i18n.t("exit")).clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }
    fn panel_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, _taskbar: bool) {
        self.header(ui, ctx, true);
        if self.settings.auto_hide_edge {
            let hovered = ui.rect_contains_pointer(ui.max_rect());
            if hovered {
                self.collapsed = false;
            } else if ui.input(|i| i.pointer.latest_pos().is_none()) {
                self.collapsed = true;
            }
            if self.collapsed {
                ui.label(RichText::new("ResourcesMonitor").color(self.theme.muted_color()));
                return;
            }
        }
        let metrics = self.visible_metrics(false);
        egui::ScrollArea::vertical().show(ui, |ui| {
            // Group metrics into cards, preserving configured order.
            let mut groups: Vec<(String, Vec<crate::config::MetricConfig>)> = Vec::new();
            for metric in metrics {
                let group = metric.key.split('.').next().unwrap_or("").to_string();
                if let Some((_, items)) = groups.iter_mut().find(|(g, _)| *g == group) {
                    items.push(metric);
                } else {
                    groups.push((group, vec![metric]));
                }
            }
            for (group, items) in groups {
                egui::Frame::new()
                    .fill(with_opacity(
                        self.theme.panel_color(),
                        self.settings.opacity,
                    ))
                    .stroke(Stroke::new(1.0, with_alpha(self.theme.muted_color(), 0.22)))
                    .corner_radius(self.theme.corner_radius)
                    .inner_margin(egui::Margin::symmetric(12, 9))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(self.i18n.t(&format!("group_{group}")))
                                .size((self.theme.font_size - 2.0).max(10.0))
                                .strong()
                                .color(self.theme.accent_color()),
                        );
                        ui.add_space(2.0);
                        for metric in &items {
                            let (value, fraction, color) = self.metric_display(&metric.key);
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(self.metric_label(metric))
                                        .size(self.theme.font_size)
                                        .color(self.theme.muted_color()),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if !metric.unit.is_empty() {
                                            ui.label(
                                                RichText::new(&metric.unit)
                                                    .size((self.theme.font_size - 2.0).max(10.0))
                                                    .color(self.theme.muted_color()),
                                            );
                                        }
                                        ui.label(
                                            RichText::new(value)
                                                .family(egui::FontFamily::Monospace)
                                                .size(self.theme.font_size + 2.0)
                                                .strong()
                                                .color(color),
                                        );
                                    },
                                );
                            });
                            metric_bar(ui, fraction, color, self.theme.bar_bg());
                            ui.add_space(3.0);
                        }
                    });
                ui.add_space(self.theme.spacing.max(4.0));
            }
            self.plugin_metrics_ui(ui);
            ui.label(
                RichText::new(&self.status)
                    .small()
                    .color(self.theme.muted_color()),
            );
        });
    }
    fn strip_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, taskbar: bool) {
        let response = ui.interact(
            ui.max_rect(),
            ui.scope_id().with("strip"),
            egui::Sense::click_and_drag(),
        );
        if response.drag_started() && !taskbar {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }
        if response.double_clicked() {
            self.settings.mode = DisplayMode::Dashboard;
            self.page = Page::Dashboard;
        }
        response.context_menu(|ui| self.mode_menu(ui, ctx));
        let metrics = self.visible_metrics(taskbar);
        let single = if taskbar {
            self.settings.taskbar_single_line
        } else {
            self.settings.horizontal_single_line
        };
        if single {
            ui.horizontal_wrapped(|ui| {
                for metric in metrics {
                    self.strip_metric(ui, &metric.key, &metric.short_label, &metric.unit);
                }
            });
        } else {
            let columns = metrics.len().div_ceil(2);
            egui::Grid::new("strip-grid")
                .num_columns(columns.max(1))
                .spacing([14.0, 2.0])
                .show(ui, |ui| {
                    for (index, metric) in metrics.iter().enumerate() {
                        self.strip_metric(ui, &metric.key, &metric.short_label, &metric.unit);
                        if (index + 1) % columns == 0 {
                            ui.end_row();
                        }
                    }
                });
        }
    }
    fn strip_metric(&mut self, ui: &mut egui::Ui, key: &str, label: &str, unit: &str) {
        let (value, _fraction, color) = self.metric_display(key);
        egui::Frame::new()
            .fill(with_opacity(
                self.theme.panel_color(),
                self.settings.opacity,
            ))
            .stroke(Stroke::new(1.0, with_alpha(self.theme.muted_color(), 0.22)))
            .corner_radius(999.0)
            .inner_margin(egui::Margin::symmetric(9, 3))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    ui.label(
                        RichText::new(label)
                            .size((self.theme.font_size - 2.0).max(10.0))
                            .color(self.theme.muted_color()),
                    );
                    ui.label(
                        RichText::new(value)
                            .family(egui::FontFamily::Monospace)
                            .size(self.theme.font_size)
                            .strong()
                            .color(color),
                    );
                    if !unit.is_empty() {
                        ui.label(
                            RichText::new(unit)
                                .size((self.theme.font_size - 3.0).max(9.0))
                                .color(self.theme.muted_color()),
                        );
                    }
                });
            });
    }
    fn plugin_metrics_ui(&self, ui: &mut egui::Ui) {
        if self.snapshot.plugin_metrics.is_empty() {
            return;
        }
        ui.add_space(4.0);
        ui.label(
            RichText::new(self.i18n.t("group_plugins"))
                .color(self.theme.accent_color())
                .strong(),
        );
        for (key, value) in &self.snapshot.plugin_metrics {
            ui.horizontal(|ui| {
                ui.label(key);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(value);
                });
            });
        }
    }
    fn dashboard_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        self.header(ui, ctx, false);
        ui.horizontal_wrapped(|ui| {
            for (page, label) in [
                (Page::Dashboard, "dashboard"),
                (Page::Processes, "processes"),
                (Page::History, "history"),
                (Page::Sensors, "sensors"),
                (Page::Plugins, "plugins"),
                (Page::Events, "events"),
                (Page::Tools, "tools"),
                (Page::Settings, "settings"),
            ] {
                if ui
                    .selectable_label(self.page == page, self.i18n.t(label))
                    .clicked()
                {
                    self.page = page;
                }
            }
            ui.separator();
            for mode in [
                DisplayMode::Panel,
                DisplayMode::Horizontal,
                DisplayMode::Taskbar,
                DisplayMode::Dashboard,
            ] {
                if ui
                    .selectable_label(self.settings.mode == mode, self.i18n.t(mode_key(mode)))
                    .clicked()
                {
                    self.settings.mode = mode;
                    self.save_settings();
                }
            }
        });
        ui.separator();
        egui::ScrollArea::vertical().show(ui, |ui| {
            match self.page {
                Page::Dashboard => self.overview_ui(ui),
                Page::Processes => self.processes_ui(ui),
                Page::History => self.history_ui(ui),
                Page::Sensors => self.sensors_ui(ui),
                Page::Plugins => self.plugins_ui(ui),
                Page::Events => self.events_ui(ui),
                Page::Tools => self.tools_ui(ui, ctx),
                Page::Settings => self.settings_ui(ui),
            }
            ui.separator();
            ui.label(RichText::new(&self.status).color(self.theme.muted_color()));
            for warning in &self.snapshot.warnings {
                ui.label(
                    RichText::new(warning)
                        .color(self.theme.warn_color())
                        .small(),
                );
            }
        });
    }
    fn overview_ui(&mut self, ui: &mut egui::Ui) {
        let s = self.snapshot.clone();
        ui.horizontal_wrapped(|ui| {
            card(
                ui,
                &self.theme,
                "CPU",
                &format!("{:.1}%", s.cpu.usage_percent),
                &s.cpu.brand,
            );
            card(
                ui,
                &self.theme,
                self.i18n.t("group_mem"),
                &format!("{:.1}%", s.memory.usage_percent()),
                &format!(
                    "{} / {}",
                    format_bytes(s.memory.used_bytes),
                    format_bytes(s.memory.total_bytes)
                ),
            );
            if let Some(gpu) = s.primary_gpu() {
                card(
                    ui,
                    &self.theme,
                    "GPU",
                    &format!("{}%", opt_f32(gpu.usage_percent, 1)),
                    &gpu.name,
                );
            }
            card(
                ui,
                &self.theme,
                "FPS",
                &opt_f32(s.fps.fps, 0),
                &s.fps.message,
            );
            card(
                ui,
                &self.theme,
                self.i18n.t("group_battery"),
                &format!("{}%", opt_f32(s.battery.percent, 0)),
                &match s.battery.power_w {
                    Some(watts) => format!("{watts:+.1} W · {}", s.battery.source),
                    None => s.battery.source.clone(),
                },
            );
            if let Some(net) = s.primary_network() {
                card(
                    ui,
                    &self.theme,
                    self.i18n.t("networks"),
                    &format!(
                        "↓ {} ↑ {}",
                        format_rate(net.download_bytes_per_sec),
                        format_rate(net.upload_bytes_per_sec)
                    ),
                    &net.name,
                );
            }
        });
        ui.add_space(8.0);
        ui.label(RichText::new(self.i18n.t("per_core")).strong());
        ui.horizontal_wrapped(|ui| {
            for (i, usage) in s.cpu.per_core_percent.iter().enumerate() {
                ui.vertical(|ui| {
                    ui.label(format!("{i}"));
                    ui.add(
                        egui::ProgressBar::new(usage / 100.0)
                            .desired_width(54.0)
                            .text(format!("{usage:.0}%")),
                    );
                });
            }
        });
        ui.columns(2, |cols| {
            cols[0].label(RichText::new(self.i18n.t("disks")).strong());
            for disk in &s.disks {
                let mut line = format!(
                    "{} {} · {:.1}% · R {} W {}",
                    disk.mount_point,
                    disk.kind,
                    disk.used_percent(),
                    format_rate(disk.read_bytes_per_sec),
                    format_rate(disk.write_bytes_per_sec)
                );
                if let Some(activity) = disk.activity_percent {
                    line.push_str(&format!(" · {activity:.0}%"));
                }
                if let Some(queue) = disk.queue_length {
                    line.push_str(&format!(" · Q {queue:.2}"));
                }
                cols[0].label(line);
            }
            cols[1].label(RichText::new(self.i18n.t("networks")).strong());
            for net in &s.networks {
                cols[1].label(format!(
                    "{} {} · ↓ {} ↑ {}",
                    net.name,
                    net.ip_addresses.join(", "),
                    format_rate(net.download_bytes_per_sec),
                    format_rate(net.upload_bytes_per_sec)
                ));
            }
        });
        let today = self.history.today();
        let session = self.history.session();
        ui.label(format!(
            "{} ↓ {} ↑ {} · {} ↓ {} ↑ {}",
            self.i18n.t("traffic_today"),
            format_bytes(today.download_bytes),
            format_bytes(today.upload_bytes),
            self.i18n.t("traffic_session"),
            format_bytes(session.0),
            format_bytes(session.1)
        ));
        self.plugin_metrics_ui(ui);
    }
    fn processes_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(self.i18n.t("search"));
            ui.text_edit_singleline(&mut self.process_search);
            for (sort, label) in [
                ("cpu", "CPU"),
                ("memory", self.i18n.t("group_mem")),
                ("disk", self.i18n.t("disks")),
            ] {
                if ui
                    .selectable_label(self.process_sort == sort, label)
                    .clicked()
                {
                    self.process_sort = sort.into();
                }
            }
        });
        let mut processes = self.snapshot.processes.clone();
        match self.process_sort.as_str() {
            "memory" => processes.sort_by_key(|p| std::cmp::Reverse(p.memory_bytes)),
            "disk" => processes.sort_by(|a, b| {
                (b.disk_read_bytes_per_sec + b.disk_write_bytes_per_sec)
                    .total_cmp(&(a.disk_read_bytes_per_sec + a.disk_write_bytes_per_sec))
            }),
            _ => processes.sort_by(|a, b| b.cpu_percent.total_cmp(&a.cpu_percent)),
        }
        let search = self.process_search.to_lowercase();
        egui::Grid::new("processes")
            .striped(true)
            .num_columns(7)
            .show(ui, |ui| {
                for h in [
                    "PID",
                    self.i18n.t("col_name"),
                    "CPU",
                    "RAM",
                    "Disk R/W",
                    self.i18n.t("col_runtime"),
                    "",
                ] {
                    ui.strong(h);
                }
                ui.end_row();
                for process in processes
                    .iter()
                    .filter(|p| {
                        search.is_empty()
                            || p.name.to_lowercase().contains(&search)
                            || p.pid.to_string().contains(&search)
                    })
                    .take(120)
                {
                    ui.label(process.pid.to_string());
                    let name_response = ui
                        .add(egui::Label::new(&process.name).sense(egui::Sense::click()))
                        .on_hover_text(process.exe.clone().unwrap_or_default());
                    let (pid, start_time, name, exe) = (
                        process.pid,
                        process.start_time,
                        process.name.clone(),
                        process.exe.clone(),
                    );
                    name_response.context_menu(|ui| {
                        if ui.button(self.i18n.t("copy_pid")).clicked() {
                            ui.ctx().copy_text(pid.to_string());
                            self.status = format!("{}: {pid}", self.i18n.t("copied"));
                            ui.close();
                        }
                        if ui
                            .add_enabled(exe.is_some(), egui::Button::new(self.i18n.t("copy_path")))
                            .clicked()
                            && let Some(path) = &exe
                        {
                            ui.ctx().copy_text(path.clone());
                            self.status = format!("{}: {path}", self.i18n.t("copied"));
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                exe.is_some(),
                                egui::Button::new(self.i18n.t("open_file_location")),
                            )
                            .clicked()
                            && let Some(path) = &exe
                        {
                            self.status =
                                match platform::open_file_location(std::path::Path::new(path)) {
                                    Ok(()) => path.clone(),
                                    Err(e) => e,
                                };
                            ui.close();
                        }
                        ui.separator();
                        if ui.button(self.i18n.t("kill_process")).clicked() {
                            self.confirm =
                                Some(ConfirmAction::KillProcess(pid, start_time, name.clone()));
                            ui.close();
                        }
                    });
                    ui.label(format!("{:.1}%", process.cpu_percent));
                    ui.label(format_bytes(process.memory_bytes));
                    ui.label(format!(
                        "{} / {}",
                        format_rate(process.disk_read_bytes_per_sec),
                        format_rate(process.disk_write_bytes_per_sec)
                    ));
                    ui.label(format_duration(process.run_time_secs));
                    if ui.button(self.i18n.t("kill_process")).clicked() {
                        self.confirm = Some(ConfirmAction::KillProcess(
                            process.pid,
                            process.start_time,
                            process.name.clone(),
                        ));
                    }
                    ui.end_row();
                }
            });
    }
    fn history_ui(&mut self, ui: &mut egui::Ui) {
        let history = self.history.state.history.clone();
        ui.horizontal(|ui| {
            if ui.button(self.i18n.t("export_csv")).clicked() {
                let path = self.data_dir.join("history-export.csv");
                self.status = match self.history.export_csv(&path) {
                    Ok(()) => format!("exported {}", path.display()),
                    Err(e) => e,
                };
            }
            if ui.button(self.i18n.t("live")).clicked() {
                self.replay_index = None;
            }
            ui.label(format!(
                "{} {}",
                history.len(),
                self.i18n.t("samples_retention")
            ));
        });
        if !history.is_empty() {
            let mut index = self.replay_index.unwrap_or(history.len() - 1);
            if ui
                .add(
                    egui::Slider::new(&mut index, 0..=history.len() - 1)
                        .text(self.i18n.t("replay")),
                )
                .changed()
            {
                self.replay_index = Some(index);
            }
            let point = &history[index];
            ui.label(format!(
                "{} · CPU {:.1}% · MEM {:.1}% · GPU {}% · FPS {}",
                chrono::DateTime::from_timestamp_millis(point.timestamp_unix_ms)
                    .map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string())
                    .unwrap_or_default(),
                point.cpu_percent,
                point.memory_percent,
                opt_f32(point.gpu_percent, 1),
                opt_f32(point.fps, 0)
            ));
        }
        chart(
            ui,
            "CPU %",
            &history
                .iter()
                .map(|p| p.cpu_percent as f64)
                .collect::<Vec<_>>(),
            100.0,
            self.theme.accent_color(),
        );
        chart(
            ui,
            &format!("{} %", self.i18n.t("group_mem")),
            &history
                .iter()
                .map(|p| p.memory_percent as f64)
                .collect::<Vec<_>>(),
            100.0,
            self.theme.safe_color(),
        );
        chart(
            ui,
            &format!("{} ↓ B/s", self.i18n.t("networks")),
            &history.iter().map(|p| p.net_down_bps).collect::<Vec<_>>(),
            0.0,
            self.theme.warn_color(),
        );
        ui.label(RichText::new(self.i18n.t("traffic")).strong());
        for (day, traffic) in self.history.state.traffic.iter().rev().take(31) {
            ui.label(format!(
                "{day} · ↓ {} · ↑ {}",
                format_bytes(traffic.download_bytes),
                format_bytes(traffic.upload_bytes)
            ));
        }
    }
    fn sensors_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(self.i18n.t("search"));
            ui.text_edit_singleline(&mut self.sensor_search);
        });
        ui.label(RichText::new(self.i18n.t("sensor_note")).color(self.theme.muted_color()));
        let search = self.sensor_search.to_lowercase();
        egui::Grid::new("sensors")
            .striped(true)
            .num_columns(6)
            .show(ui, |ui| {
                for h in [
                    self.i18n.t("col_sensor"),
                    self.i18n.t("col_value"),
                    self.i18n.t("col_category"),
                    self.i18n.t("col_source"),
                    self.i18n.t("col_confidence"),
                    self.i18n.t("col_max_critical"),
                ] {
                    ui.strong(h);
                }
                ui.end_row();
                for sensor in self.snapshot.sensors.iter().filter(|s| {
                    search.is_empty()
                        || s.name.to_lowercase().contains(&search)
                        || s.id.to_lowercase().contains(&search)
                }) {
                    ui.label(&sensor.name);
                    ui.label(
                        sensor
                            .value
                            .map(|v| format!("{v:.1} {}", sensor.unit))
                            .unwrap_or_else(|| self.i18n.t("unavailable").into()),
                    );
                    ui.label(&sensor.category);
                    ui.label(&sensor.source);
                    ui.label(sensor.confidence.label());
                    ui.label(format!(
                        "{} / {}",
                        sensor
                            .max
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "—".into()),
                        sensor
                            .critical
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "—".into())
                    ));
                    ui.end_row();
                }
            });
    }
    fn plugins_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new(self.i18n.t("plugins_note")).color(self.theme.muted_color()));
        let dirs = asset_dirs(&self.config_dir);
        let plugin_dirs: Vec<PathBuf> = dirs.iter().map(|d| d.join("plugins")).collect();
        let refs: Vec<&std::path::Path> = plugin_dirs.iter().map(|p| p.as_path()).collect();
        // Re-reading templates here keeps the settings page in sync with files on disk.
        let engine = PluginEngine::load(&refs);
        for template in engine.templates {
            ui.collapsing(
                format!(
                    "{} ({})",
                    if template.meta.name.is_empty() {
                        &template.id
                    } else {
                        &template.meta.name
                    },
                    template.id
                ),
                |ui| {
                    ui.label(&template.meta.description);
                    let mut enabled = self
                        .settings
                        .plugin_enabled
                        .get(&template.id)
                        .copied()
                        .unwrap_or(false);
                    if ui.checkbox(&mut enabled, self.i18n.t("enabled")).changed() {
                        self.settings
                            .plugin_enabled
                            .insert(template.id.clone(), enabled);
                        self.save_settings();
                    }
                    let mut interval = self
                        .settings
                        .plugin_intervals
                        .get(&template.id)
                        .copied()
                        .unwrap_or(if template.execution.interval == 0 {
                            60
                        } else {
                            template.execution.interval
                        });
                    if ui
                        .add(
                            egui::DragValue::new(&mut interval)
                                .range(5..=86400)
                                .prefix(format!("{}: ", self.i18n.t("interval_s"))),
                        )
                        .changed()
                    {
                        self.settings
                            .plugin_intervals
                            .insert(template.id.clone(), interval);
                        self.save_settings();
                    }
                    for input in &template.inputs {
                        let entry = self
                            .settings
                            .plugin_inputs
                            .entry(template.id.clone())
                            .or_default()
                            .entry(input.key.clone())
                            .or_insert_with(|| input.default.clone());
                        ui.horizontal(|ui| {
                            ui.label(if input.label.is_empty() {
                                &input.key
                            } else {
                                &input.label
                            });
                            if matches!(input.input_type.as_str(), "password" | "secret") {
                                ui.add(egui::TextEdit::singleline(entry).password(true));
                            } else if input.input_type == "select" && !input.options.is_empty() {
                                egui::ComboBox::from_id_salt(format!(
                                    "{}-{}",
                                    template.id, input.key
                                ))
                                .selected_text(entry.clone())
                                .show_ui(ui, |ui| {
                                    for option in &input.options {
                                        ui.selectable_value(entry, option.clone(), option);
                                    }
                                });
                            } else {
                                ui.text_edit_singleline(entry);
                            }
                        });
                    }
                    if ui.button(self.i18n.t("save")).clicked() {
                        self.save_settings();
                    }
                },
            );
        }
        self.plugin_metrics_ui(ui);
    }
    fn events_ui(&self, ui: &mut egui::Ui) {
        if self.anomaly.events.is_empty() {
            ui.label(self.i18n.t("no_events"));
        }
        for event in self.anomaly.events.iter().rev() {
            ui.group(|ui| {
                ui.label(RichText::new(format!("[{}] {}", event.severity, event.title)).strong());
                ui.label(&event.detail);
                ui.small(
                    chrono::DateTime::from_timestamp_millis(event.timestamp_unix_ms)
                        .map(|d| d.to_string())
                        .unwrap_or_default(),
                );
            });
        }
    }
    fn tools_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.heading(self.i18n.t("speedtest"));
        if ui.button(self.i18n.t("run_speedtest")).clicked() {
            let (tx, rx) = mpsc::channel();
            self.speed_rx = Some(rx);
            std::thread::spawn(move || {
                let _ = tx.send(speedtest::run());
            });
            self.status = self.i18n.t("speedtest_running").into();
        }
        if let Some(result) = &self.speed_result {
            ui.label(format!(
                "{} {} ms · {} {} ms · {} {} Mbps · {} {} Mbps",
                self.i18n.t("latency"),
                opt_f64(result.latency_ms),
                self.i18n.t("jitter"),
                opt_f64(result.jitter_ms),
                self.i18n.t("download"),
                opt_f64(result.download_mbps),
                self.i18n.t("upload"),
                opt_f64(result.upload_mbps)
            ));
        }
        ui.separator();
        ui.heading(self.i18n.t("tools"));
        ui.horizontal_wrapped(|ui| {
            if ui.button(self.i18n.t("task_manager")).clicked() {
                self.status = platform::open_task_manager()
                    .map(|_| "opened Task Manager".into())
                    .unwrap_or_else(|e| e);
            }
            if ui.button(self.i18n.t("restart_explorer")).clicked() {
                self.confirm = Some(ConfirmAction::RestartExplorer);
            }
            if ui.button(self.i18n.t("clean_temp")).clicked() {
                self.confirm = Some(ConfirmAction::CleanTemp);
            }
            if ui.button(self.i18n.t("memory_clean")).clicked() {
                self.confirm = Some(ConfirmAction::CleanMemory);
            }
            if ui
                .checkbox(&mut self.prevent_sleep, self.i18n.t("prevent_sleep"))
                .changed()
            {
                platform::set_prevent_sleep(self.prevent_sleep);
            }
            if ui.button(self.i18n.t("display_off")).clicked() {
                self.status = platform::turn_off_display()
                    .map(|_| "display off requested".into())
                    .unwrap_or_else(|e| e);
            }
        });
        ui.horizontal(|ui| {
            ui.add(
                egui::DragValue::new(&mut self.shutdown_minutes)
                    .range(1..=1440)
                    .suffix(" min"),
            );
            if ui.button(self.i18n.t("schedule_shutdown")).clicked() {
                self.confirm = Some(ConfirmAction::Shutdown(self.shutdown_minutes));
            }
            if ui.button(self.i18n.t("cancel_shutdown")).clicked() {
                self.status = platform::cancel_shutdown()
                    .map(|_| "shutdown cancelled".into())
                    .unwrap_or_else(|e| e);
            }
        });
        ui.horizontal(|ui| {
            if ui.button(self.i18n.t("update_check")).clicked() {
                self.check_update();
            }
            if ui.button(self.i18n.t("open_github")).clicked() {
                let _ = open::that("https://github.com/S842155114/ResourcesMonitor");
            }
            if ui.button(self.i18n.t("hide_tray")).clicked() {
                self.set_visible(ctx, false);
            }
        });
        ui.label(format!(
            "ResourcesMonitor {} · {}",
            env!("CARGO_PKG_VERSION"),
            self.i18n.t("about_line")
        ));
    }
    fn settings_ui(&mut self, ui: &mut egui::Ui) {
        let mut changed = false;
        ui.heading(self.i18n.t("settings"));
        ui.horizontal(|ui| {
            ui.label(self.i18n.t("language"));
            egui::ComboBox::from_id_salt("language")
                .selected_text(self.settings.language.clone())
                .show_ui(ui, |ui| {
                    for (code, name) in LANGUAGES {
                        if ui
                            .selectable_value(&mut self.settings.language, code.to_string(), name)
                            .changed()
                        {
                            changed = true;
                        }
                    }
                });
            ui.label(self.i18n.t("theme"));
            let theme_names: Vec<String> = self.themes.iter().map(|t| t.name.clone()).collect();
            egui::ComboBox::from_id_salt("theme")
                .selected_text(self.settings.theme.clone())
                .show_ui(ui, |ui| {
                    for name in theme_names {
                        if ui
                            .selectable_value(&mut self.settings.theme, name.clone(), name)
                            .changed()
                        {
                            changed = true;
                        }
                    }
                });
        });
        changed |= ui
            .add(
                egui::Slider::new(&mut self.settings.refresh_ms, 200..=5000)
                    .text(self.i18n.t("refresh")),
            )
            .changed();
        changed |= ui
            .add(
                egui::Slider::new(&mut self.settings.hidden_refresh_ms, 1000..=60_000)
                    .logarithmic(true)
                    .text(self.i18n.t("hidden_refresh")),
            )
            .changed();
        ui.label(RichText::new(self.i18n.t("hidden_refresh_hint")).color(self.theme.muted_color()));
        changed |= ui
            .add(
                egui::Slider::new(&mut self.settings.opacity, 0.25..=1.0)
                    .text(self.i18n.t("opacity")),
            )
            .changed();
        changed |= ui
            .add(
                egui::Slider::new(&mut self.settings.ui_scale, 0.6..=2.0)
                    .text(self.i18n.t("scale")),
            )
            .changed();
        changed |= ui
            .add(
                egui::Slider::new(&mut self.settings.panel_width, 200.0..=1200.0)
                    .text(self.i18n.t("panel_width")),
            )
            .changed();
        changed |= ui
            .add(
                egui::Slider::new(&mut self.settings.animation_speed, 0.02..=1.0)
                    .text(self.i18n.t("animation")),
            )
            .changed();
        ui.horizontal_wrapped(|ui| {
            changed |= ui
                .checkbox(
                    &mut self.settings.always_on_top,
                    self.i18n.t("always_on_top"),
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut self.settings.click_through,
                    self.i18n.t("click_through"),
                )
                .changed();
            changed |= ui
                .checkbox(&mut self.settings.auto_hide_edge, self.i18n.t("auto_hide"))
                .changed();
            changed |= ui
                .checkbox(
                    &mut self.settings.clamp_to_screen,
                    self.i18n.t("clamp_screen"),
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut self.settings.taskbar_single_line,
                    self.i18n.t("taskbar_single"),
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut self.settings.horizontal_single_line,
                    self.i18n.t("horizontal_single"),
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut self.settings.memory_display_percent,
                    self.i18n.t("memory_percent"),
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut self.settings.ignore_smb_traffic,
                    self.i18n.t("ignore_smb"),
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut self.settings.fps_enabled,
                    self.i18n.t("fps_presentmon"),
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut self.settings.auto_check_update,
                    self.i18n.t("auto_update"),
                )
                .changed();
        });
        ui.horizontal(|ui| {
            ui.label(self.i18n.t("presentmon_path"));
            changed |= ui
                .text_edit_singleline(&mut self.settings.presentmon_path)
                .changed();
        });
        ui.horizontal(|ui| {
            ui.label(self.i18n.t("sensor_bridge"));
            changed |= ui
                .text_edit_singleline(&mut self.settings.sensor_bridge_path)
                .changed();
        });
        ui.horizontal(|ui| {
            ui.label(self.i18n.t("preferred_network"));
            changed |= ui
                .text_edit_singleline(&mut self.settings.preferred_network)
                .changed();
            ui.label(self.i18n.t("preferred_disk"));
            changed |= ui
                .text_edit_singleline(&mut self.settings.preferred_disk)
                .changed();
            ui.label(self.i18n.t("preferred_gpu"));
            changed |= ui
                .text_edit_singleline(&mut self.settings.preferred_gpu)
                .changed();
        });
        let mut auto_start = self.settings.auto_start;
        if ui
            .checkbox(&mut auto_start, self.i18n.t("auto_start"))
            .changed()
        {
            match platform::set_auto_start(auto_start) {
                Ok(()) => {
                    self.settings.auto_start = auto_start;
                    changed = true;
                }
                Err(e) => self.status = e,
            }
        }
        ui.horizontal(|ui| {
            changed |= ui
                .checkbox(
                    &mut self.settings.hotkey_enabled,
                    self.i18n.t("hotkey_toggle"),
                )
                .changed();
            let response = ui.add_enabled(
                self.settings.hotkey_enabled,
                egui::TextEdit::singleline(&mut self.settings.hotkey).desired_width(140.0),
            );
            // Apply on focus loss (or Enter), not per keystroke.
            if response.lost_focus() {
                changed = true;
            }
            ui.label(RichText::new(self.i18n.t("hotkey_hint")).color(self.theme.muted_color()));
        });
        ui.separator();
        ui.heading(self.i18n.t("web_server"));
        changed |= ui
            .checkbox(&mut self.settings.web_enabled, self.i18n.t("web_enabled"))
            .changed();
        ui.horizontal(|ui| {
            ui.label(self.i18n.t("bind"));
            changed |= ui
                .text_edit_singleline(&mut self.settings.web_bind)
                .changed();
            ui.label(self.i18n.t("port"));
            changed |= ui
                .add(egui::DragValue::new(&mut self.settings.web_port).range(1024..=65535))
                .changed();
        });
        ui.label(RichText::new(self.i18n.t("web_note")).color(self.theme.muted_color()));
        ui.horizontal(|ui| {
            if ui.button(self.i18n.t("web_start")).clicked() {
                self.web = None;
                self.start_web();
            }
            if ui.button(self.i18n.t("web_stop")).clicked() {
                self.web = None;
                self.status = self.i18n.t("web_stopped").into();
            }
            if let Some(web) = &self.web
                && ui.button(self.i18n.t("web_open")).clicked()
            {
                let _ = open::that(&web.address);
            }
        });
        ui.separator();
        ui.heading(self.i18n.t("thresholds_alerts"));
        changed |= ui
            .checkbox(
                &mut self.settings.alert_temp_enabled,
                self.i18n.t("temp_alert"),
            )
            .changed();
        changed |= ui
            .add(
                egui::Slider::new(&mut self.settings.alert_temp_threshold, 50.0..=110.0)
                    .text("Temp °C"),
            )
            .changed();
        ui.horizontal(|ui| {
            ui.label(self.i18n.t("load_warn_crit"));
            changed |= ui
                .add(egui::DragValue::new(
                    &mut self.settings.thresholds.load_warn,
                ))
                .changed();
            changed |= ui
                .add(egui::DragValue::new(
                    &mut self.settings.thresholds.load_crit,
                ))
                .changed();
        });
        ui.horizontal(|ui| {
            ui.label(self.i18n.t("temp_warn_crit"));
            changed |= ui
                .add(egui::DragValue::new(
                    &mut self.settings.thresholds.temp_warn,
                ))
                .changed();
            changed |= ui
                .add(egui::DragValue::new(
                    &mut self.settings.thresholds.temp_crit,
                ))
                .changed();
        });
        for rule in &mut self.settings.alert_rules {
            ui.horizontal(|ui| {
                changed |= ui.checkbox(&mut rule.enabled, &rule.name).changed();
                ui.label(&rule.metric);
                ui.label(&rule.operator);
                changed |= ui.add(egui::DragValue::new(&mut rule.threshold)).changed();
                ui.label(self.i18n.t("for_duration"));
                changed |= ui
                    .add(egui::DragValue::new(&mut rule.duration_secs).suffix("s"))
                    .changed();
            });
        }
        ui.separator();
        ui.heading(self.i18n.t("metrics_config"));
        let mut move_request: Option<(usize, i32)> = None;
        for (index, metric) in self.settings.metrics.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                changed |= ui
                    .checkbox(&mut metric.visible_panel, self.i18n.t("visible_panel"))
                    .changed();
                changed |= ui
                    .checkbox(&mut metric.visible_taskbar, self.i18n.t("visible_taskbar"))
                    .changed();
                ui.label(&metric.key);
                changed |= ui.text_edit_singleline(&mut metric.label).changed();
                changed |= ui.text_edit_singleline(&mut metric.short_label).changed();
                changed |= ui.text_edit_singleline(&mut metric.unit).changed();
                if ui.button("↑").clicked() {
                    move_request = Some((index, -1));
                }
                if ui.button("↓").clicked() {
                    move_request = Some((index, 1));
                }
            });
        }
        if let Some((index, delta)) = move_request {
            let target = index as i32 + delta;
            if target >= 0 && (target as usize) < self.settings.metrics.len() {
                self.settings.metrics.swap(index, target as usize);
                for (i, m) in self.settings.metrics.iter_mut().enumerate() {
                    m.sort_order = (i as i32 + 1) * 10;
                }
                changed = true;
            }
        }
        ui.separator();
        self.theme_editor_ui(ui, &mut changed);
        if changed || ui.button(self.i18n.t("save")).clicked() {
            self.save_settings();
        }
    }
    fn theme_editor_ui(&mut self, ui: &mut egui::Ui, changed: &mut bool) {
        ui.heading(self.i18n.t("theme_editor"));
        let mut theme = self.theme.clone();
        ui.horizontal(|ui| {
            ui.label(self.i18n.t("theme_name"));
            *changed |= ui.text_edit_singleline(&mut theme.name).changed();
        });
        for (label, field) in [
            (self.i18n.t("color_background"), &mut theme.background),
            (self.i18n.t("color_panel"), &mut theme.panel),
            (self.i18n.t("color_text"), &mut theme.text),
            (self.i18n.t("color_muted"), &mut theme.muted),
            (self.i18n.t("color_accent"), &mut theme.accent),
            (self.i18n.t("color_safe"), &mut theme.safe),
            (self.i18n.t("color_warn"), &mut theme.warn),
            (self.i18n.t("color_crit"), &mut theme.crit),
            (self.i18n.t("color_bar"), &mut theme.bar_background),
        ] {
            ui.horizontal(|ui| {
                ui.label(label);
                let mut color = parse_color(field);
                if ui.color_edit_button_srgba(&mut color).changed() {
                    *field = color_to_hex(color);
                    *changed = true;
                }
                *changed |= ui.text_edit_singleline(field).changed();
            });
        }
        *changed |= ui
            .add(
                egui::Slider::new(&mut theme.corner_radius, 0.0..=28.0)
                    .text(self.i18n.t("corner_radius")),
            )
            .changed();
        *changed |= ui
            .add(
                egui::Slider::new(&mut theme.row_height, 24.0..=56.0)
                    .text(self.i18n.t("row_height")),
            )
            .changed();
        *changed |= ui
            .add(
                egui::Slider::new(&mut theme.font_size, 10.0..=20.0).text(self.i18n.t("font_size")),
            )
            .changed();
        if theme.name != self.theme.name
            || theme.background != self.theme.background
            || theme.panel != self.theme.panel
            || theme.text != self.theme.text
            || theme.accent != self.theme.accent
        {
            self.theme = theme.clone();
            if let Some(existing) = self.themes.iter_mut().find(|t| t.name == theme.name) {
                *existing = theme.clone();
            } else {
                self.themes.push(theme.clone());
            }
            self.settings.theme = theme.name.clone();
        }
        if ui.button(self.i18n.t("save_theme")).clicked() {
            let dir = self.config_dir.join("themes");
            self.status = match theme.save(&dir) {
                Ok(()) => format!("theme saved to {}", dir.display()),
                Err(e) => e,
            };
        }
    }
    fn confirm_ui(&mut self, ctx: &egui::Context) {
        let Some(action) = self.confirm.clone() else {
            return;
        };
        let (title,body)=match &action{
            ConfirmAction::KillProcess(pid,_,name)=>(self.i18n.t("confirm_end_process"),format!("End {name} (PID {pid})? Unsaved work in that process may be lost.")),
            ConfirmAction::RestartExplorer=>(self.i18n.t("confirm_restart_explorer"),"Desktop/taskbar will disappear briefly.".into()),
            ConfirmAction::CleanTemp=>(self.i18n.t("confirm_clean_temp"),"Delete files under your user Temp directory where possible.".into()),
            ConfirmAction::Shutdown(minutes)=>(self.i18n.t("confirm_shutdown"),format!("Windows will shut down in {minutes} minutes. You can cancel from Toolbox.")),
            ConfirmAction::CleanMemory=>(self.i18n.t("confirm_clean_memory"),"Trim working sets of accessible processes. This moves pages to standby/pagefile; it does not truly free RAM and can cause temporary slowdowns.".into()),
        };
        let mut open = true;
        let mut confirmed = false;
        let mut cancelled = false;
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(body);
                ui.horizontal(|ui| {
                    if ui.button(self.i18n.t("confirm")).clicked() {
                        confirmed = true;
                    }
                    if ui.button(self.i18n.t("cancel")).clicked() {
                        cancelled = true;
                    }
                });
            });
        if confirmed {
            self.status = match action {
                ConfirmAction::KillProcess(pid, start, _) => {
                    let _ = self.command_tx.send(CollectorCommand::Kill(pid, start));
                    "ending process…".into()
                }
                ConfirmAction::RestartExplorer => platform::restart_explorer()
                    .map(|_| "Explorer restarted".into())
                    .unwrap_or_else(|e| e),
                ConfirmAction::CleanTemp => platform::clean_temp().unwrap_or_else(|e| e),
                ConfirmAction::Shutdown(minutes) => platform::schedule_shutdown(minutes)
                    .map(|_| format!("shutdown scheduled in {minutes} minutes"))
                    .unwrap_or_else(|e| e),
                ConfirmAction::CleanMemory => {
                    let ids: Vec<u32> = self.snapshot.processes.iter().map(|p| p.pid).collect();
                    platform::clean_memory(&ids).unwrap_or_else(|e| e)
                }
            };
            self.confirm = None;
        } else if cancelled || !open {
            self.confirm = None;
        }
    }
}

fn asset_dirs(config_dir: &std::path::Path) -> Vec<PathBuf> {
    let mut dirs = vec![
        config_dir.to_path_buf(),
        PathBuf::from("assets"),
        PathBuf::from("."),
    ];
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        dirs.push(parent.join("assets"));
        dirs.push(parent.to_path_buf());
    }
    dirs
}
fn with_opacity(color: Color32, opacity: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        color.r(),
        color.g(),
        color.b(),
        (color.a() as f32 * opacity.clamp(0.0, 1.0)) as u8,
    )
}
fn card(ui: &mut egui::Ui, theme: &Theme, title: &str, value: &str, subtitle: &str) {
    egui::Frame::new()
        .fill(theme.panel_color())
        .stroke(Stroke::new(1.0, with_alpha(theme.muted_color(), 0.25)))
        .corner_radius(theme.corner_radius)
        .inner_margin(egui::Margin::symmetric(14, 11))
        .show(ui, |ui| {
            ui.set_min_width(168.0);
            ui.label(
                RichText::new(title)
                    .size((theme.font_size - 2.0).max(10.0))
                    .strong()
                    .color(theme.muted_color()),
            );
            ui.label(
                RichText::new(value)
                    .family(egui::FontFamily::Monospace)
                    .size(26.0)
                    .strong()
                    .color(theme.text_color()),
            );
            ui.label(
                RichText::new(subtitle)
                    .size((theme.font_size - 2.0).max(10.0))
                    .color(theme.muted_color()),
            );
        });
}
fn metric_bar(ui: &mut egui::Ui, fraction: f32, color: Color32, track: Color32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 6.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 3.0, with_alpha(track, 0.85));
    let filled = fraction.clamp(0.0, 1.0);
    if filled > 0.0 {
        let mut fill_rect = rect;
        fill_rect.set_width((rect.width() * filled).max(6.0));
        painter.rect_filled(fill_rect, 3.0, color);
    }
}
fn with_alpha(color: Color32, alpha: f32) -> Color32 {
    Color32::from_rgba_unmultiplied(
        color.r(),
        color.g(),
        color.b(),
        (color.a() as f32 * alpha.clamp(0.0, 1.0)) as u8,
    )
}
fn blend(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}
fn luminance(color: Color32) -> f32 {
    (0.2126 * color.r() as f32 + 0.7152 * color.g() as f32 + 0.0722 * color.b() as f32) / 255.0
}
fn mode_key(mode: DisplayMode) -> &'static str {
    match mode {
        DisplayMode::Panel => "panel",
        DisplayMode::Horizontal => "horizontal",
        DisplayMode::Taskbar => "taskbar",
        DisplayMode::Dashboard => "dashboard",
    }
}
fn is_default_metric_label(metric: &crate::config::MetricConfig) -> bool {
    matches!(
        (metric.key.as_str(), metric.label.as_str()),
        ("cpu.load", "CPU Load")
            | ("cpu.temp", "CPU Temperature")
            | ("cpu.clock", "CPU Clock")
            | ("cpu.power", "CPU Power")
            | ("cpu.fan", "CPU Fan")
            | ("cpu.pump", "Pump")
            | ("gpu.load", "GPU Load")
            | ("gpu.temp", "GPU Temperature")
            | ("gpu.vram", "VRAM")
            | ("gpu.clock", "GPU Clock")
            | ("gpu.power", "GPU Power")
            | ("gpu.fan", "GPU Fan")
            | ("mem.load", "Memory")
            | ("disk.read", "Disk Read")
            | ("disk.write", "Disk Write")
            | ("disk.temp", "Disk Temperature")
            | ("disk.activity", "Disk Activity")
            | ("disk.queue", "Disk Queue Length")
            | ("net.down", "Download")
            | ("net.up", "Upload")
            | ("battery.percent", "Battery")
            | ("battery.power", "Battery Power")
            | ("fps", "FPS")
            | ("mobo.temp", "Motherboard")
            | ("case.fan", "Case Fan")
    )
}
fn chart(ui: &mut egui::Ui, label: &str, values: &[f64], fixed_max: f64, color: Color32) {
    ui.label(RichText::new(label).strong());
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 120.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 8.0, Color32::from_black_alpha(36));
    for i in 1..4 {
        let y = rect.top() + rect.height() * i as f32 / 4.0;
        painter.line_segment(
            [
                egui::pos2(rect.left() + 6.0, y),
                egui::pos2(rect.right() - 6.0, y),
            ],
            Stroke::new(1.0, Color32::from_white_alpha(18)),
        );
    }
    if values.len() < 2 {
        return;
    }
    let max = if fixed_max > 0.0 {
        fixed_max
    } else {
        values.iter().copied().fold(1.0, f64::max)
    };
    let inner = rect.shrink(6.0);
    let points: Vec<egui::Pos2> = values
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let x = inner.left() + inner.width() * i as f32 / (values.len() - 1) as f32;
            let y = inner.bottom() - inner.height() * (v / max).clamp(0.0, 1.0) as f32;
            egui::pos2(x, y)
        })
        .collect();
    let mut area = points.clone();
    area.push(egui::pos2(inner.right(), inner.bottom()));
    area.push(egui::pos2(inner.left(), inner.bottom()));
    painter.add(egui::Shape::convex_polygon(
        area,
        with_alpha(color, 0.16),
        Stroke::NONE,
    ));
    painter.add(egui::Shape::line(points.clone(), Stroke::new(2.0, color)));
    if let Some(last) = points.last() {
        painter.circle_filled(*last, 3.0, color);
    }
    if response.hovered() {
        response.on_hover_text(format!("max {max:.1}"));
    }
}
fn format_metric(key: &str, value: f64, snapshot: &Snapshot, settings: &Settings) -> (String, f32) {
    match key {
        "cpu.load" | "gpu.load" | "gpu.vram" | "disk.activity" | "battery.percent" => {
            (format!("{value:.1}"), (value / 100.0) as f32)
        }
        "mem.load" => {
            if settings.memory_display_percent {
                (format!("{value:.1}"), (value / 100.0) as f32)
            } else {
                (
                    format_bytes(snapshot.memory.used_bytes),
                    snapshot.memory.usage_percent() / 100.0,
                )
            }
        }
        "mem.used" => (
            format_bytes(value as u64),
            snapshot.memory.usage_percent() / 100.0,
        ),
        "cpu.temp" | "gpu.temp" | "disk.temp" | "mobo.temp" => {
            (format!("{value:.0}"), (value / 110.0) as f32)
        }
        "cpu.clock" | "gpu.clock" => (format!("{value:.0}"), (value / 6000.0) as f32),
        // Signed: positive while charging, negative while discharging.
        "battery.power" => (format!("{value:+.1}"), (value.abs() / 100.0) as f32),
        "cpu.power" => (
            format!("{value:.0}"),
            (value / settings.recorded_max_cpu_power_w.max(1.0) as f64) as f32,
        ),
        "gpu.power" => (
            format!("{value:.0}"),
            (value / settings.recorded_max_gpu_power_w.max(1.0) as f64) as f32,
        ),
        "cpu.fan" | "cpu.pump" | "gpu.fan" | "case.fan" => {
            (format!("{value:.0}"), (value / 5000.0) as f32)
        }
        "disk.read" | "disk.write" | "net.down" | "net.up" => (
            format_rate(value).trim_end_matches("/s").to_string(),
            (value / (100.0 * 1024.0 * 1024.0)) as f32,
        ),
        // Average queue length: two decimals (often < 1), bar scaled to 8.
        "disk.queue" => (format!("{value:.2}"), (value / 8.0) as f32),
        "fps" => (
            format!("{value:.0}"),
            (value / settings.recorded_max_fps.max(1.0) as f64) as f32,
        ),
        _ => (format!("{value:.1}"), 0.0),
    }
}
fn threshold_color(key: &str, value: f64, settings: &Settings, theme: &Theme) -> Color32 {
    let (warn, crit) = if key.contains("temp") {
        (settings.thresholds.temp_warn, settings.thresholds.temp_crit)
    } else if key.starts_with("disk.") && (key.contains("read") || key.contains("write")) {
        (
            settings.thresholds.disk_warn_mb * 1024.0 * 1024.0,
            settings.thresholds.disk_crit_mb * 1024.0 * 1024.0,
        )
    } else if key == "disk.queue" {
        // Sustained average queue above ~4 means requests are waiting.
        (4.0, 8.0)
    } else if key == "net.up" {
        (
            settings.thresholds.net_up_warn_mb * 1024.0 * 1024.0,
            settings.thresholds.net_up_crit_mb * 1024.0 * 1024.0,
        )
    } else if key == "net.down" {
        (
            settings.thresholds.net_down_warn_mb * 1024.0 * 1024.0,
            settings.thresholds.net_down_crit_mb * 1024.0 * 1024.0,
        )
    } else {
        (settings.thresholds.load_warn, settings.thresholds.load_crit)
    };
    if value >= crit {
        theme.crit_color()
    } else if value >= warn {
        theme.warn_color()
    } else {
        theme.safe_color()
    }
}
fn opt_f64(value: Option<f64>) -> String {
    value
        .map(|v| format!("{v:.1}"))
        .unwrap_or_else(|| "—".into())
}

#[cfg(windows)]
fn create_tray(i18n: &I18n) -> Option<tray_icon::TrayIcon> {
    use tray_icon::{
        Icon, TrayIconBuilder,
        menu::{Menu, MenuItem, PredefinedMenuItem},
    };
    let menu = Menu::new();
    let items = [
        MenuItem::with_id("show", i18n.t("show"), true, None),
        MenuItem::with_id("dashboard", i18n.t("dashboard"), true, None),
        MenuItem::with_id("panel", i18n.t("panel"), true, None),
        MenuItem::with_id("taskbar", i18n.t("taskbar"), true, None),
        MenuItem::with_id("settings", i18n.t("settings"), true, None),
        MenuItem::with_id("clean", i18n.t("clean_memory_menu"), true, None),
    ];
    for item in &items {
        let _ = menu.append(item);
    }
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&MenuItem::with_id("exit", i18n.t("exit"), true, None));
    let mut rgba = Vec::with_capacity(32 * 32 * 4);
    for y in 0..32 {
        for x in 0..32 {
            let border = x == 0 || y == 0 || x == 31 || y == 31;
            let bar = (6..26).contains(&x) && y > 20 - (x % 12);
            let (r, g, b, a) = if border {
                (56, 189, 248, 255)
            } else if bar {
                (34, 197, 94, 255)
            } else {
                (15, 23, 42, 255)
            };
            rgba.extend_from_slice(&[r, g, b, a]);
        }
    }
    let icon = Icon::from_rgba(rgba, 32, 32).ok()?;
    TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("ResourcesMonitor")
        .with_icon(icon)
        .build()
        .ok()
}
