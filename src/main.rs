#![windows_subsystem = "windows"]
//! Tray app for the Attack Shark X1: battery in the tray, details on click.
//! Runs on Windows (native tray + flyout) and on Linux (StatusNotifierItem tray,
//! tested target: Fedora).

mod app;
mod device;

#[cfg(windows)]
mod win;
#[cfg(windows)]
use win as platform;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;

#[cfg(not(any(windows, target_os = "linux")))]
compile_error!("only Windows and Linux are supported");

fn main() {
    platform::main();
}
