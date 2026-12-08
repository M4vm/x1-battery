//! HID protocol for the Attack Shark X1 (RongYuan "iot_driver" firmware family).
//!
//! The 2.4 GHz receiver (VID 0x3151, PID 0x5031) exposes a vendor collection on
//! interface 2 (usage page 0xFFFF, usage 0x0002) that takes 64-byte feature
//! reports with no report ID. All traffic is SetFeature / GetFeature on it.
//! hidapi prepends a report-ID byte (0) to every buffer, so index 0 below is
//! that byte and the device's payload starts at index 1.
//!
//! Receiver-local commands (answered by the dongle itself, no checksum):
//!   F7        status: [report_id, ready, kb_batt, mouse_batt, kb_offline, mouse_offline, can_send, ..]
//!   F6 0A     set forwarded packet length (the vendor driver sends it once per session)
//!   FC        fetch the mouse's pending reply into the feature buffer
//!
//! Mouse commands are forwarded over the radio. The first 7 bytes are followed by a
//! checksum at payload byte 7: 0xFF - (sum of payload bytes 0..=6). The sequence is
//! SET cmd -> poll F7 until `ready` == 1 -> SET FC -> GET (reply starts with cmd).
//!
//! Over the USB cable (PID 0x5032) the same mouse commands are answered directly.
//!
//! On Linux the same reports go through /dev/hidraw*. The kernel drops the
//! report-ID byte 0 on the way out and puts it back on the way in, so buffers
//! look exactly as they do on Windows.

use hidapi::{HidApi, HidDevice};
use std::thread::sleep;
use std::time::{Duration, Instant};

pub const VID: u16 = 0x3151;
pub const PID_RECEIVER: u16 = 0x5031;
pub const PID_WIRED: u16 = 0x5032;
const VENDOR_PAGE: u16 = 0xFFFF;
const VENDOR_USAGE: u16 = 0x0002;
const VENDOR_INTERFACE: i32 = 2;

const CMD_GET_FIRMWARE: u8 = 0x80;
const CMD_GET_REPORT_RATE: u8 = 0x84;
const CMD_GET_OPTIONS: u8 = 0xD3;
const CMD_GET_DPI: u8 = 0xD4;
const RX_STATUS: u8 = 0xF7;
const RX_PACKET_LEN: u8 = 0xF6;
const RX_FETCH: u8 = 0xFC;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    Receiver,
    Wired,
}

#[derive(Clone, Debug, Default)]
pub struct Details {
    pub firmware: u16,
    pub polling_hz: Option<u32>,
    pub profile: u8,
    pub debounce_ms: u8,
    pub lift_off: u8,
    pub angle_snap: bool,
    pub sleep_s: u16,
    pub deep_sleep_s: u16,
    pub dpi_index: usize,
    pub dpi_stages: Vec<u16>,
}

impl Details {
    pub fn current_dpi(&self) -> Option<u16> {
        self.dpi_stages.get(self.dpi_index).copied()
    }
}

#[derive(Clone, Debug)]
pub struct Reading {
    pub link: Link,
    /// Battery percentage reported by the receiver (None over cable).
    pub battery: Option<u8>,
    /// Mouse is paired and awake (receiver mode) / attached (cable).
    pub online: bool,
    pub details: Option<Details>,
}

pub struct Mouse {
    api: HidApi,
    dev: Option<(HidDevice, Link)>,
    primed: bool,
}

fn rate_from_code(code: u8) -> Option<u32> {
    match code {
        0x01 => Some(1000),
        0x02 => Some(500),
        0x04 => Some(250),
        0x08 => Some(125),
        0x81 => Some(8000),
        0x82 => Some(4000),
        0x84 => Some(2000),
        _ => None,
    }
}

fn open_error(e: hidapi::HidError) -> String {
    let msg = e.to_string();
    if cfg!(target_os = "linux") && (msg.contains("Permission denied") || msg.contains("EACCES")) {
        return "no permission to open the receiver: install the udev rule (see README)".into();
    }
    format!("open failed: {msg}")
}

fn u16le(b: &[u8], i: usize) -> u16 {
    b[i] as u16 | (b[i + 1] as u16) << 8
}

impl Mouse {
    pub fn new() -> Result<Self, String> {
        let api = HidApi::new().map_err(|e| format!("HID init failed: {e}"))?;
        Ok(Self { api, dev: None, primed: false })
    }

    fn ensure_open(&mut self) -> Result<Link, String> {
        if let Some((_, link)) = &self.dev {
            return Ok(*link);
        }
        self.api.refresh_devices().map_err(|e| e.to_string())?;
        // Prefer the receiver; fall back to the cable connection.
        for (pid, link) in [(PID_RECEIVER, Link::Receiver), (PID_WIRED, Link::Wired)] {
            let candidates: Vec<_> = self.api.device_list().filter(|d| d.vendor_id() == VID && d.product_id() == pid).collect();
            // Match the vendor collection by usage. Fall back to the interface
            // number when the backend can't report usages.
            let found = candidates
                .iter()
                .find(|d| d.usage_page() == VENDOR_PAGE && d.usage() == VENDOR_USAGE)
                .or_else(|| candidates.iter().find(|d| d.usage_page() == 0 && d.interface_number() == VENDOR_INTERFACE));
            if let Some(info) = found {
                let dev = info.open_device(&self.api).map_err(open_error)?;
                self.dev = Some((dev, link));
                self.primed = false;
                return Ok(link);
            }
        }
        Err("Attack Shark X1 not found".into())
    }

    fn dev(&self) -> &HidDevice {
        &self.dev.as_ref().unwrap().0
    }

    fn set(&self, bytes: &[u8], checksum: bool) -> Result<(), String> {
        let mut p = [0u8; 65];
        p[1..1 + bytes.len()].copy_from_slice(bytes);
        if checksum {
            let sum = p[1..8].iter().fold(0u8, |s, &b| s.wrapping_add(b));
            p[8] = 0xFFu8.wrapping_sub(sum);
        }
        self.dev().send_feature_report(&p).map_err(|e| e.to_string())
    }

    fn get(&self) -> Result<[u8; 65], String> {
        let mut f = [0u8; 65];
        self.dev().get_feature_report(&mut f).map_err(|e| e.to_string())?;
        Ok(f)
    }

    fn rx_status(&self) -> Result<[u8; 65], String> {
        self.set(&[RX_STATUS], false)?;
        self.get()
    }

    /// Forward a command to the mouse through the receiver and return its reply
    /// (without the report-ID byte; reply[0] == cmd[0]).
    fn query_wireless(&mut self, cmd: &[u8]) -> Result<Vec<u8>, String> {
        if !self.primed {
            self.set(&[RX_PACKET_LEN, 0x0A], false)?;
            sleep(Duration::from_millis(10));
            self.primed = true;
        }
        for _attempt in 0..3 {
            // Drain a stale reply left by someone else, so `ready` means ours.
            if self.rx_status()?[1] == 1 {
                self.set(&[RX_FETCH], false)?;
                sleep(Duration::from_millis(15));
            }
            self.set(cmd, true)?;
            let t = Instant::now();
            let mut ready = false;
            while t.elapsed() < Duration::from_millis(800) {
                sleep(Duration::from_millis(5));
                if self.rx_status()?[1] == 1 {
                    ready = true;
                    break;
                }
            }
            if !ready {
                continue;
            }
            self.set(&[RX_FETCH], false)?;
            let t = Instant::now();
            while t.elapsed() < Duration::from_millis(300) {
                sleep(Duration::from_millis(5));
                let r = self.get()?;
                if r[1] == cmd[0] {
                    return Ok(r[1..].to_vec());
                }
            }
        }
        Err(format!("no reply to command {:02X}", cmd[0]))
    }

    fn query_wired(&mut self, cmd: &[u8]) -> Result<Vec<u8>, String> {
        for _attempt in 0..3 {
            self.set(cmd, true)?;
            let t = Instant::now();
            while t.elapsed() < Duration::from_millis(300) {
                sleep(Duration::from_millis(5));
                let r = self.get()?;
                if r[1] == cmd[0] {
                    return Ok(r[1..].to_vec());
                }
            }
        }
        Err(format!("no reply to command {:02X}", cmd[0]))
    }

    fn query(&mut self, link: Link, cmd: &[u8]) -> Result<Vec<u8>, String> {
        match link {
            Link::Receiver => self.query_wireless(cmd),
            Link::Wired => self.query_wired(cmd),
        }
    }

    fn read_details(&mut self, link: Link) -> Result<Details, String> {
        let fw = self.query(link, &[CMD_GET_FIRMWARE])?;
        let rate = self.query(link, &[CMD_GET_REPORT_RATE])?;
        let opt = self.query(link, &[CMD_GET_OPTIONS])?;
        let profile = opt[8];
        let dpi = self.query(link, &[CMD_GET_DPI, profile])?;

        let count = (dpi[3] as usize).clamp(1, 8);
        let dpi_stages: Vec<u16> = (0..count).map(|i| u16le(&dpi, 8 + 2 * i)).collect();
        Ok(Details {
            firmware: u16le(&fw, 1),
            polling_hz: rate_from_code(rate[2]).or_else(|| rate_from_code(opt[9])),
            profile,
            debounce_ms: opt[10],
            sleep_s: u16le(&opt, 44),
            deep_sleep_s: u16le(&opt, 46),
            lift_off: opt[52],
            angle_snap: opt[53] != 0,
            dpi_index: dpi[2] as usize,
            dpi_stages,
        })
    }

    /// Read the mouse. `full` also fetches DPI / polling rate / settings, which
    /// costs a few radio round-trips; otherwise only the receiver's cached
    /// battery status is read.
    pub fn read(&mut self, full: bool) -> Result<Reading, String> {
        let was_open = self.dev.is_some();
        let mut result = self.read_inner(full);
        if result.is_err() {
            self.dev = None; // reopen (unplugged, sleep/resume, ...)
            if was_open {
                // The old handle went stale, e.g. cable swapped for the receiver.
                result = self.read_inner(full);
                if result.is_err() {
                    self.dev = None;
                }
            }
        }
        result
    }

    fn read_inner(&mut self, full: bool) -> Result<Reading, String> {
        let link = self.ensure_open()?;
        match link {
            Link::Receiver => {
                let s = self.rx_status()?;
                let level = s[3];
                let online = s[5] == 0;
                let battery = (1..=100).contains(&level).then_some(level);
                let details = if full && online { self.read_details(link).ok() } else { None };
                Ok(Reading { link, battery, online, details })
            }
            Link::Wired => {
                // Make sure the cable is still there; a stale handle fails here.
                self.query_wired(&[CMD_GET_FIRMWARE])?;
                let details = if full { self.read_details(link).ok() } else { None };
                Ok(Reading { link, battery: None, online: true, details })
            }
        }
    }
}
