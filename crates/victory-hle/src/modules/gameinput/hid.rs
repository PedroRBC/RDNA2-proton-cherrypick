//! Gamepads that XInput does not list, read over HID (`VICTORY_HID_PADS=1`,
//! off by default; ported from lobomfz/VIctory-xmem#50 and composed with #30
//! and this fork's PlayStation rumble/slot rules): Sony's DualShock 4 and
//! DualSense (USB and Bluetooth, with rumble), and any other HID gamepad or
//! joystick by its usages. XInput devices (paths with `IG_`) are left to
//! XInput.
//!
//! The report layouts are the ones Linux's `hid-playstation` and `hid-sony`
//! drivers read and write.

use super::{
    A, B, DOWN, LEFT, LEFT_SHOULDER, LEFT_STICK, MENU, PadState, RIGHT, RIGHT_SHOULDER,
    RIGHT_STICK, UP, VIEW, X, Y,
};

const SONY: u16 = 0x054C;

/// DualSense USB output report 0x02 is at least 48 bytes; firmware >= 0x0224
/// uses the second compatible vibration flag at common byte 38.
const DUALSENSE_USB_OUTPUT_LEN: usize = 48;
const DUALSHOCK4_USB_OUTPUT_LEN: usize = 32;
const BLUETOOTH_OUTPUT_LEN: usize = 78;
const FEATURE_FIRMWARE_ID: u8 = 0x20;
const FEATURE_FIRMWARE_LEN: usize = 64;
const FIRMWARE_VIBRATION2_MIN: u16 = 0x0224;

/// A pad whose reports we read ourselves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sony {
    DualShock4,
    DualSense,
}

impl Sony {
    pub(super) fn of(vendor: u16, product: u16) -> Option<Sony> {
        match (vendor, product) {
            // Both revisions, and the wireless adapter.
            (SONY, 0x05C4 | 0x09CC | 0x0BA0) => Some(Sony::DualShock4),
            // DualSense and DualSense Edge.
            (SONY, 0x0CE6 | 0x0DF2) => Some(Sony::DualSense),
            _ => None,
        }
    }

    /// The feature report that switches a pad on Bluetooth from its short
    /// reports to the full ones.
    pub(super) fn full_reports_feature(self) -> u8 {
        match self {
            Sony::DualShock4 => 0x02,
            Sony::DualSense => 0x05,
        }
    }
}

/// How Sony HID pads interact with XInput when `VICTORY_HID_PADS=1`:
/// - `Both` (default under `VICTORY_HID_PADS=1`, or `VICTORY_DUALSENSE=1`):
///   fill any empty XInput slot alongside XInput pads;
/// - `Auto` (`VICTORY_DUALSENSE=auto`): use Sony HID pads only when XInput
///   lists no pads (avoids remapper duplication);
/// - `Off` (`VICTORY_DUALSENSE=0`): leave Sony pads out while keeping generic
///   HID gamepads/joysticks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SonyMode {
    Off,
    Auto,
    Both,
}

pub(super) fn parse_sony_mode(value: Option<&str>) -> SonyMode {
    match value.map(str::trim) {
        Some("0") => SonyMode::Off,
        Some(v) if v.eq_ignore_ascii_case("auto") => SonyMode::Auto,
        _ => SonyMode::Both,
    }
}

#[cfg(windows)]
pub(super) fn sony_mode() -> SonyMode {
    static MODE: std::sync::LazyLock<SonyMode> = std::sync::LazyLock::new(|| {
        parse_sony_mode(std::env::var("VICTORY_DUALSENSE").ok().as_deref())
    });
    *MODE
}

/// Assigns connected HID pads `(id, state, is_sony)` into the slots XInput
/// leaves empty, keeping each surviving HID pad in its previous slot and
/// moving any pad displaced by XInput to a free slot in the same poll.
pub(super) fn slots(
    sony_mode: SonyMode,
    mut xinput: [Option<PadState>; super::PADS],
    assigned: &mut [Option<u64>; super::PADS],
    hid: impl FnOnce() -> Vec<(u64, PadState, bool)>,
) -> [Option<PadState>; super::PADS] {
    let any_xinput = xinput.iter().any(Option::is_some);
    let allow_sony = match sony_mode {
        SonyMode::Off => false,
        SonyMode::Auto => !any_xinput,
        SonyMode::Both => true,
    };
    let pads: Vec<(u64, PadState)> = hid()
        .into_iter()
        .filter(|&(_, _, is_sony)| !is_sony || allow_sony)
        .map(|(id, state, _)| (id, state))
        .collect();

    for (slot, owner) in xinput.iter_mut().zip(assigned.iter_mut()) {
        if slot.is_none()
            && let Some((_, state)) = pads.iter().find(|(id, _)| Some(*id) == *owner)
        {
            *slot = Some(*state);
        } else {
            *owner = None;
        }
    }
    for (id, state) in pads {
        if assigned.contains(&Some(id)) {
            continue;
        }
        let Some(slot) = xinput.iter().position(Option::is_none) else {
            break;
        };
        xinput[slot] = Some(state);
        assigned[slot] = Some(id);
    }
    xinput
}

/// The Bluetooth address in a Sony pairing feature report (0x09, bytes 1..7),
/// `None` when too short or all zeros.
fn mac(pairing: &[u8]) -> Option<[u8; 6]> {
    if pairing.first().copied() != Some(0x09) {
        return None;
    }
    let addr: [u8; 6] = pairing.get(1..7)?.try_into().ok()?;
    (addr != [0; 6]).then_some(addr)
}

/// The firmware update version in DualSense feature report 0x20, `None` when
/// absent.
fn firmware_version(report: &[u8]) -> Option<u16> {
    if report.len() < FEATURE_FIRMWARE_LEN || report[0] != FEATURE_FIRMWARE_ID {
        return None;
    }
    let version = u16::from_le_bytes([report[44], report[45]]);
    (version != 0).then_some(version)
}

/// XInput's own HID devices (`IG_` in the path): XInput reads them.
fn is_xinput_path(path: &[u16]) -> bool {
    String::from_utf16_lossy(path)
        .to_ascii_lowercase()
        .contains("ig_")
}

/// The D-pad of a hat switch: 0 up, then clockwise to 7 (up-left); anything
/// else is the centre.
fn hat(value: u8) -> u32 {
    match value {
        0 => UP,
        1 => UP | RIGHT,
        2 => RIGHT,
        3 => RIGHT | DOWN,
        4 => DOWN,
        5 => DOWN | LEFT,
        6 => LEFT,
        7 => LEFT | UP,
        _ => 0,
    }
}

/// A stick byte (128 at rest) to -1..1.
fn axis(value: u8) -> f32 {
    ((f32::from(value) - 128.0) / 127.0).clamp(-1.0, 1.0)
}

/// Sony's three button bytes, by position: square, cross, circle and
/// triangle as the Xbox pad's X, A, B and Y; Options as Menu; Share
/// (Create) and the touchpad's click as View.
fn sony_buttons(first: u8, second: u8, third: u8) -> u32 {
    let mut buttons = hat(first & 0x0F);
    for (bit, button) in [(0x10, X), (0x20, A), (0x40, B), (0x80, Y)] {
        if first & bit != 0 {
            buttons |= button;
        }
    }
    for (bit, button) in [
        (0x01, LEFT_SHOULDER),
        (0x02, RIGHT_SHOULDER),
        (0x10, VIEW),
        (0x20, MENU),
        (0x40, LEFT_STICK),
        (0x80, RIGHT_STICK),
    ] {
        if second & bit != 0 {
            buttons |= button;
        }
    }
    if third & 0x02 != 0 {
        buttons |= VIEW;
    }
    buttons
}

/// Sticks first, then the three button bytes, then the triggers: the
/// DualShock 4's reports and the DualSense's short Bluetooth one. `at` is
/// the left stick's offset.
fn buttons_then_triggers(r: &[u8], at: usize) -> Option<PadState> {
    let r = r.get(at..at + 9)?;
    Some(PadState {
        buttons: sony_buttons(r[4], r[5], r[6]),
        left_trigger: f32::from(r[7]) / 255.0,
        right_trigger: f32::from(r[8]) / 255.0,
        left_x: axis(r[0]),
        left_y: -axis(r[1]),
        right_x: axis(r[2]),
        right_y: -axis(r[3]),
    })
}

/// Sticks, triggers, a counter, then the button bytes: the DualSense's
/// full reports. `at` is the left stick's offset.
fn triggers_then_buttons(r: &[u8], at: usize) -> Option<PadState> {
    let r = r.get(at..at + 10)?;
    Some(PadState {
        buttons: sony_buttons(r[7], r[8], r[9]),
        left_trigger: f32::from(r[4]) / 255.0,
        right_trigger: f32::from(r[5]) / 255.0,
        left_x: axis(r[0]),
        left_y: -axis(r[1]),
        right_x: axis(r[2]),
        right_y: -axis(r[3]),
    })
}

/// The pad's state in an input report (report id first), or `None` for a
/// report that carries none.
pub(super) fn sony_report(pad: Sony, r: &[u8]) -> Option<PadState> {
    match (pad, *r.first()?) {
        // USB, 64 bytes.
        (Sony::DualSense, 0x01) if r.len() >= 64 => triggers_then_buttons(r, 1),
        // Bluetooth before the full reports are asked for (10 bytes).
        (Sony::DualSense, 0x01) => buttons_then_triggers(r, 1),
        // Bluetooth, full.
        (Sony::DualSense, 0x31) => triggers_then_buttons(r, 2),
        // USB, and Bluetooth before the full reports.
        (Sony::DualShock4, 0x01) => buttons_then_triggers(r, 1),
        // Bluetooth, full.
        (Sony::DualShock4, 0x11) => buttons_then_triggers(r, 3),
        _ => None,
    }
}

/// CRC-32 (IEEE) as Sony's Bluetooth output reports carry it.
fn crc32(parts: &[&[u8]]) -> u32 {
    let mut crc = !0u32;
    for byte in parts.iter().flat_map(|p| p.iter()) {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

/// The output report that sets the motors (`low` the left, low-frequency
/// one; `high` the right), `length` bytes as the device declares its
/// output reports. Lights and adaptive triggers are left as they are.
///
/// Over Bluetooth, both DualSense (`0x31`) and DualShock 4 (`0x11`) place
/// the IEEE CRC-32 (seeded with `0xA2`) at bytes `74..78`, even when the
/// HID collection's maximum output report length is larger (such as 547 on
/// DualShock 4 Bluetooth). DualSense firmware >= 0x0224 uses the second
/// compatible vibration flag (`common[38] = 0x04`).
pub(super) fn sony_rumble(
    pad: Sony,
    bluetooth: bool,
    firmware: u16,
    length: usize,
    low: u16,
    high: u16,
) -> Vec<u8> {
    let (low, high) = ((low >> 8) as u8, (high >> 8) as u8);
    let min_usb = match pad {
        Sony::DualSense => DUALSENSE_USB_OUTPUT_LEN,
        Sony::DualShock4 => DUALSHOCK4_USB_OUTPUT_LEN,
    };
    let mut r = vec![
        0u8;
        if bluetooth {
            BLUETOOTH_OUTPUT_LEN
        } else {
            length.max(min_usb)
        }
    ];
    // Where the common part (flags, then the right and left motors) starts.
    let common = match (pad, bluetooth) {
        (Sony::DualSense, false) => {
            r[0] = 0x02;
            1
        }
        (Sony::DualSense, true) => {
            r[0] = 0x31;
            r[1] = 0x00; // sequence 0
            r[2] = 0x10; // the tag Sony's driver sends
            3
        }
        (Sony::DualShock4, false) => {
            r[0] = 0x05;
            1
        }
        (Sony::DualShock4, true) => {
            r[0] = 0x11;
            r[1] = 0xC0; // HID report, with a CRC
            3
        }
    };
    match pad {
        Sony::DualSense if firmware >= FIRMWARE_VIBRATION2_MIN && common + 38 < r.len() => {
            r[common] = 0x02; // haptics select
            r[common + 38] = 0x04; // compatible vibration 2
        }
        Sony::DualSense => {
            r[common] = 0x03; // compatible vibration and haptics select
        }
        Sony::DualShock4 => {
            r[common] = 0x01; // motors only (not the light bar)
        }
    }
    let motors = match pad {
        Sony::DualSense => common + 2,
        Sony::DualShock4 => common + 3,
    };
    r[motors] = high;
    r[motors + 1] = low;
    if bluetooth {
        let crc = crc32(&[&[0xA2], &r[..74]]);
        r[74..78].copy_from_slice(&crc.to_le_bytes());
        r.resize(length.max(BLUETOOTH_OUTPUT_LEN), 0);
    }
    r
}

/// Whether a rumble write that completed with `written` bytes carried the
/// motor fields (Wine's HID stack can omit the report ID or trailing padding
/// from the byte count).
fn rumble_written(written: u32, len: usize, pad: Sony, bluetooth: bool) -> bool {
    let written = written as usize;
    if written == len || written + 1 == len {
        return true;
    }
    let needed = match (pad, bluetooth) {
        (Sony::DualShock4, false) => 6,
        (Sony::DualShock4, true) => 8,
        (Sony::DualSense, false) => 5,
        (Sony::DualSense, true) => 7,
    };
    written >= needed
}

fn parse_rumble_gain(value: Option<&str>) -> f32 {
    value
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .map_or(1.0, |v| v.clamp(0.5, 8.0))
}

fn scale_motor(speed: u16, gain: f32) -> u16 {
    if (gain - 1.0).abs() <= f32::EPSILON {
        speed
    } else {
        (f32::from(speed) * gain)
            .round()
            .clamp(0.0, f32::from(u16::MAX)) as u16
    }
}

/// Generic Desktop usages a gamepad's axes and hat use.
pub(super) const USAGE_X: u16 = 0x30;
pub(super) const USAGE_HAT: u16 = 0x39;
/// The six axes, X to Rz.
pub(super) const AXES: usize = 6;

/// What a generic HID pad reports: its axes (X, Y, Z, Rx, Ry, Rz) at -1..1
/// where present, the hat's direction, the buttons held (HID button
/// numbers, from 1).
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Generic {
    pub axes: [Option<f32>; AXES],
    pub hat: Option<u8>,
    pub buttons: Vec<u16>,
}

/// HID button numbers for A, B, X, Y, the shoulders, the triggers, View,
/// Menu and the stick clicks, in that order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ButtonMap(pub [u16; 12]);

impl ButtonMap {
    /// The layout most DirectInput pads use: 1 west (X), 2 south (A),
    /// 3 east (B), 4 north (Y), 5-8 shoulders and triggers, 9 select,
    /// 10 start, 11-12 the sticks.
    pub const DIRECTINPUT: ButtonMap = ButtonMap([2, 3, 1, 4, 5, 6, 7, 8, 9, 10, 11, 12]);

    /// `VICTORY_PAD_BUTTONS`: twelve button numbers, comma-separated, in
    /// the order above; anything else keeps the default.
    pub fn parse(text: Option<&str>) -> ButtonMap {
        let numbers: Option<Vec<u16>> = text.map(|t| {
            t.split(',')
                .map(|n| n.trim().parse().ok())
                .collect::<Option<Vec<u16>>>()
                .unwrap_or_default()
        });
        match numbers.and_then(|n| <[u16; 12]>::try_from(n).ok()) {
            Some(numbers) => ButtonMap(numbers),
            None => ButtonMap::DIRECTINPUT,
        }
    }
}

/// A generic pad as the console's: X and Y the left stick; Z and Rz the
/// right one when both are there (then Rx and Ry, if there, are the
/// triggers), else Rx and Ry; the hat as the D-pad.
pub(super) fn generic(g: &Generic, map: &ButtonMap) -> PadState {
    let [x, y, z, rx, ry, rz] = g.axes;
    let held = |n: u16| g.buttons.contains(&n);
    let mut buttons = g.hat.map_or(0, hat);
    let bits = [
        A,
        B,
        X,
        Y,
        LEFT_SHOULDER,
        RIGHT_SHOULDER,
        0,
        0,
        VIEW,
        MENU,
        LEFT_STICK,
        RIGHT_STICK,
    ];
    for (n, bit) in map.0.iter().zip(bits) {
        if held(*n) {
            buttons |= bit;
        }
    }
    let ((right_x, right_y), triggers) = match (z, rz) {
        (Some(z), Some(rz)) => ((Some(z), Some(rz)), rx.zip(ry)),
        _ => ((rx, ry), None),
    };
    let pressed = |n: u16| if held(n) { 1.0 } else { 0.0 };
    let (left_trigger, right_trigger) = match triggers {
        Some((l, r)) => ((l + 1.0) / 2.0, (r + 1.0) / 2.0),
        None => (pressed(map.0[6]), pressed(map.0[7])),
    };
    PadState {
        buttons,
        left_trigger: left_trigger.max(pressed(map.0[6])),
        right_trigger: right_trigger.max(pressed(map.0[7])),
        left_x: x.unwrap_or(0.0),
        left_y: -y.unwrap_or(0.0),
        right_x: right_x.unwrap_or(0.0),
        right_y: -right_y.unwrap_or(0.0),
    }
}

/// A value in `min..=max` to -1..1 (HID reports down and right as larger).
pub(super) fn normalise(value: i64, min: i64, max: i64) -> f32 {
    if max <= min {
        return 0.0;
    }
    ((2.0 * (value - min) as f64 / (max - min) as f64 - 1.0) as f32).clamp(-1.0, 1.0)
}

#[cfg(windows)]
pub(super) use host::{Pads, any_connected};

#[cfg(windows)]
mod host {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, LazyLock, Mutex};
    use std::time::Duration;

    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA,
        SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList,
        SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
    };
    use windows_sys::Win32::Devices::HumanInterfaceDevice::{
        HIDD_ATTRIBUTES, HIDP_CAPS, HIDP_STATUS_SUCCESS, HIDP_VALUE_CAPS, HidD_FreePreparsedData,
        HidD_GetAttributes, HidD_GetFeature, HidD_GetHidGuid, HidD_GetPreparsedData, HidP_GetCaps,
        HidP_GetUsageValue, HidP_GetUsages, HidP_GetValueCaps, HidP_Input, PHIDP_PREPARSED_DATA,
    };
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
        INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        ReadFile, WriteFile,
    };
    use windows_sys::Win32::System::IO::{
        CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED,
    };
    use windows_sys::Win32::System::Threading::CreateEventW;
    use windows_sys::core::GUID;

    use super::*;

    /// How often new pads are looked for.
    const RESCAN: Duration = Duration::from_secs(2);
    /// Rumble output rate limit and bounded write wait.
    const WRITE_EVERY: Duration = Duration::from_millis(10);
    const WRITE_WAIT_MS: u32 = 100;
    /// Generic Desktop usages of a joystick and a gamepad.
    const JOYSTICK: u16 = 0x04;
    const GAMEPAD: u16 = 0x05;
    /// HID's button usage page.
    const BUTTONS: u16 = 0x09;

    /// Count of currently active HID pads that have reported state, for UI
    /// status checks (`menu.rs`) without starting the scanner.
    static ACTIVE_COUNT: AtomicU64 = AtomicU64::new(0);

    pub(in super::super) fn any_connected() -> bool {
        ACTIVE_COUNT.load(Ordering::Relaxed) > 0
    }

    fn rumble_on() -> bool {
        static ON: LazyLock<bool> =
            LazyLock::new(|| std::env::var_os("VICTORY_DUALSENSE_RUMBLE").is_none_or(|v| v != "0"));
        *ON
    }

    fn rumble_gain() -> f32 {
        static GAIN: LazyLock<f32> = LazyLock::new(|| {
            parse_rumble_gain(std::env::var("VICTORY_RUMBLE_GAIN").ok().as_deref())
        });
        *GAIN
    }

    /// An open handle, closed when dropped.
    struct Handle(HANDLE);

    // SAFETY: a file handle may be used from any thread.
    unsafe impl Send for Handle {}
    // SAFETY: as above; reads and writes go through different handles.
    unsafe impl Sync for Handle {}

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: our own handle, closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    impl Handle {
        fn open(path: &[u16], access: u32, flags: u32) -> Option<Handle> {
            // SAFETY: a NUL-terminated path.
            let h = unsafe {
                CreateFileW(
                    path.as_ptr(),
                    access,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    flags,
                    std::ptr::null_mut(),
                )
            };
            (h != INVALID_HANDLE_VALUE).then_some(Handle(h))
        }
    }

    /// Preparsed data, freed when dropped.
    struct Preparsed(PHIDP_PREPARSED_DATA);

    // SAFETY: read-only data the HID parser reads from any thread.
    unsafe impl Send for Preparsed {}

    impl Drop for Preparsed {
        fn drop(&mut self) {
            // SAFETY: our own preparsed data, freed once.
            unsafe { HidD_FreePreparsedData(self.0) };
        }
    }

    /// How a pad's reports are read.
    enum Reader {
        Sony(Sony),
        /// The axes present (index in X..Rz) and their ranges.
        Generic {
            preparsed: Preparsed,
            axes: Vec<(usize, i64, i64)>,
            hat: Option<(i64, i64)>,
            map: ButtonMap,
        },
    }

    impl Reader {
        fn is_sony(&self) -> bool {
            matches!(self, Reader::Sony(_))
        }

        fn read(&self, report: &mut [u8]) -> Option<PadState> {
            match self {
                Reader::Sony(pad) => sony_report(*pad, report),
                Reader::Generic {
                    preparsed,
                    axes,
                    hat,
                    map,
                } => {
                    let value = |usage: u16| -> Option<i64> {
                        let mut v = 0u32;
                        // SAFETY: the report and preparsed data are this
                        // device's; the value is written to `v`.
                        let status = unsafe {
                            HidP_GetUsageValue(
                                HidP_Input,
                                0x01,
                                0,
                                usage,
                                &mut v,
                                preparsed.0,
                                report.as_ptr(),
                                report.len() as u32,
                            )
                        };
                        (status == HIDP_STATUS_SUCCESS).then_some(i64::from(v))
                    };
                    let mut g = Generic::default();
                    for &(k, min, max) in axes {
                        g.axes[k] = value(USAGE_X + k as u16).map(|v| normalise(v, min, max));
                    }
                    g.hat = hat.and_then(|(min, max)| {
                        let v = value(USAGE_HAT)?;
                        (min..=max).contains(&v).then(|| (v - min) as u8)
                    });
                    let mut usages = [0u16; 64];
                    let mut count = usages.len() as u32;
                    // SAFETY: room for `count` usages; the report is this
                    // device's.
                    let status = unsafe {
                        HidP_GetUsages(
                            HidP_Input,
                            BUTTONS,
                            0,
                            usages.as_mut_ptr(),
                            &mut count,
                            preparsed.0,
                            report.as_mut_ptr(),
                            report.len() as u32,
                        )
                    };
                    if status == HIDP_STATUS_SUCCESS {
                        g.buttons = usages[..count as usize].to_vec();
                    }
                    Some(generic(&g, map))
                }
            }
        }
    }

    /// Sony rumble state shared with the background writer thread.
    struct Output {
        sony: Sony,
        /// Held by the writer during overlapped I/O; cleared before the pad
        /// closes so no write starts afterwards.
        handle: Mutex<Option<Handle>>,
        bluetooth: bool,
        firmware: u16,
        length: usize,
        want: Mutex<(u16, u16)>,
        sent: Mutex<Option<(u16, u16)>>,
    }

    /// One pad: its latest state while connected.
    struct Pad {
        id: u64,
        path: Vec<u16>,
        mac: Option<[u8; 6]>,
        is_sony: bool,
        state: Mutex<Option<PadState>>,
        connected: AtomicBool,
        output: Option<Arc<Output>>,
    }

    /// The HID pads found so far, in the order they were connected.
    #[derive(Default)]
    pub(in super::super) struct Pads {
        pads: Arc<Mutex<Vec<Arc<Pad>>>>,
        started: AtomicBool,
        writer_started: AtomicBool,
    }

    impl Pads {
        /// The connected pads' `(id, state, is_sony)`, oldest first; starts
        /// looking for pads on first use.
        pub fn connected(&self) -> Vec<(u64, PadState, bool)> {
            if !self.started.swap(true, Ordering::Relaxed) {
                let pads = Arc::clone(&self.pads);
                let spawned = std::thread::Builder::new()
                    .name("victory hid pads".into())
                    .spawn(move || scan(&pads));
                if let Err(e) = spawned {
                    tracing::warn!(error = %e, "no HID pads: the thread looking for them could not start");
                }
            }
            let pads = super::super::lock(&self.pads);
            let active: Vec<(u64, PadState, bool)> = pads
                .iter()
                .filter(|p| p.connected.load(Ordering::Relaxed))
                .filter_map(|p| Some((p.id, (*super::super::lock(&p.state))?, p.is_sony)))
                .collect();
            ACTIVE_COUNT.store(active.len() as u64, Ordering::Relaxed);
            active
        }

        /// Queues pad `id`'s motor speeds for the background rumble writer, so
        /// `SetRumbleState` never blocks on USB/Bluetooth I/O.
        pub fn rumble(&self, id: u64, low: u16, high: u16) {
            if !rumble_on() {
                return;
            }
            let out = super::super::lock(&self.pads)
                .iter()
                .find(|p| p.id == id && p.connected.load(Ordering::Relaxed))
                .and_then(|p| p.output.clone());
            let Some(out) = out else {
                return;
            };
            let gain = rumble_gain();
            *super::super::lock(&out.want) = (scale_motor(low, gain), scale_motor(high, gain));
            if !self.writer_started.swap(true, Ordering::Relaxed) {
                let pads = Arc::clone(&self.pads);
                let spawned = std::thread::Builder::new()
                    .name("victory hid rumble".into())
                    .spawn(move || writer(&pads));
                if let Err(e) = spawned {
                    tracing::warn!(error = %e, "HID pad rumble writer could not start");
                }
            }
        }
    }

    fn writer(pads: &Mutex<Vec<Arc<Pad>>>) {
        // SAFETY: an unnamed manual-reset event; no security attributes.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            tracing::warn!("HID pad rumble writer: no event");
            return;
        }
        let (mut told_sent, mut told_failed) = (false, false);
        loop {
            std::thread::sleep(WRITE_EVERY);
            let outs: Vec<Arc<Output>> = super::super::lock(pads)
                .iter()
                .filter(|p| p.connected.load(Ordering::Relaxed))
                .filter_map(|p| p.output.clone())
                .collect();
            for out in outs {
                let want = *super::super::lock(&out.want);
                if *super::super::lock(&out.sent) == Some(want) {
                    continue;
                }
                let report = sony_rumble(
                    out.sony,
                    out.bluetooth,
                    out.firmware,
                    out.length,
                    want.0,
                    want.1,
                );
                let guard = super::super::lock(&out.handle);
                let Some(handle) = guard.as_ref() else {
                    continue;
                };
                let done = write_overlapped(handle.0, event, &report);
                drop(guard);
                match done {
                    Ok(written)
                        if rumble_written(written, report.len(), out.sony, out.bluetooth) =>
                    {
                        *super::super::lock(&out.sent) = Some(want);
                        if !told_sent && want != (0, 0) {
                            told_sent = true;
                            tracing::info!(
                                kind = ?out.sony,
                                bluetooth = out.bluetooth,
                                bytes = report.len(),
                                written,
                                "HID pad: first rumble report sent"
                            );
                        }
                    }
                    done if !told_failed => {
                        told_failed = true;
                        tracing::warn!(
                            ?done,
                            kind = ?out.sony,
                            bluetooth = out.bluetooth,
                            bytes = report.len(),
                            "HID pad: rumble report failed"
                        );
                    }
                    _ => {}
                }
            }
        }
    }

    fn write_overlapped(handle: HANDLE, event: HANDLE, report: &[u8]) -> Result<u32, u32> {
        // SAFETY: plain data; only the event is set.
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.hEvent = event;
        let mut got = 0;
        // SAFETY: `report` and `overlapped` outlive the write: every exit path
        // waits for completion or cancels and waits first.
        let started = unsafe {
            WriteFile(
                handle,
                report.as_ptr(),
                report.len() as u32,
                std::ptr::null_mut(),
                &mut overlapped,
            )
        };
        if started == 0 {
            // SAFETY: plain query.
            let error = unsafe { GetLastError() };
            if error != ERROR_IO_PENDING {
                return Err(error);
            }
        }
        // SAFETY: the write started above.
        if unsafe { GetOverlappedResultEx(handle, &overlapped, &mut got, WRITE_WAIT_MS, 0) } != 0 {
            return Ok(got);
        }
        // SAFETY: plain query.
        let error = unsafe { GetLastError() };
        // SAFETY: cancel and wait so nothing touches `report` or `overlapped`
        // after returning.
        unsafe {
            CancelIoEx(handle, &overlapped);
            GetOverlappedResult(handle, &overlapped, &mut got, 1);
        }
        Err(error)
    }

    fn query_feature(handle: HANDLE, id: u8, buffer: &mut [u8]) -> bool {
        if buffer.is_empty() {
            return false;
        }
        buffer.fill(0);
        buffer[0] = id;
        // SAFETY: `buffer` has `buffer.len()` writable bytes.
        unsafe { HidD_GetFeature(handle, buffer.as_mut_ptr().cast(), buffer.len() as u32) }
    }

    /// Looks for new pads for as long as the process runs.
    fn scan(pads: &Mutex<Vec<Arc<Pad>>>) {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let map = ButtonMap::parse(std::env::var("VICTORY_PAD_BUTTONS").ok().as_deref());
        let mut twins: Vec<(Vec<u16>, [u8; 6])> = Vec::new();
        loop {
            let paths = hid_paths();
            {
                let list = super::super::lock(pads);
                twins.retain(|(twin, addr)| {
                    paths.contains(twin)
                        && list
                            .iter()
                            .any(|p| p.connected.load(Ordering::Relaxed) && p.mac == Some(*addr))
                });
            }
            for path in paths {
                let known = super::super::lock(pads)
                    .iter()
                    .any(|p| p.path == path && p.connected.load(Ordering::Relaxed));
                if known || is_xinput_path(&path) || twins.iter().any(|(twin, _)| *twin == path) {
                    continue;
                }
                let Some((pad, reader, input, read)) =
                    open(&path, NEXT.load(Ordering::Relaxed), map)
                else {
                    continue;
                };
                if let Some(addr) = pad.mac {
                    let duplicate = super::super::lock(pads)
                        .iter()
                        .any(|p| p.connected.load(Ordering::Relaxed) && p.mac == Some(addr));
                    if duplicate {
                        tracing::info!(
                            kind = ?Sony::DualSense,
                            "HID pad already open over the other transport"
                        );
                        twins.push((path, addr));
                        continue;
                    }
                }
                NEXT.fetch_add(1, Ordering::Relaxed);
                let pad = Arc::new(pad);
                let mut list = super::super::lock(pads);
                list.retain(|p| p.connected.load(Ordering::Relaxed));
                list.push(Arc::clone(&pad));
                drop(list);
                let listener = Arc::clone(&pad);
                let spawned = std::thread::Builder::new()
                    .name("victory hid pad".into())
                    .spawn(move || listen(&listener, &reader, input, &read));
                if let Err(e) = spawned {
                    pad.connected.store(false, Ordering::Relaxed);
                    if let Some(out) = &pad.output {
                        *super::super::lock(&out.handle) = None;
                    }
                    tracing::warn!(error = %e, "a HID pad could not be read");
                }
            }
            std::thread::sleep(RESCAN);
        }
    }

    /// Opens the device at `path` if it is a gamepad or joystick: the pad,
    /// how to read it, its input report length and the handle to read.
    fn open(path: &[u16], id: u64, map: ButtonMap) -> Option<(Pad, Reader, usize, Handle)> {
        let read = Handle::open(path, GENERIC_READ | GENERIC_WRITE, 0)
            .or_else(|| Handle::open(path, GENERIC_READ, 0))?;
        let mut attributes = HIDD_ATTRIBUTES {
            Size: size_of::<HIDD_ATTRIBUTES>() as u32,
            ..Default::default()
        };
        let mut raw: PHIDP_PREPARSED_DATA = 0;
        // SAFETY: a valid handle and out pointers.
        if !unsafe { HidD_GetAttributes(read.0, &mut attributes) }
            || !unsafe { HidD_GetPreparsedData(read.0, &mut raw) }
        {
            return None;
        }
        let preparsed = Preparsed(raw);
        let mut caps = HIDP_CAPS::default();
        // SAFETY: this device's preparsed data.
        if unsafe { HidP_GetCaps(preparsed.0, &mut caps) } != HIDP_STATUS_SUCCESS
            || caps.UsagePage != 0x01
            || !matches!(caps.Usage, JOYSTICK | GAMEPAD)
        {
            return None;
        }
        let name = String::from_utf16_lossy(path).to_ascii_lowercase();
        let mut pad_mac = None;
        let (reader, output) = match Sony::of(attributes.VendorID, attributes.ProductID) {
            Some(sony) => {
                // The Bluetooth HID service's id in the path, or the long
                // Bluetooth reports.
                let bluetooth = name.contains("00001124-0000-1000-8000-00805f9b34fb")
                    || caps.InputReportByteLength > 64;
                let feature_len = usize::from(caps.FeatureReportByteLength);
                let mut feature = vec![0u8; feature_len.max(if bluetooth { 64 } else { 0 })];
                if bluetooth && !feature.is_empty() {
                    let _ = query_feature(read.0, sony.full_reports_feature(), &mut feature);
                }
                if sony == Sony::DualSense && feature_len >= 7 {
                    let mut pairing = vec![0u8; feature_len];
                    if query_feature(read.0, 0x09, &mut pairing) {
                        pad_mac = mac(&pairing);
                    }
                }
                let firmware = if sony == Sony::DualSense && feature_len >= FEATURE_FIRMWARE_LEN {
                    let mut fw = vec![0u8; feature_len];
                    if query_feature(read.0, FEATURE_FIRMWARE_ID, &mut fw) {
                        firmware_version(&fw).unwrap_or(0)
                    } else {
                        0
                    }
                } else {
                    0
                };
                let output = Handle::open(path, GENERIC_READ | GENERIC_WRITE, FILE_FLAG_OVERLAPPED)
                    .map(|h| {
                        Arc::new(Output {
                            sony,
                            handle: Mutex::new(Some(h)),
                            bluetooth,
                            firmware,
                            length: usize::from(caps.OutputReportByteLength),
                            want: Mutex::new((0, 0)),
                            sent: Mutex::new(None),
                        })
                    });
                (Reader::Sony(sony), output)
            }
            None => {
                let mut values =
                    vec![HIDP_VALUE_CAPS::default(); usize::from(caps.NumberInputValueCaps)];
                let mut count = caps.NumberInputValueCaps;
                // SAFETY: room for `count` capabilities.
                let ok = unsafe {
                    HidP_GetValueCaps(HidP_Input, values.as_mut_ptr(), &mut count, preparsed.0)
                } == HIDP_STATUS_SUCCESS;
                values.truncate(if ok { usize::from(count) } else { 0 });
                let mut axes = Vec::new();
                let mut hat = None;
                for v in values.iter().filter(|v| v.UsagePage == 0x01) {
                    // SAFETY: the union's variant is the one `IsRange` names.
                    let (first, last) = unsafe {
                        if v.IsRange {
                            (v.Anonymous.Range.UsageMin, v.Anonymous.Range.UsageMax)
                        } else {
                            (v.Anonymous.NotRange.Usage, v.Anonymous.NotRange.Usage)
                        }
                    };
                    let (min, max) = range(v);
                    for usage in first..=last {
                        match usage {
                            u if (USAGE_X..USAGE_X + AXES as u16).contains(&u) => {
                                axes.push((usize::from(u - USAGE_X), min, max));
                            }
                            USAGE_HAT => hat = Some((min, max)),
                            _ => {}
                        }
                    }
                }
                let reader = Reader::Generic {
                    preparsed,
                    axes,
                    hat,
                    map,
                };
                (reader, None)
            }
        };
        tracing::info!(
            vendor = format_args!("{:04x}", attributes.VendorID),
            product = format_args!("{:04x}", attributes.ProductID),
            kind = match &reader {
                Reader::Sony(s) => format!("{s:?}"),
                Reader::Generic { .. } => "generic".into(),
            },
            "HID pad connected"
        );
        let pad = Pad {
            id,
            path: path.to_vec(),
            mac: pad_mac,
            is_sony: reader.is_sony(),
            state: Mutex::new(None),
            connected: AtomicBool::new(true),
            output,
        };
        Some((pad, reader, usize::from(caps.InputReportByteLength), read))
    }

    /// A value's logical range; a range declared unsigned in fewer bits than
    /// it is read in (a maximum that looks negative) is taken as unsigned.
    fn range(v: &HIDP_VALUE_CAPS) -> (i64, i64) {
        let (min, max) = (i64::from(v.LogicalMin), i64::from(v.LogicalMax));
        if max < min && v.BitSize > 0 && v.BitSize < 32 {
            let mask = (1i64 << v.BitSize) - 1;
            (min & mask, max & mask)
        } else {
            (min, max)
        }
    }

    /// Reads pad reports until the device goes away.
    fn listen(pad: &Pad, reader: &Reader, length: usize, read: &Handle) {
        let mut report = vec![0u8; length.max(1)];
        loop {
            let mut got = 0;
            // SAFETY: room for one report.
            let ok = unsafe {
                ReadFile(
                    read.0,
                    report.as_mut_ptr(),
                    report.len() as u32,
                    &mut got,
                    std::ptr::null_mut(),
                )
            } != 0;
            if !ok || got == 0 {
                break;
            }
            if let Some(state) = reader.read(&mut report[..got as usize]) {
                *super::super::lock(&pad.state) = Some(state);
            }
        }
        pad.connected.store(false, Ordering::Relaxed);
        if let Some(out) = &pad.output {
            *super::super::lock(&out.handle) = None;
        }
        tracing::info!("HID pad disconnected");
    }

    /// The device paths of every present HID interface, NUL-terminated.
    fn hid_paths() -> Vec<Vec<u16>> {
        let mut guid = GUID::from_u128(0);
        let mut paths = Vec::new();
        // SAFETY: SetupAPI enumeration with buffers we own; the list is
        // destroyed at the end.
        unsafe {
            HidD_GetHidGuid(&mut guid);
            let set = SetupDiGetClassDevsW(
                &guid,
                std::ptr::null(),
                std::ptr::null_mut(),
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            );
            if set == INVALID_HANDLE_VALUE as isize {
                return paths;
            }
            for index in 0.. {
                let mut interface = SP_DEVICE_INTERFACE_DATA {
                    cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                    ..Default::default()
                };
                if SetupDiEnumDeviceInterfaces(set, std::ptr::null(), &guid, index, &mut interface)
                    == 0
                {
                    break;
                }
                let mut size = 0;
                SetupDiGetDeviceInterfaceDetailW(
                    set,
                    &interface,
                    std::ptr::null_mut(),
                    0,
                    &mut size,
                    std::ptr::null_mut(),
                );
                if size == 0 {
                    continue;
                }
                // A u64-aligned buffer: cbSize, then the path.
                let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
                let detail = buffer
                    .as_mut_ptr()
                    .cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
                (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
                if SetupDiGetDeviceInterfaceDetailW(
                    set,
                    &interface,
                    detail,
                    size,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ) == 0
                {
                    continue;
                }
                let start = std::ptr::addr_of!((*detail).DevicePath).cast::<u16>();
                let chars = (size as usize
                    - std::mem::offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath))
                    / 2;
                let path = std::slice::from_raw_parts(start, chars);
                let end = path.iter().position(|&c| c == 0).unwrap_or(path.len());
                paths.push(path[..end].iter().copied().chain([0]).collect());
            }
            SetupDiDestroyDeviceInfoList(set);
        }
        paths
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A DualSense USB report: sticks, triggers, counter, three button
    /// bytes, the rest zero.
    fn dualsense_usb(sticks: [u8; 4], triggers: [u8; 2], buttons: [u8; 3]) -> Vec<u8> {
        let mut r = vec![0u8; 64];
        r[0] = 0x01;
        r[1..5].copy_from_slice(&sticks);
        r[5..7].copy_from_slice(&triggers);
        r[8..11].copy_from_slice(&buttons);
        r
    }

    #[test]
    fn a_dualsense_on_usb_reads_as_a_console_pad() {
        // Cross, R1, Options, D-pad down-left; left stick fully up and
        // left, right stick at rest, L2 full.
        let r = dualsense_usb([0, 0, 128, 128], [255, 0], [0x20 | 5, 0x02 | 0x20, 0]);
        let pad = sony_report(Sony::DualSense, &r).unwrap();
        assert_eq!(pad.buttons, A | RIGHT_SHOULDER | MENU | DOWN | LEFT);
        assert_eq!((pad.left_x, pad.left_y), (-1.0, 1.0));
        assert_eq!((pad.right_x, pad.right_y), (0.0, 0.0));
        assert_eq!((pad.left_trigger, pad.right_trigger), (1.0, 0.0));
    }

    #[test]
    fn a_dualsense_on_bluetooth_reads_in_both_report_forms() {
        // The full report: the USB layout one byte later.
        let usb = dualsense_usb([255, 255, 0, 255], [0, 128], [0x80 | 8, 0x40, 0x02]);
        let mut full = vec![0x31, 0x00];
        full.extend(&usb[1..]);
        full.resize(78, 0);
        let pad = sony_report(Sony::DualSense, &full).unwrap();
        assert_eq!(pad, sony_report(Sony::DualSense, &usb).unwrap());
        assert_eq!(pad.buttons, Y | LEFT_STICK | VIEW);
        assert_eq!(
            (pad.left_x, pad.left_y, pad.right_x, pad.right_y),
            (1.0, -1.0, -1.0, -1.0)
        );
        // The short report before the full ones are asked for: buttons
        // before triggers.
        let short = [0x01, 128, 128, 128, 128, 0x10, 0x01, 0, 0, 255];
        let pad = sony_report(Sony::DualSense, &short).unwrap();
        assert_eq!(pad.buttons, X | UP | LEFT_SHOULDER);
        assert_eq!(pad.right_trigger, 1.0);
    }

    #[test]
    fn a_dualshock_4_reads_on_usb_and_bluetooth() {
        let mut usb = vec![0u8; 64];
        usb[0] = 0x01;
        usb[1..5].copy_from_slice(&[128, 128, 255, 0]);
        usb[5] = 0x40 | 2; // circle, D-pad right
        usb[6] = 0x10 | 0x80; // share, R3
        usb[8] = 0;
        usb[9] = 255;
        let pad = sony_report(Sony::DualShock4, &usb).unwrap();
        assert_eq!(pad.buttons, B | RIGHT | VIEW | RIGHT_STICK);
        assert_eq!(
            (pad.right_x, pad.right_y, pad.right_trigger),
            (1.0, 1.0, 1.0)
        );
        let mut bt = vec![0x11, 0xC0, 0x00];
        bt.extend(&usb[1..]);
        bt.resize(78, 0);
        assert_eq!(sony_report(Sony::DualShock4, &bt), Some(pad));
        // Reports that are not input state.
        assert_eq!(sony_report(Sony::DualShock4, &[0x05, 0, 0]), None);
        assert_eq!(sony_report(Sony::DualSense, &[]), None);
    }

    #[test]
    fn the_crc_is_ieee_crc_32() {
        assert_eq!(crc32(&[b"1234", b"56789"]), 0xCBF4_3926);
    }

    #[test]
    fn rumble_reports_put_the_motors_where_sony_reads_them() {
        let r = sony_rumble(Sony::DualSense, false, 0, 48, 0xFF00, 0x8000);
        assert_eq!(r.len(), 48);
        assert_eq!(&r[..5], &[0x02, 0x03, 0x00, 0x80, 0xFF]);

        // DualSense firmware >= 0x0224 selects compatible vibration 2.
        let modern = sony_rumble(Sony::DualSense, false, 0x0630, 48, 0xC800, 0x3200);
        assert_eq!(modern[..5], [0x02, 0x02, 0x00, 0x32, 0xC8]);
        assert_eq!(modern[1 + 38], 0x04);

        let r = sony_rumble(Sony::DualShock4, false, 0, 32, 0x1000, 0x2000);
        assert_eq!(r.len(), 32);
        assert_eq!(&r[..6], &[0x05, 0x01, 0x00, 0x00, 0x20, 0x10]);

        for pad in [Sony::DualSense, Sony::DualShock4] {
            let r = sony_rumble(pad, true, 0, 78, 0xFFFF, 0);
            assert_eq!(r.len(), 78);
            let crc = crc32(&[&[0xA2], &r[..74]]);
            assert_eq!(&r[74..], &crc.to_le_bytes());
        }
        let r = sony_rumble(Sony::DualSense, true, 0, 78, 0xFFFF, 0);
        assert_eq!(&r[..7], &[0x31, 0x00, 0x10, 0x03, 0x00, 0x00, 0xFF]);

        let modern_bt = sony_rumble(Sony::DualSense, true, 0x0630, 78, 0xFFFF, 0);
        assert_eq!(&modern_bt[..7], &[0x31, 0x00, 0x10, 0x02, 0x00, 0x00, 0xFF]);
        assert_eq!(modern_bt[3 + 38], 0x04);

        let r = sony_rumble(Sony::DualShock4, true, 0, 78, 0xFFFF, 0);
        assert_eq!(&r[..8], &[0x11, 0xC0, 0x00, 0x01, 0x00, 0x00, 0x00, 0xFF]);

        // DualShock 4 Bluetooth collections declare 547-byte output reports,
        // while report 0x11 keeps its CRC at bytes 74..78 before padding (#30).
        let padded = sony_rumble(Sony::DualShock4, true, 0, 547, 0x4000, 0x8000);
        assert_eq!(padded.len(), 547);
        assert_eq!((padded[6], padded[7]), (0x80, 0x40));
        assert_eq!(
            &padded[74..78],
            &crc32(&[&[0xA2], &padded[..74]]).to_le_bytes()
        );
        assert!(padded[78..].iter().all(|&b| b == 0));
    }

    #[test]
    fn sony_pads_are_known_by_vendor_and_product() {
        assert_eq!(Sony::of(0x054C, 0x0CE6), Some(Sony::DualSense));
        assert_eq!(Sony::of(0x054C, 0x0DF2), Some(Sony::DualSense));
        assert_eq!(Sony::of(0x054C, 0x05C4), Some(Sony::DualShock4));
        assert_eq!(Sony::of(0x054C, 0x09CC), Some(Sony::DualShock4));
        assert_eq!(Sony::of(0x054C, 0x0BA0), Some(Sony::DualShock4));
        assert_eq!(Sony::of(0x045E, 0x0B12), None);
    }

    #[test]
    fn xinput_paths_are_skipped_while_hid_paths_stay() {
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        assert!(is_xinput_path(&wide(
            r"\\?\hid#vid_045e&pid_028e&ig_00#7&1234"
        )));
        assert!(!is_xinput_path(&wide(r"\\?\hid#vid_054c&pid_0ce6#7&1234")));
    }

    #[test]
    fn slots_preserve_hid_assignments_evict_same_poll_and_honor_sony_modes() {
        let sony_pad = PadState {
            buttons: A,
            ..Default::default()
        };
        let generic_pad = PadState {
            buttons: B,
            ..Default::default()
        };
        let xbox_pad = PadState {
            buttons: X,
            ..Default::default()
        };
        let mut assigned = [None; super::super::PADS];

        // Both pads connect into slots 0 and 1.
        assert_eq!(
            slots(SonyMode::Both, [None; 4], &mut assigned, || vec![
                (10, sony_pad, true),
                (11, generic_pad, false),
            ]),
            [Some(sony_pad), Some(generic_pad), None, None]
        );
        assert_eq!(assigned, [Some(10), Some(11), None, None]);

        // XInput takes slot 1: generic pad 11 moves to slot 2 in the SAME poll
        // without disconnecting for a frame; Sony pad 10 stays in slot 0.
        assert_eq!(
            slots(
                SonyMode::Both,
                [None, Some(xbox_pad), None, None],
                &mut assigned,
                || vec![(10, sony_pad, true), (11, generic_pad, false)],
            ),
            [Some(sony_pad), Some(xbox_pad), Some(generic_pad), None]
        );
        assert_eq!(assigned, [Some(10), None, Some(11), None]);

        // Even if a HID pad sits in slot 3 and XInput claims slot 3, it moves
        // to slot 0 immediately in the same poll.
        let mut high_slot = [None, None, None, Some(11)];
        assert_eq!(
            slots(
                SonyMode::Both,
                [None, None, None, Some(xbox_pad)],
                &mut high_slot,
                || vec![(11, generic_pad, false)],
            ),
            [Some(generic_pad), None, None, Some(xbox_pad)]
        );
        assert_eq!(high_slot, [Some(11), None, None, None]);

        // VICTORY_DUALSENSE=0 disables Sony HID pads while keeping generic HID pads.
        let mut assigned = [None; 4];
        assert_eq!(
            slots(
                SonyMode::Off,
                [Some(xbox_pad), None, None, None],
                &mut assigned,
                || vec![(10, sony_pad, true), (11, generic_pad, false)],
            ),
            [Some(xbox_pad), Some(generic_pad), None, None]
        );

        // VICTORY_DUALSENSE=auto suppresses Sony HID when XInput is present,
        // while keeping generic HID pads; when XInput is empty, Sony HID works.
        let mut assigned = [None; 4];
        assert_eq!(
            slots(
                SonyMode::Auto,
                [Some(xbox_pad), None, None, None],
                &mut assigned,
                || vec![(10, sony_pad, true), (11, generic_pad, false)],
            ),
            [Some(xbox_pad), Some(generic_pad), None, None]
        );
        assert_eq!(
            slots(SonyMode::Auto, [None; 4], &mut assigned, || vec![
                (10, sony_pad, true),
                (11, generic_pad, false),
            ]),
            [Some(sony_pad), Some(generic_pad), None, None]
        );
    }

    #[test]
    fn a_generic_pad_maps_by_the_directinput_layout() {
        // Sticks on X/Y and Z/Rz; button 2 (south), 10 (start), hat left.
        let g = Generic {
            axes: [Some(-1.0), Some(1.0), Some(0.5), None, None, Some(-0.5)],
            hat: Some(6),
            buttons: vec![2, 10, 7],
        };
        let pad = generic(&g, &ButtonMap::DIRECTINPUT);
        assert_eq!(pad.buttons, A | MENU | LEFT);
        assert_eq!((pad.left_x, pad.left_y), (-1.0, -1.0));
        assert_eq!((pad.right_x, pad.right_y), (0.5, 0.5));
        assert_eq!((pad.left_trigger, pad.right_trigger), (1.0, 0.0));
    }

    #[test]
    fn a_generic_pad_with_six_axes_has_analogue_triggers() {
        // Z/Rz the right stick, Rx/Ry the triggers (-1 released).
        let g = Generic {
            axes: [
                Some(0.0),
                Some(0.0),
                Some(0.0),
                Some(1.0),
                Some(-1.0),
                Some(0.0),
            ],
            hat: None,
            buttons: vec![],
        };
        let pad = generic(&g, &ButtonMap::DIRECTINPUT);
        assert_eq!((pad.left_trigger, pad.right_trigger), (1.0, 0.0));
        assert_eq!(pad.buttons, 0);
        // Without Z, Rx/Ry are the right stick.
        let g = Generic {
            axes: [None, None, None, Some(1.0), Some(-1.0), None],
            ..g
        };
        let pad = generic(&g, &ButtonMap::DIRECTINPUT);
        assert_eq!((pad.right_x, pad.right_y), (1.0, 1.0));
        assert_eq!((pad.left_trigger, pad.right_trigger), (0.0, 0.0));
    }

    #[test]
    fn the_button_map_can_be_named() {
        assert_eq!(
            ButtonMap::parse(Some("1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12")),
            ButtonMap([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12])
        );
        assert_eq!(ButtonMap::parse(Some("1,2,3")), ButtonMap::DIRECTINPUT);
        assert_eq!(ButtonMap::parse(Some("a,b")), ButtonMap::DIRECTINPUT);
        assert_eq!(ButtonMap::parse(None), ButtonMap::DIRECTINPUT);
    }

    #[test]
    fn rumble_gain_defaults_to_unity_and_clamps_explicit_values() {
        assert_eq!(parse_rumble_gain(None), 1.0);
        assert_eq!(parse_rumble_gain(Some("")), 1.0);
        assert_eq!(parse_rumble_gain(Some("2.0")), 2.0);
        assert_eq!(parse_rumble_gain(Some("0.1")), 0.5);
        assert_eq!(parse_rumble_gain(Some("20")), 8.0);
        assert_eq!(scale_motor(32_000, 2.0), 64_000);
        assert_eq!(scale_motor(40_000, 2.0), u16::MAX);
    }

    /// With a pad connected: rumbles each HID pad for a second, then prints
    /// every change of state for `VICTORY_PAD_SECONDS` (default 20).
    #[cfg(windows)]
    #[test]
    #[ignore = "needs a pad: cargo test -p victory-hle connected_hid_pads -- --ignored --nocapture"]
    fn connected_hid_pads() {
        use std::time::{Duration, Instant};
        let pads = Pads::default();
        let found = Instant::now();
        while pads.connected().is_empty() && found.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(100));
        }
        let ids: Vec<u64> = pads.connected().iter().map(|&(id, _, _)| id).collect();
        eprintln!("HID pads: {ids:?}");
        for &id in &ids {
            pads.rumble(id, 0xFFFF, 0x8000);
        }
        std::thread::sleep(Duration::from_secs(1));
        for &id in &ids {
            pads.rumble(id, 0, 0);
        }
        let seconds = std::env::var("VICTORY_PAD_SECONDS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(20);
        let end = Instant::now() + Duration::from_secs(seconds);
        let mut last = Vec::new();
        while Instant::now() < end {
            let now = pads.connected();
            if now != last {
                for (id, pad, is_sony) in &now {
                    eprintln!(
                        "pad {id} (sony={is_sony}): buttons {:#06x} lt {:.2} rt {:.2} left ({:.2}, {:.2}) right ({:.2}, {:.2})",
                        pad.buttons,
                        pad.left_trigger,
                        pad.right_trigger,
                        pad.left_x,
                        pad.left_y,
                        pad.right_x,
                        pad.right_y
                    );
                }
                last = now;
            }
            std::thread::sleep(Duration::from_millis(8));
        }
    }

    #[test]
    fn values_normalise_over_their_range() {
        assert_eq!(normalise(0, 0, 255), -1.0);
        assert_eq!(normalise(255, 0, 255), 1.0);
        assert!(normalise(0, -32768, 32767).abs() < 0.001);
        assert_eq!(normalise(5, 5, 5), 0.0);
    }
}
