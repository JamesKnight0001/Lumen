//! A small-block allocator for the `lumen` executable on 64-bit Windows.
//!
//! The VM allocates one or two small blocks per string, struct or closure,
//! and the Windows heap takes several times longer for each than glibc or
//! CPython's allocator (PERF-07). Blocks up to 512 bytes come from
//! per-thread free lists, one per 16-byte size class; larger ones go to the
//! system allocator.
//!
//! A block may be freed on another thread. A thread that collects more than
//! two batches of one size hands a batch to a shared pool, where the thread
//! that allocates finds it, so passing data between threads does not grow
//! memory. When a thread ends, the next new thread takes over its lists.
//! Memory for small blocks is reused but not returned to the system.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::ptr::{null_mut, write_bytes};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

const UNIT: usize = 16;
const CLASSES: usize = 32;
const MAX_SMALL: usize = UNIT * CLASSES;
const CHUNK: usize = 256 * 1024;
const BATCH_BYTES: usize = 32 * 1024;

pub struct SmallAlloc;

/// A free block. `next_batch` is used only by the first block of a batch in
/// the shared pool.
struct Block {
    next: *mut Block,
    next_batch: *mut Block,
}

struct Cache {
    free: [*mut Block; CLASSES],
    count: [usize; CLASSES],
    fresh: *mut u8,
    fresh_left: usize,
    /// The next cache in the pool of caches whose thread has ended.
    next: *mut Cache,
}

impl Cache {
    const EMPTY: Cache = Cache {
        free: [null_mut(); CLASSES],
        count: [0; CLASSES],
        fresh: null_mut(),
        fresh_left: 0,
        next: null_mut(),
    };

    #[inline(always)]
    unsafe fn take(&mut self, class: usize) -> *mut u8 {
        let head = self.free[class];
        if head.is_null() {
            return self.refill(class);
        }
        self.free[class] = (*head).next;
        self.count[class] -= 1;
        head as *mut u8
    }

    #[inline(always)]
    unsafe fn give(&mut self, class: usize, p: *mut u8) {
        let block = p as *mut Block;
        (*block).next = self.free[class];
        self.free[class] = block;
        self.count[class] += 1;
        if self.count[class] >= 2 * batch_len(class) {
            self.spill(class);
        }
    }

    /// The free list is empty: take a batch from the shared pool, or cut a
    /// new block.
    #[cold]
    #[inline(never)]
    unsafe fn refill(&mut self, class: usize) -> *mut u8 {
        if SHARED.has_batch[class].load(Ordering::Relaxed) {
            let batch = SHARED.with(|s| {
                let batch = s.batches[class];
                if !batch.is_null() {
                    s.batches[class] = (*batch).next_batch;
                }
                SHARED.has_batch[class].store(!s.batches[class].is_null(), Ordering::Relaxed);
                batch
            });
            if !batch.is_null() {
                self.free[class] = (*batch).next;
                self.count[class] = batch_len(class) - 1;
                return batch as *mut u8;
            }
        }
        let size = (class + 1) * UNIT;
        if self.fresh_left < size {
            // The rest of the old chunk is a whole number of units, so it is
            // one free block of a smaller class.
            if self.fresh_left > 0 {
                let rest = self.fresh;
                let rest_class = self.fresh_left / UNIT - 1;
                self.fresh_left = 0;
                self.give(rest_class, rest);
            }
            let chunk = System.alloc(Layout::from_size_align_unchecked(CHUNK, UNIT));
            if chunk.is_null() {
                return chunk;
            }
            self.fresh = chunk;
            self.fresh_left = CHUNK;
        }
        let p = self.fresh;
        self.fresh = p.add(size);
        self.fresh_left -= size;
        p
    }

    /// Move one batch of free blocks to the shared pool.
    #[cold]
    #[inline(never)]
    unsafe fn spill(&mut self, class: usize) {
        let n = batch_len(class);
        let first = self.free[class];
        let mut last = first;
        for _ in 1..n {
            last = (*last).next;
        }
        self.free[class] = (*last).next;
        self.count[class] -= n;
        (*last).next = null_mut();
        SHARED.with(|s| {
            (*first).next_batch = s.batches[class];
            s.batches[class] = first;
            SHARED.has_batch[class].store(true, Ordering::Relaxed);
        });
    }
}

#[inline(always)]
const fn batch_len(class: usize) -> usize {
    BATCH_BYTES / ((class + 1) * UNIT)
}

struct Pool {
    batches: [*mut Block; CLASSES],
    idle_caches: *mut Cache,
}

/// State shared by all threads, behind a spin lock: the standard mutex may
/// itself allocate.
struct Shared {
    locked: AtomicBool,
    has_batch: [AtomicBool; CLASSES],
    pool: UnsafeCell<Pool>,
}

unsafe impl Sync for Shared {}

static SHARED: Shared = Shared {
    locked: AtomicBool::new(false),
    has_batch: [const { AtomicBool::new(false) }; CLASSES],
    pool: UnsafeCell::new(Pool {
        batches: [null_mut(); CLASSES],
        idle_caches: null_mut(),
    }),
};

impl Shared {
    fn with<R>(&self, f: impl FnOnce(&mut Pool) -> R) -> R {
        while self
            .locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            std::thread::yield_now();
        }
        // SAFETY: the lock is held, and no `f` in this file allocates
        // through this allocator or panics.
        let r = f(unsafe { &mut *self.pool.get() });
        self.locked.store(false, Ordering::Release);
        r
    }
}

#[link(name = "kernel32")]
extern "system" {
    fn TlsAlloc() -> u32;
    fn TlsSetValue(slot: u32, value: *mut c_void) -> i32;
    fn FlsAlloc(on_exit: unsafe extern "system" fn(*mut c_void)) -> u32;
    fn FlsSetValue(slot: u32, value: *mut c_void) -> i32;
}

/// Slots below 64 sit in the thread block itself.
const DIRECT_SLOTS: u32 = 64;
const UNSET: u32 = u32::MAX;
/// No direct slot was left at the first allocation: every block of this
/// process comes from the system allocator.
const DISABLED: u32 = u32::MAX - 1;
/// The thread's cache pointer, read on every call.
static TLS_SLOT: AtomicU32 = AtomicU32::new(UNSET);
/// Holds the same pointer only to run `thread_ended`.
static FLS_SLOT: AtomicU32 = AtomicU32::new(UNSET);

/// The calling thread's cache, or null when the allocator is disabled.
#[inline(always)]
unsafe fn current() -> *mut Cache {
    let slot = TLS_SLOT.load(Ordering::Acquire);
    if slot < DIRECT_SLOTS {
        // SAFETY: `TlsSlots` has 64 entries at 0x1480 in the x64 thread
        // block. Unlike `TlsGetValue`, this leaves the
        // thread's last error alone, which FFI callers read later.
        let cache: *mut Cache;
        std::arch::asm!(
            "mov {}, gs:[0x1480 + {} * 8]",
            out(reg) cache,
            in(reg) slot as usize,
            options(nostack, preserves_flags, readonly)
        );
        if !cache.is_null() {
            return cache;
        }
    }
    attach()
}

/// First use on this thread: take over an idle cache or make one.
#[cold]
#[inline(never)]
unsafe fn attach() -> *mut Cache {
    if TLS_SLOT.load(Ordering::Acquire) == UNSET {
        SHARED.with(|_| {
            if TLS_SLOT.load(Ordering::Acquire) == UNSET {
                let (tls, fls) = (TlsAlloc(), FlsAlloc(thread_ended));
                FLS_SLOT.store(fls, Ordering::Release);
                let usable = tls < DIRECT_SLOTS && fls != UNSET;
                TLS_SLOT.store(if usable { tls } else { DISABLED }, Ordering::Release);
            }
        });
    }
    if TLS_SLOT.load(Ordering::Acquire) == DISABLED {
        return null_mut();
    }
    let mut cache = SHARED.with(|s| {
        let c = s.idle_caches;
        if !c.is_null() {
            s.idle_caches = (*c).next;
        }
        c
    });
    if cache.is_null() {
        cache = System.alloc(Layout::new::<Cache>()) as *mut Cache;
        if cache.is_null() {
            std::process::abort();
        }
        cache.write(Cache::EMPTY);
    }
    TlsSetValue(TLS_SLOT.load(Ordering::Acquire), cache.cast());
    FlsSetValue(FLS_SLOT.load(Ordering::Acquire), cache.cast());
    cache
}

/// Hand the thread's cache to the next new thread. A destructor that runs
/// later and allocates attaches again, which registers this callback again.
unsafe extern "system" fn thread_ended(cache: *mut c_void) {
    let cache: *mut Cache = cache.cast();
    if cache.is_null() {
        return;
    }
    TlsSetValue(TLS_SLOT.load(Ordering::Acquire), null_mut());
    SHARED.with(|s| {
        (*cache).next = s.idle_caches;
        s.idle_caches = cache;
    });
}

#[inline(always)]
fn small_class(size: usize, align: usize) -> Option<usize> {
    (size <= MAX_SMALL && align <= UNIT && size != 0).then(|| (size - 1) / UNIT)
}

// SAFETY: a block's class depends only on its layout, which `dealloc` and
// `realloc` receive unchanged, so every block returns to the allocator and
// class it came from. A cache is used by one thread at a time.
unsafe impl GlobalAlloc for SmallAlloc {
    #[inline]
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        match small_class(l.size(), l.align()) {
            Some(class) => match current().as_mut() {
                Some(cache) => cache.take(class),
                None => System.alloc(l),
            },
            None => System.alloc(l),
        }
    }

    #[inline]
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        match small_class(l.size(), l.align()) {
            Some(class) => match current().as_mut() {
                Some(cache) => cache.give(class, p),
                None => System.dealloc(p, l),
            },
            None => System.dealloc(p, l),
        }
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        if small_class(l.size(), l.align()).is_none() {
            return System.alloc_zeroed(l);
        }
        let p = self.alloc(l);
        if !p.is_null() {
            write_bytes(p, 0, l.size());
        }
        p
    }

    unsafe fn realloc(&self, p: *mut u8, l: Layout, new_size: usize) -> *mut u8 {
        let new = Layout::from_size_align_unchecked(new_size, l.align());
        match (
            small_class(l.size(), l.align()),
            small_class(new_size, l.align()),
        ) {
            (None, None) => System.realloc(p, l, new_size),
            // The same class, so the block already has room. The system
            // allocator, when it serves small blocks, must still resize.
            (a, b) if a == b && !current().is_null() => p,
            _ => {
                let q = self.alloc(new);
                if !q.is_null() {
                    std::ptr::copy_nonoverlapping(p, q, l.size().min(new_size));
                    self.dealloc(p, l);
                }
                q
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(size: usize) -> Layout {
        Layout::from_size_align(size, 8).unwrap()
    }

    #[test]
    fn blocks_do_not_overlap_and_keep_their_contents_when_resized() {
        let a = SmallAlloc;
        let mut live: Vec<(*mut u8, usize, u8)> = Vec::new();
        let mut x = 12345u32;
        for i in 0..200_000u32 {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            let size = (x >> 8) as usize % 700 + 1;
            let at = (x >> 4) as usize % live.len().max(1);
            unsafe {
                if live.len() < 500 || x >> 31 == 0 && live.len() < 5000 {
                    let p = a.alloc(layout(size));
                    assert_eq!(p as usize % 8, 0);
                    p.write_bytes(i as u8, size);
                    live.push((p, size, i as u8));
                } else if x >> 30 == 2 {
                    let (p, old, fill) = live[at];
                    let q = a.realloc(p, layout(old), size);
                    for k in 0..old.min(size) {
                        assert_eq!(*q.add(k), fill);
                    }
                    q.write_bytes(fill, size);
                    live[at] = (q, size, fill);
                } else {
                    let (p, size, fill) = live.swap_remove(at);
                    for k in 0..size {
                        assert_eq!(*p.add(k), fill);
                    }
                    a.dealloc(p, layout(size));
                }
            }
        }
        for (p, size, _) in live {
            unsafe { a.dealloc(p, layout(size)) };
        }
    }

    #[test]
    fn zeroed_blocks_are_zero_after_reuse() {
        let a = SmallAlloc;
        unsafe {
            let p = a.alloc(layout(40));
            p.write_bytes(0xff, 40);
            a.dealloc(p, layout(40));
            let q = a.alloc_zeroed(layout(40));
            assert!((0..40).all(|k| *q.add(k) == 0));
            a.dealloc(q, layout(40));
        }
    }

    /// One thread allocates and another frees: the same blocks must come
    /// back, or a server that hands work to threads grows without bound.
    #[test]
    fn blocks_freed_on_another_thread_are_reused() {
        const ROUNDS: usize = 200;
        const PER_ROUND: usize = 5000;
        let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<usize>>(1);
        let consumer = std::thread::spawn(move || {
            for blocks in rx {
                for p in blocks {
                    unsafe { SmallAlloc.dealloc(p as *mut u8, layout(200)) };
                }
            }
        });
        let mut distinct = std::collections::HashSet::new();
        for _ in 0..ROUNDS {
            let blocks: Vec<usize> = (0..PER_ROUND)
                .map(|_| unsafe { SmallAlloc.alloc(layout(200)) as usize })
                .collect();
            distinct.extend(blocks.iter().copied());
            tx.send(blocks).unwrap();
        }
        drop(tx);
        consumer.join().unwrap();
        assert!(
            distinct.len() < 10 * PER_ROUND,
            "{} distinct blocks",
            distinct.len()
        );
    }

    #[test]
    fn a_new_thread_takes_over_the_blocks_of_an_ended_one() {
        let run = || {
            std::thread::spawn(|| unsafe {
                let blocks: Vec<usize> = (0..100)
                    .map(|_| SmallAlloc.alloc(layout(300)) as usize)
                    .collect();
                for p in &blocks {
                    SmallAlloc.dealloc(*p as *mut u8, layout(300));
                }
                blocks
            })
            .join()
            .unwrap()
        };
        let mut distinct = std::collections::HashSet::new();
        for _ in 0..300 {
            distinct.extend(run());
        }
        assert!(distinct.len() < 5000, "{} distinct blocks", distinct.len());
    }
}
