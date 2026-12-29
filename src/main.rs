#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use eframe::egui::{Vec2, ViewportBuilder};
use resources_monitor::app::{ResourcesApp, declared_secret_plugin_inputs};
use resources_monitor::collector::Collector;
use resources_monitor::config::{DisplayMode, Settings, app_dirs};
use resources_monitor::platform;

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "ResourcesMonitor {}\n\nUsage: resources-monitor [--minimized] [--dashboard|--panel|--horizontal|--taskbar]\n       resources-monitor --self-test\n       resources-monitor --snapshot-json\n       resources-monitor --version",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(());
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("resources-monitor {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args
        .iter()
        .any(|a| a == "--self-test" || a == "--snapshot-json")
    {
        let (config_dir, _) = app_dirs();
        let settings = Settings::load(&config_dir.join("settings.json"));
        let mut collector = Collector::new();
        let _ = collector.collect(&settings);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let snapshot = collector.collect(&settings);
        println!(
            "{}",
            serde_json::to_string_pretty(&snapshot).unwrap_or_else(|_| "{}".into())
        );
        return Ok(());
    }
    if !platform::acquire_single_instance() {
        eprintln!("ResourcesMonitor is already running.");
        return Ok(());
    }
    let minimized = args.iter().any(|a| a == "--minimized");
    let (config_dir, _) = app_dirs();
    let mut settings = Settings::load(&config_dir.join("settings.json"));
    if args.iter().any(|a| a == "--dashboard") {
        settings.mode = DisplayMode::Dashboard;
    }
    if args.iter().any(|a| a == "--panel") {
        settings.mode = DisplayMode::Panel;
    }
    if args.iter().any(|a| a == "--horizontal") {
        settings.mode = DisplayMode::Horizontal;
    }
    if args.iter().any(|a| a == "--taskbar") {
        settings.mode = DisplayMode::Taskbar;
    }
    // Register declared secret plugin inputs before this first save
    // so it cannot persist one whose key name slips past the
    // credential-name heuristic.
    settings.secret_plugin_inputs = declared_secret_plugin_inputs(&config_dir);
    let _ = settings.save(&config_dir.join("settings.json"));
    let size = match settings.mode {
        DisplayMode::Dashboard => Vec2::new(1180.0, 760.0),
        DisplayMode::Horizontal => Vec2::new(900.0, 96.0),
        DisplayMode::Taskbar => Vec2::new(760.0, 42.0),
        DisplayMode::Panel => Vec2::new(settings.panel_width, 620.0),
    };
    let mut viewport = ViewportBuilder::default()
        .with_title("ResourcesMonitor")
        .with_inner_size(size)
        .with_min_inner_size(Vec2::new(240.0, 36.0))
        .with_decorations(settings.mode == DisplayMode::Dashboard)
        .with_transparent(true)
        .with_taskbar(settings.mode == DisplayMode::Dashboard)
        .with_visible(!minimized)
        .with_resizable(true);
    if settings.always_on_top {
        viewport = viewport.with_always_on_top();
    }
    if let Some([x, y]) = settings.window_position {
        viewport = viewport.with_position([x, y]);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "ResourcesMonitor",
        options,
        Box::new(move |cc| {
            // egui ships no CJK glyphs; load a system font so Chinese
            // text does not render as tofu boxes.
            let _ = resources_monitor::fonts::install_cjk_font(&cc.egui_ctx);
            Ok(Box::new(ResourcesApp::new(minimized)))
        }),
    )
}
