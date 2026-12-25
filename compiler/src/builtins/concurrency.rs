//! Builtin table: atomic, thread, parallel, sync and simd.
use super::*;

/// Only native code can start a thread, so no number but 0 is a handle here.
fn no_thread(args: &[Value], who: &str) -> Result<Value, String> {
    match arg(args, 0)? {
        Value::Int(0) => Ok(Value::Nil),
        _ => Err(format!("{who}: invalid or freed handle")),
    }
}

pub(super) const TABLE: &[ModuleFn] = &[
    // ---- atomic.* ----------------------------------------------------------
    ModuleFn {
        module: "atomic",
        name: "fence",
        arity: 0,
        symbol: "lumen_atomic_fence",
        eval: |_| {
            std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "atomic",
        name: "fence_seq_cst",
        arity: 0,
        symbol: "lumen_atomic_fence_seq_cst",
        eval: |_| {
            std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "atomic",
        name: "fence_acquire",
        arity: 0,
        symbol: "lumen_atomic_fence_acquire",
        eval: |_| {
            std::sync::atomic::fence(std::sync::atomic::Ordering::Acquire);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "atomic",
        name: "fence_release",
        arity: 0,
        symbol: "lumen_atomic_fence_release",
        eval: |_| {
            std::sync::atomic::fence(std::sync::atomic::Ordering::Release);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "atomic",
        name: "load_u32",
        arity: 1,
        symbol: "lumen_atomic_load_u32",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "atomic.load_u32")? as *const std::sync::atomic::AtomicU32;
            let v = unsafe { (*p).load(std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(v as i64))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "store_u32",
        arity: 2,
        symbol: "lumen_atomic_store_u32",
        eval: |a| {
            let p =
                mem_ptr(arg(a, 0)?, "atomic.store_u32")? as *const std::sync::atomic::AtomicU32;
            let v = mem_int(arg(a, 1)?, "atomic.store_u32")? as u32;
            unsafe { (*p).store(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "atomic",
        name: "add_u32",
        arity: 2,
        symbol: "lumen_atomic_add_u32",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "atomic.add_u32")? as *const std::sync::atomic::AtomicU32;
            let v = mem_int(arg(a, 1)?, "atomic.add_u32")? as u32;
            let old = unsafe { (*p).fetch_add(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(old as i64))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "fetch_add_u32",
        arity: 2,
        symbol: "lumen_atomic_fetch_add_u32",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "atomic.fetch_add_u32")?
                as *const std::sync::atomic::AtomicU32;
            let v = mem_int(arg(a, 1)?, "atomic.fetch_add_u32")? as u32;
            let old = unsafe { (*p).fetch_add(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(old as i64))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "sub_u32",
        arity: 2,
        symbol: "lumen_atomic_sub_u32",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "atomic.sub_u32")? as *const std::sync::atomic::AtomicU32;
            let v = mem_int(arg(a, 1)?, "atomic.sub_u32")? as u32;
            let old = unsafe { (*p).fetch_sub(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(old as i64))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "fetch_sub_u32",
        arity: 2,
        symbol: "lumen_atomic_fetch_sub_u32",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "atomic.fetch_sub_u32")?
                as *const std::sync::atomic::AtomicU32;
            let v = mem_int(arg(a, 1)?, "atomic.fetch_sub_u32")? as u32;
            let old = unsafe { (*p).fetch_sub(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(old as i64))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "xchg_u32",
        arity: 2,
        symbol: "lumen_atomic_xchg_u32",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "atomic.xchg_u32")? as *const std::sync::atomic::AtomicU32;
            let v = mem_int(arg(a, 1)?, "atomic.xchg_u32")? as u32;
            let old = unsafe { (*p).swap(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(old as i64))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "cas_u32",
        arity: 3,
        symbol: "lumen_atomic_cas_u32",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "atomic.cas_u32")? as *const std::sync::atomic::AtomicU32;
            let exp = mem_int(arg(a, 1)?, "atomic.cas_u32")? as u32;
            let newv = mem_int(arg(a, 2)?, "atomic.cas_u32")? as u32;
            let ok = unsafe {
                (*p).compare_exchange(
                    exp,
                    newv,
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                )
                .is_ok()
            };
            Ok(Value::Bool(ok))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "load_u64",
        arity: 1,
        symbol: "lumen_atomic_load_u64",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "atomic.load_u64")? as *const std::sync::atomic::AtomicU64;
            let v = unsafe { (*p).load(std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(v as i64))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "store_u64",
        arity: 2,
        symbol: "lumen_atomic_store_u64",
        eval: |a| {
            let p =
                mem_ptr(arg(a, 0)?, "atomic.store_u64")? as *const std::sync::atomic::AtomicU64;
            let v = mem_int(arg(a, 1)?, "atomic.store_u64")? as u64;
            unsafe { (*p).store(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "atomic",
        name: "add_u64",
        arity: 2,
        symbol: "lumen_atomic_add_u64",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "atomic.add_u64")? as *const std::sync::atomic::AtomicU64;
            let v = mem_int(arg(a, 1)?, "atomic.add_u64")? as u64;
            let old = unsafe { (*p).fetch_add(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(old as i64))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "fetch_add_u64",
        arity: 2,
        symbol: "lumen_atomic_fetch_add_u64",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "atomic.fetch_add_u64")?
                as *const std::sync::atomic::AtomicU64;
            let v = mem_int(arg(a, 1)?, "atomic.fetch_add_u64")? as u64;
            let old = unsafe { (*p).fetch_add(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(old as i64))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "sub_u64",
        arity: 2,
        symbol: "lumen_atomic_sub_u64",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "atomic.sub_u64")? as *const std::sync::atomic::AtomicU64;
            let v = mem_int(arg(a, 1)?, "atomic.sub_u64")? as u64;
            let old = unsafe { (*p).fetch_sub(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(old as i64))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "fetch_sub_u64",
        arity: 2,
        symbol: "lumen_atomic_fetch_sub_u64",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "atomic.fetch_sub_u64")?
                as *const std::sync::atomic::AtomicU64;
            let v = mem_int(arg(a, 1)?, "atomic.fetch_sub_u64")? as u64;
            let old = unsafe { (*p).fetch_sub(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(old as i64))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "xchg_u64",
        arity: 2,
        symbol: "lumen_atomic_xchg_u64",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "atomic.xchg_u64")? as *const std::sync::atomic::AtomicU64;
            let v = mem_int(arg(a, 1)?, "atomic.xchg_u64")? as u64;
            let old = unsafe { (*p).swap(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(old as i64))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "cas_u64",
        arity: 3,
        symbol: "lumen_atomic_cas_u64",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "atomic.cas_u64")? as *const std::sync::atomic::AtomicU64;
            let exp = mem_int(arg(a, 1)?, "atomic.cas_u64")? as u64;
            let newv = mem_int(arg(a, 2)?, "atomic.cas_u64")? as u64;
            let ok = unsafe {
                (*p).compare_exchange(
                    exp,
                    newv,
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                )
                .is_ok()
            };
            Ok(Value::Bool(ok))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "load_i64",
        arity: 1,
        symbol: "lumen_atomic_load_i64",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "atomic.load_i64")? as *const std::sync::atomic::AtomicI64;
            let v = unsafe { (*p).load(std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(v))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "store_i64",
        arity: 2,
        symbol: "lumen_atomic_store_i64",
        eval: |a| {
            let p =
                mem_ptr(arg(a, 0)?, "atomic.store_i64")? as *const std::sync::atomic::AtomicI64;
            let v = mem_int(arg(a, 1)?, "atomic.store_i64")?;
            unsafe { (*p).store(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "atomic",
        name: "fetch_add_i64",
        arity: 2,
        symbol: "lumen_atomic_fetch_add_i64",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "atomic.fetch_add_i64")?
                as *const std::sync::atomic::AtomicI64;
            let v = mem_int(arg(a, 1)?, "atomic.fetch_add_i64")?;
            let old = unsafe { (*p).fetch_add(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(old))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "fetch_sub_i64",
        arity: 2,
        symbol: "lumen_atomic_fetch_sub_i64",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "atomic.fetch_sub_i64")?
                as *const std::sync::atomic::AtomicI64;
            let v = mem_int(arg(a, 1)?, "atomic.fetch_sub_i64")?;
            let old = unsafe { (*p).fetch_sub(v, std::sync::atomic::Ordering::SeqCst) };
            Ok(Value::Int(old))
        },
    },
    ModuleFn {
        module: "atomic",
        name: "cas_i64",
        arity: 3,
        symbol: "lumen_atomic_cas_i64",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "atomic.cas_i64")? as *const std::sync::atomic::AtomicI64;
            let exp = mem_int(arg(a, 1)?, "atomic.cas_i64")?;
            let newv = mem_int(arg(a, 2)?, "atomic.cas_i64")?;
            let ok = unsafe {
                (*p).compare_exchange(
                    exp,
                    newv,
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                )
                .is_ok()
            };
            Ok(Value::Bool(ok))
        },
    },
    // ---- thread.* ----------------------------------------------------------
    ModuleFn {
        module: "thread",
        name: "spawn",
        arity: 2,
        symbol: "lumen_thread_spawn",
        eval: |_| {
            Err(
                "thread.spawn requires native LLVM compilation (`lumen build --backend llvm`)"
                    .into(),
            )
        },
    },
    ModuleFn {
        module: "thread",
        name: "join",
        arity: 1,
        symbol: "lumen_thread_join",
        eval: |a| no_thread(a, "thread.join"),
    },
    ModuleFn {
        module: "thread",
        name: "detach",
        arity: 1,
        symbol: "lumen_thread_detach_handle",
        eval: |a| no_thread(a, "thread.detach"),
    },
    ModuleFn {
        module: "thread",
        name: "cpu_count",
        arity: 0,
        symbol: "lumen_thread_cpu_count",
        eval: |_| {
            let n = std::thread::available_parallelism()
                .map(|p| p.get())
                .unwrap_or(1);
            Ok(Value::Int(n as i64))
        },
    },
    ModuleFn {
        module: "thread",
        name: "current_id",
        arity: 0,
        symbol: "lumen_thread_current_id",
        eval: |_| Ok(Value::Int(1)),
    },
    ModuleFn {
        module: "thread",
        name: "yield",
        arity: 0,
        symbol: "lumen_thread_yield",
        eval: |_| {
            std::thread::yield_now();
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "thread",
        name: "sleep_ms",
        arity: 1,
        symbol: "lumen_thread_sleep_ms",
        eval: |a| {
            let ms = mem_int(arg(a, 0)?, "thread.sleep_ms")?;
            if ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(ms as u64));
            }
            Ok(Value::Nil)
        },
    },
    // ---- parallel.* --------------------------------------------------------
    ModuleFn {
        module: "parallel",
        name: "num_threads",
        arity: 0,
        symbol: "lumen_parallel_num_threads",
        eval: |_| {
            let n = std::thread::available_parallelism()
                .map(|p| p.get())
                .unwrap_or(1);
            Ok(Value::Int(n as i64))
        },
    },
    ModuleFn {
        module: "parallel",
        name: "set_threads",
        arity: 1,
        symbol: "lumen_parallel_set_threads",
        // The VM has no threads. The answer is the one of `parallel.c`.
        eval: |a| {
            let n = want_int(arg(a, 0)?, "parallel.set_threads: count")?;
            Ok(Value::Int(n.clamp(1, 64)))
        },
    },
    ModuleFn {
        module: "parallel",
        name: "for_range",
        arity: 4,
        symbol: "lumen_parallel_for_range",
        eval: |_| Err("parallel.for_range requires native LLVM compilation".into()),
    },
    // ---- sync.* ------------------------------------------------------------
    ModuleFn {
        module: "sync",
        name: "mutex_new",
        arity: 0,
        symbol: "lumen_sync_mutex_new",
        eval: |_| {
            let m = new_record(std::sync::Mutex::new(()), Record::Mutex);
            Ok(Value::Int(m as i64))
        },
    },
    ModuleFn {
        module: "sync",
        name: "mutex_lock",
        arity: 1,
        symbol: "lumen_sync_mutex_lock",
        eval: |a| {
            record_of(arg(a, 0)?, Record::Mutex, "sync.mutex_lock")?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "sync",
        name: "mutex_unlock",
        arity: 1,
        symbol: "lumen_sync_mutex_unlock",
        eval: |a| {
            record_of(arg(a, 0)?, Record::Mutex, "sync.mutex_unlock")?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "sync",
        name: "mutex_free",
        arity: 1,
        symbol: "lumen_sync_mutex_free",
        eval: |a| {
            let p = take_record(arg(a, 0)?, Record::Mutex, "sync.mutex_free")? as *mut std::sync::Mutex<()>;
            if !p.is_null() {
                unsafe { drop(Box::from_raw(p)) };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "sync",
        name: "spinlock_new",
        arity: 0,
        symbol: "lumen_sync_spinlock_new",
        eval: |_| {
            let s = new_record(std::sync::atomic::AtomicBool::new(false), Record::Spinlock);
            Ok(Value::Int(s as i64))
        },
    },
    ModuleFn {
        module: "sync",
        name: "spinlock_lock",
        arity: 1,
        symbol: "lumen_sync_spinlock_lock",
        eval: |a| {
            let p =
                record_of(arg(a, 0)?, Record::Spinlock, "sync.spinlock_lock")? as *const std::sync::atomic::AtomicBool;
            if !p.is_null() {
                unsafe {
                    while (*p).swap(true, std::sync::atomic::Ordering::Acquire) {
                        std::hint::spin_loop();
                    }
                }
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "sync",
        name: "spinlock_unlock",
        arity: 1,
        symbol: "lumen_sync_spinlock_unlock",
        eval: |a| {
            let p = record_of(arg(a, 0)?, Record::Spinlock, "sync.spinlock_unlock")?
                as *const std::sync::atomic::AtomicBool;
            if !p.is_null() {
                unsafe { (*p).store(false, std::sync::atomic::Ordering::Release) };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "sync",
        name: "spinlock_free",
        arity: 1,
        symbol: "lumen_sync_spinlock_free",
        eval: |a| {
            let p =
                take_record(arg(a, 0)?, Record::Spinlock, "sync.spinlock_free")? as *mut std::sync::atomic::AtomicBool;
            if !p.is_null() {
                unsafe { drop(Box::from_raw(p)) };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "sync",
        name: "barrier_new",
        arity: 1,
        symbol: "lumen_sync_barrier_new",
        eval: |a| {
            let count = arg(a, 0)?;
            let c = want_int(count, "sync.barrier_new: count")?.max(1) as usize;
            let b = new_record(std::sync::Barrier::new(c), Record::Barrier);
            Ok(Value::Int(b as i64))
        },
    },
    ModuleFn {
        module: "sync",
        name: "barrier_wait",
        arity: 1,
        symbol: "lumen_sync_barrier_wait",
        eval: |a| {
            let p = record_of(arg(a, 0)?, Record::Barrier, "sync.barrier_wait")? as *const std::sync::Barrier;
            if !p.is_null() {
                unsafe { (*p).wait() };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "sync",
        name: "barrier_free",
        arity: 1,
        symbol: "lumen_sync_barrier_free",
        eval: |a| {
            let p = take_record(arg(a, 0)?, Record::Barrier, "sync.barrier_free")? as *mut std::sync::Barrier;
            if !p.is_null() {
                unsafe { drop(Box::from_raw(p)) };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "sync",
        name: "channel_new",
        arity: 1,
        symbol: "lumen_sync_channel_new",
        eval: |a| {
            let cap = want_int(arg(a, 0)?, "sync.channel_new: cap")?.max(1);
            // `parallel.c` has the same limit.
            if cap > 1 << 24 {
                return Err("sync.channel_new: the capacity must be at most 16777216".into());
            }
            let cap = cap as usize;
            let queue = std::collections::VecDeque::<Value>::new();
            let ch = new_record(std::sync::Mutex::new((queue, cap, false)), Record::Channel);
            Ok(Value::Int(ch as i64))
        },
    },
    ModuleFn {
        module: "sync",
        name: "channel_send",
        arity: 2,
        symbol: "lumen_sync_channel_send",
        eval: |a| {
            let p = record_of(arg(a, 0)?, Record::Channel, "sync.channel_send")?
                as *const std::sync::Mutex<(std::collections::VecDeque<Value>, usize, bool)>;
            let v = arg(a, 1)?.clone();
            if p.is_null() {
                return Ok(Value::Bool(false));
            }
            let mut g = unsafe { (*p).lock().unwrap() };
            if g.2 || g.0.len() >= g.1 {
                return Ok(Value::Bool(false));
            }
            g.0.push_back(v);
            Ok(Value::Bool(true))
        },
    },
    ModuleFn {
        module: "sync",
        name: "channel_recv",
        arity: 1,
        symbol: "lumen_sync_channel_recv",
        eval: |a| {
            let p = record_of(arg(a, 0)?, Record::Channel, "sync.channel_recv")?
                as *const std::sync::Mutex<(std::collections::VecDeque<Value>, usize, bool)>;
            if p.is_null() {
                return Ok(Value::Nil);
            }
            let mut g = unsafe { (*p).lock().unwrap() };
            Ok(g.0.pop_front().unwrap_or(Value::Nil))
        },
    },
    ModuleFn {
        module: "sync",
        name: "channel_try_recv",
        arity: 1,
        symbol: "lumen_sync_channel_try_recv",
        eval: |a| {
            let p = record_of(arg(a, 0)?, Record::Channel, "sync.channel_try_recv")?
                as *const std::sync::Mutex<(std::collections::VecDeque<Value>, usize, bool)>;
            if p.is_null() {
                return Ok(Value::Nil);
            }
            let mut g = unsafe { (*p).lock().unwrap() };
            Ok(g.0.pop_front().unwrap_or(Value::Nil))
        },
    },
    ModuleFn {
        module: "sync",
        name: "channel_close",
        arity: 1,
        symbol: "lumen_sync_channel_close",
        eval: |a| {
            let p = record_of(arg(a, 0)?, Record::Channel, "sync.channel_close")?
                as *const std::sync::Mutex<(std::collections::VecDeque<Value>, usize, bool)>;
            if p.is_null() {
                return Ok(Value::Nil);
            }
            let mut g = unsafe { (*p).lock().unwrap() };
            g.2 = true;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "sync",
        name: "channel_free",
        arity: 1,
        symbol: "lumen_sync_channel_free",
        eval: |a| {
            let p = take_record(arg(a, 0)?, Record::Channel, "sync.channel_free")?
                as *mut std::sync::Mutex<(std::collections::VecDeque<Value>, usize, bool)>;
            if !p.is_null() {
                unsafe { drop(Box::from_raw(p)) };
            }
            Ok(Value::Nil)
        },
    },
    // ---- simd.* (AVX2/FMA accelerated in lumen_rt.c) ---------------------
    ModuleFn {
        module: "simd",
        name: "dot_f32",
        arity: 3,
        symbol: "lumen_simd_dot_f32",
        eval: |a| {
            let ap = mem_addr(arg(a, 0)?, "simd.dot_f32")? as *const f32;
            let bp = mem_addr(arg(a, 1)?, "simd.dot_f32")? as *const f32;
            let n = mem_int(arg(a, 2)?, "simd.dot_f32")?;
            if n > 0 && (ap.is_null() || bp.is_null()) {
                return Err("simd.dot_f32: null pointer dereference".into());
            }
            let mut sum = 0.0f64;
            for i in 0..n.max(0) as usize {
                sum += unsafe { (*ap.add(i)) as f64 * (*bp.add(i)) as f64 };
            }
            Ok(Value::Float(sum))
        },
    },
    ModuleFn {
        module: "simd",
        name: "dot_f64",
        arity: 3,
        symbol: "lumen_simd_dot_f64",
        eval: |a| {
            let ap = mem_addr(arg(a, 0)?, "simd.dot_f64")? as *const f64;
            let bp = mem_addr(arg(a, 1)?, "simd.dot_f64")? as *const f64;
            let n = mem_int(arg(a, 2)?, "simd.dot_f64")?;
            if n > 0 && (ap.is_null() || bp.is_null()) {
                return Err("simd.dot_f64: null pointer dereference".into());
            }
            let mut sum = 0.0f64;
            for i in 0..n.max(0) as usize {
                sum += unsafe { *ap.add(i) * *bp.add(i) };
            }
            Ok(Value::Float(sum))
        },
    },
    ModuleFn {
        module: "simd",
        name: "sum_f32",
        arity: 2,
        symbol: "lumen_simd_sum_f32",
        eval: |a| {
            let ap = mem_addr(arg(a, 0)?, "simd.sum_f32")? as *const f32;
            let n = mem_int(arg(a, 1)?, "simd.sum_f32")?;
            if n > 0 && (ap.is_null()) {
                return Err("simd.sum_f32: null pointer dereference".into());
            }
            let mut sum = 0.0f64;
            for i in 0..n.max(0) as usize {
                sum += unsafe { (*ap.add(i)) as f64 };
            }
            Ok(Value::Float(sum))
        },
    },
    ModuleFn {
        module: "simd",
        name: "axpy_f32",
        arity: 4,
        symbol: "lumen_simd_axpy_f32",
        eval: |a| {
            let alpha = match arg(a, 0)? {
                Value::Float(f) => *f as f32,
                Value::Int(n) => *n as f32,
                _ => return Err("simd.axpy_f32: alpha must be numeric".into()),
            };
            let xp = mem_addr(arg(a, 1)?, "simd.axpy_f32")? as *const f32;
            let yp = mem_addr(arg(a, 2)?, "simd.axpy_f32")? as *mut f32;
            let n = mem_int(arg(a, 3)?, "simd.axpy_f32")?;
            if n > 0 && (xp.is_null() || yp.is_null()) {
                return Err("simd.axpy_f32: null pointer dereference".into());
            }
            for i in 0..n.max(0) as usize {
                unsafe { *yp.add(i) += alpha * *xp.add(i) };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "simd",
        name: "add_f32",
        arity: 4,
        symbol: "lumen_simd_add_f32",
        eval: |a| {
            let ap = mem_addr(arg(a, 0)?, "simd.add_f32")? as *const f32;
            let bp = mem_addr(arg(a, 1)?, "simd.add_f32")? as *const f32;
            let op = mem_addr(arg(a, 2)?, "simd.add_f32")? as *mut f32;
            let n = mem_int(arg(a, 3)?, "simd.add_f32")?;
            if n > 0 && (ap.is_null() || bp.is_null() || op.is_null()) {
                return Err("simd.add_f32: null pointer dereference".into());
            }
            for i in 0..n.max(0) as usize {
                unsafe { *op.add(i) = *ap.add(i) + *bp.add(i) };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "simd",
        name: "mul_f32",
        arity: 4,
        symbol: "lumen_simd_mul_f32",
        eval: |a| {
            let ap = mem_addr(arg(a, 0)?, "simd.mul_f32")? as *const f32;
            let bp = mem_addr(arg(a, 1)?, "simd.mul_f32")? as *const f32;
            let op = mem_addr(arg(a, 2)?, "simd.mul_f32")? as *mut f32;
            let n = mem_int(arg(a, 3)?, "simd.mul_f32")?;
            if n > 0 && (ap.is_null() || bp.is_null() || op.is_null()) {
                return Err("simd.mul_f32: null pointer dereference".into());
            }
            for i in 0..n.max(0) as usize {
                unsafe { *op.add(i) = *ap.add(i) * *bp.add(i) };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "simd",
        name: "relu_f32",
        arity: 3,
        symbol: "lumen_simd_relu_f32",
        eval: |a| {
            let xp = mem_addr(arg(a, 0)?, "simd.relu_f32")? as *const f32;
            let op = mem_addr(arg(a, 1)?, "simd.relu_f32")? as *mut f32;
            let n = mem_int(arg(a, 2)?, "simd.relu_f32")?;
            if n > 0 && (xp.is_null() || op.is_null()) {
                return Err("simd.relu_f32: null pointer dereference".into());
            }
            for i in 0..n.max(0) as usize {
                let v = unsafe { *xp.add(i) };
                unsafe { *op.add(i) = if v > 0.0 { v } else { 0.0 } };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "simd",
        name: "gemm_f32",
        arity: 6,
        symbol: "lumen_simd_gemm_f32",
        eval: |a| {
            let m = mem_int(arg(a, 0)?, "simd.gemm_f32")?.max(0) as usize;
            let n = mem_int(arg(a, 1)?, "simd.gemm_f32")?.max(0) as usize;
            let k = mem_int(arg(a, 2)?, "simd.gemm_f32")?.max(0) as usize;
            let ap = mem_addr(arg(a, 3)?, "simd.gemm_f32")? as *const f32;
            let bp = mem_addr(arg(a, 4)?, "simd.gemm_f32")? as *const f32;
            let cp = mem_addr(arg(a, 5)?, "simd.gemm_f32")? as *mut f32;
            if m > 0 && n > 0 && (ap.is_null() || bp.is_null() || cp.is_null()) {
                return Err("simd.gemm_f32: null pointer dereference".into());
            }
            // As `simd.c`: a size of 0 leaves `c` as it is.
            let rows = if n == 0 || k == 0 { 0 } else { m };
            for i in 0..rows {
                for j in 0..n {
                    let mut s = 0.0f32;
                    for p in 0..k {
                        s += unsafe { *ap.add(i * k + p) * *bp.add(p * n + j) };
                    }
                    unsafe { *cp.add(i * n + j) = s };
                }
            }
            Ok(Value::Nil)
        },
    },
];
