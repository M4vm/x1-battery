//! Linux UI: a StatusNotifierItem tray icon (KDE Plasma, and GNOME with the
//! AppIndicator extension) whose menu shows the battery and the mouse settings.

mod icon;

use crate::app::{self, fmt_firmware, fmt_lift_off, fmt_secs, send, snapshot, Clock, Cmd, LowBatteryWarning, Snapshot, APP_NAME};
use crate::device::Link;
use ksni::blocking::TrayMethods;
use ksni::menu::{CheckmarkItem, StandardItem};
use ksni::{Category, MenuItem, ToolTip};
use std::fs::File;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TRAY_ID: &str = "attack-shark-x1-battery";
const DESKTOP_FILE: &str = "attack-shark-x1-battery.desktop";

struct X1Tray {
    icons: Vec<ksni::Icon>,
    icon_key: Option<(Option<u8>, bool)>,
}

impl X1Tray {
    fn refresh_icon(&mut self, snap: &Snapshot) {
        let key = snap.level();
        if self.icon_key != Some(key) {
            self.icon_key = Some(key);
            self.icons = icon::render_all(key.0, key.1)
                .into_iter()
                .map(|p| ksni::Icon { width: p.size as i32, height: p.size as i32, data: p.argb })
                .collect();
        }
    }
}

/// Menu labels treat `_` as a mnemonic marker; `__` is a literal underscore.
fn label(s: &str) -> String {
    s.replace('_', "__")
}

fn info(text: impl AsRef<str>) -> MenuItem<X1Tray> {
    StandardItem { label: label(text.as_ref()), enabled: false, ..Default::default() }.into()
}

fn status_line(s: &Snapshot) -> String {
    match (&s.reading, &s.error) {
        (Some(r), _) if r.link == Link::Wired => "USB cable".into(),
        (Some(r), _) if r.online => "2.4 GHz · Connected".into(),
        (Some(_), _) => "Asleep or switched off · move the mouse to wake it".into(),
        (None, Some(e)) => format!("Not connected: {e}"),
        (None, None) => "Looking for mouse…".into(),
    }
}

fn battery_line(s: &Snapshot) -> String {
    let (level, live) = s.level();
    let wired = s.reading.as_ref().is_some_and(|r| r.link == Link::Wired);
    match level {
        Some(l) if live => format!("Battery: {l}%"),
        Some(l) if wired => format!("Battery: {l}% (before plugging in)"),
        Some(l) => format!("Battery: {l}% (last known)"),
        None if wired => "Battery: not available over USB".into(),
        None => "Battery: —".into(),
    }
}

impl ksni::Tray for X1Tray {
    // Left click opens the menu, like on GNOME, so it works the same everywhere.
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        TRAY_ID.into()
    }

    fn title(&self) -> String {
        APP_NAME.into()
    }

    fn category(&self) -> Category {
        Category::Hardware
    }

    fn icon_name(&self) -> String {
        // Fallback for hosts that ignore pixmaps.
        "input-mouse".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.icons.clone()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip { title: app::tooltip(&snapshot()), ..Default::default() }
    }

    /// Settings are read over the radio, which restarts the mouse's sleep
    /// timer, so they are read only when the user opens the menu.
    fn menu_about_to_show(&mut self) {
        send(Cmd::PopupVisible(true));
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let s = snapshot();
        let d = s.details.as_ref();
        let dash = || "—".to_string();
        let mut items = vec![info(battery_line(&s)), info(status_line(&s)), MenuItem::Separator];

        items.push(info(format!("Current DPI: {}", d.and_then(|d| d.current_dpi()).map_or_else(dash, |v| v.to_string()))));
        if let Some(d) = d {
            let stages: Vec<String> = d
                .dpi_stages
                .iter()
                .enumerate()
                .map(|(i, v)| if i == d.dpi_index { format!("[{v}]") } else { v.to_string() })
                .collect();
            items.push(info(format!("DPI stages: {}", stages.join("  "))));
        }
        items.push(info(format!("Polling rate: {}", d.and_then(|d| d.polling_hz).map_or_else(dash, |v| format!("{v} Hz")))));
        items.push(info(format!("Profile: {}", d.map_or_else(dash, |d| (d.profile as u32 + 1).to_string()))));
        items.push(info(format!("Debounce: {}", d.map_or_else(dash, |d| format!("{} ms", d.debounce_ms)))));
        items.push(info(format!("Lift-off distance: {}", d.map_or_else(dash, |d| fmt_lift_off(d.lift_off)))));
        items.push(info(format!("Angle snapping: {}", d.map_or_else(dash, |d| if d.angle_snap { "On".into() } else { "Off".into() }))));
        items.push(info(format!("Sleep after: {}", d.map_or_else(dash, |d| fmt_secs(d.sleep_s)))));
        items.push(info(format!("Firmware: {}", d.map_or_else(dash, |d| fmt_firmware(d.firmware)))));
        items.push(MenuItem::Separator);

        let updated = match (s.busy, s.updated) {
            (true, _) => "Refreshing…".to_string(),
            (false, Some(c)) => format!("Updated {:02}:{:02}:{:02}", c.hour, c.minute, c.second),
            (false, None) => "Not read yet".to_string(),
        };
        items.push(info(updated));
        items.push(
            StandardItem {
                label: "_Refresh now".into(),
                icon_name: "view-refresh".into(),
                activate: Box::new(|_| send(Cmd::Refresh)),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            CheckmarkItem {
                label: "_Start on login".into(),
                checked: autostart_enabled(),
                activate: Box::new(|_| {
                    if let Err(e) = set_autostart(!autostart_enabled()) {
                        eprintln!("could not change autostart: {e}");
                    }
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "_Quit".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|_| std::process::exit(0)),
                ..Default::default()
            }
            .into(),
        );
        items
    }

    fn watcher_offline(&self, _reason: ksni::OfflineReason) -> bool {
        eprintln!(
            "No system tray found. On GNOME, install and enable the AppIndicator extension:\n  \
             sudo dnf install gnome-shell-extension-appindicator\n  \
             gnome-extensions enable appindicatorsupport@rgcjonas.gmail.com\n\
             The icon will appear as soon as a tray is available."
        );
        true
    }
}

// ---------------------------------------------------------------- autostart

fn config_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
}

fn autostart_file() -> Option<PathBuf> {
    Some(config_dir()?.join("autostart").join(DESKTOP_FILE))
}

fn autostart_enabled() -> bool {
    autostart_file().is_some_and(|p| p.exists())
}

/// Quotes a path for the Exec key of a .desktop file.
fn exec_quote(path: &str) -> String {
    let mut q = String::from("\"");
    for c in path.chars() {
        match c {
            // Escaped once for the Exec quoting rules, then `\` again for the
            // desktop-entry string escaping.
            '"' | '`' | '$' => {
                q.push_str("\\\\");
                q.push(c);
            }
            '\\' => q.push_str("\\\\\\\\"),
            '%' => q.push_str("%%"),
            _ => q.push(c),
        }
    }
    q.push('"');
    q
}

fn set_autostart(on: bool) -> std::io::Result<()> {
    let path = autostart_file().ok_or_else(|| std::io::Error::other("no HOME directory"))?;
    if !on {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let exe = std::env::current_exe()?;
    let entry = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name={APP_NAME}\n\
         Comment=Battery level of the Attack Shark X1 mouse in the system tray\n\
         Exec={}\n\
         Icon=input-mouse\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n",
        exec_quote(&exe.to_string_lossy())
    );
    std::fs::create_dir_all(path.parent().unwrap())?;
    std::fs::write(&path, entry)
}

// ---------------------------------------------------------------- misc

pub fn local_time() -> Clock {
    // SAFETY: localtime_r only writes into the struct we pass.
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            return Clock::default();
        }
        Clock { hour: tm.tm_hour as u8, minute: tm.tm_min as u8, second: tm.tm_sec as u8 }
    }
}

/// Holds an exclusive lock for the life of the process, so only one tray runs.
fn single_instance() -> Option<File> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let file = File::create(dir.join(format!("{TRAY_ID}.lock"))).ok()?;
    file.try_lock().ok()?;
    Some(file)
}

/// Linux has no device-change message, so watch the hidraw nodes instead: a
/// receiver or cable plugged in or out adds or removes one.
fn watch_devices() {
    std::thread::spawn(|| {
        let list = || -> Vec<String> {
            let mut v: Vec<String> = std::fs::read_dir("/sys/class/hidraw")
                .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
                .unwrap_or_default();
            v.sort();
            v
        };
        let mut last = list();
        loop {
            std::thread::sleep(Duration::from_secs(2));
            let now = list();
            if now != last {
                last = now;
                send(Cmd::DevicesChanged);
            }
        }
    });
}

fn notify_low_battery(level: u8) {
    std::thread::spawn(move || {
        let r = notify_rust::Notification::new()
            .appname(APP_NAME)
            .summary("Mouse battery low")
            .body(&format!("Attack Shark X1 is at {level}%. Time to charge it."))
            .icon("battery-caution")
            .urgency(notify_rust::Urgency::Normal)
            .show();
        if let Err(e) = r {
            eprintln!("could not show notification: {e}");
        }
    });
}

pub fn main() {
    if std::env::args().any(|a| a == "--dump") {
        app::dump();
        return;
    }
    let Some(_lock) = single_instance() else {
        eprintln!("{APP_NAME} is already running.");
        return;
    };

    let mut tray = X1Tray { icons: Vec::new(), icon_key: None };
    tray.refresh_icon(&snapshot());
    let handle = match tray.assume_sni_available(true).spawn() {
        Ok(h) => h,
        Err(e) => {
            eprintln!("could not create the tray icon: {e}");
            std::process::exit(1);
        }
    };

    let warning = Arc::new(Mutex::new(LowBatteryWarning::default()));
    app::spawn_worker(local_time, move || {
        let snap = snapshot();
        if let Some(b) = warning.lock().unwrap().check(&snap) {
            notify_low_battery(b);
        }
        handle.update(|t| t.refresh_icon(&snap));
    });
    watch_devices();

    loop {
        std::thread::park();
    }
}
