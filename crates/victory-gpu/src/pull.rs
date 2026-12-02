//! Optional D3D12 readback of title memory on the card.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::Interface;

const LEAST: usize = 32 << 10;
const PIECE: usize = 4 << 20;
const LONGEST_MS: u32 = 2000;

static OFF: AtomicBool = AtomicBool::new(false);
pub(super) static CARD_READ_MB_S: AtomicU64 = AtomicU64::new(0);
pub(super) static PULLED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

fn use_copy_queue(mode: Option<&str>, speed: u64) -> bool {
    match mode {
        Some("1") => true,
        Some("auto") => (1..1000).contains(&speed),
        _ => false,
    }
}

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let asked = std::env::var("VICTORY_CARD_PULL");
        let speed = CARD_READ_MB_S.load(Ordering::Relaxed);
        let enabled = use_copy_queue(asked.as_deref().ok(), speed);
        if asked.as_deref() == Ok("auto") {
            tracing::info!(
                read_mb_s = speed,
                copy_queue = enabled,
                "automatic card readback"
            );
        }
        enabled
    }) && !OFF.load(Ordering::Relaxed)
}

struct Queue {
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    sent: Mutex<u64>,
}

// SAFETY: D3D12 command queues and fences are free-threaded.
unsafe impl Send for Queue {}
unsafe impl Sync for Queue {}

fn queue(device: &ID3D12Device) -> Option<&'static Queue> {
    static QUEUE: OnceLock<Option<Queue>> = OnceLock::new();
    QUEUE
        .get_or_init(|| {
            // SAFETY: plain object creation.
            let made = unsafe {
                (|| -> windows::core::Result<Queue> {
                    Ok(Queue {
                        queue: device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                            Type: D3D12_COMMAND_LIST_TYPE_COPY,
                            ..Default::default()
                        })?,
                        fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
                        sent: Mutex::new(0),
                    })
                })()
            };
            match made {
                Ok(queue) => {
                    crate::host::name(&queue.queue, || "title memory readback".into());
                    Some(queue)
                }
                Err(error) => {
                    tracing::warn!(%error, "no copy queue for title memory readback");
                    None
                }
            }
        })
        .as_ref()
}

struct Reader {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    buffer: ID3D12Resource,
    data: *const u8,
    event: HANDLE,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CopyFailure {
    BeforeSubmit,
    InFlight,
    DeviceRemoved,
}

fn completion(completed: u64, wanted: u64) -> Result<bool, CopyFailure> {
    if completed == u64::MAX {
        return Err(CopyFailure::DeviceRemoved);
    }
    Ok(completed >= wanted)
}

impl Reader {
    fn new(host: &crate::host::Host) -> Option<Self> {
        let buffer = host.read_back_buffer(PIECE as u64)?;
        // SAFETY: plain object creation; the readback buffer stays mapped while it lives.
        unsafe {
            let allocator: ID3D12CommandAllocator = host
                .device
                .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)
                .ok()?;
            let list: ID3D12GraphicsCommandList = host
                .device
                .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &allocator, None)
                .ok()?;
            list.Close().ok()?;
            let mut data = std::ptr::null_mut();
            buffer.Map(0, None, Some(&mut data)).ok()?;
            if data.is_null() {
                return None;
            }
            let event = CreateEventW(None, false, false, None).ok()?;
            Some(Self {
                allocator,
                list,
                buffer,
                data: data.cast_const().cast(),
                event,
            })
        }
    }

    fn copy(
        &self,
        queue: &Queue,
        mirror: &ID3D12Resource,
        offset: u64,
        len: usize,
    ) -> Result<(), CopyFailure> {
        use CopyFailure::{BeforeSubmit, DeviceRemoved, InFlight};
        // SAFETY: the allocator and list belong to this reader alone, every prior
        // submission completed, and the resources and fence are live.
        unsafe {
            self.allocator.Reset().map_err(|_| BeforeSubmit)?;
            self.list
                .Reset(&self.allocator, None)
                .map_err(|_| BeforeSubmit)?;
            self.list
                .CopyBufferRegion(&self.buffer, 0, mirror, offset, len as u64);
            self.list.Close().map_err(|_| BeforeSubmit)?;
            let list: ID3D12CommandList = self.list.cast().map_err(|_| BeforeSubmit)?;
            let value = {
                let mut sent = queue.sent.lock().unwrap_or_else(|e| e.into_inner());
                if OFF.load(Ordering::Relaxed) {
                    return Err(BeforeSubmit);
                }
                completion(queue.fence.GetCompletedValue(), *sent)?;
                let value = sent
                    .checked_add(1)
                    .filter(|&v| v != u64::MAX)
                    .ok_or(BeforeSubmit)?;
                queue.queue.ExecuteCommandLists(&[Some(list)]);
                *sent = value;
                if queue.queue.Signal(&queue.fence, value).is_err() {
                    return Err(if queue.fence.GetCompletedValue() == u64::MAX {
                        DeviceRemoved
                    } else {
                        InFlight
                    });
                }
                value
            };
            if !completion(queue.fence.GetCompletedValue(), value)? {
                queue
                    .fence
                    .SetEventOnCompletion(value, self.event)
                    .map_err(|_| InFlight)?;
                let waited = WaitForSingleObject(self.event, LONGEST_MS);
                let done = completion(queue.fence.GetCompletedValue(), value)?;
                if waited != WAIT_OBJECT_0 || !done {
                    return Err(InFlight);
                }
            }
        }
        Ok(())
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        // SAFETY: the reader owns the event and has no copy in flight.
        let _ = unsafe { CloseHandle(self.event) };
    }
}

thread_local! {
    static READER: RefCell<Option<Reader>> = const { RefCell::new(None) };
}

/// Copies into `dst` from a mirror already showing all of the source.
/// A false result requires the caller to read the entire range again.
///
/// # Safety
/// `dst` must be writable for `len` bytes.
pub(crate) unsafe fn read(src: usize, dst: *mut u8, len: usize) -> bool {
    if len < LEAST || !on() {
        return false;
    }
    let Some(host) = crate::host::made_host() else {
        return false;
    };
    let Some((mirror, offset, seq)) = super::pull_source(src, len) else {
        return false;
    };
    let Some(queue) = queue(&host.device) else {
        return false;
    };
    let started = crate::clock::Instant::now();
    let read = READER.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            *slot = Reader::new(host);
        }
        let Some(reader) = slot.as_ref() else {
            OFF.store(true, Ordering::Relaxed);
            return false;
        };
        for at in (0..len).step_by(PIECE) {
            let n = (len - at).min(PIECE);
            if let Err(error) = reader.copy(queue, &mirror, offset + at as u64, n) {
                let reader = slot.take();
                if error == CopyFailure::InFlight {
                    // The queue may still use these objects.
                    std::mem::forget(reader);
                }
                if error != CopyFailure::BeforeSubmit {
                    OFF.store(true, Ordering::Relaxed);
                    tracing::warn!(
                        ?error,
                        "title memory readback disabled; using the processor"
                    );
                }
                return false;
            }
            // SAFETY: the copy completed, and the caller provided the output.
            unsafe { std::ptr::copy_nonoverlapping(reader.data, dst.add(at), n) };
        }
        true
    });
    if !read || !super::pull_unchanged(src, len, seq) {
        return false;
    }
    PULLED[0].fetch_add(len as u64, Ordering::Relaxed);
    PULLED[1].fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_removed_device_never_completes_a_pull() {
        assert_eq!(completion(7, 8), Ok(false));
        assert_eq!(completion(8, 8), Ok(true));
        assert_eq!(completion(9, 8), Ok(true));
        assert_eq!(completion(u64::MAX, 8), Err(CopyFailure::DeviceRemoved));
    }

    #[test]
    fn a_copy_queue_is_explicit_and_auto_requires_a_slow_bar() {
        assert!(!use_copy_queue(None, 80));
        assert!(!use_copy_queue(Some("0"), 80));
        assert!(use_copy_queue(Some("1"), 2_409));
        assert!(!use_copy_queue(Some("auto"), 0));
        assert!(use_copy_queue(Some("auto"), 999));
        assert!(!use_copy_queue(Some("auto"), 1_000));
    }

    // Requires VICTORY_CARD_PULL=1 and the patched RADV driver with ReBAR.
    #[test]
    #[ignore]
    fn reads_back_an_unaligned_range_in_two_copies() {
        let len = PIECE + 33;
        let at = crate::um::own(len + 1, true).expect("title memory");
        assert!(crate::um::resident(at, len + 1));
        assert!(crate::host::host().is_some());
        crate::um::mirror_wanted();
        let pattern: Vec<u8> = (0..len).map(|i| (i ^ (i >> 12)) as u8).collect();
        let mut got = vec![0; len];
        // SAFETY: the test owns both ranges.
        unsafe {
            std::ptr::copy_nonoverlapping(pattern.as_ptr(), (at + 1) as *mut u8, len);
            assert!(read(at + 1, got.as_mut_ptr(), len));
        }
        assert_eq!(got, pattern);
    }
}
