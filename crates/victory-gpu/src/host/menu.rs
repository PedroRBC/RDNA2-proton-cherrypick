//! The F1 settings menu, from Dolores (git.gtahub.st/Trex/Dolores, op-lite
//! c9cf41a2 and 4f4063e2), extended with the settings of `config/menu.default.txt`
//! (`VICTORY_MENU_DEFS`).
//!
//! `VICTORY_MENU=0` leaves it out (no key thread). F1 shows and hides it while
//! our window has the focus; Up/Down pick a folder, setting or action; Enter
//! opens a folder or runs the action picked; Left/Right cycle a setting's
//! values; Delete clears a setting back to unset/default; F10 saves the
//! settings and restarts the game safely; Esc or Backspace goes back a folder
//! (Esc on the first page closes). While it is shown the title sees no
//! keyboard or mouse (`crate::SETTINGS_MENU_OPEN` and `victory_core::menu::is_open`,
//! read by `victory-hle` and `victory-loader`); a pad still works.
//!
//! Changes are saved at once to `VICTORY_MENU_FILE` (`local/victory-settings.txt`
//! under `run.sh`, or `victory-settings.txt` beside `victory.toml`) and apply
//! at the next start (CLI arguments still win). Settings marked `# live: 1`
//! (`VICTORY_PANEL`) apply at once.
//!
//! Drawn as the stats panel is: the box composed in colour and copied onto the
//! swap chain's buffer, in the middle of the picture, with the game showing
//! past its rounded corners.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use victory_core::menu::{
    Setting, attention_file, load_defs, parse_saved, read_attention, restart_flag, valid_value,
};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
#[cfg(not(test))]
use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_BACK, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_F1, VK_F10, VK_LEFT, VK_RETURN,
    VK_RIGHT, VK_UP,
};
#[cfg(test)]
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
#[cfg(not(test))]
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, PostMessageW, SC_CLOSE, WM_SYSCOMMAND,
};

use super::font::{colours, glyph};
use super::{Host, HostList, transition};

const GLYPH: (u32, u32) = (5, 7);
const CELL: (u32, u32) = (6, 9);
const COLUMNS: u32 = 60;
/// Lines of the box: a title, a help line, a blank, the lines shown, a
/// blank, what the line picked does (`ABOUT`, 3 lines), a note and the
/// repository's link.
const ROWS: usize = 12;
const LINES: u32 = ROWS as u32 + 9;

const ACTION_RESTART: usize = 0;
const ACTION_SAVE: usize = 1;
/// (Dolores) The reset action, shown amber.
const ACTION_RESET: usize = 2;
const ACTION_QUIT: usize = 3;
/// (Dolores) The CLOSE action, shown quiet.
const ACTION_CLOSE: usize = 4;

const ACTIONS: [&str; 5] = [
    "SAVE SETTINGS AND RESTART GAME (F10)",
    "SAVE FOR NEXT START",
    "RESET ALL TO PLAY DEFAULTS",
    "QUIT GAME",
    "CLOSE",
];

const ABOUT_RESTART: [&str; 3] = [
    "SAVES SETTINGS, SUSPENDS THE GAME SAFELY AND ASKS",
    "RUN.SH TO START IT AGAIN WITH THE NEW SETTINGS.",
    "SHORTCUT ANYWHERE IN THIS MENU: F10.",
];
const ABOUT_SAVE: [&str; 3] = [
    "WRITES MENU OVERRIDES TO VICTORY-SETTINGS.TXT.",
    "CHANGES ARE ALREADY SAVED AUTOMATICALLY ON EDIT.",
    "",
];
const ABOUT_RESET: [&str; 3] = [
    "DELETES THE SAVED SETTINGS FILE: THE LAUNCHER AND",
    "VICTORY.TOML SETTINGS APPLY AT THE NEXT START.",
    "IT DOES NOT DELETE ANYTHING ELSE.",
];
const ABOUT_QUIT: [&str; 3] = [
    "SAVES SETTINGS, SUSPENDS THE GAME SAFELY AND",
    "FLUSHES COMPILED PIPELINES BEFORE CLOSING.",
    "",
];

/// The last line of the box: where this menu comes from.
const REPO: &str = "MENU: GIT.GTAHUB.ST/TREX/DOLORES   BUILD: LEGENDARY";
const RIM: u32 = 4;
const UPLOADS: usize = 4;

/// (Dolores) A line one can pick.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Entry {
    Folder(usize),
    Action(usize),
    Back,
    Item(usize),
}

/// (Dolores) Colours of the menu's text: a byte 1..=7 in a line starts that
/// colour, [`PICKED`] at a line's start marks the line picked.
const PALETTE: [[u8; 3]; 7] = [
    [0xF2, 0xF2, 0xF2], // 1 text
    [0xFF, 0x3D, 0x5A], // 2 accent
    [0x4D, 0xE8, 0x8C], // 3 green
    [0xFF, 0xC2, 0x3D], // 4 amber
    [0xFF, 0x55, 0x55], // 5 red
    [0x5C, 0xD6, 0xFF], // 6 values
    [0x8A, 0x8A, 0x98], // 7 quiet
];
const BACKGROUND: [u8; 3] = [0x10, 0x0C, 0x12];
/// (Dolores) The accent's gradient, left to right (violet, pink, orange): the
/// rim, the title and the accent marks take the colour of their column.
const GRADIENT: [(f32, [u8; 3]); 3] = [
    (0.0, [0x7B, 0x5C, 0xFF]),
    (0.6, [0xFF, 0x2E, 0x83]),
    (1.0, [0xFF, 0x71, 0x4E]),
];
/// (Dolores) The rim's corner radius, in dots.
const RADIUS: u32 = 9;

/// (Dolores) The gradient's colour at `t` (0 left, 1 right).
fn gradient(t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    let k = GRADIENT
        .windows(2)
        .position(|w| t <= w[1].0)
        .unwrap_or(GRADIENT.len() - 2);
    let ((a, ca), (b, cb)) = (GRADIENT[k], GRADIENT[k + 1]);
    let f = (t - a) / (b - a).max(1e-6);
    std::array::from_fn(|i| {
        (f32::from(ca[i]) + (f32::from(cb[i]) - f32::from(ca[i])) * f).round() as u8
    })
}

/// (Dolores) How far a row `y` of a box `h` dots high is cut in at each side by
/// the rounded corners, in dots (0 away from the corners).
fn corner_inset(y: u32, h: u32) -> u32 {
    let from_edge = y.min(h.saturating_sub(1 + y));
    if from_edge >= RADIUS {
        return 0;
    }
    let r = RADIUS as f32;
    let dy = r - from_edge as f32 - 0.5;
    (r - (r * r - dy * dy).max(0.0).sqrt()).round() as u32
}

const PICKED_BAR: [u8; 3] = [0x3C, 0x16, 0x24];
const PICKED: u8 = 0x10;
const TEXT: u8 = 1;
const ACCENT: u8 = 2;
const GREEN: u8 = 3;
const AMBER: u8 = 4;
const RED: u8 = 5;
const VALUE: u8 = 6;
const QUIET: u8 = 7;

/// (Dolores) `text` in colour `c`.
fn seg(c: u8, text: &str) -> String {
    let mut s = String::with_capacity(text.len() + 1);
    s.push(char::from(c));
    s.push_str(text);
    s
}

/// Replaces punctuation absent from the fallback dot font so every shown byte
/// has a picture of its own (`font::glyph`).
fn clean_glyph_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        let mapped = match ch {
            ';' => ',',
            '|' => '/',
            '[' => '(',
            ']' => ')',
            '\'' | '"' | '`' => continue,
            c if c.is_ascii() => c.to_ascii_uppercase(),
            _ => ' ',
        };
        let b = mapped as u8;
        if b == b' ' || glyph(b) != glyph(b'#') {
            out.push(mapped);
        } else {
            out.push(' ');
        }
    }
    out
}

/// Word-wraps `text` into up to 3 lines of at most [`COLUMNS`] characters.
fn wrap_about(text: &str) -> [String; 3] {
    let cleaned = clean_glyph_text(text);
    let mut lines = [String::new(), String::new(), String::new()];
    let mut row = 0;
    for word in cleaned.split_whitespace() {
        let word = if word.len() > COLUMNS as usize {
            &word[..COLUMNS as usize]
        } else {
            word
        };
        let needed = if lines[row].is_empty() {
            word.len()
        } else {
            lines[row].len() + 1 + word.len()
        };
        if needed > COLUMNS as usize {
            row += 1;
            if row >= lines.len() {
                break;
            }
        }
        if !lines[row].is_empty() {
            lines[row].push(' ');
        }
        lines[row].push_str(word);
    }
    lines
}

/// (Dolores) A line without its colour bytes: the text shown.
#[cfg(test)]
fn bare(line: &str) -> String {
    line.chars()
        .filter(|c| !matches!(*c as u32, 1..=7 | 0x10))
        .collect()
}

/// (Dolores) `line` cut to [`COLUMNS`] shown characters.
fn fit(line: String) -> String {
    let mut shown = 0;
    line.chars()
        .take_while(|c| {
            if matches!(*c as u32, 1..=7 | 0x10) {
                return true;
            }
            shown += 1;
            shown <= COLUMNS as usize
        })
        .collect()
}

/// (Dolores) One colour in the swap chain's format.
fn rgb_of(format: DXGI_FORMAT, [r, g, b]: [u8; 3]) -> Option<Vec<u8>> {
    Some(match format {
        DXGI_FORMAT_R8G8B8A8_UNORM => vec![r, g, b, 0xFF],
        DXGI_FORMAT_B8G8R8A8_UNORM => vec![b, g, r, 0xFF],
        DXGI_FORMAT_R10G10B10A2_UNORM => {
            let c = |v: u8| u32::from(v) * 1023 / 255;
            (c(r) | c(g) << 10 | c(b) << 20 | 3 << 30)
                .to_le_bytes()
                .to_vec()
        }
        DXGI_FORMAT_R16G16B16A16_FLOAT => {
            // Halves of a value in 0..=1, linear (the swap chain's is scRGB).
            let half = |v: u8| {
                let f = (f32::from(v) / 255.0).powf(2.2);
                if f <= 0.0 {
                    0u16
                } else {
                    let bits = f.to_bits();
                    let exp = ((bits >> 23) & 0xFF) as i32 - 127 + 15;
                    if exp <= 0 {
                        0
                    } else {
                        ((exp as u16) << 10) | ((bits >> 13) & 0x3FF) as u16
                    }
                }
            };
            [half(r), half(g), half(b), 0x3C00]
                .iter()
                .flat_map(|h| h.to_le_bytes())
                .collect()
        }
        _ => return None,
    })
}

/// (Dolores) `text` in Windows' Arial, `em` pixels to the em (bold or not):
/// its width, height and each pixel's coverage (0..=255, rows top down),
/// rasterised by GDI in grey antialiasing. Kept by text and size. `None`
/// when GDI fails or Arial is not there.
pub(super) fn arial(text: &str, em: i32, bold: bool) -> Option<std::sync::Arc<(u32, u32, Vec<u8>)>> {
    use std::collections::HashMap;
    use windows::Win32::Foundation::{COLORREF, SIZE};
    use windows::Win32::Graphics::Gdi::*;
    static MADE: OnceLock<Mutex<HashMap<(String, i32, bool), Option<std::sync::Arc<(u32, u32, Vec<u8>)>>>>> =
        OnceLock::new();
    let made = MADE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (text.to_owned(), em, bold);
    if let Some(found) = made.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return found.clone();
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let face: Vec<u16> = "Arial".encode_utf16().chain(Some(0)).collect();
    // SAFETY: GDI objects made, used and freed here on one thread; the DIB's
    // bits are read after GdiFlush, within its size.
    let picture = unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        // (Arial's regular face read thin over the game: all text is bold, the
        // header heavier still, synthesised by GDI.)
        let weight = if bold { FW_HEAVY.0 } else { FW_BOLD.0 } as i32;
        let font = CreateFontW(
            -em,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_TT_ONLY_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            u32::from(FF_SWISS.0),
            windows::core::PCWSTR(face.as_ptr()),
        );
        let old_font = SelectObject(dc, HGDIOBJ(font.0));
        let mut extent = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &wide, &mut extent);
        let (w, h) = (extent.cx.max(1) as u32 + 2, extent.cy.max(1) as u32);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let picture = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(bitmap) if !bits.is_null() => {
                let old_bitmap = SelectObject(dc, HGDIOBJ(bitmap.0));
                SetTextColor(dc, COLORREF(0x00FF_FFFF));
                SetBkColor(dc, COLORREF(0));
                SetBkMode(dc, OPAQUE);
                let _ = TextOutW(dc, 1, 0, &wide);
                let _ = GdiFlush();
                let px = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
                // Coverage lifted a little (gamma 0.8), so thin strokes keep their weight.
                let cover: Vec<u8> = px
                    .chunks_exact(4)
                    .map(|p| {
                        (255.0 * (f32::from(p[0].max(p[1]).max(p[2])) / 255.0).powf(0.8)) as u8
                    })
                    .collect();
                SelectObject(dc, old_bitmap);
                let _ = DeleteObject(HGDIOBJ(bitmap.0));
                Some(std::sync::Arc::new((w, h, cover)))
            }
            _ => None,
        };
        SelectObject(dc, old_font);
        let _ = DeleteObject(HGDIOBJ(font.0));
        let _ = DeleteDC(dc);
        picture
    };
    {
        let mut made = made.lock().unwrap_or_else(|e| e.into_inner());
        if made.len() > 2048 {
            made.clear();
        }
        made.insert(key, picture.clone());
    }
    picture
}

/// (Dolores) The box in colour: the rounded rim and rules in the gradient,
/// the picked line on a bar, and the text in Arial ([`arial`]), each run of
/// one colour starting at its column; the old dot letters where Arial is
/// missing. `None` for a format we cannot colour.
fn painted_styled(lines: &[String], scale: u32, format: DXGI_FORMAT, pitch: usize) -> Option<Vec<u8>> {
    let parsed: Vec<(Vec<u8>, Vec<usize>, bool)> = lines
        .iter()
        .map(|l| {
            let (mut text, mut colours, mut picked, mut c) = (Vec::new(), Vec::new(), false, 0usize);
            for b in l.bytes() {
                match b {
                    1..=7 => c = usize::from(b) - 1,
                    PICKED => picked = true,
                    _ => {
                        text.push(b);
                        colours.push(c);
                    }
                }
            }
            (text, colours, picked)
        })
        .collect();
    let (width, height) = size(scale);
    let (dw, dh) = (width / scale, height / scale);
    let accent: Vec<[u8; 3]> = (0..width)
        .map(|x| gradient(x as f32 / (width - 1) as f32))
        .collect();
    let rules = [
        2 * CELL.1 + CELL.1 / 2,
        (3 + ROWS as u32) * CELL.1 + CELL.1 / 2,
    ];
    let inside = |x: i64, y: i64| {
        y >= 0
            && y < i64::from(dh)
            && x >= i64::from(corner_inset(y as u32, dh))
            && x < i64::from(dw - corner_inset(y as u32, dh))
    };
    let mut rgb = vec![BACKGROUND; (width * height) as usize];
    for y in 0..dh {
        let inner = y.checked_sub(RIM);
        let line = inner.and_then(|v| parsed.get((v / CELL.1) as usize));
        for x in 0..dw {
            let (xi, yi) = (i64::from(x), i64::from(y));
            if !inside(xi, yi) {
                continue;
            }
            let rim = !(inside(xi - 1, yi)
                && inside(xi + 1, yi)
                && inside(xi, yi - 1)
                && inside(xi, yi + 1));
            let colour: Option<[u8; 3]> = if rim {
                Some(accent[(x * scale) as usize])
            } else if let (Some(v), Some((_, _, picked))) = (inner, line) {
                if *picked && x + 2 >= RIM && x + 2 < dw - RIM + 2 {
                    Some(if x + 2 < RIM + 1 {
                        accent[(x * scale) as usize]
                    } else {
                        PICKED_BAR
                    })
                } else if rules.contains(&v) && x >= RIM && x < dw - RIM {
                    Some(PALETTE[6])
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(c) = colour {
                for py in y * scale..(y + 1) * scale {
                    for px in x * scale..(x + 1) * scale {
                        rgb[(py * width + px) as usize] = c;
                    }
                }
            }
        }
    }
    let em = (CELL.1 * scale) as i32;
    for (row, (text, colours, picked)) in parsed.iter().enumerate() {
        let mut col = 0;
        while col < text.len() {
            if text[col] == b' ' {
                col += 1;
                continue;
            }
            let c = colours[col];
            let mut end = col + 1;
            while end < text.len() && colours[end] == c {
                end += 1;
            }
            let run = String::from_utf8_lossy(&text[col..end]).trim_end().to_owned();
            let colour = |x: u32| -> [u8; 3] {
                if *picked && c == 6 {
                    PALETTE[0]
                } else if c == 1 {
                    accent[(x.min(width - 1)) as usize]
                } else {
                    PALETTE[c]
                }
            };
            let x0 = (RIM + col as u32 * CELL.0) * scale;
            let y0 = (RIM + row as u32 * CELL.1) * scale;
            let bold = row == 0 && c == 1;
            match arial(&run, em, bold) {
                Some(glyphs) => {
                    let (gw, gh, cover) = &*glyphs;
                    let top = y0 as i64 - i64::from(scale);
                    for gy in 0..*gh {
                        let py = top + i64::from(gy);
                        if py < i64::from(RIM * scale) || py >= i64::from(height - RIM * scale) {
                            continue;
                        }
                        for gx in 0..*gw {
                            let px = x0 + gx;
                            if px >= width - RIM * scale {
                                break;
                            }
                            let a = u32::from(cover[(gy * gw + gx) as usize]);
                            if a == 0 {
                                continue;
                            }
                            let at = (py as u32 * width + px) as usize;
                            let (fg, bg) = (colour(px), rgb[at]);
                            rgb[at] = std::array::from_fn(|i| {
                                ((u32::from(fg[i]) * a + u32::from(bg[i]) * (255 - a)) / 255) as u8
                            });
                        }
                    }
                }
                None => {
                    for (k, &ch) in text[col..end].iter().enumerate() {
                        let g = glyph(ch.to_ascii_uppercase());
                        for gy in 0..GLYPH.1 {
                            for gx in 0..GLYPH.0 {
                                if (g[gy as usize] >> (GLYPH.0 - 1 - gx)) & 1 == 0 {
                                    continue;
                                }
                                let (bx, by) =
                                    (x0 + (k as u32 * CELL.0 + gx) * scale, y0 + gy * scale);
                                for py in by..by + scale {
                                    for px in bx..(bx + scale).min(width) {
                                        rgb[(py * width + px) as usize] = colour(px);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            col = end;
        }
    }
    let mut formats: std::collections::HashMap<[u8; 3], Vec<u8>> = std::collections::HashMap::new();
    let bytes = rgb_of(format, BACKGROUND)?.len();
    let mut out = vec![0; pitch * height as usize];
    for y in 0..height {
        for x in 0..width {
            let c = rgb[(y * width + x) as usize];
            let px = match formats.get(&c) {
                Some(p) => p,
                None => {
                    let p = rgb_of(format, c)?;
                    formats.entry(c).or_insert(p)
                }
            };
            let at = y as usize * pitch + x as usize * bytes;
            out[at..at + bytes].copy_from_slice(px);
        }
    }
    Some(out)
}

/// Where the menu saves: `VICTORY_MENU_FILE` (`run.sh` points it at
/// `local/victory-settings.txt`, and `victory_core::Config::load` defaults it
/// to `victory-settings.txt` beside `victory.toml`); else `VICTORY_HOME` or
/// `%LOCALAPPDATA%\victory`.
fn settings_file() -> Option<PathBuf> {
    let set = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    set("VICTORY_MENU_FILE")
        .or_else(|| set("VICTORY_HOME").map(|home| home.join("victory-settings.txt")))
        .or_else(|| {
            set("LOCALAPPDATA").map(|base| base.join("victory").join("victory-settings.txt"))
        })
}

fn friendly_choice(item: &Setting, val: &str) -> String {
    if item.name == "VICTORY_HUD_LINES" {
        match val {
            "1440" => return "LARGE (1440)".to_owned(),
            "2160" => return "NORMAL (2160)".to_owned(),
            _ => {}
        }
    }
    clean_glyph_text(val)
}

fn truncate_str(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_owned()
    } else {
        s[..max].to_owned()
    }
}

/// What the menu shows for a setting's current override `value` (`""`: unset in
/// the menu file, showing the active environment or default instead).
fn shown_value(item: &Setting, value: &str, env_val: &str) -> String {
    if !value.is_empty() {
        return truncate_str(&friendly_choice(item, value), 18);
    }
    if !env_val.is_empty() && valid_value(env_val) && env_val != item.default {
        return format!("{} (ENV)", truncate_str(&clean_glyph_text(env_val), 12));
    }
    if !item.default.is_empty() {
        return format!(
            "{} (DEF)",
            truncate_str(&clean_glyph_text(&item.default), 12)
        );
    }
    "NOT SET".to_owned()
}

/// Groups settings into folders in order of appearance.
fn build_folders(items: &[Setting]) -> Vec<(String, Vec<usize>)> {
    let mut folders: Vec<(String, Vec<usize>)> = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        let name = clean_glyph_text(&item.folder);
        let name = if name.is_empty() {
            "SETTINGS".to_owned()
        } else {
            truncate_str(&name, 24)
        };
        if let Some((_, list)) = folders.iter_mut().find(|(f, _)| *f == name) {
            list.push(idx);
        } else {
            folders.push((name, vec![idx]));
        }
    }
    folders
}

/// Keys pressed, gathered on a thread of their own every 10 ms: a frame
/// lasts 50 ms and more, and a short press would fall between two frames.
fn keys() -> &'static Mutex<Vec<u16>> {
    static KEYS: OnceLock<Mutex<Vec<u16>>> = OnceLock::new();
    KEYS.get_or_init(|| {
        let _ = std::thread::Builder::new()
            .name("settings menu keys".into())
            .spawn(|| {
                const WATCHED: [u16; 10] = [
                    VK_F1, VK_F10, VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT, VK_DELETE, VK_RETURN,
                    VK_ESCAPE, VK_BACK,
                ];
                let mut was = [false; WATCHED.len()];
                loop {
                    std::thread::sleep(Duration::from_millis(10));
                    let mut process = 0;
                    // SAFETY: plain queries; room for the answer.
                    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut process) };
                    let ours = process == std::process::id();
                    for (i, &vk) in WATCHED.iter().enumerate() {
                        // SAFETY: a plain query.
                        let down = ours && unsafe { GetAsyncKeyState(i32::from(vk)) } < 0;
                        if down && !was[i] {
                            keys().lock().unwrap_or_else(|e| e.into_inner()).push(vk);
                        }
                        was[i] = down;
                    }
                }
            });
        Mutex::new(Vec::new())
    })
}

#[cfg(test)]
static CLOSE_REQUESTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Asks the title window's `lifecycle` hook to suspend the title, flush
/// compiled pipelines and close cleanly (with a bounded fallback if no window
/// handles `WM_SYSCOMMAND` in time).
#[cfg(not(test))]
fn request_safe_close() {
    static LEAVING: AtomicBool = AtomicBool::new(false);
    if LEAVING.swap(true, Ordering::SeqCst) {
        return;
    }
    let posted = if let Some(hwnd) = super::title_window() {
        // SAFETY: posting `WM_SYSCOMMAND`/`SC_CLOSE` to our top-level window
        // runs `lifecycle::window_proc` -> `end_title` without holding any
        // presenter lock.
        unsafe { PostMessageW(hwnd.0, WM_SYSCOMMAND, SC_CLOSE as usize, 0) != 0 }
    } else {
        false
    };
    let wait_ms = if posted { 2500 } else { 50 };
    let _ = std::thread::Builder::new()
        .name("settings-menu-leave".into())
        .spawn(move || {
            std::thread::sleep(Duration::from_millis(wait_ms));
            crate::pipeline::save_pipeline_cache();
            // SAFETY: ends this process cleanly after flushing pipeline caches,
            // matching `lifecycle::end`.
            unsafe { TerminateProcess(GetCurrentProcess(), 0) };
        });
}

#[cfg(test)]
fn request_safe_close() {
    let _ = AtomicBool::new(false);
    CLOSE_REQUESTS.fetch_add(1, Ordering::Relaxed);
}

/// The box's size in pixels.
const fn size(scale: u32) -> (u32, u32) {
    (
        (COLUMNS * CELL.0 + 2 * RIM) * scale,
        (LINES * CELL.1 + 2 * RIM) * scale,
    )
}

fn lit(lines: &[String], x: u32, y: u32) -> bool {
    let (Some(x), Some(y)) = (x.checked_sub(RIM), y.checked_sub(RIM)) else {
        return false;
    };
    if x % CELL.0 >= GLYPH.0 || y % CELL.1 >= GLYPH.1 || x / CELL.0 >= COLUMNS {
        return false;
    }
    let Some(&c) = lines
        .get((y / CELL.1) as usize)
        .and_then(|l| l.as_bytes().get((x / CELL.0) as usize))
    else {
        return false;
    };
    (glyph(c.to_ascii_uppercase())[(y % CELL.1) as usize] >> (GLYPH.0 - 1 - x % CELL.0)) & 1 != 0
}

fn painted(lines: &[String], scale: u32, colours: [&[u8]; 2], pitch: usize) -> Vec<u8> {
    let (width, height) = size(scale);
    let bytes = colours[0].len();
    let mut out = vec![0; pitch * height as usize];
    for y in 0..height / scale {
        let top = pitch * (y * scale) as usize;
        for x in 0..width / scale {
            let colour = colours[usize::from(lit(lines, x, y))];
            for i in 0..scale {
                let at = top + (x * scale + i) as usize * bytes;
                out[at..at + bytes].copy_from_slice(colour);
            }
        }
        for i in 1..scale as usize {
            out.copy_within(top..top + pitch, top + i * pitch);
        }
    }
    out
}

struct Buffers {
    format: DXGI_FORMAT,
    scale: u32,
    pitch: u32,
    uploads: Vec<(ID3D12Resource, *mut u8)>,
    card: ID3D12Resource,
    turn: usize,
    fresh: bool,
    used: bool,
}

// SAFETY: free-threaded resources, and memory only written under the presenter's lock.
unsafe impl Send for Buffers {}

impl Buffers {
    fn new(host: &Host, format: DXGI_FORMAT, scale: u32) -> Option<Buffers> {
        let (width, height) = size(scale);
        let pitch = (width * colours(format)?[0].len() as u32).next_multiple_of(256);
        let bytes = u64::from(pitch) * u64::from(height);
        let uploads = (0..UPLOADS)
            .map(|_| host.upload_buffer(bytes))
            .collect::<Option<Vec<_>>>()?;
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: bytes,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut card: Option<ID3D12Resource> = None;
        // SAFETY: plain creation of a buffer.
        unsafe {
            host.device
                .CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &mut card,
                )
                .ok()?;
        }
        Some(Buffers {
            format,
            scale,
            pitch,
            uploads,
            card: card?,
            turn: 0,
            fresh: false,
            used: false,
        })
    }

    fn write(&mut self, lines: &[String]) {
        let Some(colours) = colours(self.format) else {
            return;
        };
        let styled = painted_styled(lines, self.scale, self.format, self.pitch as usize);
        let picture = styled.unwrap_or_else(|| painted(lines, self.scale, colours, self.pitch as usize));
        self.turn = (self.turn + 1) % UPLOADS;
        // SAFETY: a mapped upload buffer of the picture's size, which the card read frames ago.
        unsafe {
            std::ptr::copy_nonoverlapping(
                picture.as_ptr(),
                self.uploads[self.turn].1,
                picture.len(),
            )
        }
        self.fresh = true;
    }
}

/// The menu of a presenter.
pub(super) struct Menu {
    items: Vec<Setting>,
    folders: Vec<(String, Vec<usize>)>,
    /// Explicit overrides saved/chosen in the menu (`""`: unset).
    values: Vec<String>,
    /// Explicit overrides at the start of the session (or last save).
    started: Vec<String>,
    /// Values seen in the environment at start (for displaying active `run.conf`/CLI settings).
    env_started: Vec<String>,
    /// Settings turned off at startup, and why (`victory_core::menu::needs_attention`).
    attention: Vec<(String, String)>,
    /// (Dolores) The folder open (`None`: folders and actions), and the line picked in it.
    page: Option<usize>,
    at: usize,
    note: String,
    changed: bool,
    buffers: Option<Buffers>,
    failed: bool,
}

impl Menu {
    pub(super) fn new() -> Menu {
        let off = !victory_core::menu::enabled();
        if !off {
            let _ = keys();
        }
        if !off && std::env::var_os("VICTORY_MENU_OPEN").is_some_and(|v| v == "1") {
            Self::set_open(true);
        }
        let items = load_defs();
        let file = settings_file();
        let saved_text = file
            .as_deref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_default();
        let saved = parse_saved(&items, &saved_text);
        let attention = file
            .as_deref()
            .map(|p| read_attention(&attention_file(p)))
            .unwrap_or_default();
        let values: Vec<String> = items
            .iter()
            .map(|item| {
                saved
                    .iter()
                    .find(|(n, _)| *n == item.name)
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default()
            })
            .collect();
        let env_started: Vec<String> = items
            .iter()
            .map(|item| std::env::var(&item.name).unwrap_or_default())
            .collect();
        let folders = build_folders(&items);
        Menu {
            items,
            folders,
            started: values.clone(),
            values,
            env_started,
            attention,
            page: None,
            at: 0,
            note: String::new(),
            changed: true,
            buffers: None,
            failed: off,
        }
    }

    fn open() -> bool {
        crate::SETTINGS_MENU_OPEN.load(Ordering::Relaxed)
    }

    fn set_open(open: bool) {
        crate::SETTINGS_MENU_OPEN.store(open, Ordering::Relaxed);
        victory_core::menu::set_open(open);
    }

    fn refresh_attention(&mut self) {
        if let Some(path) = settings_file() {
            self.attention = read_attention(&attention_file(&path));
        }
    }

    fn attention_for(&self, i: usize) -> Option<&str> {
        let name = &self.items.get(i)?.name;
        self.attention
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, r)| r.as_str())
    }

    /// (Dolores) The lines one can pick on the page shown.
    fn entries(&self) -> Vec<Entry> {
        match self.page {
            None => (0..self.folders.len())
                .map(Entry::Folder)
                .chain((0..ACTIONS.len()).map(Entry::Action))
                .collect(),
            Some(f) => std::iter::once(Entry::Back)
                .chain(self.folders[f].1.iter().copied().map(Entry::Item))
                .collect(),
        }
    }

    fn lines(&self) -> Vec<String> {
        let entries = self.entries();
        let total = entries.len();
        let first = self
            .at
            .saturating_sub(ROWS / 2)
            .min(total.saturating_sub(ROWS));
        let (title, keys_hint) = ("DOLORES SETTINGS", "F10 RESTART   F1 CLOSE");
        let mut out = vec![
            seg(ACCENT, title)
                + &" ".repeat((COLUMNS as usize).saturating_sub(title.len() + keys_hint.len()))
                + &seg(QUIET, keys_hint),
            match self.page {
                None => seg(QUIET, "UP/DOWN PICK   ENTER OPENS   ESC CLOSES"),
                Some(f) => {
                    seg(VALUE, &self.folders[f].0)
                        + &seg(QUIET, "  L/R CHANGE  DEL UNSET  ESC BACK")
                }
            },
            String::new(),
        ];
        for row in first..(first + ROWS).min(total) {
            let line = match entries[row] {
                Entry::Folder(f) => {
                    let indices = &self.folders[f].1;
                    let changed = indices
                        .iter()
                        .filter(|&&i| self.values[i] != self.started[i])
                        .count();
                    let flagged = indices.iter().any(|&i| self.attention_for(i).is_some());
                    let count = indices.len();
                    seg(TEXT, &format!(" {:<25}", self.folders[f].0))
                        + &seg(QUIET, &format!("{count:>2} SETTINGS  "))
                        + &if changed > 0 {
                            seg(AMBER, &format!("{changed} CHANGED  "))
                        } else {
                            String::new()
                        }
                        + &if flagged {
                            seg(RED, "! ")
                        } else {
                            String::new()
                        }
                        + &seg(ACCENT, ">")
                }
                Entry::Action(a) => {
                    let c = match a {
                        ACTION_RESTART => GREEN,
                        ACTION_SAVE => VALUE,
                        ACTION_RESET => AMBER,
                        ACTION_QUIT => RED,
                        ACTION_CLOSE => QUIET,
                        _ => TEXT,
                    };
                    seg(c, &format!(" {}", ACTIONS[a]))
                }
                Entry::Back => seg(QUIET, " < BACK"),
                Entry::Item(i) => {
                    let item = &self.items[i];
                    let value = &self.values[i];
                    let changed = *value != self.started[i];
                    let flagged = self.attention_for(i).is_some();
                    let label = truncate_str(&clean_glyph_text(&item.label), 26);
                    let shown = shown_value(item, value, &self.env_started[i]);
                    let val_col = if flagged {
                        RED
                    } else if value.is_empty() {
                        QUIET
                    } else {
                        VALUE
                    };
                    seg(TEXT, &format!(" {label:<26} "))
                        + &seg(val_col, &format!("< {shown} >"))
                        + &if flagged {
                            seg(RED, " !")
                        } else {
                            String::new()
                        }
                        + &if changed {
                            seg(AMBER, " *")
                        } else {
                            String::new()
                        }
                        + &if item.live {
                            seg(GREEN, " LIVE")
                        } else {
                            String::new()
                        }
                }
            };
            let line = if row == self.at {
                char::from(PICKED).to_string() + &line
            } else {
                line
            };
            out.push(fit(line));
        }
        while out.len() < 3 + ROWS {
            out.push(String::new());
        }
        out.push(String::new());
        let picked = entries.get(self.at).copied();
        let (about_col, about_lines): (u8, [String; 3]) = match picked {
            Some(Entry::Action(ACTION_RESTART)) => (QUIET, ABOUT_RESTART.map(str::to_owned)),
            Some(Entry::Action(ACTION_SAVE)) => (QUIET, ABOUT_SAVE.map(str::to_owned)),
            Some(Entry::Action(ACTION_RESET)) => (QUIET, ABOUT_RESET.map(str::to_owned)),
            Some(Entry::Action(ACTION_QUIT)) => (QUIET, ABOUT_QUIT.map(str::to_owned)),
            Some(Entry::Item(i)) => {
                if let Some(reason) = self.attention_for(i) {
                    (RED, wrap_about(&format!("! OFF THIS RUN: {reason}")))
                } else {
                    let item = &self.items[i];
                    (QUIET, wrap_about(&format!("{}: {}", item.name, item.help)))
                }
            }
            Some(Entry::Folder(f)) => {
                let flagged = self.folders[f]
                    .1
                    .iter()
                    .any(|&i| self.attention_for(i).is_some());
                if flagged {
                    (
                        RED,
                        wrap_about("! ONE OR MORE SETTINGS IN THIS FOLDER WERE TURNED OFF AT START."),
                    )
                } else {
                    (QUIET, [String::new(), String::new(), String::new()])
                }
            }
            _ => (QUIET, [String::new(), String::new(), String::new()]),
        };
        out.extend(about_lines.iter().map(|l| {
            if l.is_empty() {
                String::new()
            } else {
                fit(seg(about_col, l))
            }
        }));
        out.push(if self.note.is_empty() {
            seg(QUIET, "* SAVED AUTOMATICALLY: APPLIES AT NEXT START UNLESS LIVE")
        } else {
            fit(seg(AMBER, &clean_glyph_text(&self.note)))
        });
        out.push(seg(QUIET, REPO));
        out
    }

    /// Steps item `i` by `step` (`+1` / `-1`) through unset (`""`) and its choices.
    fn change(&mut self, i: usize, step: isize) {
        let item = &self.items[i];
        let n = item.choices.len() as isize + 1;
        let now = if self.values[i].is_empty() {
            0
        } else {
            item.choices
                .iter()
                .position(|c| *c == self.values[i])
                .map_or(0, |idx| idx as isize + 1)
        };
        let next = (now + step).rem_euclid(n) as usize;
        self.values[i] = if next == 0 {
            String::new()
        } else {
            item.choices[next - 1].clone()
        };
        if item.live {
            self.apply_live(i);
        }
        self.note.clear();
    }

    /// Clears item `i` back to unset/default (`VK_DELETE`).
    fn clear_item(&mut self, i: usize) {
        self.values[i].clear();
        if self.items[i].live {
            self.apply_live(i);
        }
        if self.save() {
            self.note = if self.items[i].live {
                "CLEARED. ON NOW".to_owned()
            } else {
                "CLEARED. DEFAULT AT THE NEXT START".to_owned()
            };
        }
    }

    /// A setting the build reads at each use: changed in this run's environment at once.
    fn apply_live(&self, i: usize) {
        let item = &self.items[i];
        let value = &self.values[i];
        // SAFETY: the variables changed here are read with std::env::var at each use.
        unsafe {
            if value.is_empty() {
                std::env::remove_var(&item.name);
            } else {
                std::env::set_var(&item.name, value);
            }
        }
        if item.name == "VICTORY_PANEL" {
            let effective = if value.is_empty() {
                if item.default.is_empty() {
                    "full"
                } else {
                    item.default.as_str()
                }
            } else {
                value.as_str()
            };
            super::panel::set_mode_named(effective);
        }
    }

    fn write_settings_to(&mut self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let known = |k: &str| self.items.iter().any(|item| item.name == k);
        let mut kept: Vec<(String, String)> = std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.trim_start().starts_with('#'))
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
            .filter(|(k, v)| k.starts_with("VICTORY_") && !known(k) && valid_value(v))
            .collect();
        for (i, item) in self.items.iter().enumerate() {
            if !self.values[i].is_empty() {
                kept.push((item.name.clone(), self.values[i].clone()));
            }
        }
        let mut text = String::from(
            "# Saved by the F1 menu; applied after run.conf at every start (CLI arguments win).\n",
        );
        for (k, v) in &kept {
            text.push_str(&format!("{k}={v}\n"));
        }
        std::fs::write(path, text)
    }

    /// Writes the menu overrides to the settings file.
    fn save(&mut self) -> bool {
        let Some(path) = settings_file() else {
            self.note = "NO FOLDER FOR THE SETTINGS FILE".to_owned();
            return false;
        };
        match self.write_settings_to(&path) {
            Ok(()) => {
                tracing::info!(path = %path.display(), "settings menu: saved");
                self.started = self.values.clone();
                self.note = if std::env::var_os("VICTORY_MENU_FILE").is_some() {
                    "SAVED. APPLIES AT THE NEXT START"
                } else {
                    "SAVED. APPLIES WHEN VICTORY.EXE STARTS THE GAME"
                }
                .to_owned();
                true
            }
            Err(e) => {
                tracing::warn!(error = %e, "settings menu: not saved");
                self.note = "COULD NOT SAVE THE SETTINGS FILE".to_owned();
                false
            }
        }
    }

    /// Removes the settings file: the launcher's own settings at the next start.
    fn reset(&mut self) {
        if let Some(path) = settings_file() {
            let _ = std::fs::remove_file(path);
        }
        for v in &mut self.values {
            v.clear();
        }
        self.started = self.values.clone();
        for i in 0..self.items.len() {
            if self.items[i].live {
                self.apply_live(i);
            }
        }
        self.note = "RESET. PLAY DEFAULTS AT THE NEXT START".to_owned();
    }

    /// Changes a setting and saves it at once.
    fn change_and_save(&mut self, i: usize, step: isize) {
        self.change(i, step);
        if self.save() && self.items[i].live {
            self.note = "SAVED. ON NOW".to_owned();
        }
    }

    /// Saves settings and prepares the restart marker (`true` when ready to close).
    fn prepare_leave(&mut self, restart: bool) -> bool {
        match settings_file() {
            Some(path) => {
                if let Err(e) = self.write_settings_to(&path) {
                    tracing::warn!(error = %e, "settings menu: could not save before leaving");
                    self.note = "COULD NOT SAVE THE SETTINGS FILE".to_owned();
                    return false;
                }
                let flag = restart_flag(&path);
                if restart {
                    if let Err(e) = std::fs::write(&flag, "") {
                        tracing::warn!(error = %e, "settings menu: could not write restart flag");
                        self.note = "COULD NOT WRITE THE RESTART FLAG".to_owned();
                        return false;
                    }
                } else {
                    let _ = std::fs::remove_file(&flag);
                }
            }
            None if restart => {
                self.note = "CANNOT RESTART: NO SETTINGS FILE SET".to_owned();
                return false;
            }
            None => {}
        }
        self.started = self.values.clone();
        Self::set_open(false);
        tracing::info!(restart, "settings menu: leaving safely");
        true
    }

    fn leave(&mut self, restart: bool) {
        if self.prepare_leave(restart) {
            request_safe_close();
        }
    }

    /// A frame was presented: the keys pressed since the last one.
    pub(super) fn frame(&mut self) {
        if self.failed {
            return;
        }
        let pressed = std::mem::take(&mut *keys().lock().unwrap_or_else(|e| e.into_inner()));
        if pressed.is_empty() {
            return;
        }
        for vk in pressed {
            let open = Self::open();
            if vk == VK_F1 || (open && vk == VK_ESCAPE && self.page.is_none()) {
                let now_open = !open && vk == VK_F1;
                if now_open {
                    self.refresh_attention();
                }
                Self::set_open(now_open);
                self.note.clear();
                self.changed = true;
                continue;
            }
            if !open {
                continue;
            }
            if vk == VK_F10 {
                self.leave(true);
                self.changed = true;
                continue;
            }
            let entries = self.entries();
            let total = entries.len();
            if total == 0 {
                continue;
            }
            let picked = entries.get(self.at).copied();
            match (vk, picked) {
                (VK_UP, _) => self.at = (self.at + total - 1) % total,
                (VK_DOWN, _) => self.at = (self.at + 1) % total,
                (VK_RIGHT | VK_RETURN, Some(Entry::Folder(f))) => {
                    (self.page, self.at) = (Some(f), usize::from(!self.folders[f].1.is_empty()));
                }
                (VK_ESCAPE | VK_BACK, _) | (VK_LEFT | VK_RETURN, Some(Entry::Back)) => {
                    if let Some(f) = self.page {
                        (self.page, self.at) = (None, f);
                    } else if vk == VK_ESCAPE {
                        Self::set_open(false);
                    }
                }
                (VK_LEFT, Some(Entry::Item(i))) => self.change_and_save(i, -1),
                (VK_RIGHT | VK_RETURN, Some(Entry::Item(i))) => self.change_and_save(i, 1),
                (VK_DELETE, Some(Entry::Item(i))) => self.clear_item(i),
                (VK_RETURN, Some(Entry::Action(a))) => match a {
                    ACTION_RESTART => self.leave(true),
                    ACTION_SAVE => {
                        self.save();
                    }
                    ACTION_RESET => self.reset(),
                    ACTION_QUIT => self.leave(false),
                    _ => Self::set_open(false),
                },
                _ => {}
            }
            self.changed = true;
        }
    }

    /// Records the copy of the box onto `back` (in the copy-destination state).
    pub(super) fn draw(
        &mut self,
        host: &Host,
        list: &HostList,
        back: &ID3D12Resource,
        (width, height): (u32, u32),
        format: DXGI_FORMAT,
    ) {
        if self.failed || !Self::open() {
            return;
        }
        #[cfg(feature = "diagnostics")]
        let _ours = crate::replay::record::unrecorded();
        let (base_w, base_h) = size(1);
        let scale = (height / 540)
            .min(width / base_w)
            .min(height / base_h)
            .max(1);
        if self
            .buffers
            .as_ref()
            .is_none_or(|b| (b.format, b.scale) != (format, scale))
        {
            std::mem::forget(self.buffers.take());
            self.buffers = Buffers::new(host, format, scale);
            self.failed = self.buffers.is_none();
            if self.failed {
                Self::set_open(false);
            }
            self.changed = true;
        }
        let lines = if self.changed {
            Some(self.lines())
        } else {
            None
        };
        let Some(buffers) = &mut self.buffers else {
            return;
        };
        if let Some(lines) = lines {
            self.changed = false;
            buffers.write(&lines);
        }
        let (w, h) = size(scale);
        let (w, h) = (w.min(width), h.min(height));
        let (x, y) = ((width - w) / 2, (height - h) / 2);
        let list = &list.list;
        // SAFETY: an open list and live resources; the box lies within both.
        unsafe {
            if std::mem::take(&mut buffers.fresh) {
                if std::mem::replace(&mut buffers.used, true) {
                    list.ResourceBarrier(&[transition(
                        &buffers.card,
                        D3D12_RESOURCE_STATE_COPY_SOURCE,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                    )]);
                }
                list.CopyResource(&buffers.card, &buffers.uploads[buffers.turn].0);
                list.ResourceBarrier(&[transition(
                    &buffers.card,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                )]);
            }
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&buffers.card),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: 0,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: format,
                            Width: size(scale).0,
                            Height: size(scale).1,
                            Depth: 1,
                            RowPitch: buffers.pitch,
                        },
                    },
                },
            };
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(back),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: 0,
                },
            };
            if h < 2 * RADIUS * scale {
                let part = D3D12_BOX {
                    left: 0,
                    top: 0,
                    front: 0,
                    right: w,
                    bottom: h,
                    back: 1,
                };
                list.CopyTextureRegion(&to, x, y, 0, &from, Some(&part));
            } else {
                let dh = h / scale;
                let mut row = 0;
                while row < dh {
                    let inset = corner_inset(row, dh);
                    let mut end = row + 1;
                    while end < dh && corner_inset(end, dh) == inset {
                        end += 1;
                    }
                    let (l, r) = ((inset * scale).min(w / 2), w.saturating_sub(inset * scale));
                    let part = D3D12_BOX {
                        left: l,
                        top: row * scale,
                        front: 0,
                        right: r,
                        bottom: (end * scale).min(h),
                        back: 1,
                    };
                    list.CopyTextureRegion(&to, x + l, y + row * scale, 0, &from, Some(&part));
                    row = end;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_core::menu::{DEFAULT_DEFS, parse_defs};

    fn menu() -> Menu {
        let items = parse_defs(DEFAULT_DEFS);
        let folders = build_folders(&items);
        let values = vec![String::new(); items.len()];
        Menu {
            started: values.clone(),
            env_started: values.clone(),
            values,
            items,
            folders,
            attention: Vec::new(),
            page: None,
            at: 0,
            note: String::new(),
            changed: false,
            buffers: None,
            failed: false,
        }
    }

    static ENV: Mutex<()> = Mutex::new(());

    fn temp_settings(name: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(name);
        // SAFETY: under ENV; serialized across menu tests in this crate.
        unsafe { std::env::set_var("VICTORY_MENU_FILE", &file) };
        (dir, file)
    }

    #[test]
    fn a_change_is_saved_at_once_and_delete_clears_it() {
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let (_dir, file) = temp_settings("victory-settings.txt");
        let mut m = menu();
        let aspect = m
            .items
            .iter()
            .position(|i| i.name == "VICTORY_ASPECT")
            .expect("in the menu");
        m.change_and_save(aspect, 1);
        m.change_and_save(aspect, 1);
        let text = std::fs::read_to_string(&file).expect("saved without a save line");
        assert!(text.contains("VICTORY_ASPECT=21:9"), "{text}");
        assert_eq!(m.note, "SAVED. APPLIES AT THE NEXT START");
        m.clear_item(aspect);
        let cleared = std::fs::read_to_string(&file).unwrap();
        assert!(!cleared.contains("VICTORY_ASPECT="), "{cleared}");
        for note in [
            m.note.as_str(),
            "SAVED. ON NOW",
            "SAVED. APPLIES AT THE NEXT START",
            "SAVED. APPLIES WHEN VICTORY.EXE STARTS THE GAME",
            "NO FOLDER FOR THE SETTINGS FILE",
            "RESET. PLAY DEFAULTS AT THE NEXT START",
            "CANNOT RESTART: NO SETTINGS FILE SET",
        ] {
            assert!(note.len() <= COLUMNS as usize, "{note}");
            assert!(note.bytes().all(|c| glyph(c) != glyph(b'#')), "{note}");
        }
    }

    /// Every page, every pick, and every choice: the box's line count, lines
    /// that fit, and a picture in `font::glyph` for every character.
    #[test]
    fn every_page_fits_and_every_character_has_a_picture() {
        let mut m = menu();
        m.attention.push((
            "VICTORY_FSR_4K".to_owned(),
            "FSR 4 needs Series X (run ./setup.sh fsr4)".to_owned(),
        ));
        for page in std::iter::once(None).chain((0..m.folders.len()).map(Some)) {
            m.page = page;
            for at in 0..m.entries().len() {
                m.at = at;
                if let Entry::Item(i) = m.entries()[at] {
                    for step in 0..=m.items[i].choices.len() {
                        if step > 0 {
                            m.change(i, 1);
                        }
                        let lines = m.lines();
                        assert_eq!(lines.len(), LINES as usize);
                        for line in &lines {
                            let shown = bare(line);
                            assert!(shown.len() <= COLUMNS as usize, "{shown}");
                            for c in shown.bytes() {
                                assert_ne!(
                                    glyph(c.to_ascii_uppercase()),
                                    glyph(b'#'),
                                    "{shown}: {}",
                                    c as char
                                );
                            }
                        }
                    }
                } else {
                    let lines = m.lines();
                    assert_eq!(lines.len(), LINES as usize);
                    for line in &lines {
                        let shown = bare(line);
                        assert!(shown.len() <= COLUMNS as usize, "{shown}");
                        for c in shown.bytes() {
                            assert_ne!(
                                glyph(c.to_ascii_uppercase()),
                                glyph(b'#'),
                                "{shown}: {}",
                                c as char
                            );
                        }
                    }
                    let n = lines.len();
                    assert_eq!(bare(&lines[n - 1]), REPO);
                }
            }
        }
    }

    #[test]
    fn every_setting_in_one_folder() {
        let m = menu();
        let mut seen = vec![0; m.items.len()];
        for (_, indices) in &m.folders {
            for &i in indices {
                seen[i] += 1;
            }
        }
        assert!(seen.iter().all(|&n| n == 1), "{seen:?}");
        assert_eq!(m.folders[0].0, "GRAPHICS");
    }

    #[test]
    fn folders_open_close_and_sync_open_state() {
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let (_dir, _file) = temp_settings("dolores-menu-test.txt");
        Menu::set_open(false);
        let mut m = menu();
        keys()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend([VK_F1, VK_RETURN]);
        m.frame();
        assert!(Menu::open());
        assert!(victory_core::menu::is_open());
        assert_eq!((m.page, m.at), (Some(0), 1));
        let i = m.folders[0].1[0];
        let before = m.values[i].clone();
        keys()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend([VK_RIGHT]);
        m.frame();
        assert_ne!(m.values[i], before);
        keys()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend([VK_ESCAPE]);
        m.frame();
        assert_eq!((m.page, m.at), (None, 0));
        assert!(Menu::open());
        keys()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend([VK_ESCAPE]);
        m.frame();
        assert!(!Menu::open());
        assert!(!victory_core::menu::is_open());
    }

    #[test]
    fn values_cycle_both_ways_including_unset() {
        let mut m = menu();
        let n = m.items[0].choices.len();
        assert_eq!(m.values[0], "");
        for _ in 0..=n {
            m.change(0, 1);
        }
        assert_eq!(m.values[0], "");
        m.change(0, -1);
        assert_eq!(m.values[0], m.items[0].choices[n - 1]);
    }

    #[test]
    fn prepare_leave_writes_restart_flag_only_on_restart() {
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let (_dir, file) = temp_settings("victory-settings.txt");
        let mut m = menu();
        Menu::set_open(true);
        let lod = m
            .items
            .iter()
            .position(|i| i.name == "VICTORY_LOD_SCALE")
            .unwrap();
        m.change(lod, 1);
        assert!(m.prepare_leave(true));
        assert!(!Menu::open());
        assert!(!victory_core::menu::is_open());
        assert!(restart_flag(&file).is_file());
        assert!(std::fs::read_to_string(&file).unwrap().contains("VICTORY_LOD_SCALE="));

        Menu::set_open(true);
        assert!(m.prepare_leave(false));
        assert!(!restart_flag(&file).exists());
    }

    #[test]
    fn f10_saves_and_requests_restart_from_inside_folder() {
        let _env = ENV.lock().unwrap_or_else(|e| e.into_inner());
        let (_dir, file) = temp_settings("f10-restart-test.txt");
        Menu::set_open(false);
        let before = CLOSE_REQUESTS.load(Ordering::Relaxed);
        let mut m = menu();
        keys()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend([VK_F1, VK_RETURN, VK_RIGHT, VK_F10]);
        m.frame();
        assert!(!Menu::open());
        assert!(!victory_core::menu::is_open());
        assert!(restart_flag(&file).is_file());
        assert!(std::fs::read_to_string(&file).unwrap().contains("VICTORY_ASPECT=16:9"));
        assert_eq!(CLOSE_REQUESTS.load(Ordering::Relaxed), before + 1);
    }

    #[test]
    fn gradient_and_corners() {
        assert_eq!(gradient(0.0), [0x7B, 0x5C, 0xFF]);
        assert_eq!(gradient(0.6), [0xFF, 0x2E, 0x83]);
        assert_eq!(gradient(1.0), [0xFF, 0x71, 0x4E]);
        let h = 100;
        assert!(corner_inset(0, h) >= 2 && corner_inset(h - 1, h) == corner_inset(0, h));
        assert_eq!(corner_inset(RADIUS, h), 0);
        assert_eq!(corner_inset(h / 2, h), 0);
        assert!((0..RADIUS).all(|y| corner_inset(y, h) >= corner_inset(y + 1, h)));
    }

    #[test]
    fn the_box_is_painted_in_colour() {
        let lines = menu().lines();
        let (width, height) = size(1);
        let pitch = (width * 4).next_multiple_of(256) as usize;
        let p = painted_styled(&lines, 1, DXGI_FORMAT_R8G8B8A8_UNORM, pitch).unwrap();
        assert_eq!(p.len(), pitch * height as usize);
        let mid = (width / 2) as usize * 4;
        let g = gradient((width / 2) as f32 / (width - 1) as f32);
        assert_eq!(&p[mid..mid + 3], &g);
        assert_eq!(&p[..3], &BACKGROUND);
    }
}
