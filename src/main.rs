#![windows_subsystem = "windows"]
//! Tray app for the Attack Shark X1: battery in the tray, details on click.

mod device;
mod ui;

use device::{Details, Link, Mouse, Reading};
use std::cell::RefCell;
use std::ptr::null_mut;
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use ui::w;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Console::{AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE};
use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const APP_NAME: &str = "Attack Shark X1 Battery";
const WM_TRAY: u32 = WM_APP + 1;
const WM_SNAPSHOT: u32 = WM_APP + 2;
const TRAY_ID: u32 = 1;
const ID_REFRESH: usize = 10;
const ID_AUTOSTART: usize = 11;
const ID_EXIT: usize = 12;
const POPUP_WIDTH: f32 = 340.0;
const LOW_BATTERY: u8 = 15;
const DBT_DEVNODES_CHANGED: usize = 7;
const POLL_INTERVAL: Duration = Duration::from_secs(5 * 60);
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "AttackSharkX1Battery";

/// What the UI knows about the mouse; written by the worker thread.
#[derive(Clone, Default)]
pub struct Snapshot {
    pub reading: Option<Reading>,
    /// Last details seen (kept while the mouse sleeps).
    pub details: Option<Details>,
    /// Last battery level seen (kept while the mouse sleeps).
    pub last_battery: Option<u8>,
    pub error: Option<String>,
    pub updated: Option<SYSTEMTIME>,
    pub busy: bool,
}

enum Cmd {
    Refresh,
    PopupVisible(bool),
    DevicesChanged,
}

static SNAPSHOT: OnceLock<Arc<Mutex<Snapshot>>> = OnceLock::new();
static WORKER: OnceLock<Sender<Cmd>> = OnceLock::new();

fn snapshot() -> Snapshot {
    SNAPSHOT.get().unwrap().lock().unwrap().clone()
}

fn send(cmd: Cmd) {
    if let Some(tx) = WORKER.get() {
        let _ = tx.send(cmd);
    }
}

struct UiState {
    hwnd: HWND,
    icon: HICON,
    taskbar_created: u32,
    dark: bool,
    light_taskbar: bool,
    visible: bool,
    hidden_at: Option<Instant>,
    anchor: RECT,
    scale: f32,
    height: i32,
    refresh_rect: RECT,
    refresh_hover: bool,
    warned_low: bool,
}

thread_local! {
    static UI: RefCell<UiState> = RefCell::new(UiState {
        hwnd: null_mut(),
        icon: null_mut(),
        taskbar_created: 0,
        dark: true,
        light_taskbar: false,
        visible: false,
        hidden_at: None,
        anchor: RECT { left: 0, top: 0, right: 0, bottom: 0 },
        scale: 1.0,
        height: 400,
        refresh_rect: RECT { left: 0, top: 0, right: 0, bottom: 0 },
        refresh_hover: false,
        warned_low: false,
    });
}

// ---------------------------------------------------------------- worker

fn now() -> SYSTEMTIME {
    unsafe {
        let mut st = std::mem::zeroed();
        GetLocalTime(&mut st);
        st
    }
}

fn spawn_worker(hwnd: HWND) {
    let (tx, rx) = channel::<Cmd>();
    WORKER.set(tx).ok();
    let hwnd = hwnd as usize;
    std::thread::spawn(move || {
        let shared = SNAPSHOT.get().unwrap().clone();
        let post = || unsafe {
            PostMessageW(hwnd as HWND, WM_SNAPSHOT, 0, 0);
        };
        let mut mouse: Option<Mouse> = None;
        let mut next_poll = Instant::now();
        loop {
            // Poll only the battery every 5 min: it comes from the receiver's own
            // status and doesn't keep the mouse awake. Settings reads use the radio
            // and restart the mouse's sleep timer, so they are never on a timer:
            // only when the flyout opens or on "Refresh".
            let wait = next_poll.saturating_duration_since(Instant::now());
            let full = match rx.recv_timeout(wait) {
                Ok(Cmd::Refresh) => true,
                Ok(Cmd::PopupVisible(true)) => true,
                Ok(Cmd::PopupVisible(false)) => continue,
                Ok(Cmd::DevicesChanged) => {
                    // Let the new device settle, then check the battery.
                    next_poll = Instant::now() + Duration::from_secs(2);
                    continue;
                }
                Err(RecvTimeoutError::Timeout) => false,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            next_poll = Instant::now() + POLL_INTERVAL;

            shared.lock().unwrap().busy = full;
            post();

            if mouse.is_none() {
                match Mouse::new() {
                    Ok(m) => mouse = Some(m),
                    Err(e) => {
                        let mut s = shared.lock().unwrap();
                        s.error = Some(e);
                        s.busy = false;
                        drop(s);
                        post();
                        continue;
                    }
                }
            }
            let result = mouse.as_mut().unwrap().read(full);
            let mut s = shared.lock().unwrap();
            s.busy = false;
            match result {
                Ok(r) => {
                    if let Some(b) = r.battery {
                        s.last_battery = Some(b);
                    }
                    if let Some(d) = &r.details {
                        s.details = Some(d.clone());
                    }
                    s.reading = Some(r);
                    s.error = None;
                    s.updated = Some(now());
                }
                Err(e) => {
                    s.reading = None;
                    s.error = Some(e);
                    s.updated = Some(now());
                }
            }
            drop(s);
            post();
        }
    });
}

// ---------------------------------------------------------------- settings

fn reg_dword(path: &str, name: &str) -> Option<u32> {
    unsafe {
        let mut v: u32 = 0;
        let mut sz = 4u32;
        let r = RegGetValueW(HKEY_CURRENT_USER, w(path).as_ptr(), w(name).as_ptr(), RRF_RT_REG_DWORD, null_mut(), &mut v as *mut u32 as _, &mut sz);
        (r == ERROR_SUCCESS).then_some(v)
    }
}

fn read_theme() -> (bool, bool) {
    let p = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
    let apps_light = reg_dword(p, "AppsUseLightTheme").unwrap_or(0) != 0;
    let taskbar_light = reg_dword(p, "SystemUsesLightTheme").unwrap_or(0) != 0;
    (!apps_light, taskbar_light)
}

fn exe_path() -> String {
    let mut buf = [0u16; 1024];
    let n = unsafe { GetModuleFileNameW(null_mut(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
    String::from_utf16_lossy(&buf[..n])
}

fn autostart_enabled() -> bool {
    unsafe {
        let mut sz = 0u32;
        RegGetValueW(HKEY_CURRENT_USER, w(RUN_KEY).as_ptr(), w(RUN_VALUE).as_ptr(), RRF_RT_REG_SZ, null_mut(), null_mut(), &mut sz) == ERROR_SUCCESS
    }
}

fn set_autostart(on: bool) {
    unsafe {
        if on {
            let cmd = w(&format!("\"{}\"", exe_path()));
            RegSetKeyValueW(HKEY_CURRENT_USER, w(RUN_KEY).as_ptr(), w(RUN_VALUE).as_ptr(), REG_SZ, cmd.as_ptr() as _, (cmd.len() * 2) as u32);
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, w(RUN_KEY).as_ptr(), w(RUN_VALUE).as_ptr());
        }
    }
}

// ---------------------------------------------------------------- tray

fn copy_wstr(dst: &mut [u16], s: &str) {
    let v: Vec<u16> = s.encode_utf16().take(dst.len() - 1).collect();
    dst[..v.len()].copy_from_slice(&v);
    dst[v.len()] = 0;
}

fn tray_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ID;
    nid
}

fn tooltip(s: &Snapshot) -> String {
    match (&s.reading, &s.error) {
        (Some(r), _) if r.link == Link::Wired => "Attack Shark X1: charging over USB".into(),
        (Some(r), _) if r.online => match r.battery {
            Some(b) => format!("Attack Shark X1: {b}% battery"),
            None => "Attack Shark X1".into(),
        },
        (Some(_), _) => match s.last_battery {
            Some(b) => format!("Attack Shark X1: asleep (last {b}%)"),
            None => "Attack Shark X1: asleep".into(),
        },
        (None, Some(e)) => format!("Attack Shark X1: {e}"),
        (None, None) => "Attack Shark X1".into(),
    }
}

fn update_tray(add: bool) {
    let snap = snapshot();
    UI.with(|u| {
        let mut u = u.borrow_mut();
        let size = unsafe { GetSystemMetrics(SM_CXSMICON) };
        let (level, online) = match &snap.reading {
            Some(r) => (r.battery.or(snap.last_battery), r.online && r.battery.is_some()),
            None => (None, false),
        };
        let icon = ui::make_icon(size, level, online, u.light_taskbar);
        let mut nid = tray_data(u.hwnd);
        nid.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE | NIF_SHOWTIP;
        nid.uCallbackMessage = WM_TRAY;
        nid.hIcon = icon;
        copy_wstr(&mut nid.szTip, &tooltip(&snap));
        unsafe {
            if add {
                Shell_NotifyIconW(NIM_ADD, &nid);
                nid.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                Shell_NotifyIconW(NIM_SETVERSION, &nid);
            } else {
                Shell_NotifyIconW(NIM_MODIFY, &nid);
            }
            if !u.icon.is_null() {
                DestroyIcon(u.icon);
            }
        }
        u.icon = icon;

        // One-time low battery balloon per discharge.
        if let Some(r) = &snap.reading {
            if let (true, Some(b)) = (r.online, r.battery) {
                if b <= LOW_BATTERY && !u.warned_low {
                    u.warned_low = true;
                    let mut nid = tray_data(u.hwnd);
                    nid.uFlags = NIF_INFO;
                    nid.dwInfoFlags = NIIF_WARNING;
                    copy_wstr(&mut nid.szInfoTitle, "Mouse battery low");
                    copy_wstr(&mut nid.szInfo, &format!("Attack Shark X1 is at {b}%. Time to charge it."));
                    unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
                } else if b > LOW_BATTERY + 5 {
                    u.warned_low = false;
                }
            }
        }
    });
}

// ---------------------------------------------------------------- popup

fn monitor_scale(pt: POINT) -> (f32, RECT) {
    unsafe {
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(mon, &mut mi);
        let (mut dx, mut dy) = (96u32, 96u32);
        GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        (dx as f32 / 96.0, mi.rcWork)
    }
}

fn measure_height(scale: f32, dark: bool) -> i32 {
    let t = ui::theme(dark);
    let width = (POPUP_WIDTH * scale).round() as i32;
    let p = ui::Painter::new(None, scale, width, &t);
    p.paint(&snapshot(), false).0
}

fn place_popup() {
    let (hwnd, anchor, dark) = UI.with(|u| {
        let u = u.borrow();
        (u.hwnd, u.anchor, u.dark)
    });
    let center = POINT { x: (anchor.left + anchor.right) / 2, y: (anchor.top + anchor.bottom) / 2 };
    let (scale, work) = monitor_scale(center);
    let width = (POPUP_WIDTH * scale).round() as i32;
    let height = measure_height(scale, dark);
    let m = (12.0 * scale).round() as i32;

    let clamp = |v: i32, lo: i32, hi: i32| v.max(lo).min(hi.max(lo));
    let mut x = clamp(center.x - width / 2, work.left + m, work.right - width - m);
    let y;
    if center.y >= work.bottom {
        y = work.bottom - height - m; // taskbar at the bottom
    } else if center.y <= work.top {
        y = work.top + m; // taskbar at the top
    } else {
        // side taskbar or icon inside the overflow flyout
        if center.x <= work.left {
            x = work.left + m;
        } else if center.x >= work.right {
            x = work.right - width - m;
        }
        let above = anchor.top - height - m;
        y = if above >= work.top { above } else { clamp(center.y - height / 2, work.top + m, work.bottom - height - m) };
    }
    UI.with(|u| {
        let mut u = u.borrow_mut();
        u.scale = scale;
        u.height = height;
    });
    unsafe {
        SetWindowPos(hwnd, HWND_TOPMOST, x, y, width, height, SWP_NOACTIVATE);
    }
}

fn show_popup(anchor: RECT) {
    let hwnd = UI.with(|u| {
        let mut u = u.borrow_mut();
        u.anchor = anchor;
        u.visible = true;
        u.hwnd
    });
    place_popup();
    unsafe {
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        InvalidateRect(hwnd, null_mut(), FALSE);
    }
    send(Cmd::PopupVisible(true));
}

fn hide_popup() {
    let hwnd = UI.with(|u| {
        let mut u = u.borrow_mut();
        let was = u.visible;
        u.visible = false;
        if was {
            u.hidden_at = Some(Instant::now());
        }
        u.hwnd
    });
    unsafe { ShowWindow(hwnd, SW_HIDE) };
    send(Cmd::PopupVisible(false));
}

fn icon_rect(hwnd: HWND, fallback: POINT) -> RECT {
    unsafe {
        let id = NOTIFYICONIDENTIFIER {
            cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: hwnd,
            uID: TRAY_ID,
            guidItem: std::mem::zeroed(),
        };
        let mut r: RECT = std::mem::zeroed();
        if Shell_NotifyIconGetRect(&id, &mut r) == 0 {
            r
        } else {
            RECT { left: fallback.x, top: fallback.y, right: fallback.x + 1, bottom: fallback.y + 1 }
        }
    }
}

fn show_menu(hwnd: HWND) {
    unsafe {
        let menu = CreatePopupMenu();
        AppendMenuW(menu, MF_STRING, ID_REFRESH, w("Refresh now").as_ptr());
        let auto_flags = MF_STRING | if autostart_enabled() { MF_CHECKED } else { MF_UNCHECKED };
        AppendMenuW(menu, auto_flags, ID_AUTOSTART, w("Start with Windows").as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null_mut());
        AppendMenuW(menu, MF_STRING, ID_EXIT, w("Exit").as_ptr());
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_RIGHTALIGN, pt.x, pt.y, 0, hwnd, null_mut());
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        match cmd as usize {
            ID_REFRESH => send(Cmd::Refresh),
            ID_AUTOSTART => set_autostart(!autostart_enabled()),
            ID_EXIT => {
                let nid = tray_data(hwnd);
                Shell_NotifyIconW(NIM_DELETE, &nid);
                PostQuitMessage(0);
            }
            _ => {}
        }
    }
}

fn paint(hwnd: HWND) {
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut rc: RECT = std::mem::zeroed();
        GetClientRect(hwnd, &mut rc);
        let (wd, ht) = (rc.right - rc.left, rc.bottom - rc.top);
        let mem = CreateCompatibleDC(hdc);
        let bmp = CreateCompatibleBitmap(hdc, wd, ht);
        let old = SelectObject(mem, bmp);

        let (scale, dark, hover) = UI.with(|u| {
            let u = u.borrow();
            (u.scale, u.dark, u.refresh_hover)
        });
        let t = ui::theme(dark);
        let p = ui::Painter::new(Some(mem), scale, wd, &t);
        let (_, refresh) = p.paint(&snapshot(), hover);
        drop(p);
        UI.with(|u| u.borrow_mut().refresh_rect = refresh);

        BitBlt(hdc, 0, 0, wd, ht, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
        EndPaint(hwnd, &ps);
    }
}

fn apply_window_theme(hwnd: HWND, dark: bool) {
    unsafe {
        let v: i32 = dark as i32;
        DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as _, &v as *const i32 as _, 4);
        let corner: i32 = DWMWCP_ROUND;
        DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as _, &corner as *const i32 as _, 4);
    }
}

fn loword(v: usize) -> u32 {
    (v & 0xFFFF) as u32
}

fn point_from(v: usize) -> POINT {
    POINT { x: (v & 0xFFFF) as i16 as i32, y: ((v >> 16) & 0xFFFF) as i16 as i32 }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let taskbar_created = UI.with(|u| u.borrow().taskbar_created);
    match msg {
        WM_TRAY => {
            match loword(lp as usize) {
                NIN_SELECT_CODE | NIN_KEYSELECT_CODE => {
                    let (visible, hidden_at) = UI.with(|u| {
                        let u = u.borrow();
                        (u.visible, u.hidden_at)
                    });
                    // Clicking the icon while the flyout is open first deactivates
                    // (hides) it; treat that click as "close", not "reopen".
                    let just_hidden = hidden_at.is_some_and(|t| t.elapsed() < Duration::from_millis(400));
                    if visible {
                        hide_popup();
                    } else if !just_hidden {
                        show_popup(icon_rect(hwnd, point_from(wp)));
                    }
                }
                WM_CONTEXTMENU => {
                    hide_popup();
                    show_menu(hwnd);
                }
                _ => {}
            }
            0
        }
        WM_SNAPSHOT => {
            update_tray(false);
            let (visible, height, scale, dark) = UI.with(|u| {
                let u = u.borrow();
                (u.visible, u.height, u.scale, u.dark)
            });
            if visible {
                if measure_height(scale, dark) != height {
                    place_popup();
                }
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        // Something was plugged in or out: maybe the cable or the receiver.
        WM_DEVICECHANGE => {
            if wp == DBT_DEVNODES_CHANGED {
                send(Cmd::DevicesChanged);
            }
            1
        }
        WM_ACTIVATE => {
            if loword(wp) == WA_INACTIVE as u32 {
                hide_popup();
            }
            0
        }
        WM_KEYDOWN if wp == VK_ESCAPE_CODE => {
            hide_popup();
            0
        }
        WM_MOUSEMOVE => {
            let pt = point_from(lp as usize);
            let changed = UI.with(|u| {
                let mut u = u.borrow_mut();
                let r = u.refresh_rect;
                let hover = pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom;
                let changed = hover != u.refresh_hover;
                u.refresh_hover = hover;
                changed
            });
            if changed {
                InvalidateRect(hwnd, null_mut(), FALSE);
            }
            0
        }
        WM_SETCURSOR => {
            let hover = UI.with(|u| u.borrow().refresh_hover);
            SetCursor(LoadCursorW(null_mut(), if hover { IDC_HAND } else { IDC_ARROW }));
            1
        }
        WM_LBUTTONUP => {
            if UI.with(|u| u.borrow().refresh_hover) {
                send(Cmd::Refresh);
            }
            0
        }
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_DPICHANGED => 0,
        WM_SETTINGCHANGE | WM_THEMECHANGED => {
            let (dark, light_taskbar) = read_theme();
            UI.with(|u| {
                let mut u = u.borrow_mut();
                u.dark = dark;
                u.light_taskbar = light_taskbar;
            });
            apply_window_theme(hwnd, dark);
            update_tray(false);
            InvalidateRect(hwnd, null_mut(), FALSE);
            0
        }
        WM_DESTROY => {
            let nid = tray_data(hwnd);
            Shell_NotifyIconW(NIM_DELETE, &nid);
            PostQuitMessage(0);
            0
        }
        _ if msg == taskbar_created && msg != 0 => {
            // Explorer restarted: put the icon back.
            update_tray(true);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

const VK_ESCAPE_CODE: usize = 0x1B;
const NIN_SELECT_CODE: u32 = WM_USER;
const NIN_KEYSELECT_CODE: u32 = WM_USER + 1;

/// `mouse-battery.exe --dump` prints one full reading to the console.
fn dump() {
    unsafe {
        // Only borrow the parent's console when output isn't already redirected.
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        if out.is_null() || out == INVALID_HANDLE_VALUE {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
    match Mouse::new().and_then(|mut m| m.read(true)) {
        Ok(r) => println!("{r:#?}"),
        Err(e) => println!("error: {e}"),
    }
}

fn main() {
    if std::env::args().any(|a| a == "--dump") {
        dump();
        return;
    }
    unsafe {
        // Single instance.
        CreateMutexW(null_mut(), TRUE, w("Local\\AttackSharkX1BatteryTray").as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);

        SNAPSHOT.set(Arc::new(Mutex::new(Snapshot::default()))).ok();

        let hinst = GetModuleHandleW(null_mut());
        let class = w("AttackSharkX1Tray");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null_mut(),
            lpszClassName: class.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class.as_ptr(),
            w(APP_NAME).as_ptr(),
            WS_POPUP,
            0,
            0,
            340,
            400,
            null_mut(),
            null_mut(),
            hinst,
            null_mut(),
        );

        let (dark, light_taskbar) = read_theme();
        UI.with(|u| {
            let mut u = u.borrow_mut();
            u.hwnd = hwnd;
            u.dark = dark;
            u.light_taskbar = light_taskbar;
            u.taskbar_created = RegisterWindowMessageW(w("TaskbarCreated").as_ptr());
        });
        apply_window_theme(hwnd, dark);
        update_tray(true);
        spawn_worker(hwnd);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
