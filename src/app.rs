use crate::anomaly::AnomalyEngine;
use crate::collector::Collector;
use crate::config::{DisplayMode, Settings, app_dirs};
use crate::history::HistoryStore;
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
}
enum CollectorCommand {
    Kill(u32, u64),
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
        let plugin_dirs: Vec<PathBuf> = asset_dirs.iter().map(|d| d.join("plugins")).collect();
        std::thread::spawn(move || {
            let mut collector = Collector::new();
            let plugin_refs: Vec<&std::path::Path> =
                plugin_dirs.iter().map(|p| p.as_path()).collect();
            let mut plugins = PluginEngine::load(&plugin_refs);
            loop {
                while let Ok(command) = command_rx.try_recv() {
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
                std::thread::sleep(Duration::from_millis(current.refresh_ms));
            }
        });
        let shared_web: Shared = Arc::new(Mutex::new(SharedState::default()));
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
            status: if minimized {
                "started minimized".into()
            } else {
                "collecting…".into()
            },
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
                app.tray = create_tray();
            }
        }
        let _ = &mut settings;
        app
    }
    fn save_settings(&mut self) {
        self.settings.normalize();
        if let Ok(mut shared) = self.shared_settings.lock() {
            *shared = self.settings.clone();
        }
        match self.settings.save(&self.settings_path) {
            Ok(()) => self.status = "settings saved".into(),
            Err(e) => self.status = format!("save failed: {e}"),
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
        ctx.request_repaint_after(Duration::from_millis(200));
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
                ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(ViewportCommand::Focus);
            }
        }
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            match event.id().0.as_str() {
                "show" => {
                    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
                "dashboard" => {
                    self.settings.mode = DisplayMode::Dashboard;
                    self.page = Page::Dashboard;
                    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                }
                "panel" => {
                    self.settings.mode = DisplayMode::Panel;
                    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                }
                "taskbar" => {
                    self.settings.mode = DisplayMode::Taskbar;
                    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                }
                "settings" => {
                    self.settings.mode = DisplayMode::Dashboard;
                    self.page = Page::Settings;
                    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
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
        let ctx = ui.ctx().clone();
        self.poll(&ctx);
        self.apply_window(&ctx);
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = with_opacity(self.theme.bg(), self.settings.opacity);
        visuals.window_fill = with_opacity(self.theme.bg(), self.settings.opacity);
        visuals.override_text_color = Some(self.theme.text_color());
        ctx.set_visuals(visuals);
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let frame = egui::Frame::new()
                .fill(with_opacity(self.theme.bg(), self.settings.opacity))
                .corner_radius(self.theme.corner_radius)
                .inner_margin(10.0);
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
                        "{} · {} · up {}",
                        self.snapshot.hostname,
                        self.snapshot.local_ip.clone().unwrap_or_default(),
                        format_duration(self.snapshot.uptime_secs)
                    ))
                    .color(self.theme.muted_color()),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("×").clicked() {
                    ctx.send_viewport_cmd(ViewportCommand::Visible(false));
                }
                if ui.button("⚙").clicked() {
                    self.settings.mode = DisplayMode::Dashboard;
                    self.page = Page::Settings;
                }
                if ui.button("▦").clicked() {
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
                .selectable_label(self.settings.mode == mode, mode.label())
                .clicked()
            {
                self.settings.mode = mode;
                self.save_settings();
                ui.close();
            }
        }
        ui.separator();
        if ui
            .checkbox(&mut self.settings.always_on_top, "Always on top")
            .changed()
        {
            self.save_settings();
        }
        if ui
            .checkbox(
                &mut self.settings.click_through,
                "Click through (use tray/settings to undo)",
            )
            .changed()
        {
            self.save_settings();
        }
        if ui.button("Clean memory…").clicked() {
            self.confirm = Some(ConfirmAction::CleanMemory);
            ui.close();
        }
        if ui.button("Hide").clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        }
        if ui.button("Exit").clicked() {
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
            let mut group = String::new();
            for metric in metrics {
                let current = metric.key.split('.').next().unwrap_or("").to_string();
                if current != group {
                    group = current.clone();
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(group.to_uppercase())
                            .color(self.theme.accent_color())
                            .strong(),
                    );
                }
                let (value, fraction, color) = self.metric_display(&metric.key);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(if metric.label.is_empty() {
                            &metric.key
                        } else {
                            &metric.label
                        })
                        .color(self.theme.text_color()),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{value}{}", metric.unit))
                                .color(color)
                                .strong(),
                        );
                    });
                });
                let bar = egui::ProgressBar::new(fraction.clamp(0.0, 1.0))
                    .fill(color)
                    .desired_height(5.0);
                ui.add(bar);
            }
            self.plugin_metrics_ui(ui);
            ui.separator();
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
        ui.horizontal(|ui| {
            ui.label(RichText::new(label).color(self.theme.muted_color()).small());
            ui.label(
                RichText::new(format!("{value}{unit}"))
                    .color(color)
                    .strong(),
            );
        });
    }
    fn plugin_metrics_ui(&self, ui: &mut egui::Ui) {
        if self.snapshot.plugin_metrics.is_empty() {
            return;
        }
        ui.add_space(4.0);
        ui.label(
            RichText::new("PLUGINS")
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
                    .selectable_label(self.settings.mode == mode, mode.label())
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
                "Memory",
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
                "Battery",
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
                    "Network",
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
        ui.label(RichText::new("Per-core CPU").strong());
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
            cols[0].label(RichText::new("Disks").strong());
            for disk in &s.disks {
                cols[0].label(format!(
                    "{} {} · {:.1}% used · R {} W {}",
                    disk.mount_point,
                    disk.kind,
                    disk.used_percent(),
                    format_rate(disk.read_bytes_per_sec),
                    format_rate(disk.write_bytes_per_sec)
                ));
            }
            cols[1].label(RichText::new("Networks").strong());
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
            "Traffic today ↓ {} ↑ {} · session ↓ {} ↑ {}",
            format_bytes(today.download_bytes),
            format_bytes(today.upload_bytes),
            format_bytes(session.0),
            format_bytes(session.1)
        ));
        self.plugin_metrics_ui(ui);
    }
    fn processes_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(self.i18n.t("search"));
            ui.text_edit_singleline(&mut self.process_search);
            for sort in ["cpu", "memory", "disk"] {
                if ui
                    .selectable_label(self.process_sort == sort, sort)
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
                for h in ["PID", "Name", "CPU", "RAM", "Disk R/W", "Runtime", ""] {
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
                    ui.label(&process.name)
                        .on_hover_text(process.exe.clone().unwrap_or_default());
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
            if ui.button("Live").clicked() {
                self.replay_index = None;
            }
            ui.label(format!("{} samples · 7-day retention", history.len()));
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
            "Memory %",
            &history
                .iter()
                .map(|p| p.memory_percent as f64)
                .collect::<Vec<_>>(),
            100.0,
            self.theme.safe_color(),
        );
        chart(
            ui,
            "Network down B/s",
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
        ui.label("Unknown values stay unavailable; source and confidence are shown instead of fabricated zeroes.");
        let search = self.sensor_search.to_lowercase();
        egui::Grid::new("sensors")
            .striped(true)
            .num_columns(6)
            .show(ui, |ui| {
                for h in [
                    "Sensor",
                    "Value",
                    "Category",
                    "Source",
                    "Confidence",
                    "Max/Critical",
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
        ui.label("Declarative JSON plugins only. Private-network URLs, oversized responses and long requests are blocked. Password/secret inputs are masked and session-only (not written to settings.json).");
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
                    if ui.checkbox(&mut enabled, "Enabled").changed() {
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
                                .prefix("interval s: "),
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
            ui.label("No anomaly events yet.");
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
        if ui.button("Run speed test (uses data)").clicked() {
            let (tx, rx) = mpsc::channel();
            self.speed_rx = Some(rx);
            std::thread::spawn(move || {
                let _ = tx.send(speedtest::run());
            });
            self.status = "speed test running…".into();
        }
        if let Some(result) = &self.speed_result {
            ui.label(format!(
                "Latency {} ms · jitter {} ms · download {} Mbps · upload {} Mbps",
                opt_f64(result.latency_ms),
                opt_f64(result.jitter_ms),
                opt_f64(result.download_mbps),
                opt_f64(result.upload_mbps)
            ));
        }
        ui.separator();
        ui.heading(self.i18n.t("tools"));
        ui.horizontal_wrapped(|ui| {
            if ui.button("Task Manager").clicked() {
                self.status = platform::open_task_manager()
                    .map(|_| "opened Task Manager".into())
                    .unwrap_or_else(|e| e);
            }
            if ui.button("Restart Explorer…").clicked() {
                self.confirm = Some(ConfirmAction::RestartExplorer);
            }
            if ui.button("Clean Temp…").clicked() {
                self.confirm = Some(ConfirmAction::CleanTemp);
            }
            if ui.button(self.i18n.t("memory_clean")).clicked() {
                self.confirm = Some(ConfirmAction::CleanMemory);
            }
            if ui
                .checkbox(&mut self.prevent_sleep, "Prevent sleep/display off")
                .changed()
            {
                platform::set_prevent_sleep(self.prevent_sleep);
            }
            if ui.button("Turn off display").clicked() {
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
            if ui.button("Schedule shutdown…").clicked() {
                self.confirm = Some(ConfirmAction::Shutdown(self.shutdown_minutes));
            }
            if ui.button("Cancel shutdown").clicked() {
                self.status = platform::cancel_shutdown()
                    .map(|_| "shutdown cancelled".into())
                    .unwrap_or_else(|e| e);
            }
        });
        ui.horizontal(|ui| {
            if ui.button(self.i18n.t("update_check")).clicked() {
                self.check_update();
            }
            if ui.button("Open GitHub").clicked() {
                let _ = open::that("https://github.com/S842155114/ResourcesMonitor");
            }
            if ui.button("Hide to tray").clicked() {
                ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            }
        });
        ui.label(format!(
            "ResourcesMonitor {} · MIT License · ordinary-user permissions by default",
            env!("CARGO_PKG_VERSION")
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
                    .text("Panel width"),
            )
            .changed();
        changed |= ui
            .add(
                egui::Slider::new(&mut self.settings.animation_speed, 0.02..=1.0)
                    .text("Animation smoothing"),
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
                .checkbox(&mut self.settings.clamp_to_screen, "Clamp to screen")
                .changed();
            changed |= ui
                .checkbox(
                    &mut self.settings.taskbar_single_line,
                    "Taskbar single line",
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut self.settings.horizontal_single_line,
                    "Horizontal single line",
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut self.settings.memory_display_percent,
                    "Memory as percent",
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut self.settings.ignore_smb_traffic,
                    "Ignore SMB traffic (advisory)",
                )
                .changed();
            changed |= ui
                .checkbox(&mut self.settings.fps_enabled, "FPS via PresentMon")
                .changed();
            changed |= ui
                .checkbox(&mut self.settings.auto_check_update, "Auto-check updates")
                .changed();
        });
        ui.horizontal(|ui| {
            ui.label("PresentMon.exe path");
            changed |= ui
                .text_edit_singleline(&mut self.settings.presentmon_path)
                .changed();
        });
        ui.horizontal(|ui| {
            ui.label("Sensor bridge JSON");
            changed |= ui
                .text_edit_singleline(&mut self.settings.sensor_bridge_path)
                .changed();
        });
        ui.horizontal(|ui| {
            ui.label("Preferred network");
            changed |= ui
                .text_edit_singleline(&mut self.settings.preferred_network)
                .changed();
            ui.label("disk");
            changed |= ui
                .text_edit_singleline(&mut self.settings.preferred_disk)
                .changed();
            ui.label("GPU");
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
        ui.separator();
        ui.heading(self.i18n.t("web_server"));
        changed |= ui
            .checkbox(&mut self.settings.web_enabled, "Enabled (read-only API)")
            .changed();
        ui.horizontal(|ui| {
            ui.label("Bind");
            changed |= ui
                .text_edit_singleline(&mut self.settings.web_bind)
                .changed();
            ui.label("Port");
            changed |= ui
                .add(egui::DragValue::new(&mut self.settings.web_port).range(1024..=65535))
                .changed();
        });
        ui.label("Default bind is 127.0.0.1. Binding 0.0.0.0 exposes metrics to your LAN; token is still required.");
        ui.horizontal(|ui| {
            if ui.button("Start/restart web").clicked() {
                self.web = None;
                self.start_web();
            }
            if ui.button("Stop web").clicked() {
                self.web = None;
                self.status = "web server stopped".into();
            }
            if let Some(web) = &self.web
                && ui.button("Open web monitor").clicked()
            {
                let _ = open::that(&web.address);
            }
        });
        ui.separator();
        ui.heading("Thresholds & alerts");
        changed |= ui
            .checkbox(
                &mut self.settings.alert_temp_enabled,
                "High-temperature alert",
            )
            .changed();
        changed |= ui
            .add(
                egui::Slider::new(&mut self.settings.alert_temp_threshold, 50.0..=110.0)
                    .text("Temp °C"),
            )
            .changed();
        ui.horizontal(|ui| {
            ui.label("Load warn/crit");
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
            ui.label("Temp warn/crit");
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
                ui.label("for");
                changed |= ui
                    .add(egui::DragValue::new(&mut rule.duration_secs).suffix("s"))
                    .changed();
            });
        }
        ui.separator();
        ui.heading("Metrics (visibility, alias, unit, order)");
        let mut move_request: Option<(usize, i32)> = None;
        for (index, metric) in self.settings.metrics.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                changed |= ui.checkbox(&mut metric.visible_panel, "panel").changed();
                changed |= ui
                    .checkbox(&mut metric.visible_taskbar, "taskbar")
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
        ui.heading("Theme editor");
        let mut theme = self.theme.clone();
        ui.horizontal(|ui| {
            ui.label("Name");
            *changed |= ui.text_edit_singleline(&mut theme.name).changed();
        });
        for (label, field) in [
            ("Background", &mut theme.background),
            ("Panel", &mut theme.panel),
            ("Text", &mut theme.text),
            ("Muted", &mut theme.muted),
            ("Accent", &mut theme.accent),
            ("Safe", &mut theme.safe),
            ("Warn", &mut theme.warn),
            ("Crit", &mut theme.crit),
            ("Bar", &mut theme.bar_background),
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
            .add(egui::Slider::new(&mut theme.corner_radius, 0.0..=28.0).text("Corner radius"))
            .changed();
        *changed |= ui
            .add(egui::Slider::new(&mut theme.row_height, 24.0..=56.0).text("Row height"))
            .changed();
        *changed |= ui
            .add(egui::Slider::new(&mut theme.font_size, 10.0..=20.0).text("Font size"))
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
        if ui.button("Save theme JSON").clicked() {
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
            ConfirmAction::KillProcess(pid,_,name)=>("End process?",format!("End {name} (PID {pid})? Unsaved work in that process may be lost.")),
            ConfirmAction::RestartExplorer=>("Restart Explorer?","Desktop/taskbar will disappear briefly.".into()),
            ConfirmAction::CleanTemp=>("Clean Temp?","Delete files under your user Temp directory where possible.".into()),
            ConfirmAction::Shutdown(minutes)=>("Schedule shutdown?",format!("Windows will shut down in {minutes} minutes. You can cancel from Toolbox.")),
            ConfirmAction::CleanMemory=>("Clean memory?","Trim working sets of accessible processes. This moves pages to standby/pagefile; it does not truly free RAM and can cause temporary slowdowns.".into()),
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
        .corner_radius(theme.corner_radius)
        .inner_margin(12.0)
        .show(ui, |ui| {
            ui.set_min_width(150.0);
            ui.label(RichText::new(title).color(theme.muted_color()));
            ui.label(
                RichText::new(value)
                    .size(24.0)
                    .strong()
                    .color(theme.text_color()),
            );
            ui.label(RichText::new(subtitle).small().color(theme.muted_color()));
        });
}
fn chart(ui: &mut egui::Ui, label: &str, values: &[f64], fixed_max: f64, color: Color32) {
    ui.label(RichText::new(label).strong());
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 120.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_stroke(
        rect,
        4.0,
        Stroke::new(1.0, Color32::GRAY),
        egui::StrokeKind::Inside,
    );
    if values.len() < 2 {
        return;
    }
    let max = if fixed_max > 0.0 {
        fixed_max
    } else {
        values.iter().copied().fold(1.0, f64::max)
    };
    let points: Vec<egui::Pos2> = values
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let x = rect.left() + rect.width() * i as f32 / (values.len() - 1) as f32;
            let y = rect.bottom() - rect.height() * (v / max).clamp(0.0, 1.0) as f32;
            egui::pos2(x, y)
        })
        .collect();
    painter.add(egui::Shape::line(points, Stroke::new(2.0, color)));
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
fn create_tray() -> Option<tray_icon::TrayIcon> {
    use tray_icon::{
        Icon, TrayIconBuilder,
        menu::{Menu, MenuItem, PredefinedMenuItem},
    };
    let menu = Menu::new();
    let items = [
        MenuItem::with_id("show", "Show", true, None),
        MenuItem::with_id("dashboard", "Dashboard", true, None),
        MenuItem::with_id("panel", "Panel mode", true, None),
        MenuItem::with_id("taskbar", "Taskbar mode", true, None),
        MenuItem::with_id("settings", "Settings", true, None),
        MenuItem::with_id("clean", "Clean memory…", true, None),
    ];
    for item in &items {
        let _ = menu.append(item);
    }
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&MenuItem::with_id("exit", "Exit", true, None));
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
