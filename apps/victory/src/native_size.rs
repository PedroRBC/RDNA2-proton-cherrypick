//! Any output size on Series X (`VICTORY_NATIVE_1440P=1`, `VICTORY_OUTPUT_SIZE`,
//! `VICTORY_ASPECT`, `VICTORY_HUD_LINES`; off without them). From Dolores
//! (c9cf41a2, e5e7120e `apps/victory/src/native_1440p.rs`, there from foxhound
//! and DexNom's fork, GPL-3.0-or-later), without its DLSS part.
//!
//! Stock Series X presents 3840x2160 and draws its scene at 2/3 of it.
//! Four places of the retail image (1.0.2.1) are changed, every byte of each
//! compared first and nothing written if any differs: the SDR display mode
//! the title's settings pick (3840x2160) becomes the asked size, the scanout
//! reservation is made for two buffers of that size (the title checks that
//! its pool is used up but for 2 MB), the temporal pass's scene scale (2/3)
//! becomes 1.0 (or `VICTORY_RENDER_SCALE`), and the Settings viewport load
//! reads the SDR mode instead of the legacy 4K UI size. Unlike
//! `VICTORY_OUTPUT` (the title's own five modes only), any size works: 21:9
//! is 3440x1440. The title lays its HUD out for 2160 lines, so more lines
//! (`VICTORY_HUD_LINES`) draw it smaller.

#![cfg_attr(not(windows), allow(dead_code))]

/// The output of `VICTORY_NATIVE_1440P=1` with no other size asked.
pub const WIDTH: u32 = 2560;
pub const HEIGHT: u32 = 1440;

/// Whether any of the switches asks for the patch.
pub fn asked() -> bool {
    std::env::var("VICTORY_NATIVE_1440P").as_deref() == Ok("1")
        || ["VICTORY_OUTPUT_SIZE", "VICTORY_ASPECT", "VICTORY_HUD_LINES"]
            .iter()
            .any(|k| std::env::var(k).is_ok_and(|v| !v.trim().is_empty()))
}

/// The output size: `VICTORY_OUTPUT_SIZE=<w>x<h>`, else `VICTORY_ASPECT`
/// (16:9 by default) at `VICTORY_HUD_LINES` (1440 by default, [`fitted`]).
pub fn size() -> (u32, u32) {
    from_env(|k| std::env::var(k).ok())
}

fn from_env(env: impl Fn(&str) -> Option<String>) -> (u32, u32) {
    let set = |k: &str| env(k).filter(|v| !v.trim().is_empty());
    let explicit = set("VICTORY_OUTPUT_SIZE")
        .and_then(|v| {
            let (w, h) = v.trim().split_once(['x', 'X'])?;
            Some((w.trim().parse::<u32>().ok()?, h.trim().parse::<u32>().ok()?))
        })
        .filter(|&(w, h)| {
            (640..=7680).contains(&w)
                && (360..=4320).contains(&h)
                && w % 8 == 0
                && h % 8 == 0
                && u64::from(w) * u64::from(h) <= MOST
        });
    explicit.unwrap_or_else(|| {
        let aspect = set("VICTORY_ASPECT").and_then(|v| aspect(&v)).unwrap_or((16, 9));
        let lines = set("VICTORY_HUD_LINES").and_then(|v| v.trim().parse().ok()).unwrap_or(HEIGHT);
        fitted(aspect, lines)
    })
}

/// 3840x2160's pixels: more stops the title at start-up.
const MOST: u64 = 3840 * 2160;

/// An aspect ratio: `4:3`, `16:9`, `21:9` (the 3440x1440 monitors' 43:18),
/// or any `<w>:<h>`.
pub fn aspect(name: &str) -> Option<(u32, u32)> {
    let (w, h) = name.trim().split_once(':')?;
    let (w, h) = (w.trim().parse::<u32>().ok()?, h.trim().parse::<u32>().ok()?);
    match (w, h) {
        (21, 9) => Some((43, 18)),
        (w, h) if w > 0 && h > 0 && w <= 64 * h && h <= 64 * w => Some((w, h)),
        _ => None,
    }
}

/// That aspect at about `lines` lines: at most 3840x2160's pixels, both
/// sides multiples of 8, 720 to 2160 lines.
pub fn fitted((aw, ah): (u32, u32), lines: u32) -> (u32, u32) {
    let mut h = lines.clamp(720, 2160) / 8 * 8;
    loop {
        let w = ((u64::from(h) * u64::from(aw) + u64::from(ah) / 2) / u64::from(ah)).div_ceil(8) * 8;
        let w = w.min(7680) as u32;
        if u64::from(w) * u64::from(h) <= MOST || h <= 720 {
            return (w, h);
        }
        h -= 8;
    }
}

/// The SDR display mode: width, height, refresh 60, 1.
const SDR_MODE: usize = 0x0615_c100;
const STOCK_SDR_MODE: [u8; 16] = [0, 15, 0, 0, 112, 8, 0, 0, 60, 0, 0, 0, 1, 0, 0, 0];
/// `mov ecx, 0x04000000`: 64 MiB for the scanout buffers.
const SCANOUT_RESERVATION: usize = 0x0247_ad4a;
const STOCK_SCANOUT_RESERVATION: [u8; 5] = [0xb9, 0, 0, 0, 4];
/// The temporal pass's scene scale, 2/3 of the output (the immediate of
/// `resolution::OWN_SCALE`).
const TEMPORAL_SCALE: usize = 0x028f_1e7e;
/// Settings' viewport setter: `vmovsd xmm1, [rip+0x0513f010]` (the legacy
/// 3840x2160 UI size).
const UI_VIEWPORT_LOAD: usize = 0x0580_48d4;
const STOCK_UI_VIEWPORT_LOAD: [u8; 8] = [0xc5, 0xfb, 0x10, 0x0d, 0x10, 0xf0, 0x13, 0x05];

/// One field: where, its stock bytes, what it becomes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub at: usize,
    pub stock: Vec<u8>,
    pub patched: Vec<u8>,
    pub what: &'static str,
}

/// Two 64 KiB-aligned, 64 KiB-tiled (128x128 texels) RGBA8 buffers of
/// `width`x`height`, rounded to 2 MiB (the title's allocation check).
pub fn scanout_bytes(width: u32, height: u32) -> u32 {
    let tiles = u64::from(width.div_ceil(128)) * u64::from(height.div_ceil(128));
    ((tiles * 64 * 1024 * 2).next_multiple_of(2 << 20)) as u32
}

/// The four fields for an output of `width`x`height` drawn at `scale`.
pub fn edits((width, height): (u32, u32), scale: f32) -> Vec<Edit> {
    let mut mode = STOCK_SDR_MODE;
    mode[..4].copy_from_slice(&width.to_le_bytes());
    mode[4..8].copy_from_slice(&height.to_le_bytes());
    let mut reservation = STOCK_SCANOUT_RESERVATION;
    reservation[1..].copy_from_slice(&scanout_bytes(width, height).to_le_bytes());
    let mut viewport = STOCK_UI_VIEWPORT_LOAD;
    let displacement = SDR_MODE as i32 - (UI_VIEWPORT_LOAD as i32 + 8);
    viewport[4..].copy_from_slice(&displacement.to_le_bytes());
    let edit = |at, stock: &[u8], patched: &[u8], what| Edit { at, stock: stock.to_vec(), patched: patched.to_vec(), what };
    vec![
        edit(SDR_MODE, &STOCK_SDR_MODE, &mode, "SDR display mode 3840x2160 -> the output's size"),
        edit(SCANOUT_RESERVATION, &STOCK_SCANOUT_RESERVATION, &reservation, "scanout reservation 64 MiB -> two output buffers"),
        edit(TEMPORAL_SCALE, &(2.0f32 / 3.0).to_le_bytes(), &scale.to_le_bytes(), "temporal scene scale 2/3 -> the scene's scale"),
        edit(UI_VIEWPORT_LOAD, &STOCK_UI_VIEWPORT_LOAD, &viewport, "Settings viewport load: legacy 4K size -> SDR mode"),
    ]
}

/// Whether every field holds its stock bytes; the ones that differ named.
pub fn check(bytes: &[u8], edits: &[Edit]) -> Result<(), String> {
    let differs: Vec<String> = edits
        .iter()
        .filter_map(|e| match bytes.get(e.at..e.at + e.stock.len()) {
            None => Some(format!("{} at {:#x}: not in the image", e.what, e.at)),
            Some(found) if found != e.stock.as_slice() => {
                Some(format!("{} at {:#x}: expected {:02x?}, found {found:02x?}", e.what, e.at, e.stock))
            }
            Some(_) => None,
        })
        .collect();
    if differs.is_empty() { Ok(()) } else { Err(differs.join("; ")) }
}

/// Applies the patch to the mapped image of `size` bytes at `base` when
/// asked and the console is Series X; says what it did. Whether it did
/// (`VICTORY_OUTPUT` and the own upscaler's scale are then left alone).
///
/// # Safety
/// The image stays mapped and no thread runs its code yet.
#[cfg(windows)]
pub unsafe fn apply_asked(base: usize, size: usize, series_x: bool) -> bool {
    if !asked() {
        return false;
    }
    if !series_x {
        println!("output size    not patched: Series X only");
        return false;
    }
    let (width, height) = self::size();
    let scale = victory_loader::resolution::asked_render_scale().unwrap_or(1.0);
    let edits = edits((width, height), scale);
    // SAFETY: the caller's promise: `size` bytes at `base` are mapped.
    let bytes = unsafe { std::slice::from_raw_parts(base as *const u8, size) };
    if let Err(why) = check(bytes, &edits) {
        println!("output size    not patched (not the supported retail image): {why}");
        tracing::warn!(why, "output size: not patched");
        return false;
    }
    for e in &edits {
        // SAFETY: the caller's promise; the bytes were compared above.
        let done = unsafe { victory_loader::resolution::write_at(base, size, e.at, &e.stock, &e.patched) };
        println!("output size    {:#010x} {}: {done:?}", e.at, e.what);
    }
    if std::env::var_os("VICTORY_DISPLAY_MODE").is_none() {
        // SAFETY: nothing of the title runs yet; the display mode list reads it later.
        unsafe { std::env::set_var("VICTORY_DISPLAY_MODE", format!("{width}x{height}")) };
    }
    println!("display        {width}x{height} SDR, scene at {scale} of it (the title's own temporal pass)");
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_by_aspect_and_hud() {
        let none = |_: &str| None;
        assert_eq!(from_env(none), (WIDTH, HEIGHT));
        let wide = aspect("21:9").unwrap();
        assert_eq!(fitted(wide, 1440), (3440, 1440));
        assert_eq!(fitted(aspect("16:9").unwrap(), 1440), (2560, 1440));
        assert_eq!(fitted(aspect("4:3").unwrap(), 1440), (1920, 1440));
        assert_eq!(fitted(aspect("16:9").unwrap(), 2160), (3840, 2160));
        let (w, h) = fitted(wide, 2160);
        assert!(u64::from(w) * u64::from(h) <= MOST && h >= 1800 && w % 8 == 0 && h % 8 == 0, "{w}x{h}");
        assert_eq!(aspect("x"), None);
        let set = |pairs: &[(&str, &str)]| {
            let pairs: Vec<(String, String)> = pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
            move |k: &str| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
        };
        assert_eq!(from_env(set(&[("VICTORY_ASPECT", "21:9")])), (3440, 1440));
        assert_eq!(from_env(set(&[("VICTORY_HUD_LINES", "2160")])), (3840, 2160));
        assert_eq!(from_env(set(&[("VICTORY_OUTPUT_SIZE", "1920x1080")])), (1920, 1080));
        assert_eq!(from_env(set(&[("VICTORY_OUTPUT_SIZE", "1920x1081"), ("VICTORY_ASPECT", "21:9")])), (3440, 1440));
        assert_eq!(from_env(set(&[("VICTORY_OUTPUT_SIZE", "7680x4320")])), (WIDTH, HEIGHT));
    }

    #[test]
    fn the_scanout_holds_two_buffers() {
        assert_eq!(scanout_bytes(2560, 1440), 30 << 20);
        assert_eq!(scanout_bytes(3840, 2160), 64 << 20, "the stock reservation");
        let wide = scanout_bytes(3440, 1440);
        assert!(wide > 30 << 20 && wide % (2 << 20) == 0, "{wide}");
    }

    #[test]
    fn a_differing_image_is_refused() {
        let e = edits((2560, 1440), 1.0);
        let end = e.iter().map(|e| e.at + e.stock.len()).max().unwrap();
        let mut image = vec![0xccu8; end];
        for e in &e {
            image[e.at..e.at + e.stock.len()].copy_from_slice(&e.stock);
        }
        assert!(check(&image, &e).is_ok());
        image[TEMPORAL_SCALE] ^= 1;
        assert!(check(&image, &e).unwrap_err().contains("temporal"));
        assert!(check(&image[..10], &e).is_err());
        // The viewport load now reads the SDR mode.
        let load = &e[3].patched;
        let disp = i32::from_le_bytes(load[4..].try_into().unwrap());
        assert_eq!((UI_VIEWPORT_LOAD as i64 + 8 + i64::from(disp)) as usize, SDR_MODE);
    }
}
