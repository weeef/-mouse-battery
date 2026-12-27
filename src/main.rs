//! Mouse Battery - shows your wireless mouse's battery level on the Windows taskbar.
//!
//! Run normally:          MouseBattery.exe
//! One-shot check:        MouseBattery.exe --debug    (receivers and raw reports)
//!                        MouseBattery.exe --list     (one line per mouse)
//!                        MouseBattery.exe --json     (machine-readable)
//!                        MouseBattery.exe --text     (one line, for status bars)
//! (MouseBattery.exe --updated is how a finished update restarts the app.)

#![windows_subsystem = "windows"]

use std::sync::atomic::{AtomicBool, Ordering};

pub static DEBUG: AtomicBool = AtomicBool::new(false);

/// println! that only prints in --debug mode.
#[macro_export]
macro_rules! dlog {
    ($($t:tt)*) => {
        if $crate::DEBUG.load(std::sync::atomic::Ordering::Relaxed) {
            println!($($t)*);
        }
    };
}

mod config;
mod devices;
mod headsets;
mod history;
mod render;
mod startup;
mod state;
mod ui;
mod update;
mod win;

pub const APP_NAME: &str = "Mouse Battery";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |flag: &str| args.iter().any(|a| a == flag);
    if has("--debug") {
        win::attach_console();
        DEBUG.store(true, Ordering::Relaxed);
        debug_check();
        return;
    }
    for flag in ["--list", "--json", "--text"] {
        if has(flag) {
            win::attach_console();
            one_shot(flag);
            return;
        }
    }
    // right after an update the old copy is still shutting down
    let updated = has("--updated");
    let wait = std::time::Duration::from_secs(if updated { 10 } else { 0 });
    if win::already_running(wait) {
        if !updated {
            win::message_box(
                APP_NAME,
                "Mouse Battery is already running.\n\nLook for the battery widget on the taskbar or the mouse icon in the tray.",
            );
        }
        return;
    }
    std::thread::spawn(update::cleanup);
    win::set_dpi_aware();
    startup::migrate();
    history::prune();
    ui::run(updated);
}

/// Read the mice once and print them. While the app runs it holds the receivers, so its
/// status.json is used then instead.
fn one_shot(flag: &str) {
    let infos = if win::already_running(std::time::Duration::ZERO) {
        let status = std::fs::read_to_string(history::dir().join("status.json")).unwrap_or_default();
        if flag == "--json" {
            println!("{status}");
            return;
        }
        return print_status_file(&status, flag);
    } else {
        let Ok(mut api) = hidapi::HidApi::new() else {
            println!("Could not start HID access.");
            return;
        };
        let mut state = state::AppState::default();
        state.apply(devices::read_all(&mut api));
        state.infos()
    };
    match flag {
        "--json" => println!("{}", state::status_json(&infos)),
        "--text" => {
            let parts: Vec<String> = infos
                .iter()
                .map(|i| match i.entry.and_then(|e| e.level) {
                    Some(l) => format!("\u{1F5B1} {l}%{}", if i.entry.is_some_and(|e| e.charging) { "\u{26A1}" } else { "" }),
                    None => "\u{1F5B1} --%".into(),
                })
                .collect();
            println!("{}", parts.join("  "));
        }
        _ => {
            if infos.is_empty() {
                println!("No supported mouse found.");
            }
            for i in &infos {
                println!("{}", i.line());
            }
        }
    }
}

fn print_status_file(status: &str, flag: &str) {
    let v: serde_json::Value = serde_json::from_str(status).unwrap_or_default();
    let devices = v["devices"].as_array().cloned().unwrap_or_default();
    if flag == "--text" {
        let parts: Vec<String> = devices
            .iter()
            .map(|d| match d["level"].as_u64() {
                Some(l) => format!("\u{1F5B1} {l}%{}", if d["charging"].as_bool() == Some(true) { "\u{26A1}" } else { "" }),
                None => "\u{1F5B1} --%".into(),
            })
            .collect();
        println!("{}", parts.join("  "));
        return;
    }
    if devices.is_empty() {
        println!("No supported mouse found.");
    }
    for d in devices {
        let name = d["name"].as_str().unwrap_or("?");
        let status = d["status"].as_str().unwrap_or("");
        match d["level"].as_u64() {
            Some(l) => println!("{name}: {l}% - {status}"),
            None => println!("{name}: {status}"),
        }
    }
}

fn debug_check() {
    println!("Looking for supported mice (move the mouse so it is awake)...");
    let mut api = match hidapi::HidApi::new() {
        Ok(api) => api,
        Err(e) => {
            println!("Could not start HID access: {e}");
            return;
        }
    };
    let readings = devices::read_all(&mut api);
    if readings.is_empty() {
        println!("No supported mouse receiver found.");
    }
    for r in readings {
        match r.level {
            Some(level) => println!(
                "{}: {}%{}",
                r.name,
                level,
                if r.charging { " (charging)" } else { "" }
            ),
            None => println!("{}: no answer", r.name),
        }
    }
}
