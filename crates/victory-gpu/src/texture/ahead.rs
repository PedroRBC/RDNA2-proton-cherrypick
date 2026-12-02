//! First uploads of textures picked by index on a copy queue of their own:
//! read, detiled and copied by threads of ours as
//! soon as the texture pass has made them, and the slots that wait for them
//! shown when the copy has run. Recorded into the pass's list, as every other
//! upload is, the copy ran with the frame that needs it, so a slot that shows
//! its texture only after its upload
//! was black or grey in that frame, and in the next.
//!
//! Only a texture that no list has used is taken: made in the last second,
//! in the common state, and never asked for an upload before
//! ([`crate::resource::HostTexture::ahead`]). It stays in the common state
//! (a copy queue's copies leave it there), from which the card's shaders read
//! it as any texture.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::core::Interface;

use super::Staging;
use crate::object::This;
use crate::resource::HostTexture;

/// [`HostTexture::ahead`]: no upload was asked for yet; one is on its way
/// here; it has run; one was recorded into a list.
pub(crate) const NONE: u8 = 0;
const PENDING: u8 = 1;
const DONE: u8 = 2;
pub(crate) const LISTED: u8 = 3;

/// Bytes of title memory on their way at most: past it uploads go into the
/// lists, as before.
const MOST: u64 = 96 << 20;
/// Bytes and textures of one submission at most.
const BATCH: (u64, usize) = (16 << 20, 64);

pub(crate) fn safe() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_TEXTURE_UPLOAD_SAFE"))
}

type Callback = Box<dyn FnOnce(bool) + Send>;

enum Callbacks {
    Pending(Vec<Callback>),
    Finished(bool),
}

fn after(state: &Mutex<Callbacks>, f: impl FnOnce(bool) + Send + 'static) {
    let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
    match &mut *state {
        Callbacks::Pending(steps) => steps.push(Box::new(f)),
        Callbacks::Finished(ok) => {
            let ok = *ok;
            drop(state);
            f(ok);
        }
    }
}

fn resolve(state: &Mutex<Callbacks>, ok: bool) -> Vec<Callback> {
    let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
    let Callbacks::Pending(steps) = std::mem::replace(&mut *state, Callbacks::Finished(ok)) else {
        unreachable!("an ahead upload is resolved once");
    };
    steps
}

/// An upload on its way.
pub(crate) struct Job {
    staging: Arc<Staging>,
    copy: Arc<HostTexture>,
    asked: crate::clock::Instant,
    _placed: Option<crate::resource::Placed>,
    callbacks: Mutex<Callbacks>,
}

impl Job {
    /// Calls `f` at completion, or now if the job has already finished.
    pub(crate) fn after(&self, f: impl FnOnce(bool) + Send + 'static) {
        after(&self.callbacks, f);
    }

    pub(crate) fn serial(&self) -> u64 {
        self.copy.serial
    }
}

/// What a texture asked for here gets.
pub(crate) enum Taken {
    /// A job of its own, to be [`send`] once what follows it is added.
    New(Arc<Job>),
    /// One already on its way, or that has run.
    Known(Arc<Job>),
}

static QUEUE: (Mutex<VecDeque<Arc<Job>>>, Condvar) = (Mutex::new(VecDeque::new()), Condvar::new());
/// Those on their way, by host copy ([`HostTexture::serial`]); `None` is a reservation.
static ON_THEIR_WAY: Mutex<Vec<(u64, Option<Arc<Job>>)>> = Mutex::new(Vec::new());
static LANDED: Condvar = Condvar::new();
static BYTES: AtomicU64 = AtomicU64::new(0);
static QUEUE_FAILED: AtomicBool = AtomicBool::new(false);
/// Since the start: uploads, bytes, microseconds from the asking until the
/// copy had run, the longest; askings turned down; waits of lists.
static STATS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

struct Starting(Option<Arc<HostTexture>>);

impl Starting {
    fn reserve(copy: &Arc<HostTexture>) -> Result<Self, u8> {
        use std::sync::atomic::Ordering::{AcqRel, Acquire};
        let mut way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
        copy.ahead
            .compare_exchange(NONE, PENDING, AcqRel, Acquire)?;
        way.push((copy.serial, None));
        Ok(Self(Some(copy.clone())))
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        if let Some(copy) = self.0.take() {
            landed(&copy, LISTED);
        }
    }
}

fn landed(copy: &HostTexture, state: u8) {
    let mut way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
    copy.ahead
        .store(state, std::sync::atomic::Ordering::Release);
    way.retain(|(serial, _)| *serial != copy.serial);
    LANDED.notify_all();
}

fn known(copy: &HostTexture) -> Option<Taken> {
    let mut way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        match way.iter().find(|(serial, _)| *serial == copy.serial) {
            Some((_, Some(job))) => return Some(Taken::Known(job.clone())),
            Some((_, None)) => way = LANDED.wait(way).unwrap_or_else(|e| e.into_inner()),
            None => return None,
        }
    }
}

/// Takes the first upload of `resource`'s levels from `first` on, `there` of
/// whose bytes are mapped (`u64::MAX`: not known). `None`: the list's.
pub(crate) fn take(resource: This, first: u32, there: u64) -> Option<Taken> {
    claim(resource, first, there)
}

fn claim(resource: This, first: u32, there: u64) -> Option<Taken> {
    use std::sync::atomic::Ordering::Acquire;
    workers()?;
    let turned_down = || {
        STATS[4].fetch_add(1, Relaxed);
        None
    };
    let copy = crate::resource::host_copy(resource)?;
    if copy.ahead.load(Acquire) == PENDING {
        return known(&copy);
    }
    let most = MOST;
    if QUEUE_FAILED.load(Relaxed)
        || BYTES.load(Relaxed) >= most
        || copy.flags() & 0x7 != 0
        || copy.state.load(Relaxed) != 0
        || copy.grown.load(Relaxed)
        || copy
            .holds
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        || !crate::pool::fresh(&copy.texture)
        || super::host_wrote(resource as usize)
        || crate::resource::is_aliased(resource)
    {
        return turned_down();
    }
    let safe = safe();
    let mut starting = if safe {
        match Starting::reserve(&copy) {
            Ok(starting) => starting,
            Err(PENDING) => return known(&copy),
            Err(_) => return turned_down(),
        }
    } else {
        if copy
            .ahead
            .compare_exchange(NONE, PENDING, Relaxed, Relaxed)
            .is_err()
        {
            return turned_down();
        }
        Starting(None)
    };
    let picking = super::PICKING.replace(Some(there));
    let staging = super::staging(resource, &copy, first);
    super::PICKING.set(picking);
    let Some(staging) = staging.filter(|s| {
        s.first == s.level0
            && !s.uploaded.load(Relaxed)
            && s.once.load(Relaxed)
            && (!crate::um::touches_card(s.memory as usize, s.read))
    }) else {
        if !safe {
            copy.ahead.store(LISTED, Relaxed);
        }
        return turned_down();
    };
    staging.expected.store(
        if there == u64::MAX {
            super::mapped_bytes(staging.memory, staging.read)
        } else {
            there
        },
        Relaxed,
    );
    let job = Arc::new(Job {
        staging,
        copy,
        asked: crate::clock::Instant::now(),
        _placed: safe
            .then(|| crate::resource::Placed::for_upload(resource))
            .flatten(),
        callbacks: Mutex::new(Callbacks::Pending(Vec::new())),
    });
    BYTES.fetch_add(job.staging.read as u64, Relaxed);
    let mut way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
    if safe {
        way.iter_mut()
            .find(|(serial, _)| *serial == job.copy.serial)
            .expect("ahead upload reservation")
            .1 = Some(job.clone());
        starting.0 = None;
        LANDED.notify_all();
    } else {
        way.push((job.copy.serial, Some(job.clone())));
    }
    Some(Taken::New(job))
}

/// Sends a job of [`take`] on its way.
pub(crate) fn send(job: &Arc<Job>) {
    QUEUE
        .0
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push_back(job.clone());
    QUEUE.1.notify_one();
}

/// A list is about to record an upload into `copy`: one on its way here runs
/// first, and no other is taken after it.
pub(crate) fn listed(copy: &HostTexture) {
    if safe() {
        listed_safe(copy);
        return;
    }
    if copy.ahead.compare_exchange(NONE, LISTED, Relaxed, Relaxed) != Err(PENDING) {
        return;
    }
    STATS[5].fetch_add(1, Relaxed);
    let mut way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
    let started = crate::clock::Instant::now();
    while way.iter().any(|(serial, _)| *serial == copy.serial)
        && started.elapsed().as_millis() < 1000
    {
        way = LANDED
            .wait_timeout(way, std::time::Duration::from_millis(50))
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
}

fn listed_safe(copy: &HostTexture) {
    use std::sync::atomic::Ordering::{AcqRel, Acquire};
    if copy.ahead.compare_exchange(NONE, LISTED, AcqRel, Acquire) != Err(PENDING) {
        return;
    }
    STATS[5].fetch_add(1, Relaxed);
    let mut way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
    while copy.ahead.load(Acquire) == PENDING {
        way = LANDED.wait(way).unwrap_or_else(|e| e.into_inner());
    }
}

/// The copy queue and its threads, made on first use.
fn workers() -> Option<&'static ID3D12CommandQueue> {
    /// Free-threaded.
    struct Queue(ID3D12CommandQueue);
    // SAFETY: a command queue is free-threaded.
    unsafe impl Send for Queue {}
    // SAFETY: as above.
    unsafe impl Sync for Queue {}
    static WORKERS: OnceLock<Option<Queue>> = OnceLock::new();
    WORKERS
        .get_or_init(|| {
            let host = crate::host::host()?;
            // SAFETY: plain object creation.
            let queue: ID3D12CommandQueue = unsafe {
                host.device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                        Type: D3D12_COMMAND_LIST_TYPE_COPY,
                        ..Default::default()
                    })
                    .ok()?
            };
            for n in 0..2 {
                let worker = Worker::new(&host.device, queue.clone()).ok()?;
                std::thread::Builder::new()
                    .name(format!("uploads ahead {n}"))
                    .spawn(move || worker.work())
                    .ok()?;
            }
            Some(Queue(queue))
        })
        .as_ref()
        .map(|q| &q.0)
}

struct Worker {
    queue: ID3D12CommandQueue,
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    fence: ID3D12Fence,
}

// SAFETY: a worker's objects are its thread's own; the queue is free-threaded.
unsafe impl Send for Worker {}

impl Worker {
    fn new(device: &ID3D12Device, queue: ID3D12CommandQueue) -> windows::core::Result<Worker> {
        // SAFETY: plain object creation.
        unsafe {
            let allocator: ID3D12CommandAllocator =
                device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_COPY)?;
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_COPY, &allocator, None)?;
            list.Close()?;
            Ok(Worker {
                queue,
                allocator,
                list,
                fence: device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?,
            })
        }
    }

    fn work(self) {
        let safe = safe();
        let mut value = 0;
        loop {
            let mut jobs = Vec::new();
            {
                let mut queue = QUEUE.0.lock().unwrap_or_else(|e| e.into_inner());
                while queue.is_empty() {
                    queue = QUEUE.1.wait(queue).unwrap_or_else(|e| e.into_inner());
                }
                let mut bytes = 0;
                while bytes < BATCH.0
                    && jobs.len() < BATCH.1
                    && let Some(job) = queue.pop_front()
                {
                    bytes += job.staging.read as u64;
                    jobs.push(job);
                }
            }
            if safe {
                jobs.retain(|job| {
                    if job.staging.refresh_ahead() {
                        return true;
                    }
                    reject(job);
                    false
                });
                if jobs.is_empty() {
                    continue;
                }
            }
            value += 1;
            if let Err(e) = self.copy(&jobs, value) {
                tracing::warn!(error = %e, "uploads ahead did not run");
                if safe {
                    QUEUE_FAILED.store(true, Relaxed);
                    for job in &jobs {
                        reject(job);
                    }
                    continue;
                }
            }
            finish(jobs);
        }
    }

    fn copy(&self, jobs: &[Arc<Job>], value: u64) -> windows::core::Result<()> {
        let safe = safe();
        if !safe {
            for job in jobs {
                job.staging.refresh();
            }
        }
        // SAFETY: this worker's allocator and list, whose last submission has
        // run; the jobs hold what the list names until after the wait.
        unsafe {
            self.allocator.Reset()?;
            self.list.Reset(&self.allocator, None)?;
            for job in jobs {
                job.record(&self.list);
            }
            self.list.Close()?;
            let sent = crate::clock::Instant::now();
            let list = self.list.cast()?;
            self.queue.ExecuteCommandLists(&[Some(list)]);
            let waited = self.queue.Signal(&self.fence, value).and_then(|()| {
                // Without an event this waits.
                self.fence
                    .SetEventOnCompletion(value, windows::Win32::Foundation::HANDLE::default())
            });
            if safe {
                let seen = self.fence.GetCompletedValue();
                if !completed(seen, value) {
                    crate::host::fail(format_args!(
                        "completion of ahead texture uploads could not be confirmed (fence {seen}/{value}, {waited:?})"
                    ));
                }
            } else {
                waited?;
            }
            if super::ledger::on() {
                super::ledger::batch(sent.elapsed().as_micros() as u64);
                for job in jobs {
                    super::ledger::recorded(
                        super::ledger::AHEAD,
                        job.staging.bytes,
                        job.staging.footprints.len() as u64,
                    );
                }
            }
        }
        Ok(())
    }
}

fn completed(seen: u64, value: u64) -> bool {
    seen != u64::MAX && seen >= value
}

impl Job {
    /// # Safety
    /// `list` is an open copy list, and the job lives until it has run.
    unsafe fn record(&self, list: &ID3D12GraphicsCommandList) {
        let (s, texture) = (&self.staging, &self.copy.texture);
        if safe() && crate::pool::is_pooled(texture) {
            use std::mem::ManuallyDrop;
            // SAFETY: the job holds the pooled texture until the copy has run.
            unsafe {
                list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                    Type: D3D12_RESOURCE_BARRIER_TYPE_ALIASING,
                    Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
                    Anonymous: D3D12_RESOURCE_BARRIER_0 {
                        Aliasing: ManuallyDrop::new(D3D12_RESOURCE_ALIASING_BARRIER {
                            pResourceBefore: ManuallyDrop::new(None),
                            pResourceAfter: std::mem::transmute_copy(texture),
                        }),
                    },
                }]);
            }
        }
        for (i, footprint) in s.footprints.iter().enumerate() {
            let to = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: a borrowed pointer the location never releases.
                pResource: unsafe { std::mem::transmute_copy(texture) },
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: s.first - s.level0 + i as u32,
                },
            };
            let from = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: as above.
                pResource: unsafe { std::mem::transmute_copy(&s.buffer) },
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: s.base + footprint.Offset,
                        ..*footprint
                    },
                },
            };
            // SAFETY: the caller's.
            unsafe { list.CopyTextureRegion(&to, 0, 0, 0, &from, None) };
        }
    }
}

/// A job failed before submitting any work that holds its resources.
fn reject(job: &Job) {
    BYTES.fetch_sub(job.staging.read as u64, Relaxed);
    let callbacks = resolve(&job.callbacks, false);
    landed(&job.copy, LISTED);
    for callback in callbacks {
        callback(false);
    }
}

/// The jobs' copies have run.
fn finish(jobs: Vec<Arc<Job>>) {
    for job in &jobs {
        job.staging.uploaded.store(true, Relaxed);
        job.staging.dirty.store(false, Relaxed);
        job.staging.note_held();
        job.copy
            .ahead
            .store(DONE, std::sync::atomic::Ordering::Release);
        if super::ledger::on() {
            super::ledger::filled(&job.staging);
        }
        BYTES.fetch_sub(job.staging.read as u64, Relaxed);
    }
    {
        let mut way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
        way.retain(|(serial, _)| !jobs.iter().any(|job| job.copy.serial == *serial));
        LANDED.notify_all();
    }
    for job in &jobs {
        let us = job.asked.elapsed().as_micros() as u64;
        let n = STATS[0].fetch_add(1, Relaxed) + 1;
        let bytes = STATS[1].fetch_add(job.staging.read as u64, Relaxed) + job.staging.read as u64;
        let all = STATS[2].fetch_add(us, Relaxed) + us;
        let most = STATS[3].fetch_max(us, Relaxed).max(us);
        if n == 1 || n.is_multiple_of(5000) {
            tracing::info!(
                "textures uploaded ahead of the lists, since the start: {n}, {} MB, {:.1} ms from the asking until they were there, the longest {:.0}; {} turned down, {} waited for by lists",
                bytes >> 20,
                all as f64 / n as f64 / 1e3,
                most as f64 / 1e3,
                STATS[4].load(Relaxed),
                STATS[5].load(Relaxed)
            );
        }
        for f in resolve(&job.callbacks, true) {
            f(true);
        }
    }
    crate::descriptor::host::flip_now();
}

/// Whether `resource`'s host copy was filled here: no list still brings what
/// it shows.
pub(crate) fn there(resource: This) -> bool {
    crate::resource::made_copy(resource)
        .is_some_and(|copy| copy.ahead.load(std::sync::atomic::Ordering::Acquire) == DONE)
}

/// The state of [`HostTexture::ahead`] of a new host copy.
pub(crate) fn fresh() -> AtomicU8 {
    AtomicU8::new(NONE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_removed_device_does_not_confirm_an_upload() {
        assert!(!completed(8, 9));
        assert!(completed(9, 9));
        assert!(!completed(u64::MAX, 9));
    }

    #[test]
    fn a_failed_upload_calls_only_retry_callbacks() {
        let state = Mutex::new(Callbacks::Pending(Vec::new()));
        let (sent, received) = std::sync::mpsc::channel();
        let early = sent.clone();
        after(&state, move |ok| early.send(ok).unwrap());
        for callback in resolve(&state, false) {
            callback(false);
        }
        after(&state, move |ok| sent.send(ok).unwrap());
        assert_eq!(received.into_iter().collect::<Vec<_>>(), vec![false, false]);
    }

    fn placed_test_texture() -> (crate::resource::Placed, *mut u8, usize) {
        use windows_sys::Win32::System::Memory::{
            MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc,
        };
        // 256x256 BC7, nine levels.
        let desc = [3u32, 0, 0, 0, 256, 0, 256, 0x9_0001, 98, 1, 0, 0x105, 0, 0];
        let whole = crate::resource::placed_bytes(&desc).unwrap() as usize;
        // SAFETY: memory of our own that stays.
        let at = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                whole,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            )
        }
        .cast::<u8>();
        assert!(!at.is_null());
        // SAFETY: as above.
        unsafe { (0..whole).for_each(|i| at.add(i).write((i * 13 + i / 509) as u8)) };
        let lease = crate::resource::texture_at(at as u64, &desc).unwrap();
        crate::resource::want_level(lease.this(), 0);
        (lease, at, whole)
    }

    #[test]
    fn a_list_waits_for_a_staging_reservation_to_end() {
        if crate::host::host().is_none() {
            return;
        }
        let (lease, _, _) = placed_test_texture();
        let copy = crate::resource::host_copy(lease.this()).unwrap();
        let reservation = Starting::reserve(&copy).unwrap();
        {
            let way = ON_THEIR_WAY.lock().unwrap_or_else(|e| e.into_inner());
            assert!(
                way.iter()
                    .any(|(serial, job)| *serial == copy.serial && job.is_none())
            );
        }
        let (sent, received) = std::sync::mpsc::channel();
        let used = copy.clone();
        let waiter = std::thread::spawn(move || {
            listed_safe(&used);
            sent.send(used.ahead.load(Relaxed)).unwrap();
        });
        use std::time::Duration;
        assert_eq!(
            received.recv_timeout(Duration::from_millis(50)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        );
        drop(reservation);
        assert_eq!(received.recv_timeout(Duration::from_secs(5)), Ok(LISTED));
        waiter.join().unwrap();
    }

    #[test]
    fn a_bad_later_mip_leaves_staging_untouched() {
        if crate::host::host().is_none() {
            return;
        }
        let (lease, _, _) = placed_test_texture();
        let copy = crate::resource::host_copy(lease.this()).unwrap();
        let mut staging = super::super::staging(lease.this(), &copy, 0).unwrap();
        super::super::unstage(lease.this());
        let staging = Arc::get_mut(&mut staging).unwrap();
        assert!(staging.valid_detile(staging.read));
        staging.footprints[1].Footprint.RowPitch = 1;
        staging.dirty.store(false, Relaxed);
        staging.dirty_levels.store(0, Relaxed);
        let mut published = false;
        // SAFETY: these bytes lie in the first footprint's mapped staging buffer.
        let before = [0x5au8; 16];
        unsafe { staging.data.cast::<[u8; 16]>().write(before) };
        let tiled = vec![0x87; staging.read];
        assert!(!staging.detile(&tiled, true, || published = true));
        // SAFETY: same mapping as above.
        assert_eq!(unsafe { staging.data.cast::<[u8; 16]>().read() }, before);
        assert!(!published);
        assert!(!staging.dirty.load(Relaxed));
        assert_eq!(staging.dirty_levels.load(Relaxed), 0);
    }

    #[test]
    fn an_incomplete_ahead_read_leaves_the_upload_for_a_list() {
        use windows_sys::Win32::System::Memory::{MEM_DECOMMIT, VirtualFree};
        let Some(host) = crate::host::host().filter(|_| safe()) else {
            return;
        };
        let (lease, at, _) = placed_test_texture();
        let copy = crate::resource::host_copy(lease.this()).unwrap();
        let Some(Taken::New(job)) = claim(lease.this(), 0, u64::MAX) else {
            panic!("not taken")
        };
        // SAFETY: the test owns this reservation. Make the worker read across a hole.
        assert_ne!(unsafe { VirtualFree(at.cast(), 4096, MEM_DECOMMIT) }, 0);
        let (sent, received) = std::sync::mpsc::channel();
        job.after(move |ok| sent.send(ok).unwrap());
        send(&job);
        assert_eq!(
            received.recv_timeout(std::time::Duration::from_secs(20)),
            Ok(false)
        );
        assert_eq!(copy.ahead.load(Relaxed), LISTED);
        assert!(!job.staging.uploaded.load(Relaxed));
        assert!(job.staging.last.lock().unwrap().hash.is_none());
        assert!(!there(lease.this()));
        assert!(claim(lease.this(), 0, u64::MAX).is_none());

        let list = host.new_list().unwrap();
        list.close();
        list.reset();
        crate::texture::upload_from(&list, lease.this(), 0);
        list.close();
        host.execute(&[&list]);
        assert!(job.staging.uploaded.load(Relaxed));
    }

    /// The texels arrive by the copy queue, and the job notifies every waiter.
    #[test]
    fn a_placed_texture_is_filled_ahead_of_the_lists() {
        let Some(host) = crate::host::host() else {
            return;
        };
        let (lease, at, whole) = placed_test_texture();
        let texture = lease.this();
        let copy = crate::resource::host_copy(texture).unwrap();
        if !crate::pool::fresh(&copy.texture) {
            return;
        }
        assert!(!there(texture));
        let Some(Taken::New(job)) = claim(texture, 0, u64::MAX) else {
            panic!("not taken")
        };
        let (told, heard) = std::sync::mpsc::channel();
        let also = told.clone();
        let Some(Taken::Known(same)) = claim(texture, 0, u64::MAX) else {
            panic!("not known")
        };
        assert!(Arc::ptr_eq(&job, &same));
        job.after(move |ok| told.send((1, ok)).unwrap());
        same.after(move |ok| also.send((2, ok)).unwrap());
        send(&job);
        let wait = std::time::Duration::from_secs(20);
        assert_eq!(
            (heard.recv_timeout(wait), heard.recv_timeout(wait)),
            (Ok((1, true)), Ok((2, true)))
        );
        assert!(there(texture) && claim(texture, 0, u64::MAX).is_none());
        // Level 0 as the card has it, and as the layout says.
        let layout = crate::resource::texture_memory(texture)
            .and_then(|(_, d)| {
                crate::resource::texture_layout(&d).map(|t| t.planes[0].layout.clone())
            })
            .unwrap();
        let (pitch, rows) = (1024usize, 64usize);
        let mut expected = vec![0u8; pitch * rows];
        // SAFETY: the memory above.
        let tiled = unsafe { std::slice::from_raw_parts(at, whole) };
        layout
            .detile(tiled, 0, 0, &mut expected, pitch, pitch * rows)
            .unwrap();
        let back = host.read_back_buffer((pitch * rows) as u64).unwrap();
        let list = host.new_list().unwrap();
        list.close();
        list.reset();
        let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: 0,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT(98),
                Width: 256,
                Height: 256,
                Depth: 1,
                RowPitch: pitch as u32,
            },
        };
        let to = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(&back) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: footprint,
            },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above.
            pResource: unsafe { std::mem::transmute_copy(&copy.texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: 0,
            },
        };
        // SAFETY: an open list, live resources; the mapping spans the buffer.
        unsafe {
            list.list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            list.close();
            host.execute(&[&list]);
            let mut data = std::ptr::null_mut();
            back.Map(0, None, Some(&mut data)).unwrap();
            let seen = std::slice::from_raw_parts(data.cast::<u8>(), pitch * rows);
            assert!(seen == expected.as_slice(), "level 0's blocks");
            back.Unmap(0, None);
        }
    }
}
