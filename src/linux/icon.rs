//! Tray icon for Linux: the battery percentage as a number, drawn into the
//! ARGB pixmaps that StatusNotifierItem hosts take.

use ab_glyph::{point, Font, FontVec, PxScale, Rect, ScaleFont, VariableFont};
use std::process::Command;
use std::sync::OnceLock;

/// Sizes handed to the tray host; it picks or scales the closest one.
const SIZES: [u32; 6] = [16, 22, 24, 32, 48, 64];

pub struct Pixmap {
    pub size: u32,
    /// ARGB32, network byte order, not premultiplied.
    pub argb: Vec<u8>,
}

pub fn render_all(level: Option<u8>, online: bool) -> Vec<Pixmap> {
    SIZES.iter().map(|&s| render(s, level, online)).collect()
}

pub fn render(size: u32, level: Option<u8>, online: bool) -> Pixmap {
    let text = match level {
        Some(l) => l.to_string(),
        None => "?".to_string(),
    };
    let color: [f32; 3] = match level {
        Some(l) if l < 20 => [1.0, 0.42, 0.42],
        _ => [1.0, 1.0, 1.0],
    };
    let opacity = if online && level.is_some() { 1.0 } else { 0.5 };

    let n = size as usize;
    let cov = match font() {
        Some(f) => glyph_coverage(f, &text, n),
        None => bitmap_coverage(&text, n),
    };

    // A dark outline keeps white digits readable on light panels.
    let r = (n / 22).max(1) as isize;
    let mut halo = vec![0f32; n * n];
    for y in 0..n as isize {
        for x in 0..n as isize {
            let mut m = 0f32;
            for dy in -r..=r {
                for dx in -r..=r {
                    let (sx, sy) = (x + dx, y + dy);
                    if sx >= 0 && sy >= 0 && (sx as usize) < n && (sy as usize) < n {
                        m = m.max(cov[sy as usize * n + sx as usize]);
                    }
                }
            }
            halo[y as usize * n + x as usize] = m;
        }
    }

    let mut argb = Vec::with_capacity(n * n * 4);
    for i in 0..n * n {
        let at = cov[i] * opacity;
        let ah = halo[i] * 0.55 * opacity;
        let a = at + ah * (1.0 - at);
        let c = |ch: f32| if a > 0.0 { (ch * at / a * 255.0).round() as u8 } else { 0 };
        argb.extend_from_slice(&[(a * 255.0).round() as u8, c(color[0]), c(color[1]), c(color[2])]);
    }
    Pixmap { size, argb }
}

// ---------------------------------------------------------------- font

/// The desktop's bold sans-serif font, found through fontconfig.
fn font() -> Option<&'static FontVec> {
    static FONT: OnceLock<Option<FontVec>> = OnceLock::new();
    FONT.get_or_init(|| {
        let out = Command::new("fc-match").args(["-f", "%{file}\n%{index}", "sans-serif:bold"]).output().ok()?;
        let text = String::from_utf8(out.stdout).ok()?;
        let mut lines = text.lines();
        let path = lines.next()?.trim();
        // The upper 16 bits name a variable font's instance, not the face.
        let index = lines.next().and_then(|s| s.trim().parse::<u32>().ok()).unwrap_or(0) & 0xFFFF;
        let data = std::fs::read(path).ok()?;
        let mut font = FontVec::try_from_vec_and_index(data, index).ok()?;
        font.set_variation(b"wght", 700.0); // no-op for static fonts
        Some(font)
    })
    .as_ref()
}

/// Ink bounds of `text` laid out at `px` from the origin, plus the outlines.
fn layout(f: &FontVec, text: &str, px: f32) -> (Option<Rect>, Vec<ab_glyph::OutlinedGlyph>) {
    let sf = f.as_scaled(PxScale::from(px));
    let mut x = 0.0;
    let mut prev = None;
    let mut bounds: Option<Rect> = None;
    let mut glyphs = Vec::new();
    for ch in text.chars() {
        let id = sf.glyph_id(ch);
        if let Some(p) = prev {
            x += sf.kern(p, id);
        }
        let g = id.with_scale_and_position(px, point(x, sf.ascent()));
        x += sf.h_advance(id);
        prev = Some(id);
        if let Some(o) = f.outline_glyph(g) {
            let b = o.px_bounds();
            bounds = Some(match bounds {
                Some(u) => Rect { min: point(u.min.x.min(b.min.x), u.min.y.min(b.min.y)), max: point(u.max.x.max(b.max.x), u.max.y.max(b.max.y)) },
                None => b,
            });
            glyphs.push(o);
        }
    }
    (bounds, glyphs)
}

/// Coverage (0..1) of the largest rendering of `text` that fits the square,
/// centred on its inked pixels.
fn glyph_coverage(f: &FontVec, text: &str, n: usize) -> Vec<f32> {
    let size = n as f32;
    let mut px = size * 1.6;
    let (bounds, glyphs) = loop {
        let (b, g) = layout(f, text, px);
        let fits = b.is_none_or(|b| b.width() <= size + size / 16.0 && b.height() <= size * 0.82);
        if fits || px <= 6.0 {
            break (b, g);
        }
        px -= 0.5;
    };
    let mut cov = vec![0f32; n * n];
    let Some(b) = bounds else { return bitmap_coverage(text, n) };
    let ox = ((size - b.width()) / 2.0 - b.min.x).round();
    let oy = ((size - b.height()) / 2.0 - b.min.y).round();
    for g in &glyphs {
        let gb = g.px_bounds();
        g.draw(|x, y, c| {
            let (px, py) = (gb.min.x + ox + x as f32, gb.min.y + oy + y as f32);
            if px >= 0.0 && py >= 0.0 && (px as usize) < n && (py as usize) < n {
                let i = py as usize * n + px as usize;
                cov[i] = (cov[i] + c).min(1.0);
            }
        });
    }
    cov
}

// ---------------------------------------------------------------- fallback

/// 3x5 pixel digits, used when no font can be loaded.
fn bitmap_glyph(c: char) -> [u8; 5] {
    match c {
        '0' => [0b111, 0b101, 0b101, 0b101, 0b111],
        '1' => [0b010, 0b110, 0b010, 0b010, 0b111],
        '2' => [0b111, 0b001, 0b111, 0b100, 0b111],
        '3' => [0b111, 0b001, 0b111, 0b001, 0b111],
        '4' => [0b101, 0b101, 0b111, 0b001, 0b001],
        '5' => [0b111, 0b100, 0b111, 0b001, 0b111],
        '6' => [0b111, 0b100, 0b111, 0b101, 0b111],
        '7' => [0b111, 0b001, 0b010, 0b010, 0b010],
        '8' => [0b111, 0b101, 0b111, 0b101, 0b111],
        '9' => [0b111, 0b101, 0b111, 0b001, 0b111],
        _ => [0b111, 0b001, 0b011, 0b000, 0b010], // '?'
    }
}

fn bitmap_coverage(text: &str, n: usize) -> Vec<f32> {
    let chars: Vec<char> = text.chars().collect();
    let cols = chars.len() * 4 - 1;
    let k = (n / cols).min(n * 4 / 5 / 5).max(1);
    let (w, h) = (cols * k, 5 * k);
    let (x0, y0) = (n.saturating_sub(w) / 2, n.saturating_sub(h) / 2);
    let mut cov = vec![0f32; n * n];
    for (ci, &c) in chars.iter().enumerate() {
        for (row, bits) in bitmap_glyph(c).iter().enumerate() {
            for col in 0..3 {
                if bits >> (2 - col) & 1 == 0 {
                    continue;
                }
                for dy in 0..k {
                    for dx in 0..k {
                        let (x, y) = (x0 + (ci * 4 + col) * k + dx, y0 + row * k + dy);
                        if x < n && y < n {
                            cov[y * n + x] = 1.0;
                        }
                    }
                }
            }
        }
    }
    cov
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Prints the icons as ASCII art (`cargo test -- --nocapture`) and checks
    /// each one has ink.
    #[test]
    fn icons_render() {
        for (size, level) in [(16, Some(37)), (22, Some(8)), (24, Some(100)), (22, None)] {
            let p = render(size, level, true);
            assert_eq!(p.argb.len(), (size * size * 4) as usize);
            let alpha: Vec<u8> = p.argb.chunks(4).map(|c| c[0]).collect();
            assert!(alpha.iter().filter(|&&a| a > 100).count() > size as usize, "empty icon for {level:?}");
            println!("size {size}, level {level:?}");
            for row in alpha.chunks(size as usize) {
                println!("{}", row.iter().map(|&a| match a { 0..=40 => ' ', 41..=160 => '+', _ => '#' }).collect::<String>());
            }
        }
    }

    #[test]
    fn bitmap_fallback_has_ink() {
        let cov = bitmap_coverage("100", 22);
        assert!(cov.iter().filter(|&&c| c > 0.5).count() > 20);
    }
}
