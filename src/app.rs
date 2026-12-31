use crate::anomaly::AnomalyEngine;
use crate::collector::{Collector, end_process_refusal, process_tree_order};
use crate::config::{DisplayMode, Settings, app_dirs};
use crate::history::HistoryStore;
use crate::hotkey::{self, HotkeyEvent};
use crate::i18n::{I18n, LANGUAGES};
use crate::model::{ProcessPriority, Snapshot};
use crate::platform;
use crate::plugins::{PluginEngine, is_secret_input};
use crate::speedtest::{self, SpeedResult};
use crate::theme::{Theme, color_to_hex, parse_color, valid_color};
use crate::util::{format_bytes, format_duration, format_rate, opt_f32};
use crate::web::{Shared, SharedState, WebServer};
use eframe::egui::{self, Color32, RichText, Stroke, Vec2, ViewportCommand, WindowLevel};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
#[cfg(windows)]
use std::sync::atomic::AtomicIsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// Bounded hand-off from the collector thread to the UI.
///
/// This used to be an unbounded channel. While the window is
/// minimized or hidden in the tray, egui may run no pass at all, so
/// nothing drained it: a full snapshot (process list included) piled
/// up every collection interval for as long as the app sat hidden —
/// unbounded memory growth in exactly the state a monitor spends
/// most of its life in — and restoring the window then burst
/// processed the whole backlog (history record + anomaly evaluation
/// per stale sample) in one frame. Keeping only the newest few
/// samples bounds memory and the restore burst; brief UI stalls
/// still record every sample, and a long hidden period leaves a
/// history gap instead of an ever-growing queue. Traffic totals are
/// cumulative counters, so a dropped sample's bytes are still
/// counted by the next recorded one.
const SNAPSHOT_QUEUE_CAPACITY: usize = 16;

#[derive(Default)]
struct SnapshotQueue {
    inner: Mutex<VecDeque<Snapshot>>,
}

impl SnapshotQueue {
    fn push(&self, snapshot: Snapshot) {
        let mut queue = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        while queue.len() >= SNAPSHOT_QUEUE_CAPACITY {
            queue.pop_front();
        }
        queue.push_back(snapshot);
    }

    fn drain(&self) -> Vec<Snapshot> {
        let mut queue = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        queue.drain(..).collect()
    }
}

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
    KillProcessTree(u32, u64, String, usize),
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
    snapshot_queue: Arc<SnapshotQueue>,
    command_tx: mpsc::Sender<CollectorCommand>,
    message_rx: mpsc::Receiver<String>,
    shared_settings: Arc<Mutex<Settings>>,
    history: HistoryStore,
    anomaly: AnomalyEngine,
    page: Page,
    status: String,
    process_search: String,
    process_sort: String,
    /// Draft row of the process-alias editor in Settings.
    alias_draft_name: String,
    alias_draft_value: String,
    /// (pid, start_time, current class) for the process whose context menu
    /// is open; queried once per menu opening, cleared after a change so
    /// the next opening re-reads the OS value.
    priority_cache: Option<(u32, u64, Option<ProcessPriority>)>,
    /// (pid, start_time, (process_mask, system_mask)) for the process
    /// whose context menu is open; queried once per menu opening and
    /// updated optimistically on each toggle so the submenu can stay
    /// open for multi-CPU changes. Cleared by "all cores" so the next
    /// opening re-reads the OS value.
    affinity_cache: AffinityCache,
    sensor_search: String,
    confirm: Option<ConfirmAction>,
    prevent_sleep: bool,
    web: Option<WebServer>,
    shared_web: Shared,
    /// When the history was last copied into `shared_web`, and its
    /// length then. The snapshot syncs on every sample, but the
    /// history (up to 100k points, ~8 MB) only needs to reach
    /// `/api/history` periodically — cloning it per sample burned
    /// that much memory bandwidth in the UI thread for as long as
    /// the web monitor ran, which the `Arc` in `SharedState` was
    /// meant to avoid on the serving side only.
    web_history_sync: Option<(Instant, usize)>,
    speed_rx: Option<mpsc::Receiver<SpeedResult>>,
    speed_result: Option<SpeedResult>,
    /// Receiver for the update check in flight, if any. One at a
    /// time: the startup auto-check and a manual click (or repeated
    /// clicks) used to spawn parallel GitHub requests, each new one
    /// replacing the receiver so the earlier result was discarded,
    /// with no feedback until one of them landed.
    update_rx: Option<mpsc::Receiver<String>>,
    /// Receiver for the one long-running toolbox action in flight
    /// (clean temp, trim working sets, restart Explorer), if any.
    /// These used to run synchronously on the UI thread: walking a
    /// large Temp tree or opening every process froze the panel
    /// (and the tray/hotkey handling with it) for as long as the
    /// action took. Now they run on a worker thread, one at a
    /// time, and report through the status line when done.
    toolbox_rx: Option<mpsc::Receiver<String>>,
    smoothed: HashMap<String, f64>,
    collapsed: bool,
    last_window_save: Instant,
    /// Settings changed outside an explicit save (window moved,
    /// recorded power/FPS maximum grew) and not yet written. The
    /// periodic check in `apply_window` only writes when this is
    /// set: it used to serialize and fsync the whole settings file
    /// every 5 seconds for the life of the process, window moved
    /// or not — constant disk writes (and SSD wear) from a monitor
    /// whose whole point is to sit idle in the corner.
    settings_dirty: bool,
    /// When the settings page last changed something whose write to
    /// disk is debounced (see `queue_settings_save`); `None` when no
    /// debounced write is pending.
    settings_change_at: Option<Instant>,
    /// Last window geometry actually sent to the OS. Geometry commands
    /// are only re-sent when the target changes (mode switch, panel
    /// metric count, monitor size, …); sending `InnerSize` every frame
    /// snapped the dashboard back to 1180×760 whenever the user tried
    /// to resize or maximise it.
    applied_window: Option<WindowTarget>,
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
    /// Signals from a later launch asking this instance to show
    /// its window (see `platform::signal_existing_instance`).
    show_window_rx: Option<mpsc::Receiver<()>>,
    #[cfg(windows)]
    hotkey_handle: Option<hotkey::HotkeyHandle>,
}
/// (pid, start_time, Option<(process_mask, system_mask)>)
type AffinityCache = Option<(u32, u64, Option<(u64, u64)>)>;

/// How stale `/api/history` may get while the web monitor runs.
/// The snapshot still syncs every sample; only the history copy
/// (up to 100k points) is throttled to this interval.
const WEB_HISTORY_SYNC_INTERVAL: Duration = Duration::from_secs(15);

/// Whether the history copy in the shared web state is due for a
/// refresh: never synced, interval elapsed, or the history shrank
/// since the last sync (retention pruning after sleep can drop
/// days of points at once, and serving those pruned points until
/// the interval elapsed would resurrect them for web clients).
fn history_sync_due(last: Option<(Instant, usize)>, now: Instant, len: usize) -> bool {
    match last {
        None => true,
        Some((at, synced_len)) => {
            len < synced_len || now.duration_since(at) >= WEB_HISTORY_SYNC_INTERVAL
        }
    }
}

/// Quiet period before a settings-page change is written to disk.
/// Sliders and colour pickers report `changed` on every frame of a
/// drag, and the settings page used to answer each one with a full
/// save: serialize, write the temp file, fsync, rename — plus an
/// i18n reload from disk — dozens of times per drag, stuttering
/// exactly the opacity/scale preview being dragged and wearing the
/// disk the periodic-save fix already tried to spare. Changes now
/// apply in memory (and to the collector) immediately and only the
/// write waits for this long without further changes; the Save
/// button and exit still write at once.
const SETTINGS_SAVE_DEBOUNCE: Duration = Duration::from_millis(600);

fn settings_save_due(change_at: Option<Instant>, now: Instant) -> bool {
    change_at.is_some_and(|at| now.duration_since(at) >= SETTINGS_SAVE_DEBOUNCE)
}

/// Whether the window has moved enough since the saved position to
/// be worth persisting. Sub-pixel jitter (DPI scaling reporting the
/// same spot as 100.0 one frame and 100.4 the next) must not mark
/// the settings dirty, or the periodic save is back to writing
/// every few seconds; a missing saved position always counts.
fn window_position_changed(saved: Option<[f32; 2]>, current: [f32; 2]) -> bool {
    match saved {
        None => true,
        Some([x, y]) => (current[0] - x).abs() > 1.0 || (current[1] - y).abs() > 1.0,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum CollectorCommand {
    Kill(u32, u64),
    KillTree(u32, u64),
    SetPriority(u32, u64, ProcessPriority),
    SetAffinity(u32, u64, u64),
}

/// Window geometry wanted for the current display mode. Compared
/// against the last applied target so geometry commands are sent only
/// on change (see `applied_window`); exact float equality is fine
/// because the target is recomputed deterministically from the same
/// inputs every frame.
#[derive(Clone, Copy, Debug, PartialEq)]
struct WindowTarget {
    mode: DisplayMode,
    size: Vec2,
    decorations: bool,
    /// Only the taskbar strip is positioned by the app; other modes
    /// keep wherever the user put them.
    position: Option<egui::Pos2>,
}

fn window_target(
    settings: &Settings,
    collapsed: bool,
    visible_panel_metrics: usize,
    row_height: f32,
    monitor: Vec2,
) -> WindowTarget {
    let (size, decorations, position) = match settings.mode {
        DisplayMode::Panel => {
            let height = if collapsed {
                28.0
            } else {
                // At least 260 tall, but never taller than the monitor
                // allows. `clamp(260.0, monitor.y - 40.0)` panicked on
                // a monitor shorter than 300 points (small display at
                // a large UI scale), where min > max.
                (visible_panel_metrics as f32 * row_height + 110.0)
                    .max(260.0)
                    .min((monitor.y - 40.0).max(28.0))
            };
            (Vec2::new(settings.panel_width, height), false, None)
        }
        DisplayMode::Horizontal => (
            Vec2::new(
                (monitor.x * 0.72).clamp(620.0, 1400.0),
                if settings.horizontal_single_line {
                    64.0
                } else {
                    96.0
                },
            ),
            false,
            None,
        ),
        DisplayMode::Taskbar => {
            let width = (monitor.x * 0.52).clamp(520.0, 1100.0);
            let height = if settings.taskbar_single_line {
                42.0
            } else {
                58.0
            };
            (
                Vec2::new(width, height),
                false,
                Some(egui::pos2(
                    (monitor.x - width) / 2.0,
                    monitor.y - height - settings.taskbar_offset.max(0.0),
                )),
            )
        }
        DisplayMode::Dashboard => (Vec2::new(1180.0, 760.0), true, None),
    };
    WindowTarget {
        mode: settings.mode,
        size,
        decorations,
        position,
    }
}

/// Position that keeps `outer` fully inside `bounds` (both in egui
/// points), or `None` when it already is. A window larger than the
/// bounds is pinned to the bounds' top-left. Overflow within a point
/// is ignored so DPI rounding cannot make the clamp fight the OS
/// frame after frame.
fn clamped_window_position(outer: egui::Rect, bounds: egui::Rect) -> Option<egui::Pos2> {
    if !outer.min.x.is_finite() || !outer.min.y.is_finite() {
        return None;
    }
    let max_x = (bounds.max.x - outer.width()).max(bounds.min.x);
    let max_y = (bounds.max.y - outer.height()).max(bounds.min.y);
    let x = outer.min.x.clamp(bounds.min.x, max_x);
    let y = outer.min.y.clamp(bounds.min.y, max_y);
    if (x - outer.min.x).abs() <= 1.0 && (y - outer.min.y).abs() <= 1.0 {
        None
    } else {
        Some(egui::pos2(x, y))
    }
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
        let mut themes: Vec<Theme> = Vec::new();
        for (index, dir) in asset_dirs.iter().enumerate() {
            // The first directory is the user's config directory,
            // where the theme editor saves: those themes load
            // verbatim. Bundled/legacy themes from the remaining
            // asset directories are mapped onto the minimal design.
            // First directory wins on a name clash, so a user theme
            // is not overwritten by a bundled one (or by the
            // builtins every load_dir call re-adds).
            let loaded = if index == 0 {
                Theme::load_user_dir(&dir.join("themes"))
            } else {
                Theme::load_dir(&dir.join("themes"))
            };
            for theme in loaded {
                if !themes.iter().any(|t| t.name == theme.name) {
                    themes.push(theme);
                }
            }
        }
        if themes.is_empty() {
            themes = Theme::builtins();
        }
        let theme = match Theme::find(&themes, &settings.theme) {
            Some(found) => {
                // Canonicalize a hand-edited spelling ("minimal
                // dark") so the exact-match dropdown and the
                // OS-following "Minimal System" check agree with
                // the applied theme.
                settings.theme = found.name.clone();
                found.clone()
            }
            None => themes[0].clone(),
        };
        let lang_dir = asset_dirs
            .iter()
            .map(|d| d.join("lang"))
            .find(|d| d.exists())
            .unwrap_or_else(|| config_dir.join("lang"));
        let i18n = I18n::load(&settings.language, &lang_dir);
        // Declared secret/password plugin inputs are session-only:
        // register them before any save can run so `Settings::save`
        // strips them by (plugin, key) pair, not just by name.
        settings.secret_plugin_inputs = declared_secret_plugin_inputs(&config_dir);
        let shared_settings = Arc::new(Mutex::new(settings.clone()));
        let snapshot_queue = Arc::new(SnapshotQueue::default());
        let collector_snapshot_queue = snapshot_queue.clone();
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
                        CollectorCommand::KillTree(pid, start) => {
                            let result = collector
                                .kill_process_tree(pid, start)
                                .map(|ended| {
                                    format!("Ended process tree {pid} ({ended} processes)")
                                })
                                .unwrap_or_else(|e| e);
                            let _ = message_tx.send(result);
                        }
                        CollectorCommand::SetPriority(pid, start, priority) => {
                            let result = collector
                                .set_process_priority(pid, start, priority)
                                .map(|_| format!("Set process {pid} priority to {priority:?}"))
                                .unwrap_or_else(|e| e);
                            let _ = message_tx.send(result);
                        }
                        CollectorCommand::SetAffinity(pid, start, mask) => {
                            let result = collector
                                .set_process_affinity(pid, start, mask)
                                .map(|_| {
                                    format!(
                                        "Set process {pid} affinity to CPUs {}",
                                        platform::format_affinity_cpus(mask)
                                    )
                                })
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
                let (plugin_metrics, plugin_values, plugin_labels) = plugins.poll(
                    &current.plugin_enabled,
                    &current.plugin_inputs,
                    &current.plugin_intervals,
                );
                snapshot.plugin_metrics = plugin_metrics;
                snapshot.plugin_metric_values = plugin_values;
                snapshot.plugin_metric_labels = plugin_labels;
                for (id, result) in &plugins.results {
                    if let Some(error) = &result.error {
                        snapshot.warnings.push(format!("plugin {id}: {error}"));
                    }
                }
                // Bounded queue: never blocks, drops the oldest
                // sample when the UI has not polled for a while.
                // Collector shutdown is still signalled by the
                // command channel disconnecting during the sleep.
                collector_snapshot_queue.push(snapshot);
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
            snapshot_queue,
            command_tx,
            message_rx,
            shared_settings,
            history: HistoryStore::load(&data_dir),
            anomaly: AnomalyEngine::default(),
            page: Page::Dashboard,
            status: initial_status,
            process_search: String::new(),
            process_sort: "cpu".into(),
            alias_draft_name: String::new(),
            alias_draft_value: String::new(),
            priority_cache: None,
            affinity_cache: None,
            sensor_search: String::new(),
            confirm: None,
            prevent_sleep: false,
            web: None,
            shared_web,
            web_history_sync: None,
            speed_rx: None,
            speed_result: None,
            update_rx: None,
            toolbox_rx: None,
            smoothed: HashMap::new(),
            collapsed: false,
            last_window_save: Instant::now(),
            settings_dirty: false,
            settings_change_at: None,
            applied_window: None,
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
            show_window_rx: platform::spawn_show_window_listener(),
            #[cfg(windows)]
            hotkey_handle: None,
        };
        if settings.web_enabled {
            app.start_web();
        }
        if settings.auto_check_update {
            app.check_update();
        }
        // The Run value embeds the exe path from when the checkbox
        // was ticked; refresh it so a moved/updated exe does not
        // leave auto-start pointing at a stale path while the
        // checkbox stays ticked. A refused write is reported
        // instead of leaving the claim standing.
        if let Some(Err(e)) = platform::refresh_auto_start(settings.auto_start) {
            app.status = format!("auto-start could not be refreshed: {e}");
        }
        #[cfg(windows)]
        {
            if !settings.hide_tray_icon {
                app.tray = create_tray(&app.i18n);
                if app.tray.is_none() {
                    // Creation failure used to be silent: the user
                    // hid the window expecting a tray icon to bring
                    // it back and had none, with no hint why.
                    app.status =
                        "tray icon could not be created; hiding the window may leave                          only the hotkey to bring it back"
                            .into();
                }
            }
        }
        let _ = &mut settings;
        app
    }
    /// Apply the current settings in memory: normalize, hand them to
    /// the collector thread, and refresh the theme/language the UI
    /// renders with. No disk write — that is `save_settings` (now)
    /// or the debounced flush (settings page). The language file is
    /// only re-read when the language actually changed, or when
    /// `reload_i18n` asks for it (an explicit save also picks up
    /// edits to the language file itself).
    fn apply_settings(&mut self, reload_i18n: bool) {
        self.settings.normalize();
        self.hotkey_pending = Some((self.settings.hotkey_enabled, self.settings.hotkey.clone()));
        if let Ok(mut shared) = self.shared_settings.lock() {
            *shared = self.settings.clone();
        }
        if let Some(found) = Theme::find(&self.themes, &self.settings.theme) {
            self.settings.theme = found.name.clone();
            self.theme = found.clone();
        }
        if reload_i18n || self.i18n.language != self.settings.language {
            let lang_dir = asset_dirs(&self.config_dir)
                .into_iter()
                .map(|d| d.join("lang"))
                .find(|d| d.exists())
                .unwrap_or_else(|| self.config_dir.join("lang"));
            self.i18n = I18n::load(&self.settings.language, &lang_dir);
        }
    }
    fn save_settings(&mut self) {
        self.apply_settings(true);
        match self.settings.save(&self.settings_path) {
            Ok(()) => {
                self.settings_dirty = false;
                self.settings_change_at = None;
                self.status = self.i18n.t("settings_saved").into();
            }
            Err(e) => self.status = format!("{}: {e}", self.i18n.t("save_failed")),
        }
    }
    /// Settings-page change: apply now, write after a quiet period
    /// (see `SETTINGS_SAVE_DEBOUNCE`). Each further change re-arms
    /// the timer, so a whole slider drag costs one write.
    fn queue_settings_save(&mut self) {
        self.apply_settings(false);
        self.settings_dirty = true;
        self.settings_change_at = Some(Instant::now());
    }
    fn flush_queued_settings_save(&mut self) {
        if !settings_save_due(self.settings_change_at, Instant::now()) {
            return;
        }
        match self.settings.save(&self.settings_path) {
            Ok(()) => {
                self.settings_dirty = false;
                self.settings_change_at = None;
                self.status = self.i18n.t("settings_saved").into();
            }
            Err(e) => {
                self.status = format!("{}: {e}", self.i18n.t("save_failed"));
                // Retry after another quiet period instead of on
                // every frame; the periodic save is the backstop.
                self.settings_change_at = Some(Instant::now());
            }
        }
    }
    /// Start the web server, returning whether it is running now.
    /// Callers that flip `web_enabled` use the result to keep the
    /// checkbox honest when the bind fails.
    fn start_web(&mut self) -> bool {
        // Fail closed: without an OS-generated token the server does
        // not start at all, rather than serving with a guessable one.
        let token = match self.settings.ensure_web_token() {
            Ok(token) => token,
            Err(e) => {
                self.status = format!("web server not started: {e}");
                return false;
            }
        };
        match WebServer::start(
            &self.settings.web_bind,
            self.settings.web_port,
            token,
            self.shared_web.clone(),
        ) {
            Ok(server) => {
                // A wildcard bind's address names loopback (the
                // wildcard itself is not openable); say what the
                // listener actually holds so the status does not
                // read as loopback-only on a LAN-exposed server.
                self.status = if server.is_wildcard_bind() {
                    format!(
                        "web monitor: {} (bound to {}: reachable from your LAN with the token)",
                        server.address,
                        server.bind()
                    )
                } else {
                    format!("web monitor: {}", server.address)
                };
                self.web = Some(server);
                // Serve the current snapshot/history immediately
                // instead of null/empty until the next sample:
                // poll only syncs while the server is running.
                self.sync_shared_web(true);
                true
            }
            Err(e) => {
                self.status = format!("web server failed: {e}");
                false
            }
        }
    }
    /// Bring the tray icon in line with `settings.hide_tray_icon`.
    /// The setting used to exist only in settings.json, read once
    /// at startup, so there was no way to hide or restore the icon
    /// from the UI at all. A failed creation reverts the checkbox
    /// so it never claims an icon that is not there.
    #[cfg(windows)]
    fn sync_tray(&mut self) {
        match tray_sync_action(self.settings.hide_tray_icon, self.tray.is_some()) {
            TraySyncAction::Create => {
                self.tray = create_tray(&self.i18n);
                if self.tray.is_none() {
                    self.settings.hide_tray_icon = true;
                    self.status = "tray icon could not be created".into();
                }
            }
            TraySyncAction::Remove => self.tray = None,
            TraySyncAction::None => {}
        }
    }
    /// Bring the running server in line with `settings.web_enabled`
    /// and the configured bind/port, the single source of truth the
    /// checkbox, the Start/Stop buttons and the bind/port fields
    /// all write. The checkbox used to only persist the flag
    /// (checking it started nothing until the next launch, and
    /// unchecking it left a running server serving — possibly on a
    /// LAN bind — while the UI claimed it was disabled), Stop left
    /// the flag set so the server came back on the next launch
    /// after the user had explicitly stopped it, and editing the
    /// bind/port of a running server only persisted the new values:
    /// narrowing a LAN bind back to loopback left the server
    /// reachable from the LAN until the next launch, with nothing
    /// in the UI saying so. A failed (re)start reverts the flag so
    /// the checkbox never claims a server that is not running.
    fn sync_web_server(&mut self) {
        let endpoint_current = self
            .web
            .as_ref()
            .is_some_and(|web| web.serves(&self.settings.web_bind, self.settings.web_port));
        match web_sync_action(
            self.settings.web_enabled,
            self.web.is_some(),
            endpoint_current,
        ) {
            WebSyncAction::Start => {
                if !self.start_web() {
                    self.settings.web_enabled = false;
                }
            }
            WebSyncAction::Restart => {
                // Drop first: the new endpoint may overlap the old
                // listener (0.0.0.0 -> 127.0.0.1 on the same port),
                // so starting before stopping would fail to bind.
                self.web = None;
                if !self.start_web() {
                    self.settings.web_enabled = false;
                }
            }
            WebSyncAction::Stop => {
                self.web = None;
                self.status = self.i18n.t("web_stopped").into();
            }
            WebSyncAction::None => {}
        }
    }
    fn sync_shared_web(&mut self, force_history: bool) {
        let len = self.history.state.history.len();
        // Build the history copy before taking the lock: cloning
        // up to 100k points under it stalled every web handler
        // (SSE included) for the duration of the copy.
        let history = (force_history
            || history_sync_due(self.web_history_sync, Instant::now(), len))
        .then(|| std::sync::Arc::new(self.history.state.history.clone()));
        if let Ok(mut shared) = self.shared_web.lock() {
            shared.snapshot = Some(self.snapshot.clone());
            if let Some(history) = history {
                shared.history = history;
                self.web_history_sync = Some((Instant::now(), len));
            }
        }
    }
    /// Start an update check unless one is already running.
    /// Returns whether a check was started, so the manual button
    /// only claims to be checking when it actually is (the startup
    /// auto-check may already be in flight).
    fn check_update(&mut self) -> bool {
        start_status_job(&mut self.update_rx, || {
            platform::check_update(env!("CARGO_PKG_VERSION"))
                .unwrap_or_else(|e| format!("update check failed: {e}"))
        })
    }
    /// Run one long-running toolbox action on a worker thread and
    /// return the status to show while it runs. One at a time:
    /// cleaning Temp while trimming working sets (or restarting
    /// Explorer twice) helps nothing, and a second job would
    /// replace the receiver and discard the first job's result.
    fn start_toolbox_job(
        &mut self,
        running: &str,
        job: impl FnOnce() -> String + Send + 'static,
    ) -> String {
        if start_status_job(&mut self.toolbox_rx, job) {
            running.into()
        } else {
            "a toolbox action is already running".into()
        }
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
        self.flush_queued_settings_save();
        for snapshot in self.snapshot_queue.drain() {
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
            // Keep the power/FPS bar scales honest on hardware above
            // the defaults; persisted by the periodic settings save,
            // which only writes when something actually changed.
            if self.settings.record_observed_maxima(
                snapshot.cpu.power_w,
                snapshot.primary_gpu().and_then(|g| g.power_w),
                snapshot.fps.available.then_some(snapshot.fps.fps).flatten(),
            ) {
                self.settings_dirty = true;
            }
            self.snapshot = snapshot;
            // Only pay the snapshot/history copy while the web
            // server is actually running. The history holds up to
            // 100k points; cloning it (and the snapshot) into the
            // shared state on every sample burned CPU and memory
            // bandwidth in the UI thread even with the web monitor
            // disabled, which is the default.
            if self.web.is_some() {
                self.sync_shared_web(false);
            }
        }
        while let Ok(message) = self.message_rx.try_recv() {
            self.status = message;
        }
        if let Some(rx) = &self.speed_rx {
            match rx.try_recv() {
                Ok(result) => {
                    self.status = result.message.clone();
                    self.speed_result = Some(result);
                    self.speed_rx = None;
                }
                // The worker died without sending (panic): clear the
                // receiver instead of leaving the run button disabled
                // for the rest of the session.
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.status = "speed test failed unexpectedly".into();
                    self.speed_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(message) =
            poll_status_job(&mut self.update_rx, "update check failed unexpectedly")
        {
            self.status = message;
        }
        if let Some(message) =
            poll_status_job(&mut self.toolbox_rx, "toolbox action failed unexpectedly")
        {
            self.status = message;
        }
        // A second launch (shortcut double-click while hidden in
        // the tray) asks this instance to come forward; drain all
        // pending signals so repeated launches show once.
        if let Some(rx) = &self.show_window_rx {
            let mut requested = false;
            while rx.try_recv().is_ok() {
                requested = true;
            }
            if requested {
                self.set_visible(ctx, true);
            }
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
        // Periodic persistence, but only on change: this used to
        // rewrite (and fsync) the whole settings file every 5
        // seconds whether or not anything had moved, for as long
        // as the monitor ran. Now a write happens only when the
        // window actually moved or a recorded maximum grew since
        // the last save; a failed write stays dirty and retries on
        // the next period instead of being silently dropped.
        if self.last_window_save.elapsed() > Duration::from_secs(5) {
            self.last_window_save = Instant::now();
            if let Some(rect) = outer {
                let position = [rect.min.x, rect.min.y];
                if window_position_changed(self.settings.window_position, position) {
                    self.settings.window_position = Some(position);
                    self.settings_dirty = true;
                }
            }
            if self.settings_dirty && self.settings.save(&self.settings_path).is_ok() {
                self.settings_dirty = false;
                self.settings_change_at = None;
            }
        }
        let visible_panel_metrics = if self.settings.mode == DisplayMode::Panel {
            self.visible_metrics(false).len()
        } else {
            0
        };
        let target = window_target(
            &self.settings,
            self.collapsed,
            visible_panel_metrics,
            self.theme.row_height,
            monitor,
        );
        // Only send geometry when the target actually changed. The
        // previous code sent InnerSize (and, in taskbar mode,
        // OuterPosition) on every frame, so the decorated, resizable
        // dashboard could never be resized or maximised — the next
        // frame forced it back to 1180×760 — and the taskbar strip
        // could not be moved. A mode switch, a panel metric-count or
        // collapse change, a monitor-size change or a taskbar-offset
        // change still produces a new target and is applied at once.
        if self.applied_window != Some(target) {
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(target.size));
            ctx.send_viewport_cmd(ViewportCommand::Decorations(target.decorations));
            if let Some(position) = target.position {
                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(position));
            }
            self.applied_window = Some(target);
        }
        self.clamp_window_to_screen(ctx, outer);
    }
    /// "Clamp to screen" (default on): keep the window inside the
    /// virtual screen — the union of all monitors — so a position
    /// saved on a since-disconnected monitor (or before a resolution
    /// drop) cannot strand the borderless, taskbar-less panel where
    /// neither the hotkey nor the tray can reach it. The setting
    /// previously had a checkbox and no behaviour at all. Maximised
    /// and fullscreen windows legitimately extend past the bounds,
    /// a minimised window reports a sentinel position, and a window
    /// being dragged is the user's to place — all are left alone;
    /// the clamp applies on release. Taskbar mode is positioned by
    /// the app itself and is exempt. Without known bounds
    /// (non-Windows) nothing is guessed.
    fn clamp_window_to_screen(&mut self, ctx: &egui::Context, outer: Option<egui::Rect>) {
        if !self.settings.clamp_to_screen
            || self.settings.mode == DisplayMode::Taskbar
            || !self.window_visible
            || self.window_minimized
        {
            return;
        }
        let Some(outer) = outer else {
            return;
        };
        // Minimised windows report (-32000, -32000) on Windows; never
        // "rescue" that sentinel into a real position.
        if outer.min.x < -10_000.0 || outer.min.y < -10_000.0 {
            return;
        }
        let (minimized, maximized, fullscreen, pointer_down) = ctx.input(|i| {
            let viewport = i.viewport();
            (
                viewport.minimized,
                viewport.maximized,
                viewport.fullscreen,
                i.pointer.any_down(),
            )
        });
        if minimized == Some(true)
            || maximized == Some(true)
            || fullscreen == Some(true)
            || pointer_down
        {
            return;
        }
        let Some((left, top, right, bottom)) = platform::virtual_screen_bounds() else {
            return;
        };
        // Bounds are physical pixels; outer_rect and OuterPosition
        // are egui points, converted with the same pixels-per-point
        // eframe used for the rect.
        let ppp = ctx.pixels_per_point();
        if !ppp.is_finite() || ppp <= 0.0 {
            return;
        }
        let bounds = egui::Rect::from_min_max(
            egui::pos2(left as f32 / ppp, top as f32 / ppp),
            egui::pos2(right as f32 / ppp, bottom as f32 / ppp),
        );
        if let Some(position) = clamped_window_position(outer, bounds) {
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(position));
            self.settings.window_position = Some([position.x, position.y]);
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
        self.resolve_theme(&ctx);
        self.poll(&ctx);
        self.apply_window(&ctx);
        self.apply_style(&ctx);
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let frame = egui::Frame::new()
                .fill(with_opacity(self.theme.bg(), self.settings.opacity))
                .stroke(Stroke::new(1.0, with_alpha(self.theme.muted_color(), 0.18)))
                .corner_radius(8.0)
                .inner_margin(match self.settings.mode {
                    DisplayMode::Dashboard => 20.0,
                    DisplayMode::Panel => 16.0,
                    _ => 10.0,
                });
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
        let _ = platform::set_prevent_sleep(false);
    }
}

impl ResourcesApp {
    /// "Minimal System" follows the OS light/dark setting; an optional
    /// accent override recolours any theme without touching its palette.
    fn resolve_theme(&mut self, ctx: &egui::Context) {
        if self.settings.theme == "Minimal System" {
            let mut theme = if ctx.system_theme() == Some(egui::Theme::Dark) {
                Theme::minimal_dark()
            } else {
                Theme::minimal_light()
            };
            theme.name = "Minimal System".into();
            self.theme = theme;
        }
        // Validity, not a leading '#': a bare hex override is a
        // real colour, and an invalid one must keep the theme
        // accent instead of parsing to white.
        if valid_color(&self.settings.accent_color) {
            self.theme.accent = self.settings.accent_color.clone();
        }
    }
    fn apply_style(&self, ctx: &egui::Context) {
        let theme = &self.theme;
        let dark = luminance(theme.bg()) < 0.5;
        let _ = dark;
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
        visuals.selection.bg_fill = with_alpha(theme.accent_color(), 0.18);
        visuals.selection.stroke = Stroke::new(1.0, theme.accent_color());
        // The editor's corner-radius slider used to edit a value
        // nothing read; the window radius was hardcoded.
        let radius = if theme.corner_radius.is_finite() {
            theme.corner_radius.clamp(0.0, 28.0)
        } else {
            6.0
        };
        visuals.window_corner_radius = radius.into();
        visuals.menu_corner_radius = (radius * 0.75).into();
        visuals.window_stroke = Stroke::new(1.0, with_alpha(theme.muted_color(), 0.18));
        visuals.popup_shadow = egui::Shadow {
            offset: [0, 2],
            blur: 8,
            spread: 0,
            color: Color32::from_black_alpha(36),
        };
        // Flat controls: near-transparent at rest, a whisper of fill on
        // hover, accent tint only while active.
        let idle_fill = blend(bg, theme.text_color(), 0.04);
        let hover_fill = blend(bg, theme.text_color(), 0.08);
        let active_fill = blend(bg, theme.accent_color(), 0.16);
        for (widget, fill, stroke_alpha) in [
            (&mut visuals.widgets.noninteractive, bg, 0.0),
            (&mut visuals.widgets.inactive, idle_fill, 0.0),
            (&mut visuals.widgets.hovered, hover_fill, 0.12),
            (&mut visuals.widgets.active, active_fill, 0.0),
            (&mut visuals.widgets.open, hover_fill, 0.12),
        ] {
            widget.bg_fill = fill;
            widget.weak_bg_fill = fill;
            widget.bg_stroke = Stroke::new(1.0, with_alpha(theme.muted_color(), stroke_alpha));
            widget.fg_stroke = Stroke::new(1.0, theme.text_color());
            widget.corner_radius = radius.into();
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
            style.spacing.item_spacing = Vec2::new(8.0, 6.0);
            style.spacing.button_padding = Vec2::new(8.0, 4.0);
            style.spacing.interact_size.y = 24.0;
            style.spacing.slider_width = 160.0;
            style.spacing.combo_width = 150.0;
            style.spacing.scroll.bar_width = 6.0;
            style.spacing.scroll.floating = true;
        });
    }
    fn header(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, compact: bool) {
        ui.horizontal(|ui| {
            let title = ui.add(
                egui::Label::new(
                    RichText::new("ResourcesMonitor")
                        .size(if compact {
                            self.theme.title_size.min(13.0)
                        } else {
                            self.theme.title_size
                        })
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
                if ui.small_button("×").clicked() {
                    self.set_visible(ctx, false);
                }
                if ui.small_button(self.i18n.t("settings")).clicked() {
                    self.settings.mode = DisplayMode::Dashboard;
                    self.page = Page::Settings;
                }
                if !compact && ui.small_button(self.i18n.t("dashboard")).clicked() {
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
            for (index, (group, items)) in groups.iter().enumerate() {
                if index > 0 {
                    ui.add_space(12.0);
                    ui.separator();
                    ui.add_space(8.0);
                }
                ui.label(
                    RichText::new(self.i18n.t(&format!("group_{group}")))
                        .size(11.0)
                        .color(self.theme.muted_color()),
                );
                ui.add_space(4.0);
                // Collapse unavailable metrics into one muted line instead of
                // a full-height row each; they carry no information beyond
                // "not present on this machine".
                let mut unavailable: Vec<String> = Vec::new();
                for metric in items {
                    let (value, fraction, color) = self.metric_display(&metric.key);
                    if value == "—" {
                        unavailable.push(self.metric_label(metric));
                        continue;
                    }
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(self.metric_label(metric))
                                .size(12.0)
                                .color(self.theme.muted_color()),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            if !metric.unit.is_empty() {
                                ui.label(
                                    RichText::new(&metric.unit)
                                        .size(10.0)
                                        .color(self.theme.muted_color()),
                                );
                            }
                            ui.label(
                                RichText::new(value)
                                    .family(egui::FontFamily::Monospace)
                                    .size(15.0)
                                    .color(color),
                            );
                        });
                    });
                    let bar_color = if color == self.theme.text_color() {
                        with_alpha(self.theme.accent_color(), 0.75)
                    } else {
                        color
                    };
                    metric_bar(ui, fraction, bar_color, self.theme.bar_bg());
                    ui.add_space(6.0);
                }
                if !unavailable.is_empty() {
                    ui.label(
                        RichText::new(format!("{} —", unavailable.join(" · ")))
                            .size(11.0)
                            .color(self.theme.muted_color()),
                    );
                    ui.add_space(2.0);
                }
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
                .spacing([20.0, 4.0])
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
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label(
                RichText::new(label)
                    .size(11.0)
                    .color(self.theme.muted_color()),
            );
            ui.label(
                RichText::new(value)
                    .family(egui::FontFamily::Monospace)
                    .size(13.0)
                    .color(color),
            );
            if !unit.is_empty() {
                ui.label(
                    RichText::new(unit)
                        .size(10.0)
                        .color(self.theme.muted_color()),
                );
            }
        });
    }
    fn plugin_metrics_ui(&self, ui: &mut egui::Ui) {
        if self.snapshot.plugin_metrics.is_empty() {
            return;
        }
        ui.add_space(4.0);
        ui.label(
            RichText::new(self.i18n.t("group_plugins"))
                .size(11.0)
                .color(self.theme.muted_color()),
        );
        for (key, value) in &self.snapshot.plugin_metrics {
            ui.horizontal(|ui| {
                // The declared output label, not the raw
                // `plugin.<id>.<key>` identity (kept on hover: it is
                // what alert rules and metric tiles reference).
                let label = self
                    .snapshot
                    .plugin_metric_labels
                    .get(key)
                    .filter(|label| !label.is_empty())
                    .unwrap_or(key);
                ui.label(label).on_hover_text(key);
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
            let mut memory_detail = format!(
                "{} / {}",
                format_bytes(s.memory.used_bytes),
                format_bytes(s.memory.total_bytes)
            );
            if let Some(committed) = s.memory.committed_bytes {
                memory_detail.push_str(&format!(
                    " · {} {}",
                    self.i18n.t("metric.mem.committed"),
                    format_bytes(committed)
                ));
                if let Some(percent) = s.memory.commit_percent() {
                    memory_detail.push_str(&format!(" ({percent:.0}%)"));
                }
            }
            card(
                ui,
                &self.theme,
                self.i18n.t("group_mem"),
                &format!("{:.1}%", s.memory.usage_percent()),
                &memory_detail,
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
                &opt_f32(s.fps.available.then_some(s.fps.fps).flatten(), 0),
                &s.fps.message,
            );
            let mut battery_detail = match s.battery.power_w {
                Some(watts) => format!("{watts:+.1} W"),
                None => String::new(),
            };
            if let Some(volts) = s.battery.voltage_v {
                if !battery_detail.is_empty() {
                    battery_detail.push_str(" · ");
                }
                battery_detail.push_str(&format!("{volts:.2} V"));
                if let Some(amps) = s.battery.current_a {
                    battery_detail.push_str(&format!(" {amps:+.2} A"));
                }
            }
            if let Some(health) = s.battery.health_percent {
                if !battery_detail.is_empty() {
                    battery_detail.push_str(" · ");
                }
                battery_detail.push_str(&format!("{} {health:.0}%", self.i18n.t("battery_health")));
                if let (Some(full), Some(designed)) = (
                    s.battery.full_charged_capacity_mwh,
                    s.battery.designed_capacity_mwh,
                ) {
                    battery_detail.push_str(&format!(
                        " ({:.1}/{:.1} Wh)",
                        full as f32 / 1000.0,
                        designed as f32 / 1000.0
                    ));
                }
            }
            if let Some(cycles) = s.battery.cycle_count {
                if !battery_detail.is_empty() {
                    battery_detail.push_str(" · ");
                }
                battery_detail.push_str(&format!("{} {cycles}", self.i18n.t("battery_cycles")));
            }
            if battery_detail.is_empty() {
                battery_detail = s.battery.source.clone();
            }
            card(
                ui,
                &self.theme,
                self.i18n.t("group_battery"),
                &format!("{}%", opt_f32(s.battery.percent, 0)),
                &battery_detail,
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
        let mut counts_line = String::new();
        for (key, count) in [
            ("metric.sys.processes", s.process_count),
            ("metric.sys.threads", s.thread_count),
            ("metric.sys.handles", s.handle_count),
        ] {
            if let Some(count) = count {
                if !counts_line.is_empty() {
                    counts_line.push_str(" · ");
                }
                counts_line.push_str(&format!("{} {count}", self.i18n.t(key)));
            }
        }
        if !counts_line.is_empty() {
            ui.add_space(8.0);
            ui.label(
                RichText::new(counts_line)
                    .size(11.0)
                    .color(self.theme.muted_color()),
            );
        }
        ui.add_space(8.0);
        ui.label(
            RichText::new(self.i18n.t("per_core"))
                .size(11.0)
                .color(self.theme.muted_color()),
        );
        ui.horizontal_wrapped(|ui| {
            for (i, usage) in s.cpu.per_core_percent.iter().enumerate() {
                ui.vertical(|ui| {
                    ui.set_width(54.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.label(
                            RichText::new(format!("{i}"))
                                .size(10.0)
                                .color(self.theme.muted_color()),
                        );
                        ui.label(
                            RichText::new(format!("{usage:.0}%"))
                                .family(egui::FontFamily::Monospace)
                                .size(11.0)
                                .color(self.theme.text_color()),
                        );
                    });
                    metric_bar(
                        ui,
                        usage / 100.0,
                        with_alpha(self.theme.accent_color(), 0.75),
                        self.theme.bar_bg(),
                    );
                });
            }
        });
        ui.columns(2, |cols| {
            cols[0].label(
                RichText::new(self.i18n.t("disks"))
                    .size(11.0)
                    .color(self.theme.muted_color()),
            );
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
            cols[1].label(
                RichText::new(self.i18n.t("networks"))
                    .size(11.0)
                    .color(self.theme.muted_color()),
            );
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
        let tree_index: Vec<(u32, Option<u32>, u64)> = processes
            .iter()
            .map(|p| (p.pid, p.parent_pid, p.start_time))
            .collect();
        egui::Grid::new("processes")
            .striped(false)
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
                            || self
                                .settings
                                .process_alias(&p.name)
                                .is_some_and(|alias| alias.to_lowercase().contains(&search))
                    })
                    .take(120)
                {
                    ui.label(process.pid.to_string());
                    // A user alias replaces the raw name in the
                    // list; the hover keeps the real name (and
                    // path) so an aliased row is still
                    // identifiable before ending it. The confirm
                    // dialog likewise uses the real name.
                    let alias = self.settings.process_alias(&process.name);
                    let display_name = alias.unwrap_or(&process.name);
                    let hover = match (alias, &process.exe) {
                        (Some(_), Some(exe)) => format!("{}\n{exe}", process.name),
                        (Some(_), None) => process.name.clone(),
                        (None, Some(exe)) => exe.clone(),
                        (None, None) => String::new(),
                    };
                    let name_response = ui
                        .add(egui::Label::new(display_name).sense(egui::Sense::click()))
                        .on_hover_text(hover);
                    let (pid, start_time, name, exe, command_line) = (
                        process.pid,
                        process.start_time,
                        process.name.clone(),
                        process.exe.clone(),
                        process.command_line.clone(),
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
                                command_line.is_some(),
                                egui::Button::new(self.i18n.t("copy_command_line")),
                            )
                            .clicked()
                            && let Some(cmd) = &command_line
                        {
                            ui.ctx().copy_text(cmd.clone());
                            // Status shows only the label: command lines can
                            // be long and may contain sensitive arguments.
                            self.status = format!(
                                "{}: {}",
                                self.i18n.t("copied"),
                                self.i18n.t("copy_command_line")
                            );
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
                        // Priority classes are a Windows concept; elsewhere
                        // the submenu stays visible but disabled rather
                        // than pretending a nice value maps onto it.
                        ui.add_enabled_ui(cfg!(windows), |ui| {
                            ui.menu_button(self.i18n.t("set_priority"), |ui| {
                                if !matches!(
                                    self.priority_cache,
                                    Some((cached_pid, cached_start, _))
                                        if cached_pid == pid && cached_start == start_time
                                ) {
                                    self.priority_cache =
                                        Some((pid, start_time, platform::process_priority(pid)));
                                }
                                let current = self.priority_cache.and_then(|(_, _, class)| class);
                                if current == Some(ProcessPriority::Realtime) {
                                    // Reported but never offered as a target.
                                    ui.add_enabled(
                                        false,
                                        egui::Button::new(
                                            self.i18n.t(ProcessPriority::Realtime.i18n_key()),
                                        ),
                                    );
                                    ui.separator();
                                }
                                for priority in ProcessPriority::SETTABLE {
                                    if ui
                                        .selectable_label(
                                            current == Some(priority),
                                            self.i18n.t(priority.i18n_key()),
                                        )
                                        .clicked()
                                    {
                                        self.status = queue_collector_command(
                                            &self.command_tx,
                                            CollectorCommand::SetPriority(
                                                pid, start_time, priority,
                                            ),
                                            format!(
                                                "{}: {} (PID {pid})",
                                                self.i18n.t("set_priority"),
                                                self.i18n.t(priority.i18n_key())
                                            ),
                                        )
                                        .unwrap_or_else(|e| e);
                                        self.priority_cache = None;
                                        ui.close();
                                    }
                                }
                            });
                        });
                        // Affinity masks are likewise Windows-only here;
                        // elsewhere the submenu stays visible but disabled.
                        ui.add_enabled_ui(cfg!(windows), |ui| {
                            ui.menu_button(self.i18n.t("set_affinity"), |ui| {
                                if !matches!(
                                    self.affinity_cache,
                                    Some((cached_pid, cached_start, _))
                                        if cached_pid == pid && cached_start == start_time
                                ) {
                                    self.affinity_cache =
                                        Some((pid, start_time, platform::process_affinity(pid)));
                                }
                                let Some((mask, system_mask)) =
                                    self.affinity_cache.and_then(|(_, _, masks)| masks)
                                else {
                                    ui.add_enabled(
                                        false,
                                        egui::Button::new(self.i18n.t("affinity_unavailable")),
                                    );
                                    return;
                                };
                                if ui
                                    .selectable_label(
                                        mask == system_mask,
                                        self.i18n.t("affinity_all_cores"),
                                    )
                                    .clicked()
                                {
                                    self.status = queue_collector_command(
                                        &self.command_tx,
                                        CollectorCommand::SetAffinity(pid, start_time, system_mask),
                                        format!(
                                            "{}: {} (PID {pid})",
                                            self.i18n.t("set_affinity"),
                                            self.i18n.t("affinity_all_cores")
                                        ),
                                    )
                                    .unwrap_or_else(|e| e);
                                    self.affinity_cache = None;
                                    ui.close();
                                }
                                ui.separator();
                                // Many-core machines: keep the submenu
                                // scrollable instead of screen-high.
                                egui::ScrollArea::vertical()
                                    .max_height(320.0)
                                    .show(ui, |ui| {
                                        for cpu in platform::affinity_cpus(system_mask) {
                                            let mut selected = mask & (1u64 << cpu) != 0;
                                            // The last remaining CPU cannot
                                            // be unchecked.
                                            let sole = selected && mask.count_ones() == 1;
                                            if ui
                                                .add_enabled(
                                                    !sole,
                                                    egui::Checkbox::new(
                                                        &mut selected,
                                                        format!("CPU {cpu}"),
                                                    ),
                                                )
                                                .changed()
                                                && let Some(next) = platform::toggle_affinity(
                                                    mask,
                                                    system_mask,
                                                    cpu,
                                                )
                                            {
                                                match queue_collector_command(
                                                    &self.command_tx,
                                                    CollectorCommand::SetAffinity(
                                                        pid, start_time, next,
                                                    ),
                                                    format!(
                                                        "{}: CPU {} (PID {pid})",
                                                        self.i18n.t("set_affinity"),
                                                        platform::format_affinity_cpus(next)
                                                    ),
                                                ) {
                                                    Ok(status) => {
                                                        // Optimistic: keep the
                                                        // menu open for further
                                                        // toggles; a failure
                                                        // still arrives via
                                                        // the status message.
                                                        self.affinity_cache = Some((
                                                            pid,
                                                            start_time,
                                                            Some((next, system_mask)),
                                                        ));
                                                        self.status = status;
                                                    }
                                                    // Not queued: keep the
                                                    // mask the OS actually
                                                    // has instead of showing
                                                    // a change never made.
                                                    Err(status) => self.status = status,
                                                }
                                            }
                                        }
                                    });
                            });
                        });
                        ui.separator();
                        // System processes and ResourcesMonitor itself
                        // are never endable (the collector enforces the
                        // same predicate); don't offer a confirm dialog
                        // that can only fail — or kill the app.
                        let endable = end_process_refusal(pid, std::process::id()).is_none();
                        if ui
                            .add_enabled(endable, egui::Button::new(self.i18n.t("kill_process")))
                            .clicked()
                        {
                            self.confirm =
                                Some(ConfirmAction::KillProcess(pid, start_time, name.clone()));
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                endable,
                                egui::Button::new(self.i18n.t("kill_process_tree")),
                            )
                            .clicked()
                        {
                            let descendants =
                                process_tree_order(pid, &tree_index).len().saturating_sub(1);
                            self.confirm = Some(ConfirmAction::KillProcessTree(
                                pid,
                                start_time,
                                name.clone(),
                                descendants,
                            ));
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
                    if ui
                        .add_enabled(
                            end_process_refusal(process.pid, std::process::id()).is_none(),
                            egui::Button::new(self.i18n.t("kill_process")),
                        )
                        .clicked()
                    {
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
        // Never clone the whole history for a frame: it holds up to
        // 100k points, and this page repaints several times a second,
        // so the old clone (plus three full-length chart series and
        // 100k line points per chart) burned megabytes of copying and
        // tessellation per frame once a few days of samples piled up.
        // Extract only what the frame draws: the selected point, the
        // traffic rows, and peak-preserving downsampled series.
        let history = &self.history.state.history;
        let history_len = history.len();
        // The replay index is remembered across frames, but the
        // history can shrink under it: after a sleep/pause the next
        // record prunes everything older than 7 days at once, and an
        // index near the old end then points past the new end.
        // Clamp instead of indexing blindly and panicking.
        let replay_index = self
            .replay_index
            .map(|index| index.min(history_len.saturating_sub(1)));
        let point = replay_index
            .or_else(|| history_len.checked_sub(1))
            .and_then(|index| history.get(index).cloned());
        let cpu_series = downsample_series(history, |p| p.cpu_percent as f64);
        let mem_series = downsample_series(history, |p| p.memory_percent as f64);
        let net_series = downsample_series(history, |p| p.net_down_bps);
        let traffic_rows: Vec<(String, u64, u64)> = self
            .history
            .state
            .traffic
            .iter()
            .rev()
            .take(31)
            .map(|(day, traffic)| (day.clone(), traffic.download_bytes, traffic.upload_bytes))
            .collect();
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
                history_len,
                self.i18n.t("samples_retention")
            ));
        });
        if history_len > 0 {
            let mut index = replay_index.unwrap_or(history_len - 1);
            if ui
                .add(egui::Slider::new(&mut index, 0..=history_len - 1).text(self.i18n.t("replay")))
                .changed()
            {
                self.replay_index = Some(index);
            }
            if let Some(point) = &point {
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
        }
        chart(ui, "CPU %", &cpu_series, 100.0, self.theme.accent_color());
        chart(
            ui,
            &format!("{} %", self.i18n.t("group_mem")),
            &mem_series,
            100.0,
            self.theme.safe_color(),
        );
        chart(
            ui,
            &format!("{} ↓ B/s", self.i18n.t("networks")),
            &net_series,
            0.0,
            self.theme.warn_color(),
        );
        ui.label(RichText::new(self.i18n.t("traffic")).strong());
        for (day, download_bytes, upload_bytes) in &traffic_rows {
            ui.label(format!(
                "{day} · ↓ {} · ↑ {}",
                format_bytes(*download_bytes),
                format_bytes(*upload_bytes)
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
            .striped(false)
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
        // A plugin file added since startup may declare secret
        // inputs the startup registry does not know yet; union them
        // in before any save below can persist their values. Union,
        // not replace: values of a since-deleted template stay
        // protected too.
        self.settings
            .secret_plugin_inputs
            .extend(engine.secret_inputs());
        // Invalid plugin files are listed with their error instead
        // of silently vanishing from the list (guide lifecycle).
        for error in &engine.load_errors {
            ui.label(
                RichText::new(format!("{}: {error}", self.i18n.t("plugin_invalid")))
                    .color(self.theme.warn_color()),
            );
        }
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
                    let mut interval = crate::plugins::effective_interval(
                        &template,
                        self.settings.plugin_intervals.get(&template.id).copied(),
                    );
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
                            let label = if input.label.is_empty() {
                                &input.key
                            } else {
                                &input.label
                            };
                            // Required inputs gate the fetch (the plugin
                            // reports "not configured" until filled), so
                            // mark them as such.
                            ui.label(if input.required {
                                format!("{label} *")
                            } else {
                                label.clone()
                            });
                            if is_secret_input(input) {
                                ui.add(
                                    egui::TextEdit::singleline(entry)
                                        .password(true)
                                        .hint_text(&input.placeholder),
                                );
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
                                ui.add(
                                    egui::TextEdit::singleline(entry).hint_text(&input.placeholder),
                                );
                            }
                        });
                        if !input.help.is_empty() {
                            ui.small(RichText::new(&input.help).color(self.theme.muted_color()));
                        }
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
        // One run at a time: a second click used to spawn a parallel
        // test (another ~35 MB of traffic) whose transfers distorted
        // the first run's numbers, while replacing the receiver so
        // the first result was discarded.
        if ui
            .add_enabled(
                self.speed_rx.is_none(),
                egui::Button::new(self.i18n.t("run_speedtest")),
            )
            .clicked()
        {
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
            // Long-running actions run on a worker thread (see
            // `start_toolbox_job`); while one is in flight the
            // others stay disabled instead of queueing a second
            // job whose result would replace the first.
            let toolbox_idle = self.toolbox_rx.is_none();
            if ui
                .add_enabled(
                    toolbox_idle,
                    egui::Button::new(self.i18n.t("restart_explorer")),
                )
                .clicked()
            {
                self.confirm = Some(ConfirmAction::RestartExplorer);
            }
            if ui
                .add_enabled(toolbox_idle, egui::Button::new(self.i18n.t("clean_temp")))
                .clicked()
            {
                self.confirm = Some(ConfirmAction::CleanTemp);
            }
            if ui
                .add_enabled(toolbox_idle, egui::Button::new(self.i18n.t("memory_clean")))
                .clicked()
            {
                self.confirm = Some(ConfirmAction::CleanMemory);
            }
            if ui
                .checkbox(&mut self.prevent_sleep, self.i18n.t("prevent_sleep"))
                .changed()
            {
                let (keep, status) = prevent_sleep_toggle(
                    self.prevent_sleep,
                    platform::set_prevent_sleep(self.prevent_sleep),
                );
                self.prevent_sleep = keep;
                self.status = status;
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
            // Disabled while a check is in flight (including the
            // startup auto-check): a second click used to spawn a
            // parallel request and discard the first one's result.
            if ui
                .add_enabled(
                    self.update_rx.is_none(),
                    egui::Button::new(self.i18n.t("update_check")),
                )
                .clicked()
                && self.check_update()
            {
                self.status = "checking for updates…".into();
            }
            if ui.button(self.i18n.t("open_github")).clicked()
                && let Some(status) = open_url_status(
                    "https://github.com/S842155114/ResourcesMonitor",
                    open::that("https://github.com/S842155114/ResourcesMonitor"),
                )
            {
                self.status = status;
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
            ui.label(self.i18n.t("color_accent"));
            let mut accent = if valid_color(&self.settings.accent_color) {
                parse_color(&self.settings.accent_color)
            } else {
                self.theme.accent_color()
            };
            if ui.color_edit_button_srgba(&mut accent).changed() {
                self.settings.accent_color = color_to_hex(accent);
                changed = true;
            }
            if !self.settings.accent_color.is_empty() && ui.small_button("×").clicked() {
                self.settings.accent_color.clear();
                changed = true;
            }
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
        // `taskbar_offset` positions the taskbar strip above the
        // screen bottom (see `window_target`) but had no Settings
        // control, so lifting the strip clear of the Windows
        // taskbar meant hand-editing settings.json. The range
        // matches `normalize`'s clamp so a hand-edited value is
        // never silently shrunk by showing the control; the new
        // offset applies live via the window-target comparison.
        changed |= ui
            .add(
                egui::Slider::new(&mut self.settings.taskbar_offset, 0.0..=1000.0)
                    .step_by(1.0)
                    .text(self.i18n.t("taskbar_offset")),
            )
            .changed();
        ui.label(RichText::new(self.i18n.t("taskbar_offset_hint")).color(self.theme.muted_color()));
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
            #[cfg(windows)]
            if ui
                .checkbox(
                    &mut self.settings.hide_tray_icon,
                    self.i18n.t("hide_tray_icon"),
                )
                .changed()
            {
                changed = true;
                self.sync_tray();
            }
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
        if ui
            .checkbox(&mut self.settings.web_enabled, self.i18n.t("web_enabled"))
            .changed()
        {
            changed = true;
            self.sync_web_server();
        }
        ui.horizontal(|ui| {
            ui.label(self.i18n.t("bind"));
            let bind_response = ui.text_edit_singleline(&mut self.settings.web_bind);
            changed |= bind_response.changed();
            ui.label(self.i18n.t("port"));
            let port_response =
                ui.add(egui::DragValue::new(&mut self.settings.web_port).range(1024..=65535));
            changed |= port_response.changed();
            // Apply a finished bind/port edit to a running server
            // (on focus loss, not per keystroke: half-typed binds
            // must not restart it). Editing these fields used to
            // only persist them, so the server kept serving the
            // old endpoint — narrowing a LAN bind to loopback did
            // not actually narrow anything until the next launch.
            if bind_response.lost_focus() || port_response.lost_focus() {
                self.sync_web_server();
            }
        });
        ui.label(RichText::new(self.i18n.t("web_note")).color(self.theme.muted_color()));
        ui.horizontal(|ui| {
            if ui.button(self.i18n.t("web_start")).clicked() {
                // Restart with the current bind/port, and record the
                // intent: a server started here used to leave the
                // checkbox unticked while it served, and vanish on
                // the next launch.
                self.web = None;
                self.settings.web_enabled = true;
                changed = true;
                self.sync_web_server();
            }
            if ui.button(self.i18n.t("web_stop")).clicked() {
                self.settings.web_enabled = false;
                changed = true;
                if self.web.is_some() {
                    self.sync_web_server();
                } else {
                    self.status = self.i18n.t("web_stopped").into();
                }
            }
            if let Some(web) = &self.web
                && ui.button(self.i18n.t("web_open")).clicked()
                && let Some(status) = open_url_status(&web.address, open::that(&web.address))
            {
                self.status = status;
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
                .add(
                    egui::DragValue::new(&mut self.settings.thresholds.load_warn)
                        .range(0.0..=100.0),
                )
                .changed();
            changed |= ui
                .add(
                    egui::DragValue::new(&mut self.settings.thresholds.load_crit)
                        .range(0.0..=100.0),
                )
                .changed();
        });
        ui.horizontal(|ui| {
            ui.label(self.i18n.t("temp_warn_crit"));
            changed |= ui
                .add(
                    egui::DragValue::new(&mut self.settings.thresholds.temp_warn)
                        .range(0.0..=150.0),
                )
                .changed();
            changed |= ui
                .add(
                    egui::DragValue::new(&mut self.settings.thresholds.temp_crit)
                        .range(0.0..=150.0),
                )
                .changed();
        });
        // Disk and network rate thresholds colour the panel tiles
        // (see `threshold_color`) but had no Settings control, so
        // the only way to change when a disk or link turns warn/crit
        // was hand-editing settings.json — unlike load/temp above.
        // Values are MiB/s, matching the `*_mb` fields.
        ui.horizontal(|ui| {
            ui.label(self.i18n.t("disk_warn_crit"));
            changed |= ui
                .add(
                    egui::DragValue::new(&mut self.settings.thresholds.disk_warn_mb)
                        .range(0.0..=10_000.0)
                        .suffix(" MiB/s"),
                )
                .changed();
            changed |= ui
                .add(
                    egui::DragValue::new(&mut self.settings.thresholds.disk_crit_mb)
                        .range(0.0..=10_000.0)
                        .suffix(" MiB/s"),
                )
                .changed();
        });
        ui.horizontal(|ui| {
            ui.label(self.i18n.t("net_down_warn_crit"));
            changed |= ui
                .add(
                    egui::DragValue::new(&mut self.settings.thresholds.net_down_warn_mb)
                        .range(0.0..=10_000.0)
                        .suffix(" MiB/s"),
                )
                .changed();
            changed |= ui
                .add(
                    egui::DragValue::new(&mut self.settings.thresholds.net_down_crit_mb)
                        .range(0.0..=10_000.0)
                        .suffix(" MiB/s"),
                )
                .changed();
        });
        ui.horizontal(|ui| {
            ui.label(self.i18n.t("net_up_warn_crit"));
            changed |= ui
                .add(
                    egui::DragValue::new(&mut self.settings.thresholds.net_up_warn_mb)
                        .range(0.0..=10_000.0)
                        .suffix(" MiB/s"),
                )
                .changed();
            changed |= ui
                .add(
                    egui::DragValue::new(&mut self.settings.thresholds.net_up_crit_mb)
                        .range(0.0..=10_000.0)
                        .suffix(" MiB/s"),
                )
                .changed();
        });
        // Alert rules used to be only half-editable here: name,
        // metric and operator were labels and the cooldown had no
        // control at all, so adding/deleting a rule, retargeting
        // one, or repairing a rule `normalize` disabled for an
        // unrecognised hand-edited operator (`==`) all meant
        // hand-editing settings.json — re-ticking its checkbox
        // just disabled it again on the next normalize.
        let metric_keys: Vec<String> = self
            .settings
            .metrics
            .iter()
            .map(|metric| metric.key.clone())
            .collect();
        let mut remove_rule: Option<usize> = None;
        for (index, rule) in self.settings.alert_rules.iter_mut().enumerate() {
            ui.horizontal_wrapped(|ui| {
                changed |= ui.checkbox(&mut rule.enabled, "").changed();
                changed |= ui
                    .add(
                        egui::TextEdit::singleline(&mut rule.name)
                            .hint_text(self.i18n.t("rule_new_name"))
                            .desired_width(140.0),
                    )
                    .changed();
                // Keep a metric the configured list does not name
                // (a plugin metric from settings.json) selectable
                // instead of showing a combo with no matching entry.
                let mut options = metric_keys.clone();
                if !options.contains(&rule.metric) {
                    options.push(rule.metric.clone());
                }
                egui::ComboBox::from_id_salt(format!("rule-metric-{index}"))
                    .selected_text(rule.metric.clone())
                    .show_ui(ui, |ui| {
                        for key in options {
                            if ui
                                .selectable_value(&mut rule.metric, key.clone(), key)
                                .changed()
                            {
                                changed = true;
                            }
                        }
                    });
                egui::ComboBox::from_id_salt(format!("rule-operator-{index}"))
                    .selected_text(rule.operator.clone())
                    .show_ui(ui, |ui| {
                        for operator in [">=", ">", "<=", "<"] {
                            if ui
                                .selectable_value(
                                    &mut rule.operator,
                                    operator.to_string(),
                                    operator,
                                )
                                .changed()
                            {
                                changed = true;
                            }
                        }
                    });
                changed |= ui.add(egui::DragValue::new(&mut rule.threshold)).changed();
                ui.label(self.i18n.t("for_duration"));
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut rule.duration_secs)
                            .range(0..=7 * 24 * 60 * 60)
                            .suffix("s"),
                    )
                    .changed();
                ui.label(self.i18n.t("rule_cooldown"));
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut rule.cooldown_secs)
                            .range(0..=7 * 24 * 60 * 60)
                            .suffix("s"),
                    )
                    .changed();
                if ui.small_button("×").clicked() {
                    remove_rule = Some(index);
                }
            });
        }
        if let Some(index) = remove_rule {
            self.settings.alert_rules.remove(index);
            changed = true;
        }
        if ui.button(self.i18n.t("rule_add")).clicked() {
            let name = self.i18n.t("rule_new_name").to_string();
            self.settings.add_alert_rule(&name);
            changed = true;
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
        ui.heading(self.i18n.t("group_aliases"));
        ui.label(RichText::new(self.i18n.t("group_aliases_hint")).color(self.theme.muted_color()));
        let mut remove_alias: Option<String> = None;
        for (name, alias) in &mut self.settings.group_aliases {
            ui.horizontal(|ui| {
                ui.label(name.as_str());
                changed |= ui.text_edit_singleline(alias).changed();
                if ui.small_button("×").clicked() {
                    remove_alias = Some(name.clone());
                }
            });
        }
        if let Some(name) = remove_alias {
            self.settings.group_aliases.remove(&name);
            changed = true;
        }
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.alias_draft_name)
                    .hint_text(self.i18n.t("alias_process_name"))
                    .desired_width(160.0),
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.alias_draft_value)
                    .hint_text(self.i18n.t("alias_display_name"))
                    .desired_width(160.0),
            );
            let draft_ready = !self.alias_draft_name.trim().is_empty()
                && !self.alias_draft_value.trim().is_empty();
            if ui
                .add_enabled(draft_ready, egui::Button::new(self.i18n.t("alias_add")))
                .clicked()
                && self
                    .settings
                    .set_process_alias(&self.alias_draft_name, &self.alias_draft_value)
            {
                self.alias_draft_name.clear();
                self.alias_draft_value.clear();
                changed = true;
            }
        });
        ui.separator();
        self.theme_editor_ui(ui, &mut changed);
        if ui.button(self.i18n.t("save")).clicked() {
            self.save_settings();
        } else if changed {
            // Sliders/colour pickers fire `changed` every frame of a
            // drag; apply immediately but debounce the disk write.
            self.queue_settings_save();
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
        // Compare the whole theme: the old field list omitted
        // muted/safe/warn/crit/bar colours and every slider, so
        // those controls edited a clone that was then thrown away
        // and snapped back without ever applying.
        if theme != self.theme {
            // Fold the edit into the entry it came from, keyed by
            // the name before this frame's edit. Keying by the new
            // name pushed a fresh entry on every keystroke of a
            // rename — typing "Mine" left "M", "Mi" and "Min"
            // behind as phantom themes in the dropdown for the rest
            // of the session.
            upsert_edited_theme(&mut self.themes, &self.theme.name.clone(), theme.clone());
            self.theme = theme.clone();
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
            ConfirmAction::KillProcessTree(pid,_,name,descendants)=>(self.i18n.t("confirm_end_process_tree"),format!("End {name} (PID {pid}) and its {descendants} descendant process(es)? Unsaved work in those processes may be lost.")),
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
                ConfirmAction::KillProcess(pid, start, _) => queue_collector_command(
                    &self.command_tx,
                    CollectorCommand::Kill(pid, start),
                    "ending process…".into(),
                )
                .unwrap_or_else(|e| e),
                ConfirmAction::KillProcessTree(pid, start, _, _) => queue_collector_command(
                    &self.command_tx,
                    CollectorCommand::KillTree(pid, start),
                    "ending process tree…".into(),
                )
                .unwrap_or_else(|e| e),
                // These three can take seconds (a large Temp tree,
                // opening every process, waiting on taskkill), so
                // they run on a worker thread instead of freezing
                // the panel; the result lands in the status line
                // via `poll_status_job`.
                ConfirmAction::RestartExplorer => self
                    .start_toolbox_job("restarting Explorer…", || {
                        platform::restart_explorer().unwrap_or_else(|e| e)
                    }),
                ConfirmAction::CleanTemp => self.start_toolbox_job("cleaning temp…", || {
                    platform::clean_temp().unwrap_or_else(|e| e)
                }),
                ConfirmAction::Shutdown(minutes) => platform::schedule_shutdown(minutes)
                    .map(|_| format!("shutdown scheduled in {minutes} minutes"))
                    .unwrap_or_else(|e| e),
                ConfirmAction::CleanMemory => {
                    let ids: Vec<u32> = self.snapshot.processes.iter().map(|p| p.pid).collect();
                    self.start_toolbox_job("trimming working sets…", move || {
                        platform::clean_memory(&ids).unwrap_or_else(|e| e)
                    })
                }
            };
            self.confirm = None;
        } else if cancelled || !open {
            self.confirm = None;
        }
    }
}

/// Resolve a prevent-sleep checkbox toggle against the platform
/// result, returning the checkbox state to keep and the status to
/// show. A refused toggle reverts the checkbox: it used to stay
/// ticked on failure (and on non-Windows, where the call was a
/// no-op), claiming sleep was prevented while the machine could
/// still sleep.
fn prevent_sleep_toggle(enabled: bool, result: Result<(), String>) -> (bool, String) {
    match result {
        Ok(()) => (
            enabled,
            if enabled {
                "prevent sleep/display off enabled".into()
            } else {
                "prevent sleep/display off disabled".into()
            },
        ),
        Err(e) => (!enabled, e),
    }
}

/// What syncing the web server to the settings has to do, given
/// whether a server is currently running and whether it already
/// serves the configured bind/port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WebSyncAction {
    Start,
    Restart,
    Stop,
    None,
}

fn web_sync_action(enabled: bool, running: bool, endpoint_current: bool) -> WebSyncAction {
    match (enabled, running, endpoint_current) {
        (true, false, _) => WebSyncAction::Start,
        // Running but on the old bind/port: an edit must move the
        // server, not just persist for the next launch.
        (true, true, false) => WebSyncAction::Restart,
        (false, true, _) => WebSyncAction::Stop,
        _ => WebSyncAction::None,
    }
}

/// What syncing the tray icon to `hide_tray_icon` has to do,
/// given whether an icon currently exists. The setting used to be
/// read only at startup (and had no UI control), so hiding or
/// restoring the icon meant hand-editing settings.json and
/// restarting.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TraySyncAction {
    Create,
    Remove,
    None,
}

#[cfg(any(windows, test))]
fn tray_sync_action(hide_tray_icon: bool, tray_present: bool) -> TraySyncAction {
    match (hide_tray_icon, tray_present) {
        (false, false) => TraySyncAction::Create,
        (true, true) => TraySyncAction::Remove,
        _ => TraySyncAction::None,
    }
}

/// Status to show after asking the OS to open `url` in a browser
/// (Open GitHub, Open web monitor). `None` on success — the
/// browser window is feedback enough. On failure the result used
/// to be discarded with `let _ =`, so a machine with no default
/// browser (or a broken handler registration) made the click do
/// nothing at all, with no hint why and, for the web monitor, no
/// address to fall back to. The failure status carries the reason
/// and the full address so it can be copied into a browser by
/// hand; for the web monitor that address includes the token,
/// which the status line already shows when the server starts.
fn open_url_status(url: &str, result: std::io::Result<()>) -> Option<String> {
    result.err().map(|e| {
        format!("could not open a browser ({e}); copy this address into one manually: {url}")
    })
}

/// Queue a process action (end process/tree, set priority or
/// affinity) for the collector thread, returning the status to
/// show. `Err` carries the failure status when the collector
/// thread is gone: the send used to be discarded with `let _ =`,
/// so a dead collector still left the status claiming "ending
/// process…" / the new priority, and the affinity submenu showed
/// a mask that was never applied.
fn queue_collector_command(
    tx: &mpsc::Sender<CollectorCommand>,
    command: CollectorCommand,
    queued_status: String,
) -> Result<String, String> {
    tx.send(command).map(|()| queued_status).map_err(|_| {
        "collector is not running; the action was not performed (restart ResourcesMonitor)".into()
    })
}

/// Spawn a background job whose return value is the status
/// message to show when it finishes (toolbox actions, the update
/// check).
fn spawn_status_job(job: impl FnOnce() -> String + Send + 'static) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(job());
    });
    rx
}

/// Start a status job unless one is already in flight on `rx`.
/// Returns whether it started. Refusing the second start (instead
/// of replacing the receiver) keeps the first job's result from
/// being discarded and avoids duplicate work — parallel update
/// checks against the GitHub API, or two toolbox actions at once.
fn start_status_job(
    rx: &mut Option<mpsc::Receiver<String>>,
    job: impl FnOnce() -> String + Send + 'static,
) -> bool {
    if rx.is_some() {
        return false;
    }
    *rx = Some(spawn_status_job(job));
    true
}

/// Poll the status job in flight. Returns the status message
/// once the job finishes (or `failure_message` if its worker died
/// without sending, so the buttons are not left disabled for the
/// rest of the session); `None` while it is still running or none
/// was started. The receiver is cleared in both terminal cases.
fn poll_status_job(
    rx: &mut Option<mpsc::Receiver<String>>,
    failure_message: &str,
) -> Option<String> {
    let receiver = rx.as_ref()?;
    match receiver.try_recv() {
        Ok(message) => {
            *rx = None;
            Some(message)
        }
        Err(mpsc::TryRecvError::Disconnected) => {
            *rx = None;
            Some(failure_message.into())
        }
        Err(mpsc::TryRecvError::Empty) => None,
    }
}

/// Fold a theme-editor edit back into the theme list.
///
/// The entry being edited is identified by its name *before* the
/// edit (`previous_name`), not by the edited name: the editor
/// applies every frame's change immediately, so during a rename
/// each keystroke arrives here with a new name, and keying by that
/// name pushed one phantom theme per keystroke ("M", "Mi", "Min",
/// …) into the dropdown. Renaming onto a name another entry
/// already carries replaces that entry instead of leaving two
/// themes with the same name.
fn upsert_edited_theme(themes: &mut Vec<Theme>, previous_name: &str, theme: Theme) {
    if theme.name != previous_name {
        themes.retain(|t| t.name != theme.name);
    }
    if let Some(existing) = themes.iter_mut().find(|t| t.name == previous_name) {
        *existing = theme;
    } else {
        themes.push(theme);
    }
}

/// (plugin id, input key) pairs declared as secret/password inputs
/// across every plugin directory, for `Settings::secret_plugin_inputs`.
/// Used at startup (including the save-on-startup in `main`, which
/// runs before the app exists) so no save path can write a declared
/// secret to settings.json just because its key is innocuously named.
pub fn declared_secret_plugin_inputs(
    config_dir: &std::path::Path,
) -> std::collections::BTreeSet<(String, String)> {
    let plugin_dirs: Vec<PathBuf> = asset_dirs(config_dir)
        .iter()
        .map(|d| d.join("plugins"))
        .collect();
    let refs: Vec<&std::path::Path> = plugin_dirs.iter().map(|p| p.as_path()).collect();
    PluginEngine::load(&refs).secret_inputs()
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
    ui.vertical(|ui| {
        ui.set_min_width(150.0);
        ui.label(RichText::new(title).size(11.0).color(theme.muted_color()));
        ui.label(
            RichText::new(value)
                .family(egui::FontFamily::Monospace)
                .size(24.0)
                .color(theme.text_color()),
        );
        ui.label(
            RichText::new(subtitle)
                .size(11.0)
                .color(theme.muted_color()),
        );
    });
}
fn metric_bar(ui: &mut egui::Ui, fraction: f32, color: Color32, track: Color32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 2.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 1.0, track);
    let filled = fraction.clamp(0.0, 1.0);
    if filled > 0.0 {
        let mut fill_rect = rect;
        fill_rect.set_width((rect.width() * filled).max(2.0));
        painter.rect_filled(fill_rect, 1.0, color);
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
            | ("mem.committed", "Committed Memory")
            | ("disk.read", "Disk Read")
            | ("disk.write", "Disk Write")
            | ("disk.temp", "Disk Temperature")
            | ("disk.activity", "Disk Activity")
            | ("disk.queue", "Disk Queue Length")
            | ("net.down", "Download")
            | ("net.up", "Upload")
            | ("battery.percent", "Battery")
            | ("battery.power", "Battery Power")
            | ("battery.health", "Battery Health")
            | ("battery.cycles", "Battery Cycles")
            | ("battery.voltage", "Battery Voltage")
            | ("battery.current", "Battery Current")
            | ("fps", "FPS")
            | ("mobo.temp", "Motherboard")
            | ("case.fan", "Case Fan")
            | ("sys.processes", "Processes")
            | ("sys.threads", "Threads")
            | ("sys.handles", "Handles")
    )
}
/// Upper bound on points handed to a history chart. The chart is at
/// most a screen wide, so more points than this only cost copying
/// and line tessellation every frame.
const MAX_CHART_POINTS: usize = 720;

/// Extract one metric series from the history, downsampled to at
/// most [`MAX_CHART_POINTS`] points. Buckets keep their maximum, not
/// a stride sample or an average: for a resource monitor the spikes
/// are the story, and stride sampling silently drops a one-sample
/// 100% CPU spike while averaging flattens it. Non-finite values
/// (a sensor glitch recorded into history) become 0 instead of
/// poisoning the bucket maximum and the chart scale.
fn downsample_series(
    history: &[crate::model::HistoryPoint],
    value: impl Fn(&crate::model::HistoryPoint) -> f64,
) -> Vec<f64> {
    let sane = |point: &crate::model::HistoryPoint| {
        let v = value(point);
        if v.is_finite() { v } else { 0.0 }
    };
    if history.len() <= MAX_CHART_POINTS {
        return history.iter().map(sane).collect();
    }
    let bucket = history.len().div_ceil(MAX_CHART_POINTS);
    history
        .chunks(bucket)
        .map(|chunk| chunk.iter().map(sane).fold(f64::NEG_INFINITY, f64::max))
        .collect()
}
fn chart(ui: &mut egui::Ui, label: &str, values: &[f64], fixed_max: f64, color: Color32) {
    ui.label(RichText::new(label).size(11.0));
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 120.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);

    for i in 1..4 {
        let y = rect.top() + rect.height() * i as f32 / 4.0;
        painter.line_segment(
            [
                egui::pos2(rect.left() + 6.0, y),
                egui::pos2(rect.right() - 6.0, y),
            ],
            Stroke::new(1.0, with_alpha(color, 0.12)),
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
    painter.add(egui::Shape::line(points.clone(), Stroke::new(1.5, color)));
    if let Some(last) = points.last() {
        painter.circle_filled(*last, 2.0, color);
    }
    if response.hovered() {
        response.on_hover_text(format!("max {max:.1}"));
    }
}
fn format_metric(key: &str, value: f64, snapshot: &Snapshot, settings: &Settings) -> (String, f32) {
    match key {
        "cpu.load" | "gpu.load" | "gpu.vram" | "disk.activity" | "battery.percent"
        | "battery.health" => (format!("{value:.1}"), (value / 100.0) as f32),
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
        // Committed charge: bytes, bar against the commit limit.
        "mem.committed" => (
            format_bytes(value as u64),
            snapshot.memory.commit_percent().unwrap_or(0.0) / 100.0,
        ),
        // System totals: plain counts, bars scaled to busy-desktop
        // magnitudes so movement stays visible.
        "sys.processes" => (format!("{value:.0}"), (value / 500.0) as f32),
        "sys.threads" => (format!("{value:.0}"), (value / 10_000.0) as f32),
        "sys.handles" => (format!("{value:.0}"), (value / 500_000.0) as f32),
        "cpu.temp" | "gpu.temp" | "disk.temp" | "mobo.temp" => {
            (format!("{value:.0}"), (value / 110.0) as f32)
        }
        "cpu.clock" | "gpu.clock" => (format!("{value:.0}"), (value / 6000.0) as f32),
        // Signed: positive while charging, negative while discharging.
        "battery.power" => (format!("{value:+.1}"), (value.abs() / 100.0) as f32),
        // Cycle count: plain integer, bar scaled to 1000 cycles.
        "battery.cycles" => (format!("{value:.0}"), (value / 1000.0) as f32),
        // Terminal voltage: two decimals, bar scaled to 20 V.
        "battery.voltage" => (format!("{value:.2}"), (value / 20.0) as f32),
        // Signed like power: positive charging, negative discharging.
        "battery.current" => (format!("{value:+.2}"), (value.abs() / 5.0) as f32),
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
    // Battery health and charge are inverted: low is bad. A full
    // battery must not render as critical while an empty one looks
    // fine.
    if key == "battery.health" {
        return if value < 60.0 {
            theme.crit_color()
        } else if value < 80.0 {
            theme.warn_color()
        } else {
            theme.text_color()
        };
    }
    if key == "battery.percent" {
        return if value < 10.0 {
            theme.crit_color()
        } else if value < 20.0 {
            theme.warn_color()
        } else {
            theme.text_color()
        };
    }
    // Only metrics whose unit matches a configured threshold get an
    // alarm color. Everything else — clocks (MHz), power (W), fans
    // (RPM), FPS, byte counts, cycle count, plugin values of unknown
    // unit — stays neutral: the load thresholds (60/85 %) used to be
    // the fallback for all of them, so a 4.2 GHz clock, a 2000 RPM
    // fan, 144 FPS and a 95 % battery all rendered permanently red.
    let (warn, crit) = match key {
        "cpu.temp" | "gpu.temp" | "disk.temp" | "mobo.temp" => {
            (settings.thresholds.temp_warn, settings.thresholds.temp_crit)
        }
        "disk.read" | "disk.write" => (
            settings.thresholds.disk_warn_mb * 1024.0 * 1024.0,
            settings.thresholds.disk_crit_mb * 1024.0 * 1024.0,
        ),
        // Sustained average queue above ~4 means requests are waiting.
        "disk.queue" => (4.0, 8.0),
        "net.up" => (
            settings.thresholds.net_up_warn_mb * 1024.0 * 1024.0,
            settings.thresholds.net_up_crit_mb * 1024.0 * 1024.0,
        ),
        "net.down" => (
            settings.thresholds.net_down_warn_mb * 1024.0 * 1024.0,
            settings.thresholds.net_down_crit_mb * 1024.0 * 1024.0,
        ),
        "cpu.load" | "gpu.load" | "gpu.vram" | "mem.load" | "disk.activity" => {
            (settings.thresholds.load_warn, settings.thresholds.load_crit)
        }
        _ => return theme.text_color(),
    };
    if value >= crit {
        theme.crit_color()
    } else if value >= warn {
        theme.warn_color()
    } else {
        theme.text_color()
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

#[cfg(test)]
mod app_tests {
    use super::{
        CollectorCommand, DisplayMode, Duration, Instant, MAX_CHART_POINTS, SETTINGS_SAVE_DEBOUNCE,
        SNAPSHOT_QUEUE_CAPACITY, Settings, Snapshot, SnapshotQueue, Theme, TraySyncAction, Vec2,
        WEB_HISTORY_SYNC_INTERVAL, WebSyncAction, clamped_window_position, downsample_series, egui,
        history_sync_due, mpsc, open_url_status, poll_status_job, prevent_sleep_toggle,
        queue_collector_command, settings_save_due, spawn_status_job, start_status_job,
        threshold_color, tray_sync_action, upsert_edited_theme, web_sync_action,
        window_position_changed, window_target,
    };

    fn rect(x: f32, y: f32, width: f32, height: f32) -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(x, y), Vec2::new(width, height))
    }

    #[test]
    fn web_history_sync_is_throttled_but_pruning_is_immediate() {
        let t0 = Instant::now();
        // Never synced: due.
        assert!(history_sync_due(None, t0, 0));
        // Growing history inside the interval: not due, so the
        // per-sample sync does not re-clone the whole history.
        assert!(!history_sync_due(
            Some((t0, 100)),
            t0 + Duration::from_secs(1),
            101
        ));
        // Interval elapsed: due.
        assert!(history_sync_due(
            Some((t0, 100)),
            t0 + WEB_HISTORY_SYNC_INTERVAL,
            115
        ));
        // Retention pruning shrank the history: due immediately,
        // pruned points must not keep being served.
        assert!(history_sync_due(
            Some((t0, 100_000)),
            t0 + Duration::from_secs(1),
            10
        ));
    }
    #[test]
    fn clamp_to_screen_keeps_secondary_monitor_placement() {
        // Virtual screen spanning two 1920×1080 monitors: a panel on
        // the secondary is inside the bounds and must not be yanked
        // back to the primary (clamping into [0, monitor_size] would).
        let bounds = rect(0.0, 0.0, 3840.0, 1080.0);
        assert_eq!(
            clamped_window_position(rect(2000.0, 100.0, 280.0, 620.0), bounds),
            None
        );
        // Sub-point overflow from DPI rounding is left alone so the
        // clamp cannot fight the OS every frame.
        assert_eq!(
            clamped_window_position(rect(-0.5, 100.0, 280.0, 620.0), bounds),
            None
        );
    }

    #[test]
    fn clamp_to_screen_rescues_off_screen_window() {
        // Position saved on a monitor that is no longer attached:
        // entirely right of / below the remaining 1920×1080 screen.
        let bounds = rect(0.0, 0.0, 1920.0, 1080.0);
        assert_eq!(
            clamped_window_position(rect(5000.0, 2000.0, 280.0, 620.0), bounds),
            Some(egui::pos2(1920.0 - 280.0, 1080.0 - 620.0))
        );
        // Partial overflow past the left/top of a virtual screen
        // whose left monitor has negative coordinates.
        let bounds = rect(-1920.0, -200.0, 3840.0, 1280.0);
        assert_eq!(
            clamped_window_position(rect(-2000.0, -260.0, 280.0, 620.0), bounds),
            Some(egui::pos2(-1920.0, -200.0))
        );
        // A window larger than the bounds pins to the top-left
        // instead of clamping with min > max.
        assert_eq!(
            clamped_window_position(rect(100.0, 100.0, 4000.0, 2000.0), bounds),
            Some(egui::pos2(-1920.0, -200.0))
        );
    }

    fn settings(mode: DisplayMode) -> Settings {
        Settings {
            mode,
            ..Default::default()
        }
    }

    #[test]
    fn unchanged_target_is_not_resent_so_dashboard_can_resize() {
        // The dashboard target is constant frame to frame: apply_window
        // sends it once on entering the mode and then leaves the window
        // alone, so a user resize/maximise is not forced back.
        let s = settings(DisplayMode::Dashboard);
        let monitor = Vec2::new(1920.0, 1080.0);
        let first = window_target(&s, false, 0, 24.0, monitor);
        let second = window_target(&s, false, 0, 24.0, monitor);
        assert_eq!(first, second);
        assert_eq!(first.size, Vec2::new(1180.0, 760.0));
        assert!(first.decorations);
        assert_eq!(first.position, None);
        // Entering another mode is a new target and is applied.
        let panel = window_target(&settings(DisplayMode::Panel), false, 10, 24.0, monitor);
        assert_ne!(first, panel);
        assert!(!panel.decorations);
    }

    #[test]
    fn panel_height_tracks_metrics_and_collapse_without_panicking() {
        let s = settings(DisplayMode::Panel);
        let monitor = Vec2::new(1920.0, 1080.0);
        let few = window_target(&s, false, 2, 24.0, monitor);
        let many = window_target(&s, false, 20, 24.0, monitor);
        assert_eq!(few.size.y, 260.0);
        assert_eq!(many.size.y, 20.0 * 24.0 + 110.0);
        assert_ne!(few, many);
        let collapsed = window_target(&s, true, 20, 24.0, monitor);
        assert_eq!(collapsed.size.y, 28.0);
        // A monitor shorter than 300 points (small display, large UI
        // scale) used to panic in clamp(260, monitor.y - 40).
        let tiny = window_target(&s, false, 20, 24.0, Vec2::new(800.0, 240.0));
        assert_eq!(tiny.size.y, 200.0);
    }

    #[test]
    fn taskbar_target_moves_only_when_inputs_change() {
        let mut s = settings(DisplayMode::Taskbar);
        let monitor = Vec2::new(1920.0, 1080.0);
        let first = window_target(&s, false, 0, 24.0, monitor);
        assert_eq!(first, window_target(&s, false, 0, 24.0, monitor));
        assert!(first.position.is_some());
        s.taskbar_offset = 48.0;
        assert_ne!(first, window_target(&s, false, 0, 24.0, monitor));
        // A different monitor size repositions/resizes the strip.
        assert_ne!(
            first,
            window_target(&s, false, 0, 24.0, Vec2::new(2560.0, 1440.0))
        );
    }

    #[test]
    fn snapshot_queue_is_bounded_and_keeps_newest() {
        let queue = SnapshotQueue::default();
        let at = |ms: i64| Snapshot {
            timestamp_unix_ms: ms,
            ..Default::default()
        };
        // Under capacity nothing is dropped and order is preserved.
        queue.push(at(1));
        queue.push(at(2));
        let drained: Vec<i64> = queue.drain().iter().map(|s| s.timestamp_unix_ms).collect();
        assert_eq!(drained, vec![1, 2]);
        assert!(queue.drain().is_empty());
        // A UI that does not poll (minimized/hidden) must not let
        // snapshots accumulate without bound: only the newest
        // SNAPSHOT_QUEUE_CAPACITY survive, oldest dropped first.
        for ms in 0..(SNAPSHOT_QUEUE_CAPACITY as i64 + 5) {
            queue.push(at(ms));
        }
        let drained: Vec<i64> = queue.drain().iter().map(|s| s.timestamp_unix_ms).collect();
        assert_eq!(drained.len(), SNAPSHOT_QUEUE_CAPACITY);
        assert_eq!(drained.first(), Some(&5));
        assert_eq!(drained.last(), Some(&(SNAPSHOT_QUEUE_CAPACITY as i64 + 4)));
    }

    #[test]
    fn threshold_colors_only_apply_to_matching_units() {
        let settings = Settings::default();
        let theme = Theme::default();
        let color = |key: &str, value: f64| threshold_color(key, value, &settings, &theme);
        // Percentage loads still use the load thresholds (60/85).
        assert_eq!(color("cpu.load", 50.0), theme.text_color());
        assert_eq!(color("cpu.load", 70.0), theme.warn_color());
        assert_eq!(color("mem.load", 90.0), theme.crit_color());
        assert_eq!(color("disk.activity", 90.0), theme.crit_color());
        // Temperatures use the temperature thresholds (65/80 °C).
        assert_eq!(color("cpu.temp", 70.0), theme.warn_color());
        assert_eq!(color("gpu.temp", 85.0), theme.crit_color());
        // Non-percentage units must not fall through to the load
        // thresholds: these ordinary readings used to render red.
        for (key, value) in [
            ("cpu.clock", 4200.0),
            ("gpu.clock", 2500.0),
            ("cpu.power", 125.0),
            ("gpu.power", 320.0),
            ("cpu.fan", 2000.0),
            ("case.fan", 1200.0),
            ("fps", 144.0),
            ("mem.used", 16.0 * 1024.0 * 1024.0 * 1024.0),
            ("battery.power", -45.0),
            ("plugin.example.value", 999.0),
        ] {
            assert_eq!(color(key, value), theme.text_color(), "{key}");
        }
    }

    #[test]
    fn battery_charge_alarms_when_low_not_when_full() {
        let settings = Settings::default();
        let theme = Theme::default();
        let color = |value: f64| threshold_color("battery.percent", value, &settings, &theme);
        assert_eq!(color(95.0), theme.text_color());
        assert_eq!(color(50.0), theme.text_color());
        assert_eq!(color(15.0), theme.warn_color());
        assert_eq!(color(5.0), theme.crit_color());
    }

    #[test]
    fn history_series_downsampling_bounds_points_and_keeps_spikes() {
        let point = |cpu: f32| crate::model::HistoryPoint {
            timestamp_unix_ms: 0,
            cpu_percent: cpu,
            cpu_temp_c: None,
            gpu_percent: None,
            gpu_temp_c: None,
            memory_percent: 0.0,
            disk_read_bps: 0.0,
            disk_write_bps: 0.0,
            net_down_bps: 0.0,
            net_up_bps: 0.0,
            fps: None,
            battery_percent: None,
        };
        // Short histories pass through untouched.
        let short: Vec<_> = [1.0, 2.0, 3.0].into_iter().map(point).collect();
        assert_eq!(
            downsample_series(&short, |p| p.cpu_percent as f64),
            vec![1.0, 2.0, 3.0]
        );
        assert!(downsample_series(&[], |p| p.cpu_percent as f64).is_empty());
        // A full 100k history is bounded for the chart, and a
        // one-sample spike survives as its bucket maximum instead
        // of being stride-sampled or averaged away.
        let mut long: Vec<_> = (0..100_000).map(|_| point(10.0)).collect();
        long[50_001] = point(100.0);
        let series = downsample_series(&long, |p| p.cpu_percent as f64);
        assert!(series.len() <= MAX_CHART_POINTS, "{}", series.len());
        assert!(series.contains(&100.0), "spike lost: {series:?}");
        // A non-finite glitch recorded into history must not poison
        // the bucket maximum or the chart scale.
        long[50_002] = point(f32::NAN);
        let series = downsample_series(&long, |p| p.cpu_percent as f64);
        assert!(series.iter().all(|v| v.is_finite()));
        assert!(series.contains(&100.0));
    }

    #[test]
    fn settings_save_waits_for_a_quiet_period() {
        let t0 = Instant::now();
        // Nothing pending: never due.
        assert!(!settings_save_due(None, t0));
        // Mid-drag: each frame's change re-arms the timer, so the
        // write must not fire while changes keep arriving inside
        // the debounce window — previously every frame of a slider
        // drag serialized, wrote and fsynced settings.json.
        assert!(!settings_save_due(Some(t0), t0));
        assert!(!settings_save_due(
            Some(t0),
            t0 + SETTINGS_SAVE_DEBOUNCE - Duration::from_millis(1)
        ));
        // Quiet for the full debounce: one write for the whole drag.
        assert!(settings_save_due(Some(t0), t0 + SETTINGS_SAVE_DEBOUNCE));
        assert!(settings_save_due(
            Some(t0),
            t0 + SETTINGS_SAVE_DEBOUNCE + Duration::from_secs(5)
        ));
    }

    #[test]
    fn theme_rename_does_not_leave_phantom_entries() {
        let named = |name: &str| Theme {
            name: name.into(),
            ..Theme::minimal_light()
        };
        let mut themes = vec![named("Minimal Light"), named("Minimal Dark")];
        // The editor applies each keystroke immediately; folding by
        // the pre-edit name keeps one entry through the whole
        // rename instead of one phantom per intermediate name.
        let mut previous = "Minimal Light".to_string();
        for intermediate in ["M", "Mi", "Min", "Mine"] {
            upsert_edited_theme(&mut themes, &previous, named(intermediate));
            previous = intermediate.into();
            assert_eq!(themes.len(), 2, "after typing {intermediate}");
        }
        let names: Vec<&str> = themes.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Mine", "Minimal Dark"]);
        // A same-name edit (colour/slider) replaces in place.
        let mut edited = named("Mine");
        edited.accent = "#FF0000".into();
        upsert_edited_theme(&mut themes, "Mine", edited);
        assert_eq!(themes.len(), 2);
        assert_eq!(themes[0].accent, "#FF0000");
        // Renaming onto an existing name replaces that entry rather
        // than leaving two themes answering to it.
        upsert_edited_theme(&mut themes, "Mine", named("Minimal Dark"));
        assert_eq!(themes.len(), 1);
        assert_eq!(themes[0].name, "Minimal Dark");
    }

    #[test]
    fn window_position_change_ignores_subpixel_jitter() {
        // Nothing saved yet: always persist the first position.
        assert!(window_position_changed(None, [100.0, 200.0]));
        // Same spot, and DPI-scaling jitter around it: no write.
        assert!(!window_position_changed(
            Some([100.0, 200.0]),
            [100.0, 200.0]
        ));
        assert!(!window_position_changed(
            Some([100.0, 200.0]),
            [100.4, 199.6]
        ));
        assert!(!window_position_changed(
            Some([100.0, 200.0]),
            [101.0, 201.0]
        ));
        // A real move on either axis counts.
        assert!(window_position_changed(
            Some([100.0, 200.0]),
            [102.0, 200.0]
        ));
        assert!(window_position_changed(
            Some([100.0, 200.0]),
            [100.0, 150.0]
        ));
    }

    #[test]
    fn status_job_is_single_flight_reports_once_and_clears() {
        // No job: nothing to report.
        let mut rx: Option<mpsc::Receiver<String>> = None;
        assert_eq!(
            poll_status_job(&mut rx, "toolbox action failed unexpectedly"),
            None
        );

        // Still running: receiver stays so the buttons remain
        // disabled and the result is not lost.
        let (tx, receiver) = mpsc::channel::<String>();
        let mut rx = Some(receiver);
        assert_eq!(
            poll_status_job(&mut rx, "toolbox action failed unexpectedly"),
            None
        );
        assert!(rx.is_some());

        // Finished: the job's message is reported exactly once.
        tx.send("Removed 3 temporary files".into()).unwrap();
        assert_eq!(
            poll_status_job(&mut rx, "toolbox action failed unexpectedly").as_deref(),
            Some("Removed 3 temporary files")
        );
        assert!(rx.is_none());
        assert_eq!(
            poll_status_job(&mut rx, "toolbox action failed unexpectedly"),
            None
        );

        // Worker died without sending (panic): report the failure
        // and clear instead of disabling the toolbox forever.
        let (tx, receiver) = mpsc::channel::<String>();
        drop(tx);
        let mut rx = Some(receiver);
        assert_eq!(
            poll_status_job(&mut rx, "toolbox action failed unexpectedly").as_deref(),
            Some("toolbox action failed unexpectedly")
        );
        assert!(rx.is_none());

        // The spawned form delivers the job's return value.
        let mut rx = Some(spawn_status_job(|| "done".into()));
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(message) = poll_status_job(&mut rx, "toolbox action failed unexpectedly") {
                assert_eq!(message, "done");
                break;
            }
            assert!(Instant::now() < deadline, "toolbox job never reported");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(rx.is_none());

        // Single-flight: a second start while one is in flight is
        // refused and does not replace the receiver, so the first
        // job's result still lands (the update check used to spawn
        // a parallel request and discard it). After it reports, a
        // new job may start.
        let mut rx: Option<mpsc::Receiver<String>> = None;
        let (release_tx, release_rx) = mpsc::channel::<()>();
        assert!(start_status_job(&mut rx, move || {
            let _ = release_rx.recv();
            "first".into()
        }));
        assert!(!start_status_job(&mut rx, || "second".into()));
        release_tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(message) = poll_status_job(&mut rx, "toolbox action failed unexpectedly") {
                assert_eq!(message, "first");
                break;
            }
            assert!(Instant::now() < deadline, "first job never reported");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(start_status_job(&mut rx, || "third".into()));
    }

    #[test]
    fn collector_command_reports_a_dead_collector_instead_of_claiming_success() {
        // Live collector: the command is queued and the caller's
        // in-progress status is shown.
        let (tx, rx) = mpsc::channel();
        assert_eq!(
            queue_collector_command(&tx, CollectorCommand::Kill(42, 7), "ending process…".into()),
            Ok("ending process…".into())
        );
        assert_eq!(rx.recv().unwrap(), CollectorCommand::Kill(42, 7));

        // Collector thread gone: report that nothing was done
        // instead of the in-progress/success wording, so e.g. an
        // end-process click is not mistaken for a kill in flight.
        drop(rx);
        let status = queue_collector_command(
            &tx,
            CollectorCommand::KillTree(42, 7),
            "ending process tree…".into(),
        )
        .unwrap_err();
        assert!(status.contains("not performed"), "{status}");
    }

    #[test]
    fn a_refused_prevent_sleep_toggle_reverts_the_checkbox() {
        // Applied: the checkbox keeps the new state.
        let (keep, status) = prevent_sleep_toggle(true, Ok(()));
        assert!(keep);
        assert!(status.contains("enabled"), "{status}");
        let (keep, status) = prevent_sleep_toggle(false, Ok(()));
        assert!(!keep);
        assert!(status.contains("disabled"), "{status}");
        // Refused (e.g. non-Windows, or SetThreadExecutionState
        // failing): the checkbox reverts instead of claiming sleep
        // is prevented, and the reason reaches the status line.
        let (keep, status) = prevent_sleep_toggle(true, Err("only supported on Windows".into()));
        assert!(!keep);
        assert!(status.contains("only supported"), "{status}");
        // A failed release keeps it ticked: prevention may still
        // be active.
        let (keep, _) = prevent_sleep_toggle(false, Err("may still be active".into()));
        assert!(keep);
    }

    #[test]
    fn a_failed_browser_open_reports_the_reason_and_the_address() {
        // Success: no status change, the browser is the feedback.
        assert_eq!(open_url_status("https://example.invalid/", Ok(())), None);
        // Failure (no default browser, broken handler): the click
        // used to do nothing at all. Now the reason and the full
        // address reach the status line for manual copying.
        let status = open_url_status(
            "http://127.0.0.1:8765/?token=abc",
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no default browser",
            )),
        )
        .unwrap();
        assert!(status.contains("no default browser"), "{status}");
        assert!(
            status.contains("http://127.0.0.1:8765/?token=abc"),
            "{status}"
        );
    }

    #[test]
    fn web_checkbox_and_server_stay_in_sync() {
        // Checking the box starts a server that is not running;
        // unchecking stops one that is. The checkbox used to only
        // persist the flag, so unchecking left the server serving
        // while the UI claimed it was disabled.
        assert_eq!(web_sync_action(true, false, false), WebSyncAction::Start);
        assert_eq!(web_sync_action(false, true, true), WebSyncAction::Stop);
        assert_eq!(web_sync_action(false, true, false), WebSyncAction::Stop);
        assert_eq!(web_sync_action(true, true, true), WebSyncAction::None);
        assert_eq!(web_sync_action(false, false, false), WebSyncAction::None);
        // Editing the bind/port of a running server restarts it on
        // the new endpoint instead of only persisting the values
        // (narrowing a LAN bind to loopback used to leave the
        // server LAN-reachable until the next launch).
        assert_eq!(web_sync_action(true, true, false), WebSyncAction::Restart);
    }

    #[test]
    fn tray_icon_follows_the_hide_setting() {
        // Unhiding with no icon creates one; hiding with an icon
        // removes it. The setting used to be startup-only with no
        // UI control, so neither could happen without editing
        // settings.json and restarting.
        assert_eq!(tray_sync_action(false, false), TraySyncAction::Create);
        assert_eq!(tray_sync_action(true, true), TraySyncAction::Remove);
        assert_eq!(tray_sync_action(false, true), TraySyncAction::None);
        assert_eq!(tray_sync_action(true, false), TraySyncAction::None);
    }
}
