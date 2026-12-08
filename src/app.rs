//! Platform-independent part of the tray app: the worker thread that reads the
//! mouse, the snapshot it shares with the UI, and text shown in both UIs.

use crate::device::{Details, Link, Mouse, Reading};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const APP_NAME: &str = "Attack Shark X1 Battery";
pub const LOW_BATTERY: u8 = 15;
const POLL_INTERVAL: Duration = Duration::from_secs(5 * 60);

/// Local wall-clock time of a reading.
#[derive(Clone, Copy, Debug, Default)]
pub struct Clock {
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

/// What the UI knows about the mouse; written by the worker thread.
#[derive(Clone, Default)]
pub struct Snapshot {
    pub reading: Option<Reading>,
    /// Last details seen (kept while the mouse sleeps).
    pub details: Option<Details>,
    /// Last battery level seen (kept while the mouse sleeps).
    pub last_battery: Option<u8>,
    pub error: Option<String>,
    pub updated: Option<Clock>,
    pub busy: bool,
}

impl Snapshot {
    /// Level to show, and whether it is live (mouse awake on 2.4 GHz).
    pub fn level(&self) -> (Option<u8>, bool) {
        match &self.reading {
            Some(r) => (r.battery.or(self.last_battery), r.online && r.battery.is_some()),
            None => (None, false),
        }
    }

    /// Live battery level while the mouse is awake on 2.4 GHz.
    pub fn live_battery(&self) -> Option<u8> {
        let r = self.reading.as_ref()?;
        r.online.then_some(r.battery?)
    }
}

/// Decides when to warn about a low battery: once per discharge.
#[derive(Default)]
pub struct LowBatteryWarning {
    warned: bool,
}

impl LowBatteryWarning {
    /// Returns the level to warn about, if a warning is due now.
    pub fn check(&mut self, s: &Snapshot) -> Option<u8> {
        let b = s.live_battery()?;
        if b <= LOW_BATTERY && !self.warned {
            self.warned = true;
            return Some(b);
        }
        if b > LOW_BATTERY + 5 {
            self.warned = false;
        }
        None
    }
}

pub enum Cmd {
    Refresh,
    PopupVisible(bool),
    DevicesChanged,
}

static SNAPSHOT: OnceLock<Arc<Mutex<Snapshot>>> = OnceLock::new();
static WORKER: OnceLock<Sender<Cmd>> = OnceLock::new();

pub fn snapshot() -> Snapshot {
    SNAPSHOT.get_or_init(Default::default).lock().unwrap().clone()
}

pub fn send(cmd: Cmd) {
    if let Some(tx) = WORKER.get() {
        let _ = tx.send(cmd);
    }
}

/// Starts the thread that reads the mouse. `notify` is called (from that
/// thread) whenever the snapshot changes.
pub fn spawn_worker(now: fn() -> Clock, notify: impl Fn() + Send + 'static) {
    let (tx, rx) = channel::<Cmd>();
    WORKER.set(tx).ok();
    let shared = SNAPSHOT.get_or_init(Default::default).clone();
    std::thread::spawn(move || {
        let mut mouse: Option<Mouse> = None;
        let mut next_poll = Instant::now();
        loop {
            // Poll only the battery every 5 min: it comes from the receiver's own
            // status and doesn't keep the mouse awake. Settings reads use the radio
            // and restart the mouse's sleep timer, so they are never on a timer:
            // only when the flyout/menu opens or on "Refresh".
            let wait = next_poll.saturating_duration_since(Instant::now());
            let mut full = match rx.recv_timeout(wait) {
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
            // Requests that piled up (e.g. a tray host announcing the menu
            // several times) are answered by this one read.
            while let Ok(cmd) = rx.try_recv() {
                full |= matches!(cmd, Cmd::Refresh | Cmd::PopupVisible(true));
            }
            next_poll = Instant::now() + POLL_INTERVAL;

            shared.lock().unwrap().busy = full;
            notify();

            if mouse.is_none() {
                match Mouse::new() {
                    Ok(m) => mouse = Some(m),
                    Err(e) => {
                        let mut s = shared.lock().unwrap();
                        s.error = Some(e);
                        s.busy = false;
                        drop(s);
                        notify();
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
            notify();
        }
    });
}

/// Prints one full reading (for `--dump`).
pub fn dump() {
    match Mouse::new().and_then(|mut m| m.read(true)) {
        Ok(r) => println!("{r:#?}"),
        Err(e) => println!("error: {e}"),
    }
}

// ---------------------------------------------------------------- text

pub fn tooltip(s: &Snapshot) -> String {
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

pub fn fmt_secs(s: u16) -> String {
    match s {
        0 => "Never".into(),
        1..=59 => format!("{s} s"),
        _ if s % 60 == 0 => format!("{} min", s / 60),
        _ => format!("{} min {} s", s / 60, s % 60),
    }
}

pub fn fmt_lift_off(v: u8) -> String {
    match v {
        0 => "Low".into(),
        1 => "High".into(),
        v => format!("Level {v}"),
    }
}

pub fn fmt_firmware(v: u16) -> String {
    format!("{:x}.{:02x}", v >> 8, v & 0xFF)
}
