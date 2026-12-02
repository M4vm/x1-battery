//! GDI drawing for the flyout and the tray icon.

use crate::device::{Details, Link};
use crate::Snapshot;
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

pub struct Theme {
    pub bg: COLORREF,
    pub text: COLORREF,
    pub muted: COLORREF,
    pub line: COLORREF,
    pub chip: COLORREF,
    pub accent: COLORREF,
    pub on_accent: COLORREF,
    pub good: COLORREF,
    pub warn: COLORREF,
    pub bad: COLORREF,
    pub track: COLORREF,
}

pub fn theme(dark: bool) -> Theme {
    if dark {
        Theme {
            bg: rgb(0x20, 0x20, 0x20),
            text: rgb(0xFF, 0xFF, 0xFF),
            muted: rgb(0xA8, 0xA8, 0xA8),
            line: rgb(0x38, 0x38, 0x38),
            chip: rgb(0x2D, 0x2D, 0x2D),
            accent: rgb(0x4C, 0xC2, 0xFF),
            on_accent: rgb(0x00, 0x00, 0x00),
            good: rgb(0x6C, 0xCB, 0x5F),
            warn: rgb(0xFC, 0xE1, 0x00),
            bad: rgb(0xFF, 0x99, 0xA4),
            track: rgb(0x3A, 0x3A, 0x3A),
        }
    } else {
        Theme {
            bg: rgb(0xF9, 0xF9, 0xF9),
            text: rgb(0x1A, 0x1A, 0x1A),
            muted: rgb(0x5C, 0x5C, 0x5C),
            line: rgb(0xE5, 0xE5, 0xE5),
            chip: rgb(0xEE, 0xEE, 0xEE),
            accent: rgb(0x00, 0x5F, 0xB8),
            on_accent: rgb(0xFF, 0xFF, 0xFF),
            good: rgb(0x0F, 0x7B, 0x0F),
            warn: rgb(0x9D, 0x5D, 0x00),
            bad: rgb(0xC4, 0x2B, 0x1C),
            track: rgb(0xE0, 0xE0, 0xE0),
        }
    }
}

pub fn battery_color(t: &Theme, level: u8) -> COLORREF {
    match level {
        0..=19 => t.bad,
        20..=49 => t.warn,
        _ => t.good,
    }
}

struct Fonts {
    title: HFONT,
    big: HFONT,
    body: HFONT,
    body_strong: HFONT,
    small: HFONT,
}

fn font(px: i32, weight: i32, face: &str) -> HFONT {
    unsafe {
        let mut lf: LOGFONTW = std::mem::zeroed();
        lf.lfHeight = -px;
        lf.lfWeight = weight;
        lf.lfCharSet = DEFAULT_CHARSET as _;
        lf.lfQuality = CLEARTYPE_QUALITY as _;
        let f = w(face);
        lf.lfFaceName[..f.len()].copy_from_slice(&f);
        CreateFontIndirectW(&lf)
    }
}

impl Fonts {
    fn new(s: f32) -> Self {
        let px = |v: f32| (v * s).round() as i32;
        Fonts {
            title: font(px(15.0), 600, "Segoe UI Variable Text"),
            big: font(px(40.0), 600, "Segoe UI Variable Display"),
            body: font(px(13.0), 400, "Segoe UI Variable Text"),
            body_strong: font(px(13.0), 600, "Segoe UI Variable Text"),
            small: font(px(12.0), 400, "Segoe UI Variable Text"),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            for f in [self.title, self.big, self.body, self.body_strong, self.small] {
                DeleteObject(f);
            }
        }
    }
}

/// Paints (or, with `hdc == None`, only measures) the flyout.
/// Returns (total height, refresh-button rect).
pub struct Painter<'a> {
    hdc: Option<HDC>,
    s: f32,
    width: i32,
    t: &'a Theme,
    fonts: Fonts,
    measure_dc: HDC,
}

impl<'a> Painter<'a> {
    pub fn new(hdc: Option<HDC>, s: f32, width: i32, t: &'a Theme) -> Self {
        let measure_dc = unsafe { CreateCompatibleDC(null_mut()) };
        Painter { hdc, s, width, t, fonts: Fonts::new(s), measure_dc }
    }

    fn px(&self, v: f32) -> i32 {
        (v * self.s).round() as i32
    }

    fn text_width(&self, text: &str, f: HFONT) -> i32 {
        unsafe {
            let old = SelectObject(self.measure_dc, f);
            let wtext: Vec<u16> = text.encode_utf16().collect();
            let mut sz = SIZE { cx: 0, cy: 0 };
            GetTextExtentPoint32W(self.measure_dc, wtext.as_ptr(), wtext.len() as i32, &mut sz);
            SelectObject(self.measure_dc, old);
            sz.cx
        }
    }

    fn text(&self, text: &str, mut r: RECT, f: HFONT, color: COLORREF, align: u32) {
        let Some(hdc) = self.hdc else { return };
        unsafe {
            SelectObject(hdc, f);
            SetTextColor(hdc, color);
            SetBkMode(hdc, TRANSPARENT as _);
            let wtext: Vec<u16> = text.encode_utf16().collect();
            DrawTextW(
                hdc,
                wtext.as_ptr() as _,
                wtext.len() as i32,
                &mut r,
                align | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }
    }

    fn fill(&self, r: RECT, color: COLORREF) {
        let Some(hdc) = self.hdc else { return };
        unsafe {
            let b = CreateSolidBrush(color);
            FillRect(hdc, &r, b);
            DeleteObject(b);
        }
    }

    fn round(&self, r: RECT, radius: i32, fill: COLORREF) {
        let Some(hdc) = self.hdc else { return };
        unsafe {
            let b = CreateSolidBrush(fill);
            let ob = SelectObject(hdc, b);
            let op = SelectObject(hdc, GetStockObject(NULL_PEN));
            RoundRect(hdc, r.left, r.top, r.right + 1, r.bottom + 1, radius * 2, radius * 2);
            SelectObject(hdc, ob);
            SelectObject(hdc, op);
            DeleteObject(b);
        }
    }

    pub fn paint(&self, snap: &Snapshot, refresh_hover: bool) -> (i32, RECT) {
        let t = self.t;
        let f = &self.fonts;
        let pad = self.px(20.0);
        let left = pad;
        let right = self.width - pad;
        let mut y = self.px(16.0);

        if let Some(hdc) = self.hdc {
            let _ = hdc;
            self.fill(RECT { left: 0, top: 0, right: self.width, bottom: 10_000 }, t.bg);
        }

        // ---- header: name + connection state
        let reading = snap.reading.as_ref();
        let (status, dot) = match (reading, &snap.error) {
            (Some(r), _) if r.link == Link::Wired => ("USB cable", t.accent),
            (Some(r), _) if r.online => ("2.4 GHz · Connected", t.good),
            (Some(_), _) => ("Asleep or switched off", t.muted),
            (None, Some(_)) => ("Not connected", t.bad),
            (None, None) => ("Looking for mouse…", t.muted),
        };
        let row_h = self.px(24.0);
        self.text("Attack Shark X1", RECT { left, top: y, right, bottom: y + row_h }, f.title, t.text, DT_LEFT);
        let sw = self.text_width(status, f.small);
        self.text(status, RECT { left, top: y, right, bottom: y + row_h }, f.small, t.muted, DT_RIGHT);
        let d = self.px(8.0);
        let dx = right - sw - self.px(8.0) - d;
        let dy = y + (row_h - d) / 2;
        self.round(RECT { left: dx, top: dy, right: dx + d, bottom: dy + d }, d / 2, dot);
        y += row_h + self.px(10.0);

        // ---- battery
        let big_h = self.px(52.0);
        let level = reading.and_then(|r| r.battery).or(snap.last_battery);
        let big_text = match level {
            Some(l) => format!("{l}%"),
            None => "—".to_string(),
        };
        let big_w = self.text_width(&big_text, f.big).max(self.px(84.0));
        self.text(&big_text, RECT { left, top: y, right: left + big_w, bottom: y + big_h }, f.big, t.text, DT_LEFT);
        let bar_l = left + big_w + self.px(16.0);
        let bar_h = self.px(8.0);
        let bar_t = y + big_h / 2 - bar_h - self.px(2.0);
        self.round(RECT { left: bar_l, top: bar_t, right, bottom: bar_t + bar_h }, bar_h / 2, t.track);
        if let Some(l) = level {
            let fill_w = ((right - bar_l) as f32 * l as f32 / 100.0).round() as i32;
            let color = if reading.map_or(true, |r| r.online && r.battery.is_some()) { battery_color(t, l) } else { t.muted };
            if fill_w > 0 {
                self.round(RECT { left: bar_l, top: bar_t, right: bar_l + fill_w.max(bar_h), bottom: bar_t + bar_h }, bar_h / 2, color);
            }
        }
        let caption = match reading {
            // The mouse doesn't report its level over the cable.
            Some(r) if r.link == Link::Wired && level.is_some() => "On USB · level before plugging in".to_string(),
            Some(r) if r.link == Link::Wired => "Level not available over USB".to_string(),
            Some(r) if r.online => "Battery".to_string(),
            Some(_) if level.is_some() => "Last known level · move the mouse to wake it".to_string(),
            Some(_) => "Move the mouse to wake it".to_string(),
            None => snap.error.clone().unwrap_or_else(|| "Reading…".into()),
        };
        let cap_t = bar_t + bar_h + self.px(6.0);
        self.text(&caption, RECT { left: bar_l, top: cap_t, right, bottom: cap_t + self.px(18.0) }, f.small, t.muted, DT_LEFT);
        y += big_h + self.px(12.0);

        self.fill(RECT { left, top: y, right, bottom: y + 1.max(self.px(1.0)) }, t.line);
        y += self.px(8.0);

        // ---- details
        let det: Option<&Details> = snap.details.as_ref();
        let dash = || "—".to_string();
        let row = |y: &mut i32, label: &str, value: String| {
            let h = self.px(28.0);
            self.text(label, RECT { left, top: *y, right, bottom: *y + h }, f.body, t.muted, DT_LEFT);
            self.text(&value, RECT { left, top: *y, right, bottom: *y + h }, f.body_strong, t.text, DT_RIGHT);
            *y += h;
        };

        row(&mut y, "Current DPI", det.and_then(|d| d.current_dpi()).map_or_else(dash, |v| v.to_string()));

        // DPI stage chips
        if let Some(d) = det {
            let chip_h = self.px(24.0);
            let gap = self.px(6.0);
            let cpad = self.px(10.0);
            let mut x = left;
            y += self.px(2.0);
            for (i, v) in d.dpi_stages.iter().enumerate() {
                let label = v.to_string();
                let cw = self.text_width(&label, f.small) + cpad * 2;
                if x + cw > right && x > left {
                    x = left;
                    y += chip_h + gap;
                }
                let r = RECT { left: x, top: y, right: x + cw, bottom: y + chip_h };
                let current = i == d.dpi_index;
                self.round(r, chip_h / 2, if current { t.accent } else { t.chip });
                self.text(&label, r, f.small, if current { t.on_accent } else { t.text }, DT_CENTER);
                x += cw + gap;
            }
            y += chip_h + self.px(8.0);
        }

        row(&mut y, "Polling rate", det.and_then(|d| d.polling_hz).map_or_else(dash, |v| format!("{v} Hz")));
        row(&mut y, "Profile", det.map_or_else(dash, |d| (d.profile as u32 + 1).to_string()));
        row(&mut y, "Debounce", det.map_or_else(dash, |d| format!("{} ms", d.debounce_ms)));
        row(
            &mut y,
            "Lift-off distance",
            det.map_or_else(dash, |d| match d.lift_off {
                0 => "Low".into(),
                1 => "High".into(),
                v => format!("Level {v}"),
            }),
        );
        row(&mut y, "Angle snapping", det.map_or_else(dash, |d| if d.angle_snap { "On".into() } else { "Off".into() }));
        row(&mut y, "Sleep after", det.map_or_else(dash, |d| fmt_secs(d.sleep_s)));
        row(&mut y, "Firmware", det.map_or_else(dash, |d| format!("{:x}.{:02x}", d.firmware >> 8, d.firmware & 0xFF)));

        y += self.px(8.0);
        self.fill(RECT { left, top: y, right, bottom: y + 1.max(self.px(1.0)) }, t.line);
        y += self.px(4.0);

        // ---- footer
        let fh = self.px(32.0);
        let updated = match &snap.updated {
            Some(st) => format!("Updated {:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond),
            None => String::new(),
        };
        self.text(&updated, RECT { left, top: y, right, bottom: y + fh }, f.small, t.muted, DT_LEFT);
        let label = if snap.busy { "Refreshing…" } else { "Refresh" };
        let lw = self.text_width(label, f.body_strong);
        let refresh = RECT { left: right - lw - self.px(8.0), top: y, right, bottom: y + fh };
        let color = if snap.busy { t.muted } else { t.accent };
        if refresh_hover && !snap.busy {
            self.round(RECT { left: refresh.left - self.px(6.0), top: refresh.top + self.px(4.0), right: refresh.right + self.px(6.0), bottom: refresh.bottom - self.px(4.0) }, self.px(4.0), t.chip);
        }
        self.text(label, refresh, f.body_strong, color, DT_RIGHT);
        y += fh + self.px(10.0);

        (y, refresh)
    }
}

impl Drop for Painter<'_> {
    fn drop(&mut self) {
        unsafe { DeleteDC(self.measure_dc) };
    }
}

fn fmt_secs(s: u16) -> String {
    match s {
        0 => "Never".into(),
        1..=59 => format!("{s} s"),
        _ if s % 60 == 0 => format!("{} min", s / 60),
        _ => format!("{} min {} s", s / 60, s % 60),
    }
}

/// Builds a tray icon showing the battery percentage as a number.
pub fn make_icon(size: i32, level: Option<u8>, online: bool, light_taskbar: bool) -> HICON {
    unsafe {
        let text = match level {
            Some(l) => l.to_string(),
            None => "?".to_string(),
        };
        let (base, low): ((u8, u8, u8), (u8, u8, u8)) = if light_taskbar {
            ((0x1A, 0x1A, 0x1A), (0xC4, 0x2B, 0x1C))
        } else {
            ((0xFF, 0xFF, 0xFF), (0xFF, 0x6B, 0x6B))
        };
        let color = match level {
            Some(l) if l < 20 => low,
            _ => base,
        };
        let opacity: u32 = if online && level.is_some() { 255 } else { 130 };

        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = size;
        bmi.bmiHeader.biHeight = -size;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;
        let mut bits: *mut core::ffi::c_void = null_mut();
        let dc = CreateCompatibleDC(null_mut());
        let color_bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        let old = SelectObject(dc, color_bmp);

        // Largest bold font that fits the square.
        let wtext: Vec<u16> = text.encode_utf16().collect();
        let mut px = size;
        let mut hf;
        loop {
            let mut lf: LOGFONTW = std::mem::zeroed();
            lf.lfHeight = -px;
            lf.lfWeight = 700;
            lf.lfQuality = ANTIALIASED_QUALITY as _;
            let face = w(if wtext.len() >= 3 { "Segoe UI Variable Small" } else { "Segoe UI" });
            lf.lfFaceName[..face.len()].copy_from_slice(&face);
            hf = CreateFontIndirectW(&lf);
            SelectObject(dc, hf);
            let mut sz = SIZE { cx: 0, cy: 0 };
            GetTextExtentPoint32W(dc, wtext.as_ptr(), wtext.len() as i32, &mut sz);
            if sz.cx <= size + size / 16 || px <= 6 {
                break;
            }
            DeleteObject(hf);
            px -= 1;
        }
        SetTextColor(dc, rgb(255, 255, 255));
        SetBkMode(dc, TRANSPARENT as _);
        let mut r = RECT { left: -size, top: 0, right: size * 2, bottom: size };
        DrawTextW(dc, wtext.as_ptr() as _, wtext.len() as i32, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        GdiFlush();

        // Turn the white-on-black coverage into a premultiplied ARGB glyph,
        // re-centred on its inked pixels (font cells carry descender space).
        let n = size as usize;
        let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, n * n);
        let cov: Vec<u32> = pixels.iter().map(|p| ((p >> 16) & 0xFF).max((p >> 8) & 0xFF).max(p & 0xFF)).collect();
        let (mut x0, mut y0, mut x1, mut y1) = (n, n, 0, 0);
        for (i, &c) in cov.iter().enumerate() {
            if c > 24 {
                let (x, y) = (i % n, i / n);
                x0 = x0.min(x);
                x1 = x1.max(x);
                y0 = y0.min(y);
                y1 = y1.max(y);
            }
        }
        let (dx, dy) = if x1 >= x0 && y1 >= y0 {
            ((n as i32 - (x1 + x0 + 1) as i32) / 2, (n as i32 - (y1 + y0 + 1) as i32) / 2)
        } else {
            (0, 0)
        };
        for (i, p) in pixels.iter_mut().enumerate() {
            let (sx, sy) = ((i % n) as i32 - dx, (i / n) as i32 - dy);
            let c = if sx >= 0 && sy >= 0 && (sx as usize) < n && (sy as usize) < n { cov[sy as usize * n + sx as usize] } else { 0 };
            let a = c * opacity / 255;
            let pr = color.0 as u32 * a / 255;
            let pg = color.1 as u32 * a / 255;
            let pb = color.2 as u32 * a / 255;
            *p = a << 24 | pr << 16 | pg << 8 | pb;
        }

        SelectObject(dc, old);
        DeleteObject(hf);
        DeleteDC(dc);

        let mask_bits = vec![0u8; (((size + 15) / 16) * 2 * size) as usize];
        let mask = CreateBitmap(size, size, 1, 1, mask_bits.as_ptr() as _);
        let ii = ICONINFO { fIcon: TRUE, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color_bmp };
        let icon = CreateIconIndirect(&ii);
        DeleteObject(mask);
        DeleteObject(color_bmp);
        icon
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Renders the icon's alpha channel so the glyph can be eyeballed with
    /// `cargo test -- --nocapture`, and checks it isn't empty.
    fn alpha_map(size: i32, level: Option<u8>) -> Vec<u8> {
        unsafe {
            let icon = make_icon(size, level, true, false);
            assert!(!icon.is_null());
            let mut ii: ICONINFO = std::mem::zeroed();
            GetIconInfo(icon, &mut ii);
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = size;
            bmi.bmiHeader.biHeight = -size;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            let mut px = vec![0u32; (size * size) as usize];
            let dc = CreateCompatibleDC(null_mut());
            GetDIBits(dc, ii.hbmColor, 0, size as u32, px.as_mut_ptr() as _, &mut bmi, DIB_RGB_COLORS);
            DeleteDC(dc);
            DeleteObject(ii.hbmColor);
            DeleteObject(ii.hbmMask);
            DestroyIcon(icon);
            px.iter().map(|p| (p >> 24) as u8).collect()
        }
    }

    #[test]
    fn icon_glyphs_render() {
        for (size, level) in [(16, Some(37)), (24, Some(8)), (20, Some(100)), (16, None)] {
            let a = alpha_map(size, level);
            assert!(a.iter().filter(|&&v| v > 100).count() > (size as usize), "empty icon for {level:?}");
            println!("size {size}, level {level:?}");
            for row in a.chunks(size as usize) {
                println!("{}", row.iter().map(|&v| match v { 0..=40 => ' ', 41..=140 => '+', _ => '#' }).collect::<String>());
            }
        }
    }
}
