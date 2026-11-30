use super::*;
use std::sync::RwLock;
use std::sync::atomic::AtomicBool;

const BOUND: u64 = 1;
const REAL: u64 = 1 << 1;
const BUSY: u64 = 1 << 2;
const HELD: u64 = 1 << 3;
const EAGER: u64 = 1 << 4;
const SEEN: u64 = 1 << 5;
const KEPT: u64 = 1 << 6;
const ZAPPED: u64 = 1 << 7;
const POOL: u32 = 8;
const POOLS: usize = 1 << 16;
const INDEX: u32 = 24;

static TABLE: [AtomicU64; PAGES] = [const { AtomicU64::new(0) }; PAGES];
static CELLS: [AtomicU64; SPACE.1 / CELL / 64] = [const { AtomicU64::new(0) }; SPACE.1 / CELL / 64];
static WINDOWS: [AtomicUsize; POOLS] = [const { AtomicUsize::new(0) }; POOLS];
static SIZES: [AtomicU64; POOLS] = [const { AtomicU64::new(0) }; POOLS];
static WARMED: [AtomicU64; POOLS] = [const { AtomicU64::new(0) }; POOLS];
static WARMING: RwLock<()> = RwLock::new(());
static MOVING: RwLock<()> = RwLock::new(());
static ACTIVE: AtomicBool = AtomicBool::new(false);
static WANT: [AtomicU64; PAGES / 64] = [const { AtomicU64::new(0) }; PAGES / 64];
static ONWARD: [AtomicU64; PAGES / 64] = [const { AtomicU64::new(0) }; PAGES / 64];

const BINDS: usize = 0;
const UNBINDS: usize = 1;
const BY_TITLE: usize = 2;
const BY_US: usize = 3;
const FOR_KERNEL: usize = 4;
const READ: usize = 5;
const WRITTEN: usize = 6;
const REFUSED: usize = 7;
const NOW_BOUND: usize = 8;
const NOW_REAL: usize = 9;
const NOT_MADE: usize = 10;
const WARM: usize = 11;
const AHEAD: usize = 12;
const NOW_SEEN: usize = 13;
const SEEN_AT_ONCE: usize = 14;
const NOT_SEEN: usize = 15;
const SEEN_LATER: usize = 16;
const NOT_REVEALED: usize = 17;
const RETIRED: usize = 18;
static COUNTS: [AtomicU64; 19] = [const { AtomicU64::new(0) }; 19];

const SITES: usize = 64;
static SITE: [AtomicUsize; SITES] = [const { AtomicUsize::new(0) }; SITES];
static SITE_HITS: [AtomicU64; SITES] = [const { AtomicU64::new(0) }; SITES];

fn count(what: usize, n: u64) {
    COUNTS[what].fetch_add(n, Ordering::Relaxed);
}

fn uncount(what: usize) {
    COUNTS[what].fetch_sub(1, Ordering::Relaxed);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Plain,
    Hole,
    Pending,
    Real,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Piece {
    Plain,
    Through(usize),
    Hole,
}

pub(super) fn probe(um: &Um) -> bool {
    const MARK: u64 = 0x6c61_7a79_7061_6765;
    if !crate::safecopy::on() {
        tracing::info!("lazy pages: off, copies of title memory go through the kernel");
        return false;
    }
    let at = unsafe {
        mem::VirtualAlloc(
            std::ptr::null(),
            K64,
            mem::MEM_RESERVE | mem::MEM_COMMIT,
            mem::PAGE_READWRITE,
        )
    };
    if at.is_null() {
        return false;
    }
    unsafe { at.cast::<u64>().write_volatile(MARK) };
    let mut seen = 0u64;
    let kept = um.show_card(um.anchor, K64, at as usize)
        && unsafe { crate::safecopy::copy((&raw mut seen).cast(), at.cast(), 8) }
        && seen == MARK;
    um.hide(at as usize, K64);
    unsafe { mem::VirtualFree(at, 0, mem::MEM_RELEASE) };
    if kept {
        tracing::info!(
            "lazy pages: a mapping of the title's is a line in a table; its address is mapped when the title touches it"
        );
    } else {
        tracing::warn!(
            "lazy pages: off, the driver maps title addresses for the processor whatever it is asked"
        );
    }
    kept
}

pub(super) fn probe_card(um: &Um) -> bool {
    const MARK: u64 = 0x6c61_7a79_6361_7264;
    let at = unsafe {
        mem::VirtualAlloc(
            std::ptr::null(),
            K64,
            mem::MEM_RESERVE | mem::MEM_COMMIT,
            mem::PAGE_READWRITE,
        )
    };
    if at.is_null() {
        return false;
    }
    unsafe { at.cast::<u64>().write_volatile(MARK) };
    let mut seen = 0u64;
    let kept = um.show_as((um.anchor, 0), 0, K64, at as usize, HIDDEN)
        && unsafe { crate::safecopy::copy((&raw mut seen).cast(), at.cast(), 8) }
        && seen == MARK
        && um.reveal(at as usize, K64);
    um.hide(at as usize, K64);
    unsafe { mem::VirtualFree(at, 0, mem::MEM_RELEASE) };
    if kept {
        tracing::info!(
            "lazy pages: the card is shown a mapping of the title's when something it runs reads the memory by address"
        );
    } else {
        tracing::warn!("lazy pages: the driver shows the card every mapping at once; as before");
    }
    kept
}

/// `HIDDEN` for a page the card has not been shown yet, or 0 when the card's
/// own node test is asked for (`VICTORY_BVH_HARDWARE=1`): that test reads
/// title memory at the card's addresses, past the directory and faults that
/// reveal a hidden page, so it would read zeros there.
fn hidden() -> u32 {
    static NODE_TEST: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let on = *NODE_TEST
        .get_or_init(|| std::env::var_os("VICTORY_BVH_HARDWARE").is_some_and(|v| v == "1"));
    if on { 0 } else { HIDDEN }
}

fn wanted(page: usize) -> bool {
    WANT[page / 64].load(Ordering::Acquire) & 1 << (page % 64) != 0
}

fn reveal(page: usize) {
    let seen = TABLE[page].load(Ordering::Acquire);
    if seen & BUSY == 0 && seen & (BOUND | EAGER | SEEN) != BOUND {
        return;
    }
    let entry = lock(page);
    if entry & (BOUND | EAGER | SEEN) != BOUND {
        unlock(page, entry);
        return;
    }
    let shown = get().is_some_and(|um| um.reveal(page << 16, K64));
    unlock(page, if shown { entry | SEEN } else { entry });
    if shown {
        count(SEEN_LATER, 1);
        count(NOW_SEEN, 1);
    } else if COUNTS[NOT_REVEALED].fetch_add(1, Ordering::Relaxed) < 8 {
        tracing::warn!(
            at = format_args!("{:#x}", page << 16),
            "lazy pages: a page the card is to read could not be shown to it"
        );
    }
}

pub(crate) fn want(at: usize, len: usize) {
    if len == 0 || at >= SPACE.1 {
        return;
    }
    let (first, last) = (at >> 16, (at.saturating_add(len).min(SPACE.1) - 1) >> 16);
    for word in first / 64..=last / 64 {
        let low = if word == first / 64 { first % 64 } else { 0 };
        let high = if word == last / 64 { last % 64 } else { 63 };
        let mask = (u64::MAX << low) & (u64::MAX >> (63 - high));
        if WANT[word].load(Ordering::Relaxed) & mask == mask {
            continue;
        }
        let mut new = mask & !WANT[word].fetch_or(mask, Ordering::AcqRel);
        while new != 0 {
            reveal(word * 64 + new.trailing_zeros() as usize);
            new &= new - 1;
        }
    }
}

pub(crate) fn want_onward(at: usize) {
    if at >= SPACE.1 {
        return;
    }
    let (word, bit) = ((at >> 16) / 64, 1u64 << ((at >> 16) % 64));
    if ONWARD[word].load(Ordering::Relaxed) & bit != 0 {
        return;
    }
    let end = (super::reach(at as u64) as usize).min(at.saturating_add(1 << 30));
    want(at, end.saturating_sub(at).max(CELL - at % CELL));
    ONWARD[word].fetch_or(bit, Ordering::Release);
}

fn marked(at: usize) -> bool {
    let cell = at / CELL;
    CELLS[cell / 64].load(Ordering::Relaxed) & 1 << (cell % 64) != 0
}

fn mark(at: usize, len: usize) {
    for cell in at / CELL..(at + len).div_ceil(CELL) {
        let bit = 1 << (cell % 64);
        if CELLS[cell / 64].load(Ordering::Relaxed) & bit == 0 {
            CELLS[cell / 64].fetch_or(bit, Ordering::Release);
        }
    }
    ACTIVE.store(true, Ordering::Release);
}

fn lock(page: usize) -> u64 {
    let mut spins = 0u32;
    loop {
        let entry = TABLE[page].fetch_or(BUSY, Ordering::AcqRel);
        if entry & BUSY == 0 {
            return entry;
        }
        spins += 1;
        if spins < 64 {
            std::hint::spin_loop();
        } else {
            std::thread::yield_now();
        }
    }
}

fn unlock(page: usize, entry: u64) {
    TABLE[page].store(entry & !BUSY, Ordering::Release);
}

fn kind(entry: u64) -> Kind {
    if entry & EAGER != 0 {
        Kind::Plain
    } else if entry & BOUND != 0 {
        if entry & REAL != 0 {
            Kind::Real
        } else {
            Kind::Pending
        }
    } else if entry & HELD != 0 {
        Kind::Hole
    } else {
        Kind::Plain
    }
}

fn through(entry: u64, at: usize) -> Option<usize> {
    if entry & (BOUND | EAGER) != BOUND {
        return None;
    }
    let window = WINDOWS[(entry >> POOL) as usize & (POOLS - 1)].load(Ordering::Acquire);
    (window != 0).then(|| window + (entry >> INDEX) as usize * K64 + (at & (K64 - 1)))
}

fn entry(at: usize) -> u64 {
    if at >= SPACE.1 || !ACTIVE.load(Ordering::Relaxed) {
        return 0;
    }
    TABLE[at >> 16].load(Ordering::Acquire)
}

pub fn state(at: usize) -> Kind {
    kind(entry(at))
}

pub(crate) fn pending(at: usize) -> bool {
    state(at) == Kind::Pending
}

pub(crate) fn touches(at: usize, len: usize) -> bool {
    if !ACTIVE.load(Ordering::Relaxed) || at >= SPACE.1 || len == 0 {
        return false;
    }
    let end = at.saturating_add(len).min(SPACE.1);
    (at / CELL..end.div_ceil(CELL))
        .any(|cell| CELLS[cell / 64].load(Ordering::Relaxed) & 1 << (cell % 64) != 0)
}

pub(crate) fn run(at: usize, most: usize) -> (Piece, usize) {
    if most == 0 || at >= SPACE.1 || !ACTIVE.load(Ordering::Relaxed) {
        return (Piece::Plain, most);
    }
    let last = at.saturating_add(most).min(SPACE.1);
    if !marked(at) {
        let mut end = (at / CELL + 1) * CELL;
        while end < last && !marked(end) {
            end += CELL;
        }
        return (
            Piece::Plain,
            if end >= SPACE.1 {
                most
            } else {
                most.min(end - at)
            },
        );
    }
    let first = TABLE[at >> 16].load(Ordering::Acquire);
    let mut end = (at | (K64 - 1)) + 1;
    let next = |end: usize| TABLE[end >> 16].load(Ordering::Acquire);
    let piece = match (kind(first), through(first, at)) {
        (Kind::Pending | Kind::Real, Some(window)) => {
            while end < last && through(next(end), end) == Some(window + (end - at)) {
                end += K64;
            }
            Piece::Through(window)
        }
        (Kind::Hole, _) => {
            while end < last && kind(next(end)) == Kind::Hole {
                end += K64;
            }
            Piece::Hole
        }
        _ => {
            while end < last && marked(end) && {
                let e = next(end);
                kind(e) != Kind::Hole && through(e, end).is_none()
            } {
                end += K64;
            }
            Piece::Plain
        }
    };
    (piece, most.min(end - at))
}

pub fn linear(at: usize, len: usize) -> Option<usize> {
    match run(at, len) {
        (Piece::Through(window), n) if n == len && len != 0 => Some(window),
        _ => None,
    }
}

pub(crate) fn there(at: usize, len: usize) -> Option<bool> {
    if !touches(at, len) {
        return None;
    }
    let mut done = 0;
    while done < len {
        match run(at + done, len - done) {
            (Piece::Through(_), n) => done += n,
            (Piece::Hole, _) => return Some(false),
            (Piece::Plain, _) => return None,
        }
    }
    Some(true)
}

pub(crate) fn contiguous(at: usize, most: usize) -> usize {
    match run(at, most) {
        (Piece::Through(_), n) => n,
        _ => 0,
    }
}

pub(crate) fn touched_ahead(pages: u64) {
    count(AHEAD, pages);
}

pub fn bound(at: usize, len: usize) -> bool {
    there(at, len) == Some(true)
}

pub fn bound_run(at: usize, most: usize) -> usize {
    match run(at, most) {
        (Piece::Through(_), n) => {
            let mut done = n;
            while done < most {
                match run(at + done, most - done) {
                    (Piece::Through(_), n) => done += n,
                    _ => break,
                }
            }
            done
        }
        _ => 0,
    }
}

pub fn put(at: usize, data: &[u8]) -> bool {
    data.is_empty() || unsafe { crate::safecopy::copy(at as *mut u8, data.as_ptr(), data.len()) }
}

pub(crate) fn read_through(n: usize) {
    count(READ, n as u64);
}

pub(crate) fn wrote_through(n: usize) {
    count(WRITTEN, n as u64);
}

pub(crate) fn refused() {
    count(REFUSED, 1);
}

fn aligned(at: usize, len: usize) -> bool {
    (at | len) & (K64 - 1) == 0 && len != 0 && inside(at, len)
}

pub fn reserved(at: usize, len: usize) {
    if !aligned(at, len) {
        return;
    }
    mark(at, len);
    for page in at >> 16..(at + len) >> 16 {
        TABLE[page].fetch_or(HELD, Ordering::AcqRel);
    }
}

pub(super) fn released(at: usize, len: usize) {
    if !ACTIVE.load(Ordering::Relaxed) || !aligned(at, len) || !touches(at, len) {
        return;
    }
    let mut left = 0u64;
    for page in at >> 16..(at + len) >> 16 {
        if TABLE[page].load(Ordering::Acquire) & BOUND != 0 {
            left += 1;
            unbind(page << 16, K64);
        }
        TABLE[page].fetch_and(BUSY, Ordering::AcqRel);
        WANT[page / 64].fetch_and(!(1 << (page % 64)), Ordering::AcqRel);
        ONWARD[page / 64].fetch_and(!(1 << (page % 64)), Ordering::AcqRel);
    }
    if left != 0 {
        tracing::warn!(
            at = format_args!("{at:#x}"),
            len,
            pages = left,
            "lazy pages: a reservation freed with pages still mapped in it; they were unmapped"
        );
    }
}

pub fn eager(at: usize, len: usize, set: bool) {
    if !ACTIVE.load(Ordering::Relaxed) || len == 0 || !inside(at, len) || !touches(at, len) {
        return;
    }
    for page in at >> 16..(at + len).div_ceil(K64) {
        let entry = TABLE[page].load(Ordering::Acquire);
        if set && entry & HELD != 0 && entry & EAGER == 0 {
            TABLE[page].fetch_or(EAGER, Ordering::AcqRel);
        } else if !set && entry & EAGER != 0 {
            TABLE[page].fetch_and(!EAGER, Ordering::AcqRel);
        }
    }
}

pub fn bind(id: u32, offset: u64, len: usize, at: usize) -> Option<bool> {
    if !aligned(at, len) || offset as usize & (K64 - 1) != 0 || id as usize >= POOLS {
        return None;
    }
    let first = at >> 16;
    let was: Vec<u64> = (first..first + (len >> 16)).map(lock).collect();
    for page in first..first + (len >> 16) {
        split_mark(page, false);
    }
    if was.iter().any(|e| e & EAGER != 0) {
        for (k, &e) in was.iter().enumerate() {
            unlock(first + k, e);
        }
        return None;
    }
    mark(at, len);
    for (k, &e) in was.iter().enumerate() {
        if e & KEPT != 0 {
            unsafe {
                mem::VirtualFree(
                    (at + k * K64) as *mut c_void,
                    K64,
                    mem::MEM_RELEASE | mem::MEM_PRESERVE_PLACEHOLDER,
                )
            };
        }
    }
    let kind = |k: usize| (was[k] & (BOUND | REAL) == BOUND | REAL, wanted(first + k));
    let mut back: Vec<(usize, usize)> = Vec::new();
    let mut ok = true;
    let mut k = 0;
    while k < was.len() {
        let (touched, seen) = kind(k);
        let n = (k..was.len())
            .take_while(|&i| kind(i) == (touched, seen))
            .count();
        let (base, from) = (at + k * K64, offset + (k * K64) as u64);
        let protection = if touched { READ_WRITE } else { 0 } | if seen { 0 } else { hidden() };
        let shown = super::map(id, from, n * K64, base, protection);
        if shown {
            split_bound(id, from, n * K64, base, &was[k..k + n], &mut back);
        }
        if shown {
            count(if seen { SEEN_AT_ONCE } else { NOT_SEEN }, n as u64);
        }
        if !shown {
            super::unalias(base, n * K64);
        }
        for i in 0..n {
            let e = was[k + i];
            let page_at = base + i * K64;
            if touched {
                let mut old = 0;
                unsafe {
                    if shown {
                        mem::VirtualProtect(
                            page_at as *const c_void,
                            K64,
                            mem::PAGE_READWRITE,
                            &mut old,
                        );
                    } else {
                        mem::VirtualFree(
                            page_at as *mut c_void,
                            K64,
                            mem::MEM_RELEASE | mem::MEM_PRESERVE_PLACEHOLDER,
                        );
                    }
                }
            }
            if e & (BOUND | SEEN) == BOUND | SEEN {
                uncount(NOW_SEEN);
            }
            let now = if shown {
                if e & BOUND == 0 {
                    count(NOW_BOUND, 1);
                }
                if seen {
                    count(NOW_SEEN, 1);
                }
                e & (HELD | REAL)
                    | BOUND
                    | if seen { SEEN } else { 0 }
                    | (id as u64) << POOL
                    | ((from >> 16) + i as u64) << INDEX
            } else {
                if e & BOUND != 0 {
                    uncount(NOW_BOUND);
                }
                if touched {
                    uncount(NOW_REAL);
                }
                e & HELD
            };
            unlock(first + k + i, now);
        }
        ok &= shown;
        k += n;
    }
    count(BINDS, was.len() as u64);
    // Pages in VRAM now also shown where the CPU maps them (no fault to come):
    // back to RAM, now that this range's entries are unlocked.
    for (id, index) in back {
        split_demote(id, index, S_BACK_CPU);
    }
    Some(ok)
}

pub fn unbind(at: usize, len: usize) -> Option<bool> {
    if !aligned(at, len) {
        return None;
    }
    let first = at >> 16;
    let was: Vec<u64> = (first..first + (len >> 16)).map(lock).collect();
    if !was.iter().any(|e| e & BOUND != 0) {
        for (k, &e) in was.iter().enumerate() {
            unlock(first + k, e);
        }
        return None;
    }
    let mut ok = super::unalias(at, len);
    for page in first..first + (len >> 16) {
        split_mark(page, false);
    }
    for (k, &e) in was.iter().enumerate() {
        if e & BOUND != 0 {
            uncount(NOW_BOUND);
            count(UNBINDS, 1);
        }
        if e & (BOUND | SEEN) == BOUND | SEEN {
            uncount(NOW_SEEN);
        }
        if e & (BOUND | REAL) == BOUND | REAL {
            uncount(NOW_REAL);
        }
        if e & BOUND != 0 && e & (REAL | KEPT) != 0 {
            ok &= unsafe {
                mem::VirtualFree(
                    (at + k * K64) as *mut c_void,
                    K64,
                    mem::MEM_RELEASE | mem::MEM_PRESERVE_PLACEHOLDER,
                )
            } != 0;
        }
        unlock(first + k, e & (HELD | EAGER));
    }
    Some(ok)
}

fn reserve(base: usize) -> bool {
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let commit = || unsafe {
        mem::VirtualAlloc2(
            GetCurrentProcess(),
            base as *const c_void,
            K64,
            mem::MEM_RESERVE | mem::MEM_COMMIT | mem::MEM_REPLACE_PLACEHOLDER,
            mem::PAGE_NOACCESS,
            std::ptr::null_mut(),
            0,
        ) as usize
            == base
    };
    commit() || {
        unsafe {
            mem::VirtualFree(
                base as *mut c_void,
                K64,
                mem::MEM_RELEASE | mem::MEM_PRESERVE_PLACEHOLDER,
            )
        };
        commit()
    }
}

fn make(entry: u64, base: usize) -> bool {
    let Some(um) = get() else {
        return false;
    };
    let id = (entry >> POOL) as usize & (POOLS - 1);
    let memory = um
        .state()
        .pools
        .get(id)
        .and_then(|pool| pool.as_ref())
        .map(|pool| (pool.memory, if pool.paged { pool.window } else { 0 }));
    let Some(memory) = memory else {
        return false;
    };
    if !reserve(base) {
        return false;
    }
    let protection = READ_WRITE | if entry & SEEN == 0 { hidden() } else { 0 };
    if !um.show_as(memory, (entry >> INDEX) * K64 as u64, K64, base, protection) {
        unsafe {
            mem::VirtualFree(
                base as *mut c_void,
                K64,
                mem::MEM_RELEASE | mem::MEM_PRESERVE_PLACEHOLDER,
            )
        };
        return false;
    }
    let mut old = 0;
    unsafe { mem::VirtualProtect(base as *const c_void, K64, mem::PAGE_READWRITE, &mut old) };
    true
}

pub(super) fn moving() -> std::sync::RwLockWriteGuard<'static, ()> {
    MOVING.write().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn materialize(at: usize) -> bool {
    if at >= SPACE.1 || !ACTIVE.load(Ordering::Relaxed) {
        return false;
    }
    let page = at >> 16;
    let mut still = None;
    let (entry, kept) = loop {
        let entry = lock(page);
        if entry & (BOUND | EAGER) != BOUND {
            unlock(page, entry);
            return false;
        }
        if entry & REAL != 0 {
            unlock(page, entry);
            return true;
        }
        let kept = entry & KEPT != 0;
        if (kept && entry & ZAPPED == 0) || still.is_some() {
            break (entry, kept);
        }
        unlock(page, entry);
        still = Some(MOVING.read().unwrap_or_else(|e| e.into_inner()));
    };
    let made = if kept {
        let mut old = 0;
        unsafe {
            mem::VirtualProtect((page << 16) as *const c_void, K64, mem::PAGE_READWRITE, &mut old)
                != 0
        }
    } else {
        make(entry, page << 16)
    };
    if made && still.is_some() {
        unsafe { ((page << 16) as *const u8).read_volatile() };
    }
    unlock(
        page,
        if made {
            (entry | REAL) & !(KEPT | ZAPPED)
        } else {
            entry
        },
    );
    if made {
        split_back(page << 16, entry);
        count(NOW_REAL, 1);
        super::residency::touched(at);
    } else if COUNTS[NOT_MADE].fetch_add(1, Ordering::Relaxed) < 8 {
        tracing::warn!(
            at = format_args!("{at:#x}"),
            error = %std::io::Error::last_os_error(),
            "lazy pages: a page the title touched could not be mapped at its address"
        );
    }
    made
}

pub(crate) fn retire(at: usize) -> bool {
    if at >= SPACE.1 || !ACTIVE.load(Ordering::Relaxed) {
        return false;
    }
    let page = at >> 16;
    let entry = lock(page);
    if entry & (BOUND | REAL | EAGER) != BOUND | REAL {
        unlock(page, entry);
        return false;
    }
    TABLE[page].store((entry & !REAL) | KEPT | BUSY, Ordering::Release);
    let mut old = 0;
    let kept = unsafe {
        mem::VirtualProtect((page << 16) as *const c_void, K64, mem::PAGE_NOACCESS, &mut old)
    } != 0;
    unlock(page, if kept { (entry & !REAL) | KEPT } else { entry });
    if kept {
        uncount(NOW_REAL);
        count(RETIRED, 1);
    }
    kept
}

pub(super) fn moves(at: usize) {
    if at >= SPACE.1 {
        return;
    }
    let page = at >> 16;
    let entry = lock(page);
    unlock(
        page,
        if entry & (BOUND | KEPT) == BOUND | KEPT {
            entry | ZAPPED
        } else {
            entry
        },
    );
}

pub(crate) fn each_pending(at: usize, len: usize, mut f: impl FnMut(usize)) {
    if !ACTIVE.load(Ordering::Relaxed) || at >= SPACE.1 || len == 0 {
        return;
    }
    let end = at.saturating_add(len).min(SPACE.1);
    let mut page = at & !(K64 - 1);
    while page < end {
        if !marked(page) {
            page = (page / CELL + 1) * CELL;
            continue;
        }
        if kind(TABLE[page >> 16].load(Ordering::Acquire)) == Kind::Pending {
            f(page);
        }
        page += K64;
    }
}

pub(crate) fn for_kernel(n: u64) {
    count(FOR_KERNEL, n);
}

fn image() -> (usize, usize) {
    static RANGE: OnceLock<(usize, usize)> = OnceLock::new();
    *RANGE.get_or_init(|| {
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        let base = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        if base == 0 {
            return (0, 0);
        }
        let size = unsafe {
            let header = base + ((base + 0x3c) as *const u32).read_unaligned() as usize;
            ((header + 0x50) as *const u32).read_unaligned() as usize
        };
        (base, base + size)
    })
}

pub(crate) fn touched(rip: usize) {
    let (base, end) = image();
    let ours = (base..end).contains(&rip);
    count(if ours { BY_US } else { BY_TITLE }, 1);
    if rip == 0 {
        return;
    }
    let key = if ours { rip - base } else { rip | 1 << 63 };
    for probe in 0..SITES {
        let slot = ((key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 58) + probe) % SITES;
        let held = SITE[slot]
            .compare_exchange(0, key, Ordering::AcqRel, Ordering::Acquire)
            .unwrap_or_else(|held| held);
        if held == 0 || held == key {
            SITE_HITS[slot].fetch_add(1, Ordering::Relaxed);
            return;
        }
    }
}

pub(super) fn pool_opened(id: usize, window: usize, bytes: u64) {
    split_start();
    if id < POOLS {
        SIZES[id].store(bytes, Ordering::Release);
        WINDOWS[id].store(window, Ordering::Release);
    }
}

pub(super) struct Closed(#[allow(dead_code)] Option<std::sync::RwLockWriteGuard<'static, ()>>);

pub(super) fn pool_closing(id: usize) -> Closed {
    if id >= POOLS {
        return Closed(None);
    }
    split_pool_closing(id);
    WINDOWS[id].store(0, Ordering::Release);
    SIZES[id].store(0, Ordering::Release);
    if WARMED[id].swap(0, Ordering::AcqRel) == 0 {
        return Closed(None);
    }
    Closed(Some(WARMING.write().unwrap_or_else(|e| e.into_inner())))
}

pub fn warm_pool(id: u32) {
    const STEP: usize = 256;
    static TURN: AtomicU64 = AtomicU64::new(1);
    let id = id as usize;
    if id >= POOLS {
        return;
    }
    let (window, bytes) = (
        WINDOWS[id].load(Ordering::Acquire),
        SIZES[id].load(Ordering::Acquire) as usize,
    );
    if window == 0 || bytes == 0 {
        return;
    }
    let turn = TURN.fetch_add(1, Ordering::Relaxed);
    WARMED[id].store(turn, Ordering::Release);
    let spawned = std::thread::Builder::new()
        .name("pool warm".into())
        .spawn(move || {
            use windows_sys::Win32::System::Threading::{
                GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
            };
            unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
            let started = crate::clock::Instant::now();
            let mut at = 0;
            while at < bytes {
                let warming = WARMING.read().unwrap_or_else(|e| e.into_inner());
                if WARMED[id].load(Ordering::Acquire) != turn {
                    return;
                }
                let end = (at + STEP * K64).min(bytes);
                while at < end {
                    unsafe { ((window + at) as *const u8).read_volatile() };
                    at += K64;
                }
                drop(warming);
            }
            count(WARM, (bytes >> 20) as u64);
            tracing::info!(
                id,
                mb = bytes >> 20,
                ms = started.elapsed().as_millis() as u64,
                "lazy pages: a pool's window touched whole, ahead of its first use"
            );
        });
    if spawned.is_err() {
        WARMED[id].store(0, Ordering::Release);
    }
}

pub(super) fn line() -> Option<String> {
    use std::fmt::Write;
    if !ACTIVE.load(Ordering::Relaxed) {
        return None;
    }
    let n: Vec<u64> = COUNTS.iter().map(|c| c.load(Ordering::Relaxed)).collect();
    let mut sites: Vec<(u64, usize)> = SITE
        .iter()
        .zip(&SITE_HITS)
        .map(|(site, hits)| (hits.load(Ordering::Relaxed), site.load(Ordering::Relaxed)))
        .filter(|&(hits, site)| hits != 0 && site != 0)
        .collect();
    sites.sort_unstable_by(|a, b| b.cmp(a));
    let mut from = String::new();
    for (hits, site) in sites.into_iter().take(12) {
        if site >> 63 != 0 {
            let _ = write!(from, " title {:#x}={hits}", site & !(1 << 63));
        } else {
            let _ = write!(from, " exe+{site:#x}={hits}");
        }
    }
    let card = format!(
        "; {} of the mapped shown to the card, since the start {} at once, {} not, {} of those when first read",
        n[NOW_SEEN], n[SEEN_AT_ONCE], n[NOT_SEEN], n[SEEN_LATER]
    );
    Some(format!(
        "lazy pages: {} mapped in the table, {} of them at the title's address{card}; since the start {} mappings and {} unmappings, {} pages touched by the title, {} by us, {} beside those, {} for the kernel ({} failed); {} MiB read and {} MiB written through pool windows, {} copies stopped at an unmapped page; {} MiB of windows touched ahead; touched from:{from}",
        n[NOW_BOUND],
        n[NOW_REAL],
        n[BINDS],
        n[UNBINDS],
        n[BY_TITLE],
        n[BY_US],
        n[AHEAD],
        n[FOR_KERNEL],
        n[NOT_MADE],
        n[READ] >> 20,
        n[WRITTEN] >> 20,
        n[REFUSED],
        n[WARM]
    ))
}

// ---------------------------------------------------------------------------
// `VICTORY_PHYS_SPLIT_MB=<MiB>` (off by default): pages of the big physical
// pools that the CPU never touched and the card reads live in VRAM for the
// card, as a copy of the RAM page.
//
// The RAM page stays the truth for everything on the CPU side: the title's
// own mapping, our reads through pool windows (they never see VRAM). Only the
// card's view of the page's aliases points at a 64 KiB slot in a VRAM block.
// What may change the bytes ends that ("back to RAM"), before it happens:
// - the CPU's first touch of an alias (`materialize` maps it from RAM; the
//   other aliases follow, `split_back`);
// - our writes through pool windows (`split_writing`, `split_writing_physical`:
//   safecopy, DirectStorage); pages written lately are not moved at all;
// - the card's own writes that the runtime knows of (`split_card_wrote`):
//   the slot's bytes are copied to RAM first, and the page never moves again.
// A new alias of a page in VRAM is shown the slot (`split_bound`).
// From `VICTORY_PHYS_SPLIT_AT` s (default 60) a pass every 5 s moves pages
// until the budget is spent; slots are not reused.
// `VICTORY_PHYS_SPLIT_CHECK=1`: compares slot and RAM bytes on the way back
// and for a sample of moved pages every 10 s (reads VRAM: slow); a mismatch
// is a write that went by unseen.

const UNIFIED_HANDLE: usize = 0x7556_0000_0000; // as victory-hle's xmem.rs
static SPLIT_AT: [AtomicU64; PAGES / 64] = [const { AtomicU64::new(0) }; PAGES / 64];
static GPU_WROTE_AT: [AtomicU64; PAGES / 64] = [const { AtomicU64::new(0) }; PAGES / 64];
static WRITE_EPOCH: [std::sync::atomic::AtomicU8; PAGES] =
    [const { std::sync::atomic::AtomicU8::new(0) }; PAGES];
static EPOCH: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(1);
static SPLIT_LIVE: AtomicU64 = AtomicU64::new(0);

const S_MOVED: usize = 0;
const S_BACK_CPU: usize = 1;
const S_BACK_WRITE: usize = 2;
const S_BACK_CARD: usize = 3;
const S_NEW_ALIAS: usize = 4;
const S_FAILED: usize = 5;
const S_CHECKED: usize = 6;
const S_MISMATCH: usize = 7;
const S_RAM_CHANGED: usize = 8;
const S_SLOT_CHANGED: usize = 9;
const S_REUSED: usize = 10;
const S_SAMPLE_MISMATCH: usize = 11;
const S_SAMPLED: usize = 12;
static SPLIT_COUNTS: [AtomicU64; 13] = [const { AtomicU64::new(0) }; 13];

struct Split {
    /// (pool, page index) -> (VRAM block memory, byte offset in it, slot window).
    slots: std::collections::HashMap<(usize, usize), (u64, u64, usize)>,
    /// (pool, page index) -> hash of the page's bytes when it moved.
    hashes: std::collections::HashMap<(usize, usize), u64>,
    blocks: Vec<(u64, usize)>,
    used: usize,
    /// Slots given back, with when: used again after a few seconds, when no
    /// work the card took before the switch can still read them.
    free: std::collections::VecDeque<(std::time::Instant, u64, u64, usize)>,
}

fn page_hash(at: usize) -> u64 {
    let words = unsafe { std::slice::from_raw_parts(at as *const u64, K64 / 8) };
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &w in words {
        h = (h ^ w).wrapping_mul(0x0000_0100_0000_01b3).rotate_left(5);
    }
    h
}

fn split() -> std::sync::MutexGuard<'static, Split> {
    static S: OnceLock<std::sync::Mutex<Split>> = OnceLock::new();
    S.get_or_init(|| {
        std::sync::Mutex::new(Split {
            slots: Default::default(),
            hashes: Default::default(),
            blocks: Vec::new(),
            used: 0,
            free: Default::default(),
        })
    })
    .lock()
    .unwrap_or_else(|e| e.into_inner())
}

fn bit(map: &[AtomicU64], page: usize) -> bool {
    map[page / 64].load(Ordering::SeqCst) & 1 << (page % 64) != 0
}

fn set_bit(map: &[AtomicU64], page: usize, on: bool) {
    let b = 1u64 << (page % 64);
    if on {
        map[page / 64].fetch_or(b, Ordering::SeqCst);
    } else if map[page / 64].load(Ordering::Relaxed) & b != 0 {
        map[page / 64].fetch_and(!b, Ordering::SeqCst);
    }
}

fn split_mark(page: usize, on: bool) {
    set_bit(&SPLIT_AT, page, on);
}

/// The card's VRAM in use and in all, in bytes, from Linux's sysfs through
/// Wine's `Z:` drive (the card with the most VRAM); `None` if unreadable.
fn vram_now() -> Option<(u64, u64)> {
    static CARD: OnceLock<Option<String>> = OnceLock::new();
    let read =
        |path: &str| -> Option<u64> { std::fs::read_to_string(path).ok()?.trim().parse().ok() };
    let card = CARD.get_or_init(|| {
        let best = (0..8)
            .filter_map(|i| {
                let dir = format!("Z:\\sys\\class\\drm\\card{i}\\device");
                read(&format!("{dir}\\mem_info_vram_total")).map(|t| (t, dir))
            })
            .max_by_key(|&(t, _)| t)
            .map(|(_, dir)| dir);
        tracing::info!(card = ?best, "phys split: VRAM counters");
        best
    });
    let dir = card.as_ref()?;
    Some((
        read(&format!("{dir}\\mem_info_vram_used"))?,
        read(&format!("{dir}\\mem_info_vram_total"))?,
    ))
}

/// Whether one more 64 MiB block leaves `VICTORY_PHYS_SPLIT_KEEP_MB` (default
/// 1300) of the card's VRAM free.
fn room_for_block() -> bool {
    static KEEP: OnceLock<u64> = OnceLock::new();
    let keep = *KEEP.get_or_init(|| {
        std::env::var("VICTORY_PHYS_SPLIT_KEEP_MB")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(1300)
    }) << 20;
    match vram_now() {
        Some((used, total)) => used + (64 << 20) + keep <= total,
        None => true,
    }
}

fn split_on() -> bool {
    static MB: OnceLock<usize> = OnceLock::new();
    *MB.get_or_init(|| {
        std::env::var("VICTORY_PHYS_SPLIT_MB")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0)
    }) != 0
}

fn split_check() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_PHYS_SPLIT_CHECK").is_ok_and(|v| v == "1"))
}

fn recent(page: usize) -> bool {
    let w = WRITE_EPOCH[page].load(Ordering::SeqCst);
    w != 0 && EPOCH.load(Ordering::SeqCst).wrapping_sub(w) < 4
}

/// Physical pages written lately (pool, index) -> epoch: DirectStorage often
/// fills pages before the title shows them anywhere.
fn phys_stamps() -> std::sync::MutexGuard<'static, std::collections::HashMap<(usize, usize), u8>> {
    static M: OnceLock<std::sync::Mutex<std::collections::HashMap<(usize, usize), u8>>> =
        OnceLock::new();
    M.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn phys_stamp(id: usize, index: usize) {
    phys_stamps().insert((id, index), EPOCH.load(Ordering::Relaxed).max(1));
}

fn phys_recent(id: usize, index: usize) -> bool {
    phys_stamps()
        .get(&(id, index))
        .is_some_and(|&w| EPOCH.load(Ordering::SeqCst).wrapping_sub(w) < 4)
}

fn stamp(page: usize) {
    WRITE_EPOCH[page].store(EPOCH.load(Ordering::Relaxed).max(1), Ordering::SeqCst);
}

/// Which side changed since the move, by the hash taken then.
fn changed(ram: usize, slot: usize, moved: Option<u64>) -> (bool, bool) {
    let Some(moved) = moved else {
        return (false, false);
    };
    let ram_changed = page_hash(ram) != moved;
    let mut buf = vec![0u8; K64];
    let slot_changed =
        unsafe { crate::safecopy::read_wc(buf.as_mut_ptr(), slot as *const u8, K64) }
            && page_hash(buf.as_ptr() as usize) != moved;
    if ram_changed {
        SPLIT_COUNTS[S_RAM_CHANGED].fetch_add(1, Ordering::Relaxed);
    }
    if slot_changed {
        SPLIT_COUNTS[S_SLOT_CHANGED].fetch_add(1, Ordering::Relaxed);
    }
    (ram_changed, slot_changed)
}

fn same_bytes(a: usize, b: usize) -> bool {
    // `b` is the slot (VRAM): read it once, in cache-line loads.
    let mut buf = vec![0u8; K64];
    if !unsafe { crate::safecopy::read_wc(buf.as_mut_ptr(), b as *const u8, K64) } {
        return false;
    }
    unsafe { std::slice::from_raw_parts(a as *const u8, K64) == buf.as_slice() }
}

/// Puts the card's view of every alias of (pool, index) back on RAM. With
/// `card_wrote`, the slot's bytes are copied to RAM first.
fn split_demote(id: usize, index: usize, why: usize) {
    let (slot_memory, slot_offset, slot_window, moved_hash) = {
        let mut s = split();
        let Some((m, o, w)) = s.slots.remove(&(id, index)) else {
            return;
        };
        let h = s.hashes.remove(&(id, index));
        s.free.push_back((std::time::Instant::now(), m, o, w));
        (m, o, w, h)
    };
    let _ = (slot_memory, slot_offset);
    SPLIT_LIVE.fetch_sub(1, Ordering::SeqCst);
    SPLIT_COUNTS[why].fetch_add(1, Ordering::Relaxed);
    let Some(um) = get() else { return };
    let Some(memory) = um
        .state()
        .pools
        .get(id)
        .and_then(|p| p.as_ref())
        .map(|p| (p.memory, if p.paged { p.window } else { 0 }))
    else {
        return;
    };
    let window = WINDOWS[id].load(Ordering::Acquire);
    if window != 0 {
        let ram = window + index * K64;
        if why == S_BACK_CARD {
            unsafe { crate::safecopy::read_wc(ram as *mut u8, slot_window as *const u8, K64) };
        } else if split_check() {
            SPLIT_COUNTS[S_CHECKED].fetch_add(1, Ordering::Relaxed);
            if !same_bytes(ram, slot_window) {
                let n = SPLIT_COUNTS[S_MISMATCH].fetch_add(1, Ordering::Relaxed);
                let (ram_changed, slot_changed) = changed(ram, slot_window, moved_hash);
                if n < 16 {
                    tracing::warn!(
                        pool = id,
                        index,
                        why,
                        ram_changed,
                        slot_changed,
                        "phys split: slot and RAM differ on the way back (a write went by unseen)"
                    );
                }
            }
        }
    }
    for a in crate::inplace::page_shown_at(UNIFIED_HANDLE | id, (index * K64) as u64) {
        let p = a >> 16;
        if a >= SPACE.1 || !bit(&SPLIT_AT, p) {
            continue;
        }
        let e = lock(p);
        if e & (BOUND | EAGER) == BOUND
            && (e >> POOL) as usize & (POOLS - 1) == id
            && (e >> INDEX) as usize == index
        {
            let protection =
                if e & REAL != 0 { READ_WRITE } else { 0 } | if e & SEEN != 0 { 0 } else { HIDDEN };
            if !um.show_as(memory, (index * K64) as u64, K64, a, protection) {
                SPLIT_COUNTS[S_FAILED].fetch_add(1, Ordering::Relaxed);
            }
        }
        split_mark(p, false);
        unlock(p, e);
    }
}

/// Our code is about to write title bytes `[at, at + len)` through a pool window.
pub fn split_writing(at: usize, len: usize) {
    if !split_on() || len == 0 || at >= SPACE.1 {
        return;
    }
    let end = at.saturating_add(len).min(SPACE.1);
    for page in at >> 16..end.div_ceil(K64) {
        stamp(page);
        let e = TABLE[page].load(Ordering::Acquire);
        if e & (BOUND | EAGER) == BOUND {
            phys_stamp((e >> POOL) as usize & (POOLS - 1), (e >> INDEX) as usize);
        }
        if SPLIT_LIVE.load(Ordering::SeqCst) != 0 && bit(&SPLIT_AT, page) {
            split_demote(
                (e >> POOL) as usize & (POOLS - 1),
                (e >> INDEX) as usize,
                S_BACK_WRITE,
            );
        }
    }
}

/// Our code is about to write pages `[index, index + n)` of pool `id` through
/// its window (DirectStorage destinations by physical page).
pub fn split_writing_physical(id: u32, index: usize, n: usize) {
    if !split_on() {
        return;
    }
    let id = id as usize;
    for i in index..index + n {
        phys_stamp(id, i);
        for a in crate::inplace::page_shown_at(UNIFIED_HANDLE | id, (i * K64) as u64) {
            if a < SPACE.1 {
                stamp(a >> 16);
            }
        }
        if SPLIT_LIVE.load(Ordering::SeqCst) != 0 && split().slots.contains_key(&(id, i)) {
            split_demote(id, i, S_BACK_WRITE);
        }
    }
}

/// The card's write of `[at, at + len)` landed (known writes only).
pub(crate) fn split_card_wrote(at: usize, len: usize) {
    if !split_on() || len == 0 || at >= SPACE.1 {
        return;
    }
    let end = at.saturating_add(len).min(SPACE.1);
    for page in at >> 16..end.div_ceil(K64) {
        set_bit(&GPU_WROTE_AT, page, true);
        if SPLIT_LIVE.load(Ordering::SeqCst) != 0 && bit(&SPLIT_AT, page) {
            let e = TABLE[page].load(Ordering::Acquire);
            split_demote(
                (e >> POOL) as usize & (POOLS - 1),
                (e >> INDEX) as usize,
                S_BACK_CARD,
            );
        }
    }
}

/// `bind` just showed pages `[at, at + len)` from pool `id` at `offset`
/// (their table entries still locked by the caller): one of a page in VRAM
/// is shown the slot.
fn split_bound(
    id: u32,
    offset: u64,
    len: usize,
    at: usize,
    entries: &[u64],
    back: &mut Vec<(usize, usize)>,
) {
    if SPLIT_LIVE.load(Ordering::SeqCst) == 0 {
        return;
    }
    let Some(um) = get() else { return };
    for k in 0..len / K64 {
        let index = (offset as usize) / K64 + k;
        let Some(&(memory, off, _)) = split().slots.get(&(id as usize, index)) else {
            continue;
        };
        let e = entries.get(k).copied().unwrap_or(0);
        let a = at + k * K64;
        if e & REAL != 0 {
            // Shown from RAM read-write for the CPU at once: its writes would
            // not reach the slot the other aliases show the card.
            back.push((id as usize, index));
            continue;
        }
        let protection = if wanted(a >> 16) { 0 } else { HIDDEN };
        if um.show_as((memory, 0), off, K64, a, protection) {
            split_mark(a >> 16, true);
            SPLIT_COUNTS[S_NEW_ALIAS].fetch_add(1, Ordering::Relaxed);
        } else {
            SPLIT_COUNTS[S_FAILED].fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// After the CPU's first touch of `base` mapped it from RAM again.
fn split_back(base: usize, entry: u64) {
    if !bit(&SPLIT_AT, base >> 16) {
        return;
    }
    split_mark(base >> 16, false);
    split_demote(
        (entry >> POOL) as usize & (POOLS - 1),
        (entry >> INDEX) as usize,
        S_BACK_CPU,
    );
}

/// Called when a pool opens: starts the mover once.
pub(super) fn split_start() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if !split_on() || STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let mb: usize = std::env::var("VICTORY_PHYS_SPLIT_MB")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0);
    let at: u64 = std::env::var("VICTORY_PHYS_SPLIT_AT")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(60);
    tracing::info!(mb, at_s = at, check = split_check(), "phys split: on");
    let _ = std::thread::Builder::new()
        .name("victory-split".into())
        .spawn(move || {
            let started = std::time::Instant::now();
            let mut last_log = 0u64;
            loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
                EPOCH.fetch_add(1, Ordering::SeqCst);
                let s = started.elapsed().as_secs();
                if s >= at && s % 5 == 0 {
                    split_pass(mb << 4);
                }
                if s >= at && s % 10 == 0 && split_check() {
                    split_sample();
                }
                if s >= last_log + 10 {
                    last_log = s;
                    let c = SPLIT_COUNTS.each_ref().map(|c| c.load(Ordering::Relaxed));
                    let vram = vram_now().map(|(u, t)| (u >> 20, t >> 20));
                    tracing::info!(
                        vram_used_mb = vram.map(|v| v.0),
                        blocks = split().blocks.len(),
                        live_mb = SPLIT_LIVE.load(Ordering::Relaxed) >> 4,
                        moved_mb = c[S_MOVED] >> 4,
                        back_cpu = c[S_BACK_CPU],
                        back_our_write = c[S_BACK_WRITE],
                        back_card_write = c[S_BACK_CARD],
                        new_aliases = c[S_NEW_ALIAS],
                        failed = c[S_FAILED],
                        checked = c[S_CHECKED],
                        mismatch = c[S_MISMATCH],
                        ram_changed = c[S_RAM_CHANGED],
                        slot_changed = c[S_SLOT_CHANGED],
                        slots_reused = c[S_REUSED],
                        sampled = c[S_SAMPLED],
                        sample_mismatch = c[S_SAMPLE_MISMATCH],
                        "phys split: counts"
                    );
                }
            }
        });
}

/// Compares up to 32 moved pages' slot and RAM bytes.
fn split_sample() {
    let picks: Vec<((usize, usize), usize, Option<u64>)> = {
        let s = split();
        let step = (s.slots.len() / 32).max(1);
        s.slots
            .iter()
            .step_by(step)
            .take(32)
            .map(|(&k, &(_, _, w))| (k, w, s.hashes.get(&k).copied()))
            .collect()
    };
    for ((id, index), slot_window, moved_hash) in picks {
        let window = WINDOWS[id].load(Ordering::Acquire);
        if window == 0 || !split().slots.contains_key(&(id, index)) {
            continue;
        }
        SPLIT_COUNTS[S_SAMPLED].fetch_add(1, Ordering::Relaxed);
        if !same_bytes(window + index * K64, slot_window)
            && split().slots.contains_key(&(id, index))
        {
            let n = SPLIT_COUNTS[S_SAMPLE_MISMATCH].fetch_add(1, Ordering::Relaxed);
            let (ram_changed, slot_changed) =
                changed(window + index * K64, slot_window, moved_hash);
            if n < 16 {
                tracing::warn!(
                    pool = id,
                    index,
                    ram_changed,
                    slot_changed,
                    "phys split: a moved page's slot and RAM differ (a write went by unseen)"
                );
            }
        }
    }
}

/// One pass: moves eligible pages while the budget (`most` pages) lasts.
fn split_pass(most: usize) {
    const BLOCK: usize = 64 << 20;
    const SLOTS: usize = BLOCK / K64;
    let Some(um) = get() else { return };
    let Some((kind, _)) = um.vram else { return };
    {
        let s = split();
        if s.used >= most
            && s.free
                .front()
                .is_none_or(|f| f.0.elapsed() < std::time::Duration::from_secs(3))
        {
            return;
        }
    }
    let started = std::time::Instant::now();
    let mut moved = 0usize;
    // At most `VICTORY_PHYS_SPLIT_STEP_MB` (default 128) a pass: the moves'
    // driver updates reach the submitting thread, better spread than in bursts.
    static STEP: OnceLock<usize> = OnceLock::new();
    let step = *STEP.get_or_init(|| {
        std::env::var("VICTORY_PHYS_SPLIT_STEP_MB")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(128)
    }) << 4;
    let big: BTreeMap<usize, (u64, usize)> = um
        .state()
        .pools
        .iter()
        .enumerate()
        .filter_map(|(id, p)| {
            p.as_ref()
                .filter(|p| !p.vram && !p.dead && p.bytes >= 1 << 30)
                .map(|p| (id, (p.memory, if p.paged { p.window } else { 0 })))
        })
        .collect();
    if big.is_empty() {
        return;
    }
    for mut aliases in crate::inplace::every_page_shown() {
        if moved >= step {
            break;
        }
        aliases.sort_unstable();
        aliases.dedup();
        if aliases.iter().any(|&a| a >= SPACE.1 || a & (K64 - 1) != 0) {
            continue;
        }
        let pages: Vec<usize> = aliases.iter().map(|&a| a >> 16).collect();
        // Cheap checks before locking.
        if pages
            .iter()
            .any(|&p| bit(&SPLIT_AT, p) || bit(&GPU_WROTE_AT, p) || recent(p))
        {
            continue;
        }
        let e0 = TABLE[pages[0]].load(Ordering::Acquire);
        let id = (e0 >> POOL) as usize & (POOLS - 1);
        if !big.contains_key(&id) {
            continue;
        }
        if phys_recent(id, (e0 >> INDEX) as usize) {
            continue;
        }
        let entries: Vec<u64> = pages.iter().map(|&p| lock(p)).collect();
        let unlock_all = |entries: &[u64]| {
            for (k, &p) in pages.iter().enumerate() {
                unlock(p, entries[k]);
            }
        };
        let e0 = entries[0];
        let index = (e0 >> INDEX) as usize;
        // KEPT/ZAPPED: the CPU touched the page before (`retire`); its CPU
        // view comes back without a new mapping, so it is not a candidate.
        let ok_entry = |e: u64| {
            e & (BOUND | EAGER | REAL | KEPT | ZAPPED) == BOUND
                && (e >> POOL) as usize & (POOLS - 1) == id
                && (e >> INDEX) as usize == index
        };
        if !entries.iter().all(|&e| ok_entry(e)) || !entries.iter().any(|&e| e & SEEN != 0) {
            unlock_all(&entries);
            continue;
        }
        let window = WINDOWS[id].load(Ordering::Acquire);
        if window == 0 {
            unlock_all(&entries);
            continue;
        }
        let mut s = split();
        let reuse = s
            .free
            .front()
            .is_some_and(|f| f.0.elapsed() >= std::time::Duration::from_secs(3));
        let (block_memory, slot_offset, slot_window) = if reuse {
            let (_, m, o, w) = s.free.pop_front().unwrap();
            SPLIT_COUNTS[S_REUSED].fetch_add(1, Ordering::Relaxed);
            (m, o, w)
        } else {
            if s.used >= most {
                drop(s);
                unlock_all(&entries);
                break;
            }
            let slot = s.used % SLOTS;
            if s.used / SLOTS >= s.blocks.len() {
                if !room_for_block() {
                    static SAID: AtomicU64 = AtomicU64::new(0);
                    if SAID.fetch_add(1, Ordering::Relaxed) % 64 == 0 {
                        tracing::info!(
                            blocks = s.blocks.len(),
                            "phys split: the card's VRAM is full enough; no new block"
                        );
                    }
                    drop(s);
                    unlock_all(&entries);
                    break;
                }
                match um.memory_of(BLOCK as u64, kind) {
                    Some(block) => s.blocks.push(block),
                    None => {
                        drop(s);
                        unlock_all(&entries);
                        tracing::warn!("phys split: no more VRAM blocks");
                        break;
                    }
                }
            }
            let (m, w) = s.blocks[s.used / SLOTS];
            s.used += 1;
            (m, (slot * K64) as u64, w + slot * K64)
        };
        unsafe {
            std::ptr::copy_nonoverlapping(
                (window + index * K64) as *const u8,
                slot_window as *mut u8,
                K64,
            );
        }
        std::sync::atomic::fence(Ordering::SeqCst);
        let mut ok = true;
        let mut shown = Vec::new();
        for (k, &a) in aliases.iter().enumerate() {
            let protection = if entries[k] & SEEN != 0 { 0 } else { HIDDEN };
            if um.show_as((block_memory, 0), slot_offset, K64, a, protection) {
                split_mark(pages[k], true);
                shown.push(k);
            } else {
                ok = false;
                break;
            }
        }
        if ok {
            s.slots
                .insert((id, index), (block_memory, slot_offset, slot_window));
            let h = page_hash(window + index * K64);
            s.hashes.insert((id, index), h);
            SPLIT_LIVE.fetch_add(1, Ordering::SeqCst);
            moved += 1;
            SPLIT_COUNTS[S_MOVED].fetch_add(1, Ordering::Relaxed);
        } else {
            for &k in &shown {
                let protection = if entries[k] & SEEN != 0 { 0 } else { HIDDEN };
                um.show_as(big[&id], (index * K64) as u64, K64, aliases[k], protection);
                split_mark(pages[k], false);
            }
            s.free.push_back((
                std::time::Instant::now(),
                block_memory,
                slot_offset,
                slot_window,
            ));
            SPLIT_COUNTS[S_FAILED].fetch_add(1, Ordering::Relaxed);
        }
        drop(s);
        unlock_all(&entries);
        // A write that started before our marks were up: it stamped first,
        // so it is seen here (or it saw the marks and went back itself).
        if ok
            && (phys_recent(id, index) || pages.iter().any(|&p| recent(p) || bit(&GPU_WROTE_AT, p)))
        {
            split_demote(id, index, S_BACK_WRITE);
        }
    }
    if moved != 0 {
        tracing::info!(
            moved_mb = moved >> 4,
            live_mb = SPLIT_LIVE.load(Ordering::Relaxed) >> 4,
            ms = started.elapsed().as_millis() as u64,
            "phys split: pass"
        );
    }
}

/// A pool closes: its pages' slots go (not reused).
pub(super) fn split_pool_closing(id: usize) {
    if !split_on() {
        return;
    }
    let mut s = split();
    let before = s.slots.len();
    let mut freed = Vec::new();
    s.slots.retain(|&(pool, _), v| {
        if pool == id {
            freed.push(*v);
        }
        pool != id
    });
    s.hashes.retain(|&(pool, _), _| pool != id);
    let now = std::time::Instant::now();
    for (m, o, w) in freed {
        s.free.push_back((now, m, o, w));
    }
    let gone = before - s.slots.len();
    SPLIT_LIVE.fetch_sub(gone as u64, Ordering::SeqCst);
}
