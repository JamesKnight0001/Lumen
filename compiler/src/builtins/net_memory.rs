//! Builtin table: net, mem, arena and gc.
use super::*;

pub(super) const TABLE: &[ModuleFn] = &[
    // net: Winsock2 TCP/UDP sockets. A socket is an int handle (-1 = error).
    // Native side: lumen_net_* in lumen_rt.c. Windows-only.
    ModuleFn {
        module: "net",
        name: "listen",
        arity: 2,
        symbol: "lumen_net_listen",
        eval: |a| crate::net::listen(a),
    },
    ModuleFn {
        module: "net",
        name: "accept",
        arity: 1,
        symbol: "lumen_net_accept",
        eval: |a| crate::net::accept(a),
    },
    ModuleFn {
        module: "net",
        name: "connect",
        arity: 2,
        symbol: "lumen_net_connect",
        eval: |a| crate::net::connect(a),
    },
    ModuleFn {
        module: "net",
        name: "udp",
        arity: 2,
        symbol: "lumen_net_udp",
        eval: |a| crate::net::udp(a),
    },
    ModuleFn {
        module: "net",
        name: "send",
        arity: 2,
        symbol: "lumen_net_send",
        eval: |a| crate::net::send(a),
    },
    ModuleFn {
        module: "net",
        name: "recv",
        arity: 2,
        symbol: "lumen_net_recv",
        eval: |a| crate::net::recv(a),
    },
    ModuleFn {
        module: "net",
        name: "sendto",
        arity: 4,
        symbol: "lumen_net_sendto",
        eval: |a| crate::net::sendto(a),
    },
    ModuleFn {
        module: "net",
        name: "recvfrom",
        arity: 2,
        symbol: "lumen_net_recvfrom",
        eval: |a| crate::net::recvfrom(a),
    },
    ModuleFn {
        module: "net",
        name: "close",
        arity: 1,
        symbol: "lumen_net_close",
        eval: |a| crate::net::close(a),
    },
    ModuleFn {
        module: "net",
        name: "shutdown",
        arity: 2,
        symbol: "lumen_net_shutdown",
        eval: |a| crate::net::shutdown(a),
    },
    ModuleFn {
        module: "net",
        name: "set_timeout",
        arity: 2,
        symbol: "lumen_net_set_timeout",
        eval: |a| crate::net::set_timeout(a),
    },
    ModuleFn {
        module: "net",
        name: "set_blocking",
        arity: 2,
        symbol: "lumen_net_set_blocking",
        eval: |a| crate::net::set_blocking(a),
    },
    ModuleFn {
        module: "net",
        name: "set_opt",
        arity: 3,
        symbol: "lumen_net_set_opt",
        eval: |a| crate::net::set_opt(a),
    },
    ModuleFn {
        module: "net",
        name: "poll",
        arity: 2,
        symbol: "lumen_net_poll",
        eval: |a| crate::net::poll(a),
    },
    ModuleFn {
        module: "net",
        name: "resolve",
        arity: 1,
        symbol: "lumen_net_resolve",
        eval: |a| crate::net::resolve(a),
    },
    ModuleFn {
        module: "net",
        name: "local_port",
        arity: 1,
        symbol: "lumen_net_local_port",
        eval: |a| crate::net::local_port(a),
    },
    ModuleFn {
        module: "net",
        name: "peer_addr",
        arity: 1,
        symbol: "lumen_net_peer_addr",
        eval: |a| crate::net::peer_addr(a),
    },
    ModuleFn {
        module: "net",
        name: "errno",
        arity: 0,
        symbol: "lumen_net_errno",
        eval: |a| crate::net::errno(a),
    },
    // mem: low-level raw memory allocation, typed reads/writes, volatile MMIO, fence.
    ModuleFn {
        module: "mem",
        name: "alloc",
        arity: 1,
        symbol: "lumen_mem_alloc",
        eval: |a| {
            let sz = mem_int(arg(a, 0)?, "alloc")?;
            if sz <= 0 {
                return Ok(Value::Int(0));
            }
            let p = unsafe { malloc(sz as usize) as *mut u8 };
            if p.is_null() {
                return Err("mem.alloc: out of memory".into());
            }
            Ok(Value::Int((p as usize) as i64))
        },
    },
    ModuleFn {
        module: "mem",
        name: "realloc",
        arity: 2,
        symbol: "lumen_mem_realloc",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "realloc")? as *mut core::ffi::c_void;
            let sz = mem_int(arg(a, 1)?, "realloc")?;
            if sz <= 0 {
                unsafe { free(p) };
                return Ok(Value::Int(0));
            }
            let q = unsafe { realloc(p, sz as usize) as *mut u8 };
            if q.is_null() {
                return Err("mem.realloc: out of memory".into());
            }
            Ok(Value::Int((q as usize) as i64))
        },
    },
    ModuleFn {
        module: "mem",
        name: "free",
        arity: 1,
        symbol: "lumen_mem_free",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "free")? as *mut core::ffi::c_void;
            unsafe { free(p) };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "copy",
        arity: 3,
        symbol: "lumen_mem_copy",
        eval: |a| {
            let dst = mem_addr(arg(a, 0)?, "copy")? as *mut u8;
            let src = mem_addr(arg(a, 1)?, "copy")? as *const u8;
            let n = mem_int(arg(a, 2)?, "copy")?;
            if n > 0 && (dst.is_null() || src.is_null()) {
                return Err("mem.copy: null pointer dereference".into());
            }
            if n > 0 {
                unsafe { std::ptr::copy(src, dst, n as usize) };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "set",
        arity: 3,
        symbol: "lumen_mem_set",
        eval: |a| {
            let dst = mem_addr(arg(a, 0)?, "set")? as *mut u8;
            let b = mem_int(arg(a, 1)?, "set")? as u8;
            let n = mem_int(arg(a, 2)?, "set")?;
            if n > 0 && (dst.is_null()) {
                return Err("mem.set: null pointer dereference".into());
            }
            if n > 0 {
                unsafe { std::ptr::write_bytes(dst, b, n as usize) };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "cmp",
        arity: 3,
        symbol: "lumen_mem_cmp",
        eval: |a| {
            let p1 = mem_addr(arg(a, 0)?, "cmp")? as *const u8;
            let p2 = mem_addr(arg(a, 1)?, "cmp")? as *const u8;
            let n = mem_int(arg(a, 2)?, "cmp")?;
            if n > 0 && (p1.is_null() || p2.is_null()) {
                return Err("mem.cmp: null pointer dereference".into());
            }
            if n <= 0 {
                return Ok(Value::Int(0));
            }
            let r = unsafe {
                memcmp(
                    p1 as *const std::ffi::c_void,
                    p2 as *const std::ffi::c_void,
                    n as usize,
                )
            };
            Ok(Value::Int(if r < 0 {
                -1
            } else if r > 0 {
                1
            } else {
                0
            }))
        },
    },
    ModuleFn {
        module: "mem",
        name: "null",
        arity: 0,
        symbol: "lumen_mem_null",
        eval: |_| Ok(Value::Int(0)),
    },
    ModuleFn {
        module: "mem",
        name: "fence",
        arity: 0,
        symbol: "lumen_mem_fence",
        eval: |_| {
            std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "read_i8",
        arity: 1,
        symbol: "lumen_mem_read_i8",
        eval: |a| {
            Ok(Value::Int(
                unsafe { mem_read::<i8>(arg(a, 0)?, "read_i8")? } as i64,
            ))
        },
    },
    ModuleFn {
        module: "mem",
        name: "read_u8",
        arity: 1,
        symbol: "lumen_mem_read_u8",
        eval: |a| {
            Ok(Value::Int(
                unsafe { mem_read::<u8>(arg(a, 0)?, "read_u8")? } as i64,
            ))
        },
    },
    ModuleFn {
        module: "mem",
        name: "read_i16",
        arity: 1,
        symbol: "lumen_mem_read_i16",
        eval: |a| {
            Ok(Value::Int(
                unsafe { mem_read::<i16>(arg(a, 0)?, "read_i16")? } as i64,
            ))
        },
    },
    ModuleFn {
        module: "mem",
        name: "read_u16",
        arity: 1,
        symbol: "lumen_mem_read_u16",
        eval: |a| {
            Ok(Value::Int(
                unsafe { mem_read::<u16>(arg(a, 0)?, "read_u16")? } as i64,
            ))
        },
    },
    ModuleFn {
        module: "mem",
        name: "read_i32",
        arity: 1,
        symbol: "lumen_mem_read_i32",
        eval: |a| {
            Ok(Value::Int(
                unsafe { mem_read::<i32>(arg(a, 0)?, "read_i32")? } as i64,
            ))
        },
    },
    ModuleFn {
        module: "mem",
        name: "read_u32",
        arity: 1,
        symbol: "lumen_mem_read_u32",
        eval: |a| {
            Ok(Value::Int(
                unsafe { mem_read::<u32>(arg(a, 0)?, "read_u32")? } as i64,
            ))
        },
    },
    ModuleFn {
        module: "mem",
        name: "read_i64",
        arity: 1,
        symbol: "lumen_mem_read_i64",
        eval: |a| {
            Ok(Value::Int(unsafe {
                mem_read::<i64>(arg(a, 0)?, "read_i64")?
            }))
        },
    },
    ModuleFn {
        module: "mem",
        name: "read_u64",
        arity: 1,
        symbol: "lumen_mem_read_u64",
        eval: |a| {
            Ok(Value::Int(unsafe {
                mem_read::<u64>(arg(a, 0)?, "read_u64")? as i64
            }))
        },
    },
    ModuleFn {
        module: "mem",
        name: "read_f32",
        arity: 1,
        symbol: "lumen_mem_read_f32",
        eval: |a| {
            Ok(Value::Float(
                unsafe { mem_read::<f32>(arg(a, 0)?, "read_f32")? } as f64,
            ))
        },
    },
    ModuleFn {
        module: "mem",
        name: "read_f64",
        arity: 1,
        symbol: "lumen_mem_read_f64",
        eval: |a| {
            Ok(Value::Float(unsafe {
                mem_read::<f64>(arg(a, 0)?, "read_f64")?
            }))
        },
    },
    ModuleFn {
        module: "mem",
        name: "read_ptr",
        arity: 1,
        symbol: "lumen_mem_read_ptr",
        eval: |a| {
            let p = unsafe { mem_read::<usize>(arg(a, 0)?, "read_ptr")? } as u64;
            Ok(Value::Int(p as i64))
        },
    },
    ModuleFn {
        module: "mem",
        name: "write_i8",
        arity: 2,
        symbol: "lumen_mem_write_i8",
        eval: |a| unsafe {
            mem_write(
                arg(a, 0)?,
                mem_int(arg(a, 1)?, "write_i8")? as i8,
                "write_i8",
            )
        },
    },
    ModuleFn {
        module: "mem",
        name: "write_u8",
        arity: 2,
        symbol: "lumen_mem_write_u8",
        eval: |a| unsafe {
            mem_write(
                arg(a, 0)?,
                mem_int(arg(a, 1)?, "write_u8")? as u8,
                "write_u8",
            )
        },
    },
    ModuleFn {
        module: "mem",
        name: "write_i16",
        arity: 2,
        symbol: "lumen_mem_write_i16",
        eval: |a| unsafe {
            mem_write(
                arg(a, 0)?,
                mem_int(arg(a, 1)?, "write_i16")? as i16,
                "write_i16",
            )
        },
    },
    ModuleFn {
        module: "mem",
        name: "write_u16",
        arity: 2,
        symbol: "lumen_mem_write_u16",
        eval: |a| unsafe {
            mem_write(
                arg(a, 0)?,
                mem_int(arg(a, 1)?, "write_u16")? as u16,
                "write_u16",
            )
        },
    },
    ModuleFn {
        module: "mem",
        name: "write_i32",
        arity: 2,
        symbol: "lumen_mem_write_i32",
        eval: |a| unsafe {
            mem_write(
                arg(a, 0)?,
                mem_int(arg(a, 1)?, "write_i32")? as i32,
                "write_i32",
            )
        },
    },
    ModuleFn {
        module: "mem",
        name: "write_u32",
        arity: 2,
        symbol: "lumen_mem_write_u32",
        eval: |a| unsafe {
            mem_write(
                arg(a, 0)?,
                mem_int(arg(a, 1)?, "write_u32")? as u32,
                "write_u32",
            )
        },
    },
    ModuleFn {
        module: "mem",
        name: "write_i64",
        arity: 2,
        symbol: "lumen_mem_write_i64",
        eval: |a| unsafe { mem_write(arg(a, 0)?, mem_int(arg(a, 1)?, "write_i64")?, "write_i64") },
    },
    ModuleFn {
        module: "mem",
        name: "write_u64",
        arity: 2,
        symbol: "lumen_mem_write_u64",
        eval: |a| unsafe {
            mem_write(
                arg(a, 0)?,
                mem_int(arg(a, 1)?, "write_u64")? as u64,
                "write_u64",
            )
        },
    },
    ModuleFn {
        module: "mem",
        name: "write_f32",
        arity: 2,
        symbol: "lumen_mem_write_f32",
        eval: |a| unsafe {
            mem_write(
                arg(a, 0)?,
                mem_float(arg(a, 1)?, "write_f32")? as f32,
                "write_f32",
            )
        },
    },
    ModuleFn {
        module: "mem",
        name: "write_f64",
        arity: 2,
        symbol: "lumen_mem_write_f64",
        eval: |a| unsafe {
            mem_write(arg(a, 0)?, mem_float(arg(a, 1)?, "write_f64")?, "write_f64")
        },
    },
    ModuleFn {
        module: "mem",
        name: "write_ptr",
        arity: 2,
        symbol: "lumen_mem_write_ptr",
        eval: |a| unsafe { mem_write(arg(a, 0)?, mem_addr(arg(a, 1)?, "write_ptr")?, "write_ptr") },
    },
    ModuleFn {
        module: "mem",
        name: "vread_u8",
        arity: 1,
        symbol: "lumen_mem_vread_u8",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vread_u8")? as *const u8;
            Ok(Value::Int(unsafe { std::ptr::read_volatile(p) } as i64))
        },
    },
    ModuleFn {
        module: "mem",
        name: "vread_u16",
        arity: 1,
        symbol: "lumen_mem_vread_u16",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vread_u16")? as *const u16;
            Ok(Value::Int(unsafe { std::ptr::read_volatile(p) } as i64))
        },
    },
    ModuleFn {
        module: "mem",
        name: "vread_u32",
        arity: 1,
        symbol: "lumen_mem_vread_u32",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vread_u32")? as *const u32;
            Ok(Value::Int(unsafe { std::ptr::read_volatile(p) } as i64))
        },
    },
    ModuleFn {
        module: "mem",
        name: "vread_u64",
        arity: 1,
        symbol: "lumen_mem_vread_u64",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vread_u64")? as *const u64;
            Ok(Value::Int(unsafe { std::ptr::read_volatile(p) } as i64))
        },
    },
    ModuleFn {
        module: "mem",
        name: "vread_i32",
        arity: 1,
        symbol: "lumen_mem_vread_i32",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vread_i32")? as *const i32;
            Ok(Value::Int(unsafe { std::ptr::read_volatile(p) } as i64))
        },
    },
    ModuleFn {
        module: "mem",
        name: "vread_i64",
        arity: 1,
        symbol: "lumen_mem_vread_i64",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vread_i64")? as *const i64;
            Ok(Value::Int(unsafe { std::ptr::read_volatile(p) }))
        },
    },
    ModuleFn {
        module: "mem",
        name: "vwrite_u8",
        arity: 2,
        symbol: "lumen_mem_vwrite_u8",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vwrite_u8")?;
            let v = mem_int(arg(a, 1)?, "vwrite_u8")? as u8;
            unsafe { std::ptr::write_volatile(p, v) };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "vwrite_u16",
        arity: 2,
        symbol: "lumen_mem_vwrite_u16",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vwrite_u16")? as *mut u16;
            let v = mem_int(arg(a, 1)?, "vwrite_u16")? as u16;
            unsafe { std::ptr::write_volatile(p, v) };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "vwrite_u32",
        arity: 2,
        symbol: "lumen_mem_vwrite_u32",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vwrite_u32")? as *mut u32;
            let v = mem_int(arg(a, 1)?, "vwrite_u32")? as u32;
            unsafe { std::ptr::write_volatile(p, v) };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "vwrite_u64",
        arity: 2,
        symbol: "lumen_mem_vwrite_u64",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vwrite_u64")? as *mut u64;
            let v = mem_int(arg(a, 1)?, "vwrite_u64")? as u64;
            unsafe { std::ptr::write_volatile(p, v) };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "vwrite_i32",
        arity: 2,
        symbol: "lumen_mem_vwrite_i32",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vwrite_i32")? as *mut i32;
            let v = mem_int(arg(a, 1)?, "vwrite_i32")? as i32;
            unsafe { std::ptr::write_volatile(p, v) };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "vwrite_i64",
        arity: 2,
        symbol: "lumen_mem_vwrite_i64",
        eval: |a| {
            let p = mem_ptr(arg(a, 0)?, "vwrite_i64")? as *mut i64;
            let v = mem_int(arg(a, 1)?, "vwrite_i64")?;
            unsafe { std::ptr::write_volatile(p, v) };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "alloc_aligned",
        arity: 2,
        symbol: "lumen_mem_alloc_aligned",
        eval: |a| {
            let sz = mem_int(arg(a, 0)?, "alloc_aligned")?;
            let align = mem_int(arg(a, 1)?, "alloc_aligned")?;
            if sz <= 0 {
                return Ok(Value::Int(0));
            }
            if align <= 0 || !(align as usize).is_power_of_two() {
                return Err("mem.alloc_aligned: align must be a positive power of two".into());
            }
            let layout = std::alloc::Layout::from_size_align(sz as usize, align as usize)
                .map_err(|_| "mem.alloc_aligned: invalid size/align".to_string())?;
            let p = unsafe { std::alloc::alloc(layout) };
            if p.is_null() {
                return Err("mem.alloc_aligned: out of memory".into());
            }
            aligned_allocs().lock().unwrap().insert(p as usize, layout);
            Ok(Value::Int(p as usize as i64))
        },
    },
    ModuleFn {
        module: "mem",
        name: "free_aligned",
        arity: 1,
        symbol: "lumen_mem_free_aligned",
        eval: |a| {
            let addr = mem_addr(arg(a, 0)?, "free_aligned")?;
            if addr != 0 {
                if let Some(layout) = aligned_allocs().lock().unwrap().remove(&addr) {
                    unsafe { std::alloc::dealloc(addr as *mut u8, layout) };
                } else {
                    unsafe { free(addr as *mut core::ffi::c_void) };
                }
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "virtual_alloc",
        arity: 2,
        symbol: "lumen_mem_virtual_alloc",
        eval: |a| {
            let sz = mem_int(arg(a, 0)?, "virtual_alloc")?;
            let prot = mem_int(arg(a, 1)?, "virtual_alloc")?;
            let p = interp_virtual_alloc(sz, prot)?;
            Ok(Value::Int(p as i64))
        },
    },
    ModuleFn {
        module: "mem",
        name: "virtual_free",
        arity: 2,
        symbol: "lumen_mem_virtual_free",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "virtual_free")?;
            let sz = mem_int(arg(a, 1)?, "virtual_free")?;
            interp_virtual_free(p, sz);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "protect",
        arity: 3,
        symbol: "lumen_mem_protect",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "protect")?;
            let sz = mem_int(arg(a, 1)?, "protect")?;
            let prot = mem_int(arg(a, 2)?, "protect")?;
            Ok(Value::Bool(interp_virtual_protect(p, sz, prot)))
        },
    },
    ModuleFn {
        module: "mem",
        name: "mmap_ro",
        arity: 1,
        symbol: "lumen_mem_mmap_ro",
        eval: |a| {
            let Value::Str(_) = arg(a, 0)? else {
                return Err("mem.mmap_ro: expected a string".into());
            };
            let path = str_arg(a, 0)?;
            Ok(Value::Int(interp_mmap_ro(&path) as i64))
        },
    },
    ModuleFn {
        module: "mem",
        name: "mmap_rw",
        arity: 2,
        symbol: "lumen_mem_mmap_rw",
        eval: |a| {
            let Value::Str(_) = arg(a, 0)? else {
                return Err("mem.mmap_rw: expected a string".into());
            };
            let path = str_arg(a, 0)?;
            let sz = mem_int(arg(a, 1)?, "mmap_rw")?;
            Ok(Value::Int(interp_mmap_rw(&path, sz) as i64))
        },
    },
    ModuleFn {
        module: "mem",
        name: "mmap_size",
        arity: 1,
        symbol: "lumen_mem_mmap_size",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "mmap_size")?;
            Ok(Value::Int(interp_mmap_size(p) as i64))
        },
    },
    ModuleFn {
        module: "mem",
        name: "munmap",
        arity: 1,
        symbol: "lumen_mem_munmap",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "munmap")?;
            interp_munmap(p);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "arena",
        name: "new",
        arity: 1,
        symbol: "lumen_bump_arena_new",
        eval: |a| {
            let sz = mem_int(arg(a, 0)?, "arena.new")?;
            let p = interp_arena_new(sz);
            if p == 0 {
                return Err("arena.new: out of memory".into());
            }
            Ok(Value::Int(p as i64))
        },
    },
    ModuleFn {
        module: "arena",
        name: "alloc",
        arity: 2,
        symbol: "lumen_bump_arena_alloc",
        eval: |a| {
            let ap = record_of(arg(a, 0)?, Record::Arena, "arena.alloc")?;
            let sz = mem_int(arg(a, 1)?, "arena.alloc")?;
            Ok(Value::Int(interp_arena_alloc(ap, sz) as i64))
        },
    },
    ModuleFn {
        module: "arena",
        name: "reset",
        arity: 1,
        symbol: "lumen_bump_arena_reset",
        eval: |a| {
            let ap = record_of(arg(a, 0)?, Record::Arena, "arena.reset")?;
            interp_arena_reset(ap);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "arena",
        name: "used",
        arity: 1,
        symbol: "lumen_bump_arena_used",
        eval: |a| {
            let ap = record_of(arg(a, 0)?, Record::Arena, "arena.used")?;
            Ok(Value::Int(interp_arena_used(ap) as i64))
        },
    },
    ModuleFn {
        module: "arena",
        name: "free",
        arity: 1,
        symbol: "lumen_bump_arena_free",
        eval: |a| {
            let ap = take_record(arg(a, 0)?, Record::Arena, "arena.free")?;
            interp_arena_free(ap);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "zero",
        arity: 2,
        symbol: "lumen_mem_zero",
        eval: |a| {
            let dst = mem_addr(arg(a, 0)?, "zero")?;
            let n = mem_int(arg(a, 1)?, "zero")?;
            if n > 0 && (dst == 0) {
                return Err("mem.zero: null pointer dereference".into());
            }
            if n > 0 {
                unsafe { std::ptr::write_bytes(dst as *mut u8, 0, n as usize) };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "mem",
        name: "ptr_add",
        arity: 2,
        symbol: "lumen_mem_ptr_add",
        eval: |a| {
            let p = mem_addr(arg(a, 0)?, "ptr_add")?;
            let off = mem_int(arg(a, 1)?, "ptr_add")?;
            Ok(Value::Int((p as i64).wrapping_add(off)))
        },
    },
    ModuleFn {
        module: "mem",
        name: "ptr_sub",
        arity: 2,
        symbol: "lumen_mem_ptr_sub",
        eval: |a| {
            let a_p = mem_addr(arg(a, 0)?, "ptr_sub")?;
            let b_p = mem_addr(arg(a, 1)?, "ptr_sub")?;
            Ok(Value::Int((a_p as i64).wrapping_sub(b_p as i64)))
        },
    },
    ModuleFn {
        module: "gc",
        name: "pause",
        arity: 0,
        symbol: "lumen_gc_pause",
        eval: |_| {
            crate::cycles::pause();
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "gc",
        name: "resume",
        arity: 0,
        symbol: "lumen_gc_resume",
        eval: |_| {
            crate::cycles::resume();
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "gc",
        name: "collect",
        arity: 0,
        symbol: "lumen_gc_force",
        eval: |_| {
            crate::cycles::collect();
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "gc",
        name: "live",
        arity: 0,
        symbol: "lumen_gc_live_val",
        eval: |_| Ok(Value::Int(crate::cycles::live() as i64)),
    },
];
