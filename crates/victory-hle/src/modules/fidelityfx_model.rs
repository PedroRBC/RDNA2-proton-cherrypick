//! FSR 4's networks in the PC upscaler, and which one runs on this card.
//!
//! The FidelityFX 4.1.2 upscaler (SDK 2.4, the DLL `setup.sh fsr4` fetches and
//! OptiScaler 0.9.5 ships) carries one FSR 4 provider per network: FP8 (RDNA 4),
//! INT8 (RDNA 3), INT8 for Navi 2x and INT8 Lite. When a context is created it
//! asks each, in that order, whether it supports the device (slot 2 of the
//! provider's virtual table) and runs the first that says yes.
//!
//! `VICTORY_FSR4_MODEL=fp8|int8|navi2|lite` makes the named provider the only
//! one that says yes; the INT8 ones regardless of the SDK's own answer, which
//! keeps them to the generation they were tuned for (every card with packed
//! 8-bit dot products runs them). `sdk` keeps the SDK's answers and only logs
//! them. Unset (or `0`), nothing is patched. The same check OptiScaler's
//! `Fsr4ForceEnableInt8` overrides (github.com/optiscaler/OptiScaler,
//! `fsr4/FSR4Models.cpp`), here without OptiScaler's hooks on D3D12 and DXGI.

use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Model {
    Fp8,
    Int8,
    Navi2,
    Lite,
}

/// In the order the SDK asks them: model, switch value, class.
const MODELS: [(Model, &str, &str); 4] = [
    (Model::Fp8, "fp8", "ffxProvider_FSR4"),
    (Model::Int8, "int8", "ffxProvider_FSR4_Int8"),
    (Model::Navi2, "navi2", "ffxProvider_FSR4_Int8_Navi2"),
    (Model::Lite, "lite", "ffxProvider_FSR4Lite_Int8"),
];

/// `IsSupported` of the SDK 2.x providers.
const IS_SUPPORTED: usize = 2;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Wanted {
    Sdk,
    Only(Model),
}

fn parse(value: &str) -> Result<Option<Wanted>, String> {
    let value = value.trim().to_ascii_lowercase();
    if value.is_empty() || value == "0" {
        return Ok(None);
    }
    if value == "sdk" {
        return Ok(Some(Wanted::Sdk));
    }
    MODELS
        .iter()
        .find(|(_, name, _)| *name == value)
        .map(|&(model, ..)| Some(Wanted::Only(model)))
        .ok_or_else(|| format!("VICTORY_FSR4_MODEL={value}: expected fp8, int8, navi2, lite or sdk"))
}

/// The answer the SDK gets: the named model alone; FP8 only where the card can run it.
fn answer(wanted: Wanted, model: Model, sdk: bool) -> bool {
    match wanted {
        Wanted::Sdk => sdk,
        Wanted::Only(m) => model == m && (sdk || m != Model::Fp8),
    }
}

type IsSupported = unsafe extern "C" fn(*mut c_void, *mut c_void) -> bool;

struct Patched {
    vtable: usize,
    model: Model,
    original: IsSupported,
}

struct State {
    wanted: Wanted,
    patched: Vec<Patched>,
    /// Per model in `MODELS` order: the SDK's answer and ours, last asked with a device.
    answers: Mutex<[Option<(bool, bool)>; 4]>,
}

static STATE: OnceLock<State> = OnceLock::new();

unsafe extern "C" fn is_supported(provider: *mut c_void, device: *mut c_void) -> bool {
    let Some(state) = STATE.get() else { return false };
    if provider.is_null() {
        return false;
    }
    // SAFETY: the SDK calls this on one of its providers, which starts with its table.
    let vtable = unsafe { *provider.cast::<usize>() };
    let Some(p) = state.patched.iter().find(|p| p.vtable == vtable) else {
        return false;
    };
    // SAFETY: the provider's own check, on its own arguments.
    let sdk = unsafe { (p.original)(provider, device) };
    let ours = answer(state.wanted, p.model, sdk);
    if !device.is_null() {
        let index = MODELS.iter().position(|m| m.0 == p.model).unwrap_or(0);
        let mut answers = state.answers.lock().unwrap_or_else(|e| e.into_inner());
        if answers[index] != Some((sdk, ours)) {
            answers[index] = Some((sdk, ours));
            tracing::info!(model = MODELS[index].1, sdk, answer = ours, "FSR 4: provider support check");
        }
    }
    ours
}

/// The network the SDK runs now: the first, in its order, that last said yes.
/// Known only with `VICTORY_FSR4_MODEL` set (`sdk` to just watch).
pub(super) fn active() -> Option<Model> {
    let state = STATE.get()?;
    let answers = state.answers.lock().unwrap_or_else(|e| e.into_inner());
    MODELS
        .iter()
        .zip(answers.iter())
        .find(|(_, a)| a.is_some_and(|(_, ours)| ours))
        .map(|(m, _)| m.0)
}

/// Finds the FSR 4 providers in the loaded upscaler and, with
/// `VICTORY_FSR4_MODEL`, takes over their support checks. Before the first
/// version query or context.
pub(super) fn install(module: *const u8) {
    let wanted = match parse(&std::env::var("VICTORY_FSR4_MODEL").unwrap_or_default()) {
        Ok(w) => w,
        Err(why) => {
            tracing::warn!("{why}; the SDK picks");
            None
        }
    };
    // SAFETY: a module the loader mapped, with its headers.
    let image = unsafe { Image::loaded(module) };
    let found: Vec<(Model, *mut usize)> = MODELS
        .iter()
        .filter_map(|&(model, _, class)| image.vtable(class).map(|v| (model, v)))
        .collect();
    tracing::info!(
        models = ?found.iter().map(|f| f.0).collect::<Vec<_>>(),
        switch = ?wanted,
        "FSR 4: networks in the upscaler"
    );
    let Some(wanted) = wanted else { return };
    // One provider has no choice to make, and older DLLs lay their tables out differently.
    if found.len() < 2 {
        tracing::warn!("FSR 4: VICTORY_FSR4_MODEL needs an upscaler with several networks (FidelityFX 4.1.2); off");
        return;
    }
    if let Wanted::Only(m) = wanted
        && !found.iter().any(|f| f.0 == m)
    {
        tracing::warn!(model = ?m, "FSR 4: this upscaler has no such network; off");
        return;
    }
    let patched = found
        .iter()
        .map(|&(model, vtable)| Patched {
            vtable: vtable as usize,
            model,
            // SAFETY: slot 2 of a provider table is its support check.
            original: unsafe { std::mem::transmute::<usize, IsSupported>(*vtable.add(IS_SUPPORTED)) },
        })
        .collect();
    if STATE
        .set(State {
            wanted,
            patched,
            answers: Mutex::new([None; 4]),
        })
        .is_err()
    {
        return;
    }
    for (model, vtable) in found {
        // SAFETY: the table's slot, in the module's read-only data.
        if !unsafe { write_protected(vtable.add(IS_SUPPORTED), is_supported as IsSupported as usize) } {
            tracing::warn!(?model, "FSR 4: could not take over this network's support check");
        }
    }
}

/// Writes one pointer into read-only memory.
unsafe fn write_protected(slot: *mut usize, value: usize) -> bool {
    use windows_sys::Win32::System::Memory::{PAGE_PROTECTION_FLAGS, PAGE_READWRITE, VirtualProtect};
    let mut old: PAGE_PROTECTION_FLAGS = 0;
    // SAFETY: one pointer-sized slot of a mapped module.
    unsafe {
        if VirtualProtect(slot.cast(), size_of::<usize>(), PAGE_READWRITE, &mut old) == 0 {
            return false;
        }
        slot.write(value);
        VirtualProtect(slot.cast(), size_of::<usize>(), old, &mut old);
    }
    true
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Code,
    ReadOnly,
    Writable,
}

/// A mapped image: its base and its sections (offset from base, size, kind).
struct Image {
    base: *const u8,
    sections: Vec<(usize, usize, Kind)>,
}

impl Image {
    /// # Safety
    /// `base` is a module mapped by the loader.
    unsafe fn loaded(base: *const u8) -> Self {
        // SAFETY: the PE headers of a mapped module.
        unsafe {
            let read = |at: usize| base.add(at).cast::<u32>().read_unaligned();
            let nt = read(0x3c) as usize;
            let count = base.add(nt + 6).cast::<u16>().read_unaligned() as usize;
            let optional = base.add(nt + 20).cast::<u16>().read_unaligned() as usize;
            let first = nt + 24 + optional;
            let sections = (0..count)
                .map(|i| {
                    let at = first + i * 40;
                    let flags = read(at + 36);
                    let kind = if flags & 0x2000_0000 != 0 {
                        Kind::Code
                    } else if flags & 0x8000_0000 != 0 {
                        Kind::Writable
                    } else {
                        Kind::ReadOnly
                    };
                    (read(at + 12) as usize, read(at + 8) as usize, kind)
                })
                .collect();
            Image { base, sections }
        }
    }

    fn sections(&self, kind: Kind) -> impl Iterator<Item = (usize, &[u8])> {
        self.sections.iter().filter(move |s| s.2 == kind).map(|&(rva, size, _)| {
            // SAFETY: a mapped section of the image.
            (rva, unsafe { std::slice::from_raw_parts(self.base.add(rva), size) })
        })
    }

    /// A class's virtual table through its MSVC x64 run-time type information:
    /// the type descriptor (its decorated name 16 bytes in), the complete object
    /// locator naming it (signature 1, offset 0, type descriptor and itself as
    /// offsets from the base), and the table, which follows a pointer to the locator.
    fn vtable(&self, class: &str) -> Option<*mut usize> {
        let descriptor = [".?AV", ".?AU"].iter().find_map(|prefix| {
            let needle = format!("{prefix}{class}@@\0");
            self.sections(Kind::Writable).find_map(|(rva, data)| {
                data.windows(needle.len())
                    .position(|w| w == needle.as_bytes())
                    .map(|at| (rva + at - 16) as u32)
            })
        })?;
        let locator = self.sections(Kind::ReadOnly).find_map(|(rva, data)| {
            (0..data.len().saturating_sub(23)).step_by(4).find_map(|at| {
                let word = |i: usize| u32::from_le_bytes(data[at + i..at + i + 4].try_into().unwrap());
                let me = (rva + at) as u32;
                (word(0) == 1 && word(4) == 0 && word(12) == descriptor && word(20) == me).then_some(me)
            })
        })?;
        let pointer = self.base as usize + locator as usize;
        self.sections(Kind::ReadOnly).find_map(|(rva, data)| {
            data.chunks_exact(8)
                .take(data.len() / 8 - 1)
                .position(|q| usize::from_le_bytes(q.try_into().unwrap()) == pointer)
                // SAFETY: the table starts at the next slot, inside the section.
                .map(|i| unsafe { self.base.add(rva + (i + 1) * 8) }.cast_mut().cast::<usize>())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_names_one_network_or_the_sdk() {
        assert_eq!(parse(""), Ok(None));
        assert_eq!(parse("0"), Ok(None));
        assert_eq!(parse("sdk"), Ok(Some(Wanted::Sdk)));
        assert_eq!(parse(" Navi2 "), Ok(Some(Wanted::Only(Model::Navi2))));
        assert_eq!(parse("lite"), Ok(Some(Wanted::Only(Model::Lite))));
        assert!(parse("int4").is_err());
    }

    #[test]
    fn only_the_named_network_says_yes() {
        let navi2 = Wanted::Only(Model::Navi2);
        assert!(answer(navi2, Model::Navi2, false));
        assert!(!answer(navi2, Model::Int8, true));
        assert!(!answer(navi2, Model::Fp8, true));
        // FP8 needs the card's own yes: it has no fallback math.
        assert!(!answer(Wanted::Only(Model::Fp8), Model::Fp8, false));
        assert!(answer(Wanted::Only(Model::Fp8), Model::Fp8, true));
        assert!(answer(Wanted::Sdk, Model::Int8, true));
        assert!(!answer(Wanted::Sdk, Model::Lite, false));
    }

    /// A made-up image: a writable section with two type descriptors, a
    /// read-only one with their locators and tables.
    #[test]
    fn finds_a_table_through_type_information() {
        let mut bytes = vec![0u8; 0x3000];
        let base = bytes.as_ptr() as usize;
        let mut put = |at: usize, value: &[u8]| bytes[at..at + value.len()].copy_from_slice(value);
        // Writable at 0x1000: ffxProvider_FSR4_Int8 first, so a plain search for
        // ffxProvider_FSR4 would stop on the wrong one without the terminator.
        put(0x1010, b".?AVffxProvider_FSR4_Int8@@\0");
        put(0x1110, b".?AVffxProvider_FSR4@@\0");
        // Read-only at 0x2000: locators at 0x2000 and 0x2040, tables at 0x2108 and 0x2208.
        for (locator, descriptor, table) in [(0x2000u32, 0x1000u32, 0x2100usize), (0x2040, 0x1100, 0x2200)] {
            let words = [1u32, 0, 0, descriptor, 0, locator];
            let raw: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
            put(locator as usize, &raw);
            put(table, &(base + locator as usize).to_le_bytes());
        }
        let image = Image {
            base: bytes.as_ptr(),
            sections: vec![(0x1000, 0x1000, Kind::Writable), (0x2000, 0x1000, Kind::ReadOnly)],
        };
        assert_eq!(image.vtable("ffxProvider_FSR4").map(|v| v as usize), Some(base + 0x2208));
        assert_eq!(image.vtable("ffxProvider_FSR4_Int8").map(|v| v as usize), Some(base + 0x2108));
        assert_eq!(image.vtable("ffxProvider_FSR4Lite_Int8"), None);
    }
}
