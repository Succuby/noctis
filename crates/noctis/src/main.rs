#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod archive;
mod bin;
mod control;
mod fileops;
mod folder;
mod icons;
mod instance;
mod listing;
mod preview;
mod settings;
mod shellmenu;
mod target;
mod tasks;
mod win;

use eframe::egui;
use noctis_shell::{APP_NAME, integration, theme};
use std::sync::atomic::Ordering;
use target::Target;

fn main() {
    let mut args: Vec<String> =
        std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    match args.first().map(String::as_str) {
        Some("--shell-menu") => {
            if let Err(e) = shellmenu::run(&args[1..]) {
                win::error_box(&format!("Windows can't show its menu here: {}", win::message(&e)));
            }
            return;
        }
        // One change with administrator rights, asked for by the Control Panel.
        Some("--admin-do") => std::process::exit(control::admin::helper(args.get(1).map_or("", String::as_str))),
        Some("--hotkey") => return instance::run_hotkey_helper(),
        Some("--restore-explorer") => {
            if let Err(e) = integration::restore(&Default::default()) {
                win::error_box(&format!("Can't restore File Explorer: {e}"));
            }
            return;
        }
        _ => {}
    }
    // Restarted as administrator: a window of its own, not the old one's.
    let elevated = args.first().is_some_and(|a| a == "--elevated");
    if elevated {
        args = vec!["--taskmgr".into()];
    }
    let start = target::parse(&args);
    if let Target::Explorer(p) = &start {
        // Control Panel and the like: no window of ours is needed.
        if let Err(e) = target::to_explorer(p) {
            win::error_box(&e);
        }
        return;
    }
    // An administrator window stays by itself: later starts have no access to it.
    let lock = if elevated { None } else { instance::StartLock::take() };
    if !elevated && instance::send(&encode(&start)) {
        return;
    }
    if let Err(e) = run(start, elevated, lock) {
        win::error_box(&format!("{APP_NAME} can't start: {e}"));
    }
}

fn encode(t: &Target) -> String {
    match t {
        Target::Show | Target::Explorer(_) => "show".into(),
        Target::Home => "home".into(),
        Target::Tasks => "tasks".into(),
        Target::Control => "control".into(),
        Target::Bin => "bin".into(),
        Target::Dir(p) => format!("dir {}", p.display()),
        Target::Select(p) => format!("select {}", p.display()),
    }
}
fn decode(s: &str) -> Option<Target> {
    Some(match s.split_once(' ') {
        Some(("dir", p)) => Target::Dir(p.into()),
        Some(("select", p)) => Target::Select(p.into()),
        _ => match s {
            "show" => Target::Show,
            "home" => Target::Home,
            "tasks" => Target::Tasks,
            "control" => Target::Control,
            "bin" => Target::Bin,
            _ => return None,
        },
    })
}

fn run(start: Target, elevated: bool, lock: Option<instance::StartLock>) -> eframe::Result {
    let size = settings::load().window.unwrap_or([1240.0, 780.0]);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(APP_NAME)
            .with_inner_size([size[0].clamp(640.0, 3800.0), size[1].clamp(420.0, 2100.0)])
            .with_min_inner_size([640.0, 420.0])
            .with_icon(theme::window_icon()),
        // Ctrl+C/X/V are file commands here; the app turns them into text ones itself.
        clipboard_shortcuts: false,
        centered: true,
        ..Default::default()
    };
    eframe::run_native(
        APP_NAME,
        options,
        Box::new(move |cc| {
            use windows::Win32::Foundation::HWND;
            if let Some(h) = hwnd(cc) {
                win::MAIN_WINDOW.store(h, Ordering::Relaxed);
                win::style_title_bar(HWND(h as *mut _));
            }
            let (tx, rx) = std::sync::mpsc::channel();
            let (tx2, ctx) = (tx.clone(), cc.egui_ctx.clone());
            if !elevated {
                instance::listen(move |m| {
                    if let Some(t) = decode(&m) {
                        let _ = tx2.send(app::Msg::Open(t));
                        ctx.request_repaint();
                    }
                });
            }
            drop(lock);
            Ok(Box::new(app::App::new(cc, start, tx, rx)))
        }),
    )
}

fn hwnd(cc: &eframe::CreationContext<'_>) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}
