#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use eframe::egui::{Vec2, ViewportBuilder};
use resources_monitor::app::{ResourcesApp, declared_secret_plugin_inputs};
use resources_monitor::collector::Collector;
use resources_monitor::config::{DisplayMode, Settings, app_dirs};
use resources_monitor::platform;

const USAGE: &str = "Usage: resources-monitor [--minimized] [--dashboard|--panel|--horizontal|--taskbar]\n       resources-monitor --self-test\n       resources-monitor --snapshot-json\n       resources-monitor --version";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Run,
    Help,
    Version,
    Snapshot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cli {
    action: Action,
    minimized: bool,
    mode: Option<DisplayMode>,
}

/// Parse the command line strictly. Unknown arguments used to be
/// silently ignored, so a typo in a shortcut or scheduled task
/// (`--minimised`, `--dashbord`) launched the GUI in the saved
/// mode instead of reporting the mistake — and with no console in
/// the Windows release build, nothing said why. Mode flags also
/// resolved in code order rather than argument order, so
/// `--taskbar --panel` opened the taskbar strip. Now an unknown
/// argument is an error and the last mode flag wins.
fn parse_args(args: &[String]) -> Result<Cli, String> {
    let mut cli = Cli {
        action: Action::Run,
        minimized: false,
        mode: None,
    };
    for arg in args {
        match arg.as_str() {
            "--help" | "-h" => cli.action = Action::Help,
            "--version" | "-V" => cli.action = Action::Version,
            "--self-test" | "--snapshot-json" => cli.action = Action::Snapshot,
            "--minimized" => cli.minimized = true,
            "--dashboard" => cli.mode = Some(DisplayMode::Dashboard),
            "--panel" => cli.mode = Some(DisplayMode::Panel),
            "--horizontal" => cli.mode = Some(DisplayMode::Horizontal),
            "--taskbar" => cli.mode = Some(DisplayMode::Taskbar),
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(cli)
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cli = match parse_args(&args) {
        Ok(cli) => cli,
        Err(e) => {
            eprintln!("{e}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    match cli.action {
        Action::Help => {
            println!("ResourcesMonitor {}\n\n{USAGE}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Action::Version => {
            println!("resources-monitor {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Action::Snapshot => {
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
        Action::Run => {}
    }
    if !platform::acquire_single_instance() {
        // Bring the running instance forward instead of exiting
        // silently (the release build has no console for the
        // message): double-clicking the shortcut while the panel
        // is hidden in the tray should show it, like a tray click.
        // An explicit `--minimized` launch asks for no window, so
        // it does not disturb the running instance either.
        if !cli.minimized {
            platform::signal_existing_instance();
        }
        eprintln!("ResourcesMonitor is already running.");
        return Ok(());
    }
    let minimized = cli.minimized;
    let (config_dir, _) = app_dirs();
    let mut settings = Settings::load(&config_dir.join("settings.json"));
    if let Some(mode) = cli.mode {
        settings.mode = mode;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Cli, String> {
        parse_args(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn no_args_runs_with_saved_mode() {
        assert_eq!(
            parse(&[]).unwrap(),
            Cli {
                action: Action::Run,
                minimized: false,
                mode: None,
            }
        );
    }

    #[test]
    fn unknown_argument_is_an_error_not_a_silent_launch() {
        // The typo'd flag must be named so the shortcut/scheduled
        // task can be fixed; it used to be ignored entirely.
        assert_eq!(
            parse(&["--minimised"]).unwrap_err(),
            "unknown argument: --minimised"
        );
        assert!(parse(&["--panel", "extra"]).is_err());
        // An unknown argument is not masked by a valid one.
        assert!(parse(&["--help", "--bogus"]).is_err());
    }

    #[test]
    fn last_mode_flag_wins() {
        assert_eq!(
            parse(&["--taskbar", "--panel"]).unwrap().mode,
            Some(DisplayMode::Panel)
        );
        assert_eq!(
            parse(&["--panel", "--taskbar"]).unwrap().mode,
            Some(DisplayMode::Taskbar)
        );
    }

    #[test]
    fn known_flags_parse() {
        let cli = parse(&["--minimized", "--dashboard"]).unwrap();
        assert_eq!(cli.action, Action::Run);
        assert!(cli.minimized);
        assert_eq!(cli.mode, Some(DisplayMode::Dashboard));
        assert_eq!(parse(&["-h"]).unwrap().action, Action::Help);
        assert_eq!(parse(&["-V"]).unwrap().action, Action::Version);
        assert_eq!(parse(&["--self-test"]).unwrap().action, Action::Snapshot);
        assert_eq!(
            parse(&["--snapshot-json"]).unwrap().action,
            Action::Snapshot
        );
    }
}
