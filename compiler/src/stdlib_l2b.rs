//! Wave L.2b pure-Rust stdlib runtime evaluators (zero external Cargo crates).
//! Covers IPv6/DNS/Unix/poll_many/TLS (`net.*`), `url.*`, streaming `http.*`
//! + server, RFC 6455 `ws.*`, and runtime-loaded `sqlite.*`. Matches `lumen_rt.c`.

use crate::builtins::{
    arg, as_str, b64_encode_bytes, fill_csprng, int_of, list_val, str_arg, str_val, val_bytes,
};
use crate::interp::{LumenMap, Value};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

fn map_val(pairs: Vec<(&str, Value)>) -> Value {
    let mut m = LumenMap::default();
    for (k, v) in pairs {
        m.set(str_val(k.to_string()), v);
    }
    Value::new_map(m)
}

fn bytes_to_list(b: &[u8]) -> Value {
    list_val(b.iter().map(|&x| Value::Int(x as i64)).collect())
}

// ============================================================================
// SHA-1 (FIPS 180-4, for RFC 6455 Sec-WebSocket-Accept)
// ============================================================================

fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    let mut h = [0x67452301u32, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, slot) in w.iter_mut().take(16).enumerate() {
            *slot = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDCu32),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, &w) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
    }
    out
}

fn ws_accept_key(key: &str) -> String {
    let mut s = String::with_capacity(key.len() + 36);
    s.push_str(key.trim());
    s.push_str("258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    b64_encode_bytes(&sha1_digest(s.as_bytes()))
}

// ============================================================================
// Low-level Winsock2 + Schannel helpers (matches lumen_rt.c SOCKET handles)
// ============================================================================

#[cfg(windows)]
mod win {
    use super::*;
    pub(crate) use crate::net::sys::{
        self, AddrInfo, SockAddrIn, closesocket, freeaddrinfo, getaddrinfo,
        setsockopt, socket, startup,
    };
    use std::ffi::CString;
    pub(crate) use std::os::raw::{c_char, c_int, c_void};

    pub type Socket = crate::net::sys::Socket;
    pub const INVALID_SOCKET: Socket = crate::net::sys::INVALID;
    pub const SOCKET_ERROR: c_int = crate::net::sys::SOCKET_ERROR;
    pub const AF_UNIX: c_int = 1;
    pub const AF_INET: c_int = crate::net::sys::AF_INET;
    pub const AF_INET6: c_int = 23;
    pub const SOCK_STREAM: c_int = crate::net::sys::SOCK_STREAM;
    pub const SOCK_DGRAM: c_int = crate::net::sys::SOCK_DGRAM;
    pub const IPPROTO_TCP: c_int = crate::net::sys::IPPROTO_TCP;
    pub const IPPROTO_UDP: c_int = crate::net::sys::IPPROTO_UDP;
    pub const SOL_SOCKET: c_int = crate::net::sys::SOL_SOCKET;
    pub const SO_REUSEADDR: c_int = crate::net::sys::SO_REUSEADDR;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct SockAddrIn6 {
        pub sin6_family: u16,
        pub sin6_port: u16,
        pub sin6_flowinfo: u32,
        pub sin6_addr: [u8; 16],
        pub sin6_scope_id: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct SockAddrUn {
        pub sun_family: u16,
        pub sun_path: [u8; 108],
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn LoadLibraryA(name: *const c_char) -> *mut c_void;
        pub fn GetProcAddress(mod_h: *mut c_void, name: *const c_char) -> *mut c_void;
    }

    pub unsafe fn bind_raw(s: Socket, addr: *const u8, len: c_int) -> c_int {
        sys::bind(s, addr as *const SockAddrIn, len)
    }
    pub unsafe fn accept_raw(s: Socket) -> Socket {
        sys::accept(s, std::ptr::null_mut(), std::ptr::null_mut())
    }
    pub unsafe fn connect_raw(s: Socket, addr: *const u8, len: c_int) -> c_int {
        sys::connect(s, addr as *const SockAddrIn, len)
    }
    pub unsafe fn send_raw(s: Socket, buf: *const u8, len: c_int) -> c_int {
        sys::send(s, buf as *const c_char, len, 0)
    }
    pub unsafe fn recv_raw(s: Socket, buf: *mut u8, len: c_int) -> c_int {
        sys::recv(s, buf as *mut c_char, len, 0)
    }

    pub fn resolve_v6(host: &str, port: u16) -> Option<SockAddrIn6> {
        startup();
        let mut sa = SockAddrIn6 {
            sin6_family: AF_INET6 as u16,
            sin6_port: port.to_be(),
            sin6_flowinfo: 0,
            sin6_addr: [0u8; 16],
            sin6_scope_id: 0,
        };
        if host.is_empty() {
            return Some(sa);
        }
        let clean = host.trim_start_matches('[').trim_end_matches(']');
        if let Ok(ip) = clean.parse::<std::net::Ipv6Addr>() {
            sa.sin6_addr = ip.octets();
            return Some(sa);
        }
        let ch = CString::new(clean).ok()?;
        unsafe {
            let hints = AddrInfo {
                flags: 0,
                family: AF_INET6,
                socktype: 0,
                protocol: 0,
                addrlen: 0,
                canonname: std::ptr::null_mut(),
                addr: std::ptr::null_mut(),
                next: std::ptr::null_mut(),
            };
            let mut res: *mut AddrInfo = std::ptr::null_mut();
            if getaddrinfo(ch.as_ptr(), std::ptr::null(), &hints, &mut res) != 0 || res.is_null() {
                return None;
            }
            if (*res).addrlen >= std::mem::size_of::<SockAddrIn6>() && !(*res).addr.is_null() {
                std::ptr::copy_nonoverlapping(
                    (*res).addr as *const u8,
                    &mut sa as *mut SockAddrIn6 as *mut u8,
                    std::mem::size_of::<SockAddrIn6>(),
                );
                sa.sin6_port = port.to_be();
            }
            freeaddrinfo(res);
            Some(sa)
        }
    }

    pub fn dns_lookup(host: &str) -> Vec<String> {
        startup();
        let mut out = Vec::new();
        let Ok(ch) = CString::new(host) else { return out };
        unsafe {
            let hints = AddrInfo {
                flags: 0,
                family: 0,
                socktype: SOCK_STREAM,
                protocol: 0,
                addrlen: 0,
                canonname: std::ptr::null_mut(),
                addr: std::ptr::null_mut(),
                next: std::ptr::null_mut(),
            };
            let mut res: *mut AddrInfo = std::ptr::null_mut();
            if getaddrinfo(ch.as_ptr(), std::ptr::null(), &hints, &mut res) != 0 || res.is_null() {
                return out;
            }
            let mut cur = res;
            while !cur.is_null() {
                let ai = &*cur;
                if ai.family == AF_INET && ai.addrlen >= 8 && !ai.addr.is_null() {
                    let b = std::slice::from_raw_parts(ai.addr as *const u8, 8);
                    let ip = std::net::Ipv4Addr::new(b[4], b[5], b[6], b[7]).to_string();
                    if !out.contains(&ip) {
                        out.push(ip);
                    }
                } else if ai.family == AF_INET6 && ai.addrlen >= 24 && !ai.addr.is_null() {
                    let b = std::slice::from_raw_parts(ai.addr as *const u8, 24);
                    let octs: [u8; 16] = b[8..24].try_into().unwrap();
                    let ip = std::net::Ipv6Addr::from(octs).to_string();
                    if !out.contains(&ip) {
                        out.push(ip);
                    }
                }
                cur = ai.next;
            }
            freeaddrinfo(res);
        }
        out
    }

    pub fn tcp_connect_any(host: &str, port: u16) -> Option<Socket> {
        startup();
        let Ok(ch) = CString::new(host) else { return None };
        let Ok(cp) = CString::new(port.to_string()) else { return None };
        unsafe {
            let hints = AddrInfo {
                flags: 0,
                family: 0,
                socktype: SOCK_STREAM,
                protocol: IPPROTO_TCP,
                addrlen: 0,
                canonname: std::ptr::null_mut(),
                addr: std::ptr::null_mut(),
                next: std::ptr::null_mut(),
            };
            let mut res: *mut AddrInfo = std::ptr::null_mut();
            if getaddrinfo(ch.as_ptr(), cp.as_ptr(), &hints, &mut res) != 0 || res.is_null() {
                return None;
            }
            let mut cur = res;
            let mut sock_ok = None;
            while !cur.is_null() {
                let ai = &*cur;
                let s = socket(ai.family, ai.socktype, ai.protocol);
                if s != INVALID_SOCKET {
                    if connect_raw(s, ai.addr as *const u8, ai.addrlen as c_int) != SOCKET_ERROR {
                        sock_ok = Some(s);
                        break;
                    }
                    closesocket(s);
                }
                cur = ai.next;
            }
            freeaddrinfo(res);
            sock_ok
        }
    }

    pub fn send_all(s: Socket, mut data: &[u8]) -> bool {
        while !data.is_empty() {
            let chunk = data.len().min(65536) as c_int;
            let n = unsafe { send_raw(s, data.as_ptr(), chunk) };
            if n <= 0 {
                return false;
            }
            data = &data[n as usize..];
        }
        true
    }

    pub fn recv_exact(s: Socket, need: usize) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; need];
        let mut got = 0usize;
        while got < need {
            let n = unsafe { recv_raw(s, buf[got..].as_mut_ptr(), (need - got).min(65536) as c_int) };
            if n <= 0 {
                return None;
            }
            got += n as usize;
        }
        Some(buf)
    }

    // ---- Schannel TLS (runtime-loaded secur32.dll) -----------------------

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct SecHandle {
        dw_lower: usize,
        dw_upper: usize,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct TimeStamp {
        low: u32,
        high: i32,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct SecBuffer {
        cb_buffer: u32,
        buffer_type: u32,
        pv_buffer: *mut c_void,
    }
    #[repr(C)]
    struct SecBufferDesc {
        ul_version: u32,
        c_buffers: u32,
        p_buffers: *mut SecBuffer,
    }
    #[repr(C)]
    #[derive(Default)]
    struct SchannelCred {
        dw_version: u32,
        c_creds: u32,
        pa_cred: *const c_void,
        h_root_store: *mut c_void,
        c_mappers: u32,
        aph_mappers: *const c_void,
        c_supported_algs: u32,
        palg_supported_algs: *const u32,
        grbit_enabled_protocols: u32,
        dw_min_cipher_strength: u32,
        dw_max_cipher_strength: u32,
        dw_session_lifespan: u32,
        dw_flags: u32,
        dw_cred_format: u32,
    }
    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct StreamSizes {
        cb_header: u32,
        cb_trailer: u32,
        cb_max_msg: u32,
        c_buffers: u32,
        cb_block_size: u32,
    }

    type FnAcqCred = unsafe extern "system" fn(
        *const u8, *const u8, u32, *const c_void, *const c_void, *const c_void, *const c_void,
        *mut SecHandle, *mut TimeStamp,
    ) -> i32;
    type FnInitSec = unsafe extern "system" fn(
        *const SecHandle, *const SecHandle, *const u8, u32, u32, u32,
        *mut SecBufferDesc, u32, *mut SecHandle, *mut SecBufferDesc, *mut u32, *mut TimeStamp,
    ) -> i32;
    type FnQryAttr = unsafe extern "system" fn(*const SecHandle, u32, *mut c_void) -> i32;
    type FnEncrypt = unsafe extern "system" fn(*const SecHandle, u32, *mut SecBufferDesc, u32) -> i32;
    type FnDecrypt = unsafe extern "system" fn(*const SecHandle, *mut SecBufferDesc, u32, *mut u32) -> i32;
    type FnFree = unsafe extern "system" fn(*mut SecHandle) -> i32;
    type FnFreeBuf = unsafe extern "system" fn(*mut c_void) -> i32;

    struct SecApi {
        acq: FnAcqCred,
        init: FnInitSec,
        qry: FnQryAttr,
        enc: FnEncrypt,
        dec: FnDecrypt,
        del_ctx: FnFree,
        free_cred: FnFree,
        free_buf: FnFreeBuf,
    }

    unsafe fn sec_api() -> Option<&'static SecApi> {
        static API: OnceLock<Option<SecApi>> = OnceLock::new();
        API.get_or_init(|| {
            let m = LoadLibraryA(b"secur32.dll\0".as_ptr() as *const c_char);
            if m.is_null() {
                return None;
            }
            let sym = |name: &[u8]| GetProcAddress(m, name.as_ptr() as *const c_char);
            let acq = sym(b"AcquireCredentialsHandleA\0");
            let init = sym(b"InitializeSecurityContextA\0");
            let qry = sym(b"QueryContextAttributesA\0");
            let enc = sym(b"EncryptMessage\0");
            let dec = sym(b"DecryptMessage\0");
            let del_ctx = sym(b"DeleteSecurityContext\0");
            let free_cred = sym(b"FreeCredentialsHandle\0");
            let free_buf = sym(b"FreeContextBuffer\0");
            if [acq, init, qry, enc, dec, del_ctx, free_cred, free_buf]
                .iter()
                .any(|p| p.is_null())
            {
                return None;
            }
            Some(SecApi {
                acq: std::mem::transmute::<*mut c_void, FnAcqCred>(acq),
                init: std::mem::transmute::<*mut c_void, FnInitSec>(init),
                qry: std::mem::transmute::<*mut c_void, FnQryAttr>(qry),
                enc: std::mem::transmute::<*mut c_void, FnEncrypt>(enc),
                dec: std::mem::transmute::<*mut c_void, FnDecrypt>(dec),
                del_ctx: std::mem::transmute::<*mut c_void, FnFree>(del_ctx),
                free_cred: std::mem::transmute::<*mut c_void, FnFree>(free_cred),
                free_buf: std::mem::transmute::<*mut c_void, FnFreeBuf>(free_buf),
            })
        })
        .as_ref()
    }

    pub struct TlsSession {
        sock: Socket,
        cred: SecHandle,
        ctx: SecHandle,
        sizes: StreamSizes,
        extra: Vec<u8>,
    }

    fn tls_table() -> &'static Mutex<Vec<Option<TlsSession>>> {
        static T: OnceLock<Mutex<Vec<Option<TlsSession>>>> = OnceLock::new();
        T.get_or_init(|| Mutex::new(vec![None]))
    }

    pub fn tls_connect(host: &str, port: u16) -> i64 {
        let Some(api) = (unsafe { sec_api() }) else { return -1 };
        let Some(sock) = tcp_connect_any(host, port) else { return -1 };
        let Ok(target) = CString::new(host) else {
            unsafe { closesocket(sock); }
            return -1;
        };
        let cred_cfg = SchannelCred {
            dw_version: 4,
            dw_flags: 0x00000010 | 0x00000080,
            ..Default::default()
        };
        let mut cred = SecHandle::default();
        let mut ts = TimeStamp::default();
        let pkg = b"Microsoft Unified Security Protocol Provider\0";
        let rc = unsafe {
            (api.acq)(
                std::ptr::null(),
                pkg.as_ptr(),
                2,
                std::ptr::null(),
                &cred_cfg as *const SchannelCred as *const c_void,
                std::ptr::null(),
                std::ptr::null(),
                &mut cred,
                &mut ts,
            )
        };
        if rc != 0 {
            unsafe { closesocket(sock); }
            return -1;
        }
        let mut ctx = SecHandle::default();
        let mut has_ctx = false;
        let mut in_buf: Vec<u8> = Vec::new();
        let mut attrs = 0u32;
        let flags = 0x0000_811cu32;
        const SEC_I_CONTINUE_NEEDED: i32 = 0x00090312;
        const SEC_E_INCOMPLETE_MESSAGE: i32 = -2146893032; // 0x80090318

        let mut ok = false;
        let mut extra = Vec::new();
        loop {
            let mut in_secs = [
                SecBuffer {
                    cb_buffer: in_buf.len() as u32,
                    buffer_type: 2, // SECBUFFER_TOKEN
                    pv_buffer: if in_buf.is_empty() {
                        std::ptr::null_mut()
                    } else {
                        in_buf.as_mut_ptr() as *mut c_void
                    },
                },
                SecBuffer {
                    cb_buffer: 0,
                    buffer_type: 0, // SECBUFFER_EMPTY
                    pv_buffer: std::ptr::null_mut(),
                },
            ];
            let mut in_desc = SecBufferDesc {
                ul_version: 0,
                c_buffers: 2,
                p_buffers: in_secs.as_mut_ptr(),
            };
            let mut out_sec = SecBuffer {
                cb_buffer: 0,
                buffer_type: 2,
                pv_buffer: std::ptr::null_mut(),
            };
            let mut out_desc = SecBufferDesc {
                ul_version: 0,
                c_buffers: 1,
                p_buffers: &mut out_sec,
            };
            let status = unsafe {
                (api.init)(
                    &cred,
                    if has_ctx { &ctx } else { std::ptr::null() },
                    target.as_ptr() as *const u8,
                    flags,
                    0,
                    0,
                    if has_ctx { &mut in_desc } else { std::ptr::null_mut() },
                    0,
                    &mut ctx,
                    &mut out_desc,
                    &mut attrs,
                    &mut ts,
                )
            };
            has_ctx = true;
            if out_sec.cb_buffer > 0 && !out_sec.pv_buffer.is_null() {
                let bytes = unsafe {
                    std::slice::from_raw_parts(out_sec.pv_buffer as *const u8, out_sec.cb_buffer as usize)
                };
                let sent_ok = send_all(sock, bytes);
                unsafe { (api.free_buf)(out_sec.pv_buffer); }
                if !sent_ok {
                    break;
                }
            }
            if status == SEC_E_INCOMPLETE_MESSAGE {
                let mut tmp = [0u8; 4096];
                let n = unsafe { recv_raw(sock, tmp.as_mut_ptr(), tmp.len() as c_int) };
                if n <= 0 {
                    break;
                }
                in_buf.extend_from_slice(&tmp[..n as usize]);
                continue;
            }
            if in_secs[1].buffer_type == 5 && in_secs[1].cb_buffer > 0 {
                let rem = in_secs[1].cb_buffer as usize;
                let keep_start = in_buf.len().saturating_sub(rem);
                in_buf = in_buf[keep_start..].to_vec();
            } else {
                in_buf.clear();
            }
            if status == 0 {
                extra = in_buf;
                ok = true;
                break;
            }
            if status != SEC_I_CONTINUE_NEEDED {
                break;
            }
            if in_buf.is_empty() {
                let mut tmp = [0u8; 4096];
                let n = unsafe { recv_raw(sock, tmp.as_mut_ptr(), tmp.len() as c_int) };
                if n <= 0 {
                    break;
                }
                in_buf.extend_from_slice(&tmp[..n as usize]);
            }
        }
        if !ok {
            unsafe {
                if has_ctx { (api.del_ctx)(&mut ctx); }
                (api.free_cred)(&mut cred);
                closesocket(sock);
            }
            return -1;
        }
        let mut sizes = StreamSizes::default();
        unsafe { (api.qry)(&ctx, 4, &mut sizes as *mut StreamSizes as *mut c_void); }
        let sess = TlsSession { sock, cred, ctx, sizes, extra };
        let mut t = tls_table().lock().unwrap();
        for (i, slot) in t.iter_mut().enumerate().skip(1) {
            if slot.is_none() {
                *slot = Some(sess);
                return i as i64;
            }
        }
        t.push(Some(sess));
        (t.len() - 1) as i64
    }

    pub fn tls_send(h: i64, data: &[u8]) -> i64 {
        let Some(api) = (unsafe { sec_api() }) else { return -1 };
        let mut t = tls_table().lock().unwrap();
        let Some(sess) = t.get_mut(h as usize).and_then(|s| s.as_mut()) else { return -1 };
        let max_msg = (sess.sizes.cb_max_msg as usize).max(1024);
        let mut off = 0usize;
        while off < data.len() {
            let chunk = (data.len() - off).min(max_msg);
            let hdr_sz = sess.sizes.cb_header as usize;
            let trl_sz = sess.sizes.cb_trailer as usize;
            let mut io = vec![0u8; hdr_sz + chunk + trl_sz];
            io[hdr_sz..hdr_sz + chunk].copy_from_slice(&data[off..off + chunk]);
            let mut bufs = [
                SecBuffer { cb_buffer: hdr_sz as u32, buffer_type: 7, pv_buffer: io.as_mut_ptr() as *mut c_void },
                SecBuffer { cb_buffer: chunk as u32, buffer_type: 1, pv_buffer: unsafe { io.as_mut_ptr().add(hdr_sz) } as *mut c_void },
                SecBuffer { cb_buffer: trl_sz as u32, buffer_type: 6, pv_buffer: unsafe { io.as_mut_ptr().add(hdr_sz + chunk) } as *mut c_void },
                SecBuffer { cb_buffer: 0, buffer_type: 0, pv_buffer: std::ptr::null_mut() },
            ];
            let mut desc = SecBufferDesc { ul_version: 0, c_buffers: 4, p_buffers: bufs.as_mut_ptr() };
            let rc = unsafe { (api.enc)(&sess.ctx, 0, &mut desc, 0) };
            if rc != 0 {
                return -1;
            }
            let total = (bufs[0].cb_buffer + bufs[1].cb_buffer + bufs[2].cb_buffer) as usize;
            if !send_all(sess.sock, &io[..total]) {
                return -1;
            }
            off += chunk;
        }
        data.len() as i64
    }

    pub fn tls_recv(h: i64, max_bytes: usize) -> String {
        let Some(api) = (unsafe { sec_api() }) else { return String::new() };
        let mut t = tls_table().lock().unwrap();
        let Some(sess) = t.get_mut(h as usize).and_then(|s| s.as_mut()) else { return String::new() };
        const SEC_E_INCOMPLETE_MESSAGE: i32 = -2146893032;
        const SEC_I_CONTEXT_EXPIRED: i32 = 0x00090317;
        loop {
            if !sess.extra.is_empty() {
                let len = sess.extra.len();
                let mut bufs = [
                    SecBuffer { cb_buffer: len as u32, buffer_type: 1, pv_buffer: sess.extra.as_mut_ptr() as *mut c_void },
                    SecBuffer { cb_buffer: 0, buffer_type: 0, pv_buffer: std::ptr::null_mut() },
                    SecBuffer { cb_buffer: 0, buffer_type: 0, pv_buffer: std::ptr::null_mut() },
                    SecBuffer { cb_buffer: 0, buffer_type: 0, pv_buffer: std::ptr::null_mut() },
                ];
                let mut desc = SecBufferDesc { ul_version: 0, c_buffers: 4, p_buffers: bufs.as_mut_ptr() };
                let rc = unsafe { (api.dec)(&sess.ctx, &mut desc, 0, std::ptr::null_mut()) };
                if rc == 0 {
                    let mut out = Vec::new();
                    let mut next_extra = Vec::new();
                    for b in &bufs {
                        if b.buffer_type == 1 && b.cb_buffer > 0 && !b.pv_buffer.is_null() {
                            let s = unsafe { std::slice::from_raw_parts(b.pv_buffer as *const u8, b.cb_buffer as usize) };
                            out.extend_from_slice(s);
                        } else if b.buffer_type == 5 && b.cb_buffer > 0 && !b.pv_buffer.is_null() {
                            let s = unsafe { std::slice::from_raw_parts(b.pv_buffer as *const u8, b.cb_buffer as usize) };
                            next_extra.extend_from_slice(s);
                        }
                    }
                    sess.extra = next_extra;
                    if out.len() > max_bytes {
                        out.truncate(max_bytes);
                    }
                    return String::from_utf8_lossy(&out).into_owned();
                }
                if rc == SEC_I_CONTEXT_EXPIRED {
                    sess.extra.clear();
                    return String::new();
                }
                if rc != SEC_E_INCOMPLETE_MESSAGE {
                    sess.extra.clear();
                    return String::new();
                }
            }
            let mut tmp = [0u8; 4096];
            let n = unsafe { recv_raw(sess.sock, tmp.as_mut_ptr(), tmp.len() as c_int) };
            if n <= 0 {
                return String::new();
            }
            sess.extra.extend_from_slice(&tmp[..n as usize]);
        }
    }

    pub fn tls_close(h: i64) {
        if let Some(api) = unsafe { sec_api() } {
            let mut t = tls_table().lock().unwrap();
            if let Some(slot) = t.get_mut(h as usize) {
                if let Some(mut sess) = slot.take() {
                    unsafe {
                        (api.del_ctx)(&mut sess.ctx);
                        (api.free_cred)(&mut sess.cred);
                        closesocket(sess.sock);
                    }
                }
            }
        }
    }
}

#[cfg(unix)]
pub(crate) mod unix {
    use super::*;
    pub(crate) use crate::net::sys::{
        self, AddrInfo, PollFd, SockLen, c_accept, c_bind, c_close as closesocket,
        c_connect, c_setsockopt, c_socket as socket, poll, AF_INET, AF_INET6, AF_UNIX, INVALID,
        IPPROTO_TCP, IPPROTO_UDP, POLLIN, SOCKET_ERROR, SOCK_DGRAM, SOCK_STREAM, SOL_SOCKET,
        SO_REUSEADDR,
    };
    use std::ffi::CString;
    pub(crate) use std::os::raw::{c_char, c_int, c_long, c_void};

    pub type Socket = crate::net::sys::Socket;
    pub const INVALID_SOCKET: Socket = INVALID;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct SockAddrIn6 {
        pub sin6_family: u16,
        pub sin6_port: u16,
        pub sin6_flowinfo: u32,
        pub sin6_addr: [u8; 16],
        pub sin6_scope_id: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct SockAddrUn {
        pub sun_family: u16,
        pub sun_path: [u8; 108],
    }

    pub unsafe fn bind_raw(s: Socket, addr: *const u8, len: c_int) -> c_int {
        c_bind(s, addr, len as SockLen)
    }
    pub unsafe fn accept_raw(s: Socket) -> Socket {
        c_accept(s, std::ptr::null_mut(), std::ptr::null_mut())
    }
    pub unsafe fn connect_raw(s: Socket, addr: *const u8, len: c_int) -> c_int {
        c_connect(s, addr, len as SockLen)
    }
    pub unsafe fn recv_raw(s: Socket, buf: *mut u8, len: c_int) -> c_int {
        sys::sock_recv(s, buf, len.max(0) as usize) as c_int
    }
    pub unsafe fn setsockopt_i32(
        s: Socket,
        level: c_int,
        opt: c_int,
        val: *const i32,
        len: c_int,
    ) -> c_int {
        c_setsockopt(s, level, opt, val as *const c_char, len)
    }

    fn make_hints(family: c_int, socktype: c_int, protocol: c_int) -> AddrInfo {
        AddrInfo {
            flags: 0,
            family,
            socktype,
            protocol,
            addrlen: 0,
            #[cfg(target_os = "linux")]
            addr: std::ptr::null_mut(),
            canonname: std::ptr::null_mut(),
            #[cfg(not(target_os = "linux"))]
            addr: std::ptr::null_mut(),
            next: std::ptr::null_mut(),
        }
    }

    pub fn resolve_v6(host: &str, port: u16) -> Option<SockAddrIn6> {
        let mut sa = SockAddrIn6 {
            sin6_family: AF_INET6 as u16,
            sin6_port: port.to_be(),
            sin6_flowinfo: 0,
            sin6_addr: [0u8; 16],
            sin6_scope_id: 0,
        };
        if host.is_empty() {
            return Some(sa);
        }
        let clean = host.trim_start_matches('[').trim_end_matches(']');
        if let Ok(ip) = clean.parse::<std::net::Ipv6Addr>() {
            sa.sin6_addr = ip.octets();
            return Some(sa);
        }
        let ch = CString::new(clean).ok()?;
        unsafe {
            let hints = make_hints(AF_INET6, 0, 0);
            let mut res: *mut AddrInfo = std::ptr::null_mut();
            if sys::getaddrinfo(ch.as_ptr(), std::ptr::null(), &hints, &mut res) != 0
                || res.is_null()
            {
                return None;
            }
            if ((*res).addrlen as usize) >= std::mem::size_of::<SockAddrIn6>()
                && !(*res).addr.is_null()
            {
                std::ptr::copy_nonoverlapping(
                    (*res).addr as *const u8,
                    &mut sa as *mut SockAddrIn6 as *mut u8,
                    std::mem::size_of::<SockAddrIn6>(),
                );
                sa.sin6_port = port.to_be();
            }
            sys::freeaddrinfo(res);
            Some(sa)
        }
    }

    pub fn dns_lookup(host: &str) -> Vec<String> {
        let mut out = Vec::new();
        let Ok(ch) = CString::new(host) else {
            return out;
        };
        unsafe {
            let hints = make_hints(0, SOCK_STREAM, 0);
            let mut res: *mut AddrInfo = std::ptr::null_mut();
            if sys::getaddrinfo(ch.as_ptr(), std::ptr::null(), &hints, &mut res) != 0
                || res.is_null()
            {
                return out;
            }
            let mut cur = res;
            while !cur.is_null() {
                let ai = &*cur;
                if ai.family == AF_INET && ai.addrlen >= 8 && !ai.addr.is_null() {
                    let b = std::slice::from_raw_parts(ai.addr as *const u8, 8);
                    let ip = std::net::Ipv4Addr::new(b[4], b[5], b[6], b[7]).to_string();
                    if !out.contains(&ip) {
                        out.push(ip);
                    }
                } else if ai.family == AF_INET6 && ai.addrlen >= 24 && !ai.addr.is_null() {
                    let b = std::slice::from_raw_parts(ai.addr as *const u8, 24);
                    let octs: [u8; 16] = b[8..24].try_into().unwrap();
                    let ip = std::net::Ipv6Addr::from(octs).to_string();
                    if !out.contains(&ip) {
                        out.push(ip);
                    }
                }
                cur = ai.next;
            }
            sys::freeaddrinfo(res);
        }
        out
    }

    pub fn tcp_connect_any(host: &str, port: u16) -> Option<Socket> {
        let clean = host.trim_start_matches('[').trim_end_matches(']');
        let ch = CString::new(clean).ok()?;
        let cp = CString::new(port.to_string()).ok()?;
        unsafe {
            let hints = make_hints(0, SOCK_STREAM, IPPROTO_TCP);
            let mut res: *mut AddrInfo = std::ptr::null_mut();
            if sys::getaddrinfo(ch.as_ptr(), cp.as_ptr(), &hints, &mut res) != 0 || res.is_null() {
                return None;
            }
            let mut cur = res;
            let mut sock_ok = None;
            while !cur.is_null() {
                let ai = &*cur;
                let s = socket(ai.family, ai.socktype, ai.protocol);
                if s != INVALID_SOCKET {
                    if connect_raw(s, ai.addr as *const u8, ai.addrlen as c_int) != SOCKET_ERROR {
                        sock_ok = Some(s);
                        break;
                    }
                    closesocket(s);
                }
                cur = ai.next;
            }
            sys::freeaddrinfo(res);
            sock_ok
        }
    }

    pub fn send_all(s: Socket, mut data: &[u8]) -> bool {
        while !data.is_empty() {
            let chunk = data.len().min(65536);
            let n = unsafe { sys::sock_send(s, data.as_ptr(), chunk) };
            if n <= 0 {
                return false;
            }
            data = &data[n as usize..];
        }
        true
    }

    pub fn recv_exact(s: Socket, need: usize) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; need];
        let mut got = 0usize;
        while got < need {
            let n = unsafe { sys::sock_recv(s, buf[got..].as_mut_ptr(), (need - got).min(65536)) };
            if n <= 0 {
                return None;
            }
            got += n as usize;
        }
        Some(buf)
    }

    pub fn poll_many_list(fds_v: &Value, timeout_ms: i64) -> Value {
        let Value::List(xs) = fds_v else {
            return list_val(Vec::new());
        };
        let mut pfds: Vec<PollFd> = xs
            .borrow()
            .iter()
            .map(|v| PollFd {
                fd: int_of(v) as Socket,
                events: POLLIN,
                revents: 0,
            })
            .collect();
        if pfds.is_empty() {
            return list_val(Vec::new());
        }
        let tmo = if timeout_ms < 0 {
            -1
        } else {
            timeout_ms.min(i32::MAX as i64) as c_int
        };
        let r = unsafe { poll(pfds.as_mut_ptr(), pfds.len(), tmo) };
        if r <= 0 {
            return list_val(Vec::new());
        }
        let ready: Vec<Value> = pfds
            .iter()
            .filter(|p| (p.revents & POLLIN) != 0)
            .map(|p| Value::Int(p.fd as i64))
            .collect();
        list_val(ready)
    }

    // ---- OpenSSL TLS (runtime-loaded libssl.so.3 / libssl.so.1.1 / libssl.so)

    type FnTlsMethod = unsafe extern "C" fn() -> *const c_void;
    type FnCtxNew = unsafe extern "C" fn(*const c_void) -> *mut c_void;
    type FnCtxFree = unsafe extern "C" fn(*mut c_void);
    type FnCtxPaths = unsafe extern "C" fn(*mut c_void) -> c_int;
    type FnCtxVerify = unsafe extern "C" fn(*mut c_void, c_int, *const c_void);
    type FnSslNew = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
    type FnSslFree = unsafe extern "C" fn(*mut c_void);
    type FnSslSetFd = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
    type FnSslCtrl = unsafe extern "C" fn(*mut c_void, c_int, c_long, *mut c_void) -> c_long;
    type FnSslSet1Host = unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int;
    type FnSslConnect = unsafe extern "C" fn(*mut c_void) -> c_int;
    type FnSslWrite = unsafe extern "C" fn(*mut c_void, *const c_void, c_int) -> c_int;
    type FnSslRead = unsafe extern "C" fn(*mut c_void, *mut c_void, c_int) -> c_int;
    type FnSslShutdown = unsafe extern "C" fn(*mut c_void) -> c_int;

    struct SslApi {
        tls_client_method: FnTlsMethod,
        ctx_new: FnCtxNew,
        ctx_free: FnCtxFree,
        ctx_set_default_verify_paths: FnCtxPaths,
        ctx_set_verify: FnCtxVerify,
        ssl_new: FnSslNew,
        ssl_free: FnSslFree,
        ssl_set_fd: FnSslSetFd,
        ssl_ctrl: Option<FnSslCtrl>,
        ssl_set1_host: Option<FnSslSet1Host>,
        ssl_connect: FnSslConnect,
        ssl_write: FnSslWrite,
        ssl_read: FnSslRead,
        ssl_shutdown: Option<FnSslShutdown>,
    }

    fn ssl_api() -> Option<&'static SslApi> {
        static API: OnceLock<Option<SslApi>> = OnceLock::new();
        API.get_or_init(|| unsafe {
            let candidates = ["libssl.so.3", "libssl.so.1.1", "libssl.so", "libssl.dylib"];
            let (library, method_p) = candidates.into_iter().find_map(|library| {
                crate::ffi::resolve_pinned_symbol(library, "TLS_client_method")
                    .or_else(|_| crate::ffi::resolve_pinned_symbol(library, "SSLv23_client_method"))
                    .ok()
                    .map(|method| (library, method))
            })?;
            // The API table outlives any individual TLS session. These raw
            // addresses come from the process-pinned cache, not cffi's public
            // generational symbol tokens.
            let sym = |name: &str| {
                crate::ffi::resolve_pinned_symbol(library, name)
                    .unwrap_or(std::ptr::null_mut())
            };
            let ctx_new = sym("SSL_CTX_new");
            let ctx_free = sym("SSL_CTX_free");
            let ctx_paths = sym("SSL_CTX_set_default_verify_paths");
            let ctx_verify = sym("SSL_CTX_set_verify");
            let ssl_new = sym("SSL_new");
            let ssl_free = sym("SSL_free");
            let ssl_set_fd = sym("SSL_set_fd");
            let ssl_connect = sym("SSL_connect");
            let ssl_write = sym("SSL_write");
            let ssl_read = sym("SSL_read");
            if [
                method_p,
                ctx_new,
                ctx_free,
                ctx_paths,
                ctx_verify,
                ssl_new,
                ssl_free,
                ssl_set_fd,
                ssl_connect,
                ssl_write,
                ssl_read,
            ]
            .iter()
            .any(|p| p.is_null())
            {
                return None;
            }
            let opt_ctrl = {
                let p = sym("SSL_ctrl");
                if p.is_null() { None } else { Some(std::mem::transmute::<*mut c_void, FnSslCtrl>(p)) }
            };
            let opt_host = {
                let p = sym("SSL_set1_host");
                if p.is_null() { None } else { Some(std::mem::transmute::<*mut c_void, FnSslSet1Host>(p)) }
            };
            let opt_shut = {
                let p = sym("SSL_shutdown");
                if p.is_null() { None } else { Some(std::mem::transmute::<*mut c_void, FnSslShutdown>(p)) }
            };
            Some(SslApi {
                tls_client_method: std::mem::transmute::<*mut c_void, FnTlsMethod>(method_p),
                ctx_new: std::mem::transmute::<*mut c_void, FnCtxNew>(ctx_new),
                ctx_free: std::mem::transmute::<*mut c_void, FnCtxFree>(ctx_free),
                ctx_set_default_verify_paths: std::mem::transmute::<*mut c_void, FnCtxPaths>(ctx_paths),
                ctx_set_verify: std::mem::transmute::<*mut c_void, FnCtxVerify>(ctx_verify),
                ssl_new: std::mem::transmute::<*mut c_void, FnSslNew>(ssl_new),
                ssl_free: std::mem::transmute::<*mut c_void, FnSslFree>(ssl_free),
                ssl_set_fd: std::mem::transmute::<*mut c_void, FnSslSetFd>(ssl_set_fd),
                ssl_ctrl: opt_ctrl,
                ssl_set1_host: opt_host,
                ssl_connect: std::mem::transmute::<*mut c_void, FnSslConnect>(ssl_connect),
                ssl_write: std::mem::transmute::<*mut c_void, FnSslWrite>(ssl_write),
                ssl_read: std::mem::transmute::<*mut c_void, FnSslRead>(ssl_read),
                ssl_shutdown: opt_shut,
            })
        })
        .as_ref()
    }

    struct TlsSess {
        sock: Socket,
        ctx: *mut c_void,
        ssl: *mut c_void,
    }
    unsafe impl Send for TlsSess {}

    fn tls_table() -> &'static Mutex<Vec<Option<TlsSess>>> {
        static T: OnceLock<Mutex<Vec<Option<TlsSess>>>> = OnceLock::new();
        T.get_or_init(|| Mutex::new(vec![None]))
    }

    pub fn tls_open_fd(sock: Socket, host: &str) -> Result<i64, String> {
        let Some(api) = ssl_api() else {
            unsafe { closesocket(sock); }
            return Err("TLS unavailable: libssl.so could not be loaded".into());
        };
        let Ok(chost) = CString::new(host) else {
            unsafe { closesocket(sock); }
            return Err("TLS: invalid host".into());
        };
        unsafe {
            let method = (api.tls_client_method)();
            let ctx = (api.ctx_new)(method);
            if ctx.is_null() {
                closesocket(sock);
                return Err("TLS: SSL_CTX_new failed".into());
            }
            let _ = (api.ctx_set_default_verify_paths)(ctx);
            (api.ctx_set_verify)(ctx, 1 /* SSL_VERIFY_PEER */, std::ptr::null());
            let ssl = (api.ssl_new)(ctx);
            if ssl.is_null() {
                (api.ctx_free)(ctx);
                closesocket(sock);
                return Err("TLS: SSL_new failed".into());
            }
            if (api.ssl_set_fd)(ssl, sock) != 1 {
                (api.ssl_free)(ssl);
                (api.ctx_free)(ctx);
                closesocket(sock);
                return Err("TLS: SSL_set_fd failed".into());
            }
            // SSL_CTRL_SET_TLSEXT_HOSTNAME = 55, TLSEXT_NAMETYPE_host_name = 0
            if let Some(ctrl) = api.ssl_ctrl {
                let _ = ctrl(ssl, 55, 0, chost.as_ptr() as *mut c_void);
            }
            if let Some(set_host) = api.ssl_set1_host {
                let _ = set_host(ssl, chost.as_ptr());
            }
            if (api.ssl_connect)(ssl) != 1 {
                (api.ssl_free)(ssl);
                (api.ctx_free)(ctx);
                closesocket(sock);
                return Err(format!("TLS handshake/verification failed for {host}"));
            }
            let mut t = tls_table().lock().unwrap();
            for (i, slot) in t.iter_mut().enumerate().skip(1) {
                if slot.is_none() {
                    *slot = Some(TlsSess { sock, ctx, ssl });
                    return Ok(i as i64);
                }
            }
            t.push(Some(TlsSess { sock, ctx, ssl }));
            Ok((t.len() - 1) as i64)
        }
    }

    pub fn tls_connect(host: &str, port: u16) -> i64 {
        let Some(sock) = tcp_connect_any(host, port) else {
            return -1;
        };
        tls_open_fd(sock, host).unwrap_or(-1)
    }

    pub fn tls_send(h: i64, data: &[u8]) -> i64 {
        let Some(api) = ssl_api() else {
            return -1;
        };
        let mut t = tls_table().lock().unwrap();
        let Some(sess) = t.get_mut(h as usize).and_then(|s| s.as_mut()) else {
            return -1;
        };
        let mut sent = 0usize;
        while sent < data.len() {
            let chunk = (data.len() - sent).min(16384) as c_int;
            let n = unsafe { (api.ssl_write)(sess.ssl, data[sent..].as_ptr() as *const c_void, chunk) };
            if n <= 0 {
                return -1;
            }
            sent += n as usize;
        }
        sent as i64
    }

    pub fn tls_recv_bytes(h: i64, out: &mut [u8]) -> isize {
        let Some(api) = ssl_api() else {
            return -1;
        };
        let mut t = tls_table().lock().unwrap();
        let Some(sess) = t.get_mut(h as usize).and_then(|s| s.as_mut()) else {
            return -1;
        };
        if out.is_empty() {
            return 0;
        }
        let n = unsafe {
            (api.ssl_read)(
                sess.ssl,
                out.as_mut_ptr() as *mut c_void,
                out.len().min(i32::MAX as usize) as c_int,
            )
        };
        n as isize
    }

    pub fn tls_recv(h: i64, max_bytes: usize) -> String {
        if max_bytes == 0 {
            return String::new();
        }
        let mut buf = vec![0u8; max_bytes.min(65536)];
        let n = tls_recv_bytes(h, &mut buf);
        if n <= 0 {
            return String::new();
        }
        String::from_utf8_lossy(&buf[..n as usize]).into_owned()
    }

    pub fn tls_close(h: i64) {
        let mut t = tls_table().lock().unwrap();
        if let Some(slot) = t.get_mut(h as usize) {
            if let Some(sess) = slot.take() {
                unsafe {
                    if let Some(api) = ssl_api() {
                        if let Some(shut) = api.ssl_shutdown {
                            let _ = shut(sess.ssl);
                        }
                        (api.ssl_free)(sess.ssl);
                        (api.ctx_free)(sess.ctx);
                    }
                    closesocket(sess.sock);
                }
            }
        }
    }
}

#[cfg(windows)]
use win as os_net;
#[cfg(unix)]
use unix as os_net;

// ============================================================================
// net.* Wave L.2b extensions
// ============================================================================

pub(crate) fn net_tcp_listen6(host: &str, port: i64) -> i64 {
    #[cfg(any(windows, unix))]
    {
        use os_net::*;
        #[cfg(windows)]
        let set_reuse = |s, p: *const i32| unsafe { setsockopt(s, SOL_SOCKET, SO_REUSEADDR, p as *const c_char, 4) };
        #[cfg(unix)]
        let set_reuse = |s, p: *const i32| unsafe { setsockopt_i32(s, SOL_SOCKET, SO_REUSEADDR, p, 4) };
        let Some(sa) = resolve_v6(host, port as u16) else { return -1 };
        unsafe {
            let s = socket(AF_INET6, SOCK_STREAM, IPPROTO_TCP);
            if s == INVALID_SOCKET { return -1; }
            let one = 1i32;
            set_reuse(s, &one);
            if bind_raw(s, &sa as *const SockAddrIn6 as *const u8, std::mem::size_of::<SockAddrIn6>() as c_int) == SOCKET_ERROR
                || sys::c_listen(s, sys::BACKLOG) == SOCKET_ERROR
            {
                closesocket(s);
                return -1;
            }
            s as i64
        }
    }
    #[cfg(not(any(windows, unix)))]
    { let _ = (host, port); -1 }
}

pub(crate) fn net_tcp_connect6(host: &str, port: i64) -> i64 {
    #[cfg(any(windows, unix))]
    {
        use os_net::*;
        let Some(sa) = resolve_v6(host, port as u16) else { return -1 };
        unsafe {
            let s = socket(AF_INET6, SOCK_STREAM, IPPROTO_TCP);
            if s == INVALID_SOCKET { return -1; }
            if connect_raw(s, &sa as *const SockAddrIn6 as *const u8, std::mem::size_of::<SockAddrIn6>() as c_int) == SOCKET_ERROR {
                closesocket(s);
                return -1;
            }
            s as i64
        }
    }
    #[cfg(not(any(windows, unix)))]
    { let _ = (host, port); -1 }
}

pub(crate) fn net_udp_bind6(host: &str, port: i64) -> i64 {
    #[cfg(any(windows, unix))]
    {
        use os_net::*;
        let Some(sa) = resolve_v6(host, port as u16) else { return -1 };
        unsafe {
            let s = socket(AF_INET6, SOCK_DGRAM, IPPROTO_UDP);
            if s == INVALID_SOCKET { return -1; }
            if (!host.is_empty() || port != 0)
                && bind_raw(s, &sa as *const SockAddrIn6 as *const u8, std::mem::size_of::<SockAddrIn6>() as c_int) == SOCKET_ERROR
            {
                closesocket(s);
                return -1;
            }
            s as i64
        }
    }
    #[cfg(not(any(windows, unix)))]
    { let _ = (host, port); -1 }
}

pub(crate) fn net_dns_lookup(host: &str) -> Value {
    #[cfg(any(windows, unix))]
    { list_val(os_net::dns_lookup(host).into_iter().map(str_val).collect()) }
    #[cfg(not(any(windows, unix)))]
    { let _ = host; list_val(Vec::new()) }
}

pub(crate) fn net_unix_listen(path: &str) -> i64 {
    #[cfg(any(windows, unix))]
    {
        use os_net::*;
        sys::startup();
        let pb = path.as_bytes();
        if pb.len() >= 107 { return -1; }
        let _ = std::fs::remove_file(path);
        let mut sa = SockAddrUn { sun_family: AF_UNIX as u16, sun_path: [0u8; 108] };
        sa.sun_path[..pb.len()].copy_from_slice(pb);
        unsafe {
            let s = socket(AF_UNIX, SOCK_STREAM, 0);
            if s == INVALID_SOCKET { return -1; }
            let alen = (2 + pb.len() + 1) as c_int;
            if bind_raw(s, &sa as *const SockAddrUn as *const u8, alen) == SOCKET_ERROR
                || sys::c_listen(s, sys::BACKLOG) == SOCKET_ERROR
            {
                closesocket(s);
                return -1;
            }
            s as i64
        }
    }
    #[cfg(not(any(windows, unix)))]
    { let _ = path; -1 }
}

pub(crate) fn net_unix_connect(path: &str) -> i64 {
    #[cfg(any(windows, unix))]
    {
        use os_net::*;
        sys::startup();
        let pb = path.as_bytes();
        if pb.len() >= 107 { return -1; }
        let mut sa = SockAddrUn { sun_family: AF_UNIX as u16, sun_path: [0u8; 108] };
        sa.sun_path[..pb.len()].copy_from_slice(pb);
        unsafe {
            let s = socket(AF_UNIX, SOCK_STREAM, 0);
            if s == INVALID_SOCKET { return -1; }
            let alen = (2 + pb.len() + 1) as c_int;
            if connect_raw(s, &sa as *const SockAddrUn as *const u8, alen) == SOCKET_ERROR {
                closesocket(s);
                return -1;
            }
            s as i64
        }
    }
    #[cfg(not(any(windows, unix)))]
    { let _ = path; -1 }
}

pub(crate) fn net_poll_many(fds_v: &Value, timeout_ms: i64) -> Value {
    #[cfg(windows)]
    {
        use win::*;
        use crate::net::sys::{WSAPoll, WsaPollFd, POLLERR, POLLHUP, POLLRDNORM};
        let Value::List(xs) = fds_v else { return list_val(Vec::new()); };
        // WSAPoll, not select: select's FdSet holds 64 sockets, and a server
        // with more clients would never see the rest become readable.
        let mut pfds: Vec<WsaPollFd> = xs
            .borrow()
            .iter()
            .map(|v| WsaPollFd { fd: int_of(v) as Socket, events: POLLRDNORM, revents: 0 })
            .collect();
        if pfds.is_empty() {
            return list_val(Vec::new());
        }
        let tmo = if timeout_ms < 0 { -1 } else { timeout_ms.min(i32::MAX as i64) as c_int };
        let r = unsafe { WSAPoll(pfds.as_mut_ptr(), pfds.len() as u32, tmo) };
        if r <= 0 {
            return list_val(Vec::new());
        }
        // Like poll on POSIX: a hang-up or error counts as readable, so the
        // next recv reports it.
        let ready: Vec<Value> = pfds
            .iter()
            .filter(|p| p.revents & (POLLRDNORM | POLLHUP | POLLERR) != 0)
            .map(|p| Value::Int(p.fd as i64))
            .collect();
        list_val(ready)
    }
    #[cfg(unix)]
    { unix::poll_many_list(fds_v, timeout_ms) }
    #[cfg(not(any(windows, unix)))]
    { let _ = (fds_v, timeout_ms); list_val(Vec::new()) }
}

pub(crate) fn net_tls_connect(host: &str, port: i64) -> i64 {
    #[cfg(any(windows, unix))]
    { os_net::tls_connect(host, port as u16) }
    #[cfg(not(any(windows, unix)))]
    { let _ = (host, port); -1 }
}
pub(crate) fn net_tls_send(h: i64, data: &str) -> i64 {
    #[cfg(any(windows, unix))]
    { os_net::tls_send(h, data.as_bytes()) }
    #[cfg(not(any(windows, unix)))]
    { let _ = (h, data); -1 }
}
pub(crate) fn net_tls_recv(h: i64, max_bytes: i64) -> String {
    #[cfg(any(windows, unix))]
    { os_net::tls_recv(h, max_bytes.max(0) as usize) }
    #[cfg(not(any(windows, unix)))]
    { let _ = (h, max_bytes); String::new() }
}
pub(crate) fn net_tls_close(h: i64) {
    #[cfg(any(windows, unix))]
    { os_net::tls_close(h); }
    #[cfg(not(any(windows, unix)))]
    { let _ = h; }
}

// ============================================================================
// url.*
// ============================================================================

pub(crate) fn url_parse(raw: &str) -> Value {
    let mut s = raw.trim();
    let (mut scheme, mut userinfo, mut host, mut query, mut fragment) = (
        String::new(),
        String::new(),
        String::new(),
        String::new(),
        String::new(),
    );
    let mut port: Option<i64> = None;

    if let Some((before, f)) = s.split_once('#') {
        fragment = f.to_string();
        s = before;
    }
    if let Some((before, q)) = s.split_once('?') {
        query = q.to_string();
        s = before;
    }
    if let Some((sc, rest)) = s.split_once("://") {
        scheme = sc.to_ascii_lowercase();
        s = rest;
        let (auth, path_part) = match s.find('/') {
            Some(i) => (&s[..i], &s[i..]),
            None => (s, ""),
        };
        let hostport = if let Some((ui, hp)) = auth.rsplit_once('@') {
            userinfo = ui.to_string();
            hp
        } else {
            auth
        };
        if let Some(after_open) = hostport.strip_prefix('[') {
            if let Some(close) = after_open.find(']') {
                host = after_open[..close].to_string();
                let tail = &after_open[close + 1..];
                if let Some(pstr) = tail.strip_prefix(':') {
                    port = pstr.parse::<i64>().ok();
                }
            } else {
                host = hostport.to_string();
            }
        } else if let Some((h, pstr)) = hostport.rsplit_once(':') {
            if pstr.chars().all(|c| c.is_ascii_digit()) && !pstr.is_empty() {
                host = h.to_string();
                port = pstr.parse::<i64>().ok();
            } else {
                host = hostport.to_string();
            }
        } else {
            host = hostport.to_string();
        }
        s = path_part;
    }
    map_val(vec![
        ("scheme", str_val(scheme)),
        ("userinfo", str_val(userinfo)),
        ("host", str_val(host)),
        ("port", port.map(Value::Int).unwrap_or(Value::Nil)),
        ("path", str_val(s.to_string())),
        ("query", str_val(query)),
        ("fragment", str_val(fragment)),
    ])
}

pub(crate) fn url_build(parts_v: &Value) -> Result<Value, String> {
    let Value::Map(m) = parts_v else {
        return Err("url.build: expected map".into());
    };
    let mb = m.borrow();
    let get_s = |k: &str| -> String {
        mb.get(&str_val(k.into())).map(|v| as_str(&v)).unwrap_or_default()
    };
    let scheme = get_s("scheme");
    let userinfo = get_s("userinfo");
    let host = get_s("host");
    let path = get_s("path");
    let query = get_s("query");
    let fragment = get_s("fragment");
    let mut out = String::new();
    if !scheme.is_empty() {
        out.push_str(&scheme);
        out.push_str("://");
    }
    if !userinfo.is_empty() {
        out.push_str(&userinfo);
        out.push('@');
    }
    if host.contains(':') && !host.starts_with('[') {
        out.push('[');
        out.push_str(&host);
        out.push(']');
    } else {
        out.push_str(&host);
    }
    if let Some(Value::Int(p)) = mb.get(&str_val("port".into())) {
        if p > 0 {
            out.push(':');
            out.push_str(&p.to_string());
        }
    }
    if !path.is_empty() {
        if !host.is_empty() && !path.starts_with('/') {
            out.push('/');
        }
        out.push_str(&path);
    }
    if !query.is_empty() {
        out.push('?');
        out.push_str(query.trim_start_matches('?'));
    }
    if !fragment.is_empty() {
        out.push('#');
        out.push_str(fragment.trim_start_matches('#'));
    }
    Ok(str_val(out))
}

pub(crate) fn url_query_parse(qs: &str) -> Value {
    let q = qs.trim_start_matches('?');
    let mut order: Vec<String> = Vec::new();
    let mut map: HashMap<String, Vec<Value>> = HashMap::new();
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let dk = crate::http::url_decode(k);
        let dv = crate::http::url_decode(v);
        if !map.contains_key(&dk) {
            order.push(dk.clone());
        }
        map.entry(dk).or_default().push(str_val(dv));
    }
    let mut lm = LumenMap::default();
    for k in order {
        let vals = map.remove(&k).unwrap_or_default();
        lm.set(str_val(k), list_val(vals));
    }
    Value::new_map(lm)
}

pub(crate) fn url_query_build(params_v: &Value) -> Result<Value, String> {
    let Value::Map(m) = params_v else {
        return Err("url.query_build: expected map".into());
    };
    let mut parts = Vec::new();
    for (k, v) in m.borrow().iter() {
        let ek = crate::http::url_encode(&as_str(k));
        match v {
            Value::List(xs) => {
                for item in xs.borrow().iter() {
                    parts.push(format!("{ek}={}", crate::http::url_encode(&as_str(item))));
                }
            }
            other => {
                parts.push(format!("{ek}={}", crate::http::url_encode(&as_str(other))));
            }
        }
    }
    Ok(str_val(parts.join("&")))
}

// ============================================================================
// http.* Wave L.2b extensions (request_ex + HTTP/1.1 server)
// ============================================================================

pub(crate) fn http_request_ex(a: &[Value]) -> Result<Value, String> {
    let method = str_arg(a, 0);
    let url = str_arg(a, 1);
    let hdrs = match arg(a, 2)? {
        Value::Map(m) => m
            .borrow()
            .iter()
            .map(|(k, v)| (as_str(k), as_str(v)))
            .collect(),
        Value::Nil => Vec::new(),
        _ => return Err("http.request_ex: headers must be a map or nil".into()),
    };
    let body = val_bytes(arg(a, 3)?, "http.request_ex")?;
    let tmo = int_of(arg(a, 4)?);
    let timeout = if tmo > 0 { Some(tmo as u32) } else { None };
    match crate::http::request_with_timeout(&method, &url, &hdrs, &body, timeout) {
        Ok(resp) => {
            let mut single = LumenMap::default();
            let mut multi_order: Vec<String> = Vec::new();
            let mut multi: HashMap<String, Vec<Value>> = HashMap::new();
            for (k, v) in resp.headers {
                single.set(str_val(k.clone()), str_val(v.clone()));
                if !multi.contains_key(&k) {
                    multi_order.push(k.clone());
                }
                multi.entry(k).or_default().push(str_val(v));
            }
            let mut multi_map = LumenMap::default();
            for k in multi_order {
                let vals = multi.remove(&k).unwrap_or_default();
                multi_map.set(str_val(k), list_val(vals));
            }
            Ok(map_val(vec![
                ("ok", Value::Bool(true)),
                ("status", Value::Int(resp.status)),
                ("body", str_val(resp.body)),
                ("headers", Value::new_map(single)),
                ("headers_all", Value::new_map(multi_map)),
            ]))
        }
        Err(e) => Ok(map_val(vec![
            ("ok", Value::Bool(false)),
            ("error", str_val(e)),
        ])),
    }
}

pub(crate) fn http_server_listen(a: &[Value]) -> Result<Value, String> {
    crate::net::listen(a)
}

#[cfg(any(windows, unix))]
/// Largest request body the HTTP server reads; a larger declared length is
/// refused before reading, so a client cannot make it buffer without bound.
const HTTP_MAX_BODY: usize = 64 << 20;

/// Standard reason phrase for an HTTP status; empty for unlisted codes.
fn http_reason(status: i64) -> &'static str {
    match status {
        100 => "Continue", 101 => "Switching Protocols",
        200 => "OK", 201 => "Created", 202 => "Accepted", 204 => "No Content", 206 => "Partial Content",
        301 => "Moved Permanently", 302 => "Found", 303 => "See Other", 304 => "Not Modified",
        307 => "Temporary Redirect", 308 => "Permanent Redirect",
        400 => "Bad Request", 401 => "Unauthorized", 403 => "Forbidden", 404 => "Not Found",
        405 => "Method Not Allowed", 408 => "Request Timeout", 409 => "Conflict", 410 => "Gone",
        413 => "Content Too Large", 415 => "Unsupported Media Type", 422 => "Unprocessable Content",
        429 => "Too Many Requests",
        500 => "Internal Server Error", 501 => "Not Implemented", 502 => "Bad Gateway",
        503 => "Service Unavailable", 504 => "Gateway Timeout",
        _ => "",
    }
}

fn read_http_message(sock: os_net::Socket) -> Option<(String, HashMap<String, String>, String)> {
    let mut raw = Vec::new();
    let mut tmp = [0u8; 4096];
    let hdr_end = loop {
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        let n = unsafe { os_net::recv_raw(sock, tmp.as_mut_ptr(), tmp.len() as i32) };
        if n <= 0 {
            return None;
        }
        raw.extend_from_slice(&tmp[..n as usize]);
        if raw.len() > 262_144 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&raw[..hdr_end]).into_owned();
    let mut body = raw[hdr_end + 4..].to_vec();
    let mut lines = head.split("\r\n");
    let first = lines.next()?.to_string();
    let mut hdrs = HashMap::new();
    let mut content_len = 0usize;
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            let lk = k.trim().to_ascii_lowercase();
            let lv = v.trim().to_string();
            if lk == "content-length" {
                content_len = lv.parse::<usize>().unwrap_or(0);
            }
            hdrs.insert(lk, lv);
        }
    }
    if content_len > HTTP_MAX_BODY {
        return None;
    }
    while body.len() < content_len {
        let want = (content_len - body.len()).min(tmp.len());
        let n = unsafe { os_net::recv_raw(sock, tmp.as_mut_ptr(), want as i32) };
        if n <= 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n as usize]);
    }
    body.truncate(content_len);
    Some((first, hdrs, String::from_utf8_lossy(&body).into_owned()))
}

pub(crate) fn http_server_accept(listener: i64) -> Value {
    #[cfg(any(windows, unix))]
    {
        let c = unsafe { os_net::accept_raw(listener as os_net::Socket) };
        if c == os_net::INVALID_SOCKET {
            return Value::Nil;
        }
        http_request(c)
    }
    #[cfg(not(any(windows, unix)))]
    { let _ = listener; Value::Nil }
}

/// Next request on a kept-alive connection; requests must not be pipelined.
pub(crate) fn http_server_next(conn: i64) -> Value {
    #[cfg(any(windows, unix))]
    { http_request(conn as os_net::Socket) }
    #[cfg(not(any(windows, unix)))]
    { let _ = conn; Value::Nil }
}

/// Read one request from `c` as a request map; on EOF or a malformed or
/// oversized request, close `c` and return nil.
#[cfg(any(windows, unix))]
fn http_request(c: os_net::Socket) -> Value {
    {
        let Some((first, hdrs, body)) = read_http_message(c) else {
            unsafe { os_net::closesocket(c); }
            return Value::Nil;
        };
        let mut parts = first.split_whitespace();
        let method = parts.next().unwrap_or("GET").to_string();
        let path = parts.next().unwrap_or("/").to_string();
        let version = parts.next().unwrap_or("HTTP/1.1").to_string();
        let mut hm = LumenMap::default();
        for (k, v) in hdrs {
            hm.set(str_val(k), str_val(v));
        }
        map_val(vec![
            ("conn", Value::Int(c as i64)),
            ("method", str_val(method)),
            ("path", str_val(path)),
            ("version", str_val(version)),
            ("headers", Value::new_map(hm)),
            ("body", str_val(body)),
        ])
    }
}

pub(crate) fn http_server_respond(a: &[Value]) -> Result<Value, String> {
    #[cfg(any(windows, unix))]
    {
        let conn = int_of(arg(a, 0)?) as os_net::Socket;
        let status = int_of(arg(a, 1)?);
        let body = val_bytes(arg(a, 3)?, "http.server_respond")?;
        let mut keep_alive = false;
        let mut hdr_lines = String::new();
        let mut has_cl = false;
        if let Value::Map(m) = arg(a, 2)? {
            for (k, v) in m.borrow().iter() {
                let ks = as_str(k);
                let vs = as_str(v);
                // CR or LF would let a value inject headers (response splitting).
                if ks.contains(['\r', '\n']) || vs.contains(['\r', '\n']) {
                    return Err("http.server_respond: header name or value contains CR or LF".into());
                }
                if ks.eq_ignore_ascii_case("content-length") {
                    has_cl = true;
                }
                if ks.eq_ignore_ascii_case("connection") && vs.eq_ignore_ascii_case("keep-alive") {
                    keep_alive = true;
                }
                hdr_lines.push_str(&format!("{ks}: {vs}\r\n"));
            }
        }
        let reason = http_reason(status);
        let mut head = format!("HTTP/1.1 {status} {reason}\r\n");
        if !has_cl {
            head.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        if !keep_alive {
            head.push_str("Connection: close\r\n");
        }
        head.push_str(&hdr_lines);
        head.push_str("\r\n");
        // One send for a small response: separate header and body writes
        // arrive as two segments, so a client's single recv could see only
        // the headers, and each response costs an extra system call.
        let ok = if body.len() <= 65536 {
            let mut msg = head.into_bytes();
            msg.extend_from_slice(&body);
            os_net::send_all(conn, &msg)
        } else {
            os_net::send_all(conn, head.as_bytes()) && os_net::send_all(conn, &body)
        };
        if !keep_alive {
            unsafe { os_net::closesocket(conn); }
        }
        Ok(Value::Bool(ok))
    }
    #[cfg(not(any(windows, unix)))]
    { let _ = a; Ok(Value::Bool(false)) }
}

pub(crate) fn http_server_close(listener: i64) {
    #[cfg(any(windows, unix))]
    unsafe { os_net::closesocket(listener as os_net::Socket); }
    #[cfg(not(any(windows, unix)))]
    { let _ = listener; }
}

// ============================================================================
// ws.* (RFC 6455 client + server)
// ============================================================================

#[cfg(any(windows, unix))]
struct WsConn {
    sock: os_net::Socket,
    is_client: bool,
}

#[cfg(any(windows, unix))]
fn ws_table() -> &'static Mutex<Vec<Option<WsConn>>> {
    static T: OnceLock<Mutex<Vec<Option<WsConn>>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(vec![None]))
}

#[cfg(any(windows, unix))]
fn ws_alloc(conn: WsConn) -> i64 {
    let mut t = ws_table().lock().unwrap();
    for (i, slot) in t.iter_mut().enumerate().skip(1) {
        if slot.is_none() {
            *slot = Some(conn);
            return i as i64;
        }
    }
    t.push(Some(conn));
    (t.len() - 1) as i64
}

pub(crate) fn ws_connect(url: &str) -> i64 {
    #[cfg(any(windows, unix))]
    {
        let parsed = url_parse(url);
        let Value::Map(m) = parsed else { return -1 };
        let mb = m.borrow();
        let host = mb.get(&str_val("host".into())).map(|v| as_str(&v)).unwrap_or_default();
        if host.is_empty() { return -1; }
        let port = match mb.get(&str_val("port".into())) {
            Some(Value::Int(p)) if p > 0 => p as u16,
            _ => 80,
        };
        let mut path = mb.get(&str_val("path".into())).map(|v| as_str(&v)).unwrap_or_default();
        if path.is_empty() { path = "/".to_string(); }
        let query = mb.get(&str_val("query".into())).map(|v| as_str(&v)).unwrap_or_default();
        if !query.is_empty() {
            path.push('?');
            path.push_str(&query);
        }
        let Some(sock) = os_net::tcp_connect_any(&host, port) else { return -1 };
        let mut nonce = [0u8; 16];
        if fill_csprng(&mut nonce).is_err() {
            unsafe { os_net::closesocket(sock); }
            return -1;
        }
        let key = b64_encode_bytes(&nonce);
        let expected_acc = ws_accept_key(&key);
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        if !os_net::send_all(sock, req.as_bytes()) {
            unsafe { os_net::closesocket(sock); }
            return -1;
        }
        let Some((first, hdrs, _)) = read_http_message(sock) else {
            unsafe { os_net::closesocket(sock); }
            return -1;
        };
        if !first.contains("101")
            || hdrs.get("sec-websocket-accept").map(|s| s.trim()) != Some(expected_acc.as_str())
        {
            unsafe { os_net::closesocket(sock); }
            return -1;
        }
        ws_alloc(WsConn { sock, is_client: true })
    }
    #[cfg(not(any(windows, unix)))]
    { let _ = url; -1 }
}

pub(crate) fn ws_accept(listener: i64) -> i64 {
    #[cfg(any(windows, unix))]
    {
        let sock = unsafe { os_net::accept_raw(listener as os_net::Socket) };
        if sock == os_net::INVALID_SOCKET {
            return -1;
        }
        let Some((_, hdrs, _)) = read_http_message(sock) else {
            unsafe { os_net::closesocket(sock); }
            return -1;
        };
        let Some(key) = hdrs.get("sec-websocket-key") else {
            unsafe { os_net::closesocket(sock); }
            return -1;
        };
        let acc = ws_accept_key(key);
        let resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {acc}\r\n\r\n"
        );
        if !os_net::send_all(sock, resp.as_bytes()) {
            unsafe { os_net::closesocket(sock); }
            return -1;
        }
        ws_alloc(WsConn { sock, is_client: false })
    }
    #[cfg(not(any(windows, unix)))]
    { let _ = listener; -1 }
}

#[cfg(any(windows, unix))]
fn ws_send_frame(h: i64, opcode: u8, payload: &[u8]) -> bool {
    let t = ws_table().lock().unwrap();
    let Some(conn) = t.get(h as usize).and_then(|s| s.as_ref()) else { return false };
    let sock = conn.sock;
    let is_client = conn.is_client;
    drop(t);
    let mut frame = Vec::with_capacity(14 + payload.len());
    frame.push(0x80 | (opcode & 0x0f));
    let mask_bit = if is_client { 0x80u8 } else { 0u8 };
    if payload.len() <= 125 {
        frame.push(mask_bit | (payload.len() as u8));
    } else if payload.len() <= 65535 {
        frame.push(mask_bit | 126);
        frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        frame.push(mask_bit | 127);
        frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    if is_client {
        let mut mkey = [0u8; 4];
        let _ = fill_csprng(&mut mkey);
        frame.extend_from_slice(&mkey);
        for (i, &b) in payload.iter().enumerate() {
            frame.push(b ^ mkey[i & 3]);
        }
    } else {
        frame.extend_from_slice(payload);
    }
    os_net::send_all(sock, &frame)
}

pub(crate) fn ws_send_text(h: i64, text: &str) -> bool {
    #[cfg(any(windows, unix))]
    { ws_send_frame(h, 1, text.as_bytes()) }
    #[cfg(not(any(windows, unix)))]
    { let _ = (h, text); false }
}
pub(crate) fn ws_send_binary(h: i64, data: &[u8]) -> bool {
    #[cfg(any(windows, unix))]
    { ws_send_frame(h, 2, data) }
    #[cfg(not(any(windows, unix)))]
    { let _ = (h, data); false }
}

pub(crate) fn ws_recv(h: i64) -> Value {
    #[cfg(any(windows, unix))]
    {
        let sock = {
            let t = ws_table().lock().unwrap();
            let Some(conn) = t.get(h as usize).and_then(|s| s.as_ref()) else { return Value::Nil };
            conn.sock
        };
        let Some(h2) = os_net::recv_exact(sock, 2) else { return Value::Nil };
        let opcode = h2[0] & 0x0f;
        let masked = (h2[1] & 0x80) != 0;
        let mut plen = (h2[1] & 0x7f) as usize;
        if plen == 126 {
            let Some(b2) = os_net::recv_exact(sock, 2) else { return Value::Nil };
            plen = u16::from_be_bytes([b2[0], b2[1]]) as usize;
        } else if plen == 127 {
            let Some(b8) = os_net::recv_exact(sock, 8) else { return Value::Nil };
            plen = u64::from_be_bytes(b8.try_into().unwrap()) as usize;
        }
        let mkey = if masked {
            let Some(mk) = os_net::recv_exact(sock, 4) else { return Value::Nil };
            [mk[0], mk[1], mk[2], mk[3]]
        } else {
            [0u8; 4]
        };
        let mut payload = if plen > 0 {
            let Some(p) = os_net::recv_exact(sock, plen) else { return Value::Nil };
            p
        } else {
            Vec::new()
        };
        if masked {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= mkey[i & 3];
            }
        }
        let (kind, data_v) = match opcode {
            2 => ("binary", bytes_to_list(&payload)),
            8 => ("close", str_val(String::from_utf8_lossy(&payload).into_owned())),
            9 => ("ping", str_val(String::from_utf8_lossy(&payload).into_owned())),
            10 => ("pong", str_val(String::from_utf8_lossy(&payload).into_owned())),
            _ => ("text", str_val(String::from_utf8_lossy(&payload).into_owned())),
        };
        map_val(vec![("type", str_val(kind.into())), ("data", data_v)])
    }
    #[cfg(not(any(windows, unix)))]
    { let _ = h; Value::Nil }
}

pub(crate) fn ws_close(h: i64) {
    #[cfg(any(windows, unix))]
    {
        let _ = ws_send_frame(h, 8, &[]);
        let mut t = ws_table().lock().unwrap();
        if let Some(slot) = t.get_mut(h as usize) {
            if let Some(conn) = slot.take() {
                unsafe { os_net::closesocket(conn.sock); }
            }
        }
    }
    #[cfg(not(any(windows, unix)))]
    { let _ = h; }
}

// ============================================================================
// sqlite.* (runtime-loaded sqlite3.dll / winsqlite3.dll via LoadLibraryA)
// ============================================================================

#[cfg(any(windows, unix))]
mod sqlite_sys {
    use super::*;
    use std::ffi::{CStr, CString};
    use std::os::raw::{c_char, c_int, c_void};

    type FnOpen = unsafe extern "C" fn(*const c_char, *mut *mut c_void) -> c_int;
    type FnClose = unsafe extern "C" fn(*mut c_void) -> c_int;
    type FnExec = unsafe extern "C" fn(
        *mut c_void, *const c_char, *const c_void, *mut c_void, *mut *mut c_char,
    ) -> c_int;
    type FnPrep = unsafe extern "C" fn(
        *mut c_void, *const c_char, c_int, *mut *mut c_void, *mut *const c_char,
    ) -> c_int;
    type FnStep = unsafe extern "C" fn(*mut c_void) -> c_int;
    type FnColCnt = unsafe extern "C" fn(*mut c_void) -> c_int;
    type FnColName = unsafe extern "C" fn(*mut c_void, c_int) -> *const c_char;
    type FnColType = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
    type FnColI64 = unsafe extern "C" fn(*mut c_void, c_int) -> i64;
    type FnColF64 = unsafe extern "C" fn(*mut c_void, c_int) -> f64;
    type FnColTxt = unsafe extern "C" fn(*mut c_void, c_int) -> *const u8;
    type FnFin = unsafe extern "C" fn(*mut c_void) -> c_int;
    type FnFree = unsafe extern "C" fn(*mut c_void);
    type FnBindI64 = unsafe extern "C" fn(*mut c_void, c_int, i64) -> c_int;
    type FnBindF64 = unsafe extern "C" fn(*mut c_void, c_int, f64) -> c_int;
    type FnBindTxt = unsafe extern "C" fn(*mut c_void, c_int, *const c_char, c_int, isize) -> c_int;
    type FnBindNull = unsafe extern "C" fn(*mut c_void, c_int) -> c_int;
    type FnErrMsg = unsafe extern "C" fn(*mut c_void) -> *const c_char;

    struct SqlApi {
        open: FnOpen,
        close: FnClose,
        exec: FnExec,
        prep: FnPrep,
        step: FnStep,
        col_cnt: FnColCnt,
        col_name: FnColName,
        col_type: FnColType,
        col_i64: FnColI64,
        col_f64: FnColF64,
        col_txt: FnColTxt,
        fin: FnFin,
        free: FnFree,
        // Parameter binding and error text; optional so an old library
        // still serves exec/query.
        bind_i64: Option<FnBindI64>,
        bind_f64: Option<FnBindF64>,
        bind_txt: Option<FnBindTxt>,
        bind_null: Option<FnBindNull>,
        errmsg: Option<FnErrMsg>,
    }

    unsafe fn api() -> Option<&'static SqlApi> {
        static API: OnceLock<Option<SqlApi>> = OnceLock::new();
        API.get_or_init(|| {
            #[cfg(windows)]
            let sym = {
                let mut m = win::LoadLibraryA(b"winsqlite3.dll\0".as_ptr() as *const c_char);
                if m.is_null() {
                    m = win::LoadLibraryA(b"sqlite3.dll\0".as_ptr() as *const c_char);
                }
                if m.is_null() {
                    return None;
                }
                move |name: &str| -> *mut c_void {
                    let Ok(cs) = CString::new(name) else { return std::ptr::null_mut(); };
                    win::GetProcAddress(m, cs.as_ptr())
                }
            };
            #[cfg(unix)]
            let sym = {
                let candidates = ["libsqlite3.so.0", "libsqlite3.so", "libsqlite3.dylib"];
                let library = candidates.into_iter().find(|library| {
                    crate::ffi::resolve_pinned_symbol(library, "sqlite3_open").is_ok()
                })?;
                // SqlApi is process-wide, so every stored callable must come
                // from a library that remains pinned for that same lifetime.
                move |name: &str| -> *mut c_void {
                    crate::ffi::resolve_pinned_symbol(library, name)
                        .unwrap_or(std::ptr::null_mut())
                }
            };
            let open = sym("sqlite3_open");
            let close = sym("sqlite3_close");
            let exec = sym("sqlite3_exec");
            let prep = sym("sqlite3_prepare_v2");
            let step = sym("sqlite3_step");
            let col_cnt = sym("sqlite3_column_count");
            let col_name = sym("sqlite3_column_name");
            let col_type = sym("sqlite3_column_type");
            let col_i64 = sym("sqlite3_column_int64");
            let col_f64 = sym("sqlite3_column_double");
            let col_txt = sym("sqlite3_column_text");
            let fin = sym("sqlite3_finalize");
            let free = sym("sqlite3_free");
            if [open, close, exec, prep, step, col_cnt, col_name, col_type, col_i64, col_f64, col_txt, fin, free]
                .iter()
                .any(|p| p.is_null())
            {
                return None;
            }
            Some(SqlApi {
                open: std::mem::transmute::<*mut c_void, FnOpen>(open),
                close: std::mem::transmute::<*mut c_void, FnClose>(close),
                exec: std::mem::transmute::<*mut c_void, FnExec>(exec),
                prep: std::mem::transmute::<*mut c_void, FnPrep>(prep),
                step: std::mem::transmute::<*mut c_void, FnStep>(step),
                col_cnt: std::mem::transmute::<*mut c_void, FnColCnt>(col_cnt),
                col_name: std::mem::transmute::<*mut c_void, FnColName>(col_name),
                col_type: std::mem::transmute::<*mut c_void, FnColType>(col_type),
                col_i64: std::mem::transmute::<*mut c_void, FnColI64>(col_i64),
                col_f64: std::mem::transmute::<*mut c_void, FnColF64>(col_f64),
                col_txt: std::mem::transmute::<*mut c_void, FnColTxt>(col_txt),
                fin: std::mem::transmute::<*mut c_void, FnFin>(fin),
                free: std::mem::transmute::<*mut c_void, FnFree>(free),
                bind_i64: opt_fn(sym("sqlite3_bind_int64")),
                bind_f64: opt_fn(sym("sqlite3_bind_double")),
                bind_txt: opt_fn(sym("sqlite3_bind_text")),
                bind_null: opt_fn(sym("sqlite3_bind_null")),
                errmsg: opt_fn(sym("sqlite3_errmsg")),
            })
        })
        .as_ref()
    }

    /// A symbol as an optional function pointer of type `F`.
    unsafe fn opt_fn<F: Copy>(p: *mut c_void) -> Option<F> {
        if p.is_null() {
            None
        } else {
            Some(std::mem::transmute_copy::<*mut c_void, F>(&p))
        }
    }

    struct DbSlot(usize);
    fn db_table() -> &'static Mutex<Vec<Option<DbSlot>>> {
        static T: OnceLock<Mutex<Vec<Option<DbSlot>>>> = OnceLock::new();
        T.get_or_init(|| Mutex::new(vec![None]))
    }

    pub fn available() -> bool {
        unsafe { api().is_some() }
    }

    pub fn open(path: &str) -> i64 {
        let Some(a) = (unsafe { api() }) else { return -1 };
        let Ok(cp) = CString::new(path) else { return -1 };
        let mut db: *mut c_void = std::ptr::null_mut();
        if unsafe { (a.open)(cp.as_ptr(), &mut db) } != 0 || db.is_null() {
            return -1;
        }
        let mut t = db_table().lock().unwrap();
        for (i, slot) in t.iter_mut().enumerate().skip(1) {
            if slot.is_none() {
                *slot = Some(DbSlot(db as usize));
                return i as i64;
            }
        }
        t.push(Some(DbSlot(db as usize)));
        (t.len() - 1) as i64
    }

    pub fn exec(h: i64, sql: &str) -> bool {
        let Some(a) = (unsafe { api() }) else { return false };
        let db = {
            let t = db_table().lock().unwrap();
            let Some(DbSlot(p)) = t.get(h as usize).and_then(|s| s.as_ref()) else { return false };
            *p as *mut c_void
        };
        let Ok(cs) = CString::new(sql) else { return false };
        let mut err: *mut c_char = std::ptr::null_mut();
        let rc = unsafe { (a.exec)(db, cs.as_ptr(), std::ptr::null(), std::ptr::null_mut(), &mut err) };
        if !err.is_null() {
            unsafe { (a.free)(err as *mut c_void); }
        }
        rc == 0
    }

    pub fn query(h: i64, sql: &str) -> Result<Value, String> {
        let Some(a) = (unsafe { api() }) else {
            return Err("sqlite.query: sqlite3/winsqlite3 library not available".into());
        };
        let db = {
            let t = db_table().lock().unwrap();
            let Some(DbSlot(p)) = t.get(h as usize).and_then(|s| s.as_ref()) else {
                return Err("sqlite.query: invalid database handle".into());
            };
            *p as *mut c_void
        };
        let Ok(cs) = CString::new(sql) else {
            return Err("sqlite.query: interior NUL in SQL".into());
        };
        let mut stmt: *mut c_void = std::ptr::null_mut();
        if unsafe { (a.prep)(db, cs.as_ptr(), -1, &mut stmt, std::ptr::null_mut()) } != 0 || stmt.is_null() {
            return Err("sqlite.query: sqlite3_prepare_v2 failed".into());
        }
        Ok(rows_of(a, stmt))
    }

    fn handle(h: i64) -> Option<*mut c_void> {
        let t = db_table().lock().unwrap();
        t.get(h as usize).and_then(|s| s.as_ref()).map(|DbSlot(p)| *p as *mut c_void)
    }

    fn errmsg(a: &SqlApi, db: *mut c_void) -> String {
        match a.errmsg {
            Some(f) => unsafe {
                let p = f(db);
                if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
            },
            None => String::new(),
        }
    }

    /// Prepare `sql` and bind `params` to its `?` placeholders in order. The
    /// values go to SQLite as data, never into the SQL text.
    fn prepare_bound(a: &SqlApi, db: *mut c_void, sql: &str, params: &Value) -> Result<*mut c_void, String> {
        let (Some(bi), Some(bf), Some(bt), Some(bn)) = (a.bind_i64, a.bind_f64, a.bind_txt, a.bind_null) else {
            return Err("sqlite library has no parameter binding".into());
        };
        let Value::List(items) = params else { return Err("params must be a list".into()) };
        let cs = CString::new(sql).map_err(|_| "interior NUL in SQL".to_string())?;
        let mut stmt: *mut c_void = std::ptr::null_mut();
        if unsafe { (a.prep)(db, cs.as_ptr(), -1, &mut stmt, std::ptr::null_mut()) } != 0 || stmt.is_null() {
            return Err(errmsg(a, db));
        }
        for (i, v) in items.borrow().iter().enumerate() {
            let idx = (i + 1) as c_int;
            let rc = unsafe {
                match v {
                    Value::Nil => bn(stmt, idx),
                    Value::Bool(b) => bi(stmt, idx, *b as i64),
                    Value::Int(n) => bi(stmt, idx, *n),
                    Value::Float(x) => bf(stmt, idx, *x),
                    // -1 is SQLITE_TRANSIENT: SQLite copies the bytes.
                    Value::Str(st) => bt(stmt, idx, st.as_ptr() as *const c_char, st.len() as c_int, -1),
                    _ => {
                        (a.fin)(stmt);
                        return Err("params may hold only int, float, str, bool or nil".into());
                    }
                }
            };
            if rc != 0 {
                let m = errmsg(a, db);
                unsafe { (a.fin)(stmt) };
                return Err(m);
            }
        }
        Ok(stmt)
    }

    pub fn query_params(h: i64, sql: &str, params: &Value) -> Result<Value, String> {
        let Some(a) = (unsafe { api() }) else {
            return Err("sqlite.query_params: sqlite3/winsqlite3 library not available".into());
        };
        let Some(db) = handle(h) else { return Err("sqlite.query_params: invalid database handle".into()) };
        let stmt = prepare_bound(a, db, sql, params).map_err(|e| format!("sqlite.query_params: {e}"))?;
        Ok(rows_of(a, stmt))
    }

    pub fn exec_params(h: i64, sql: &str, params: &Value) -> bool {
        let Some(a) = (unsafe { api() }) else { return false };
        let Some(db) = handle(h) else { return false };
        let Ok(stmt) = prepare_bound(a, db, sql, params) else { return false };
        let mut rc;
        loop {
            rc = unsafe { (a.step)(stmt) };
            if rc != 100 {
                break;
            }
        }
        unsafe { (a.fin)(stmt) };
        rc == 101 // SQLITE_DONE
    }

    pub fn error(h: i64) -> String {
        let Some(a) = (unsafe { api() }) else { return String::new() };
        let Some(db) = handle(h) else { return String::new() };
        errmsg(a, db)
    }

    /// Every result row of a prepared statement as a list of maps; finalizes it.
    fn rows_of(a: &SqlApi, stmt: *mut c_void) -> Value {
        let ncols = unsafe { (a.col_cnt)(stmt) };
        let mut rows = Vec::new();
        loop {
            let rc = unsafe { (a.step)(stmt) };
            if rc == 100 {
                // SQLITE_ROW
                let mut row = LumenMap::default();
                for c in 0..ncols {
                    let cname = unsafe {
                        let p = (a.col_name)(stmt, c);
                        if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() }
                    };
                    let val = match unsafe { (a.col_type)(stmt, c) } {
                        1 => Value::Int(unsafe { (a.col_i64)(stmt, c) }),
                        2 => Value::Float(unsafe { (a.col_f64)(stmt, c) }),
                        3 | 4 => unsafe {
                            let p = (a.col_txt)(stmt, c);
                            if p.is_null() { Value::Nil } else { str_val(CStr::from_ptr(p as *const c_char).to_string_lossy().into_owned()) }
                        },
                        _ => Value::Nil,
                    };
                    row.set(str_val(cname), val);
                }
                rows.push(Value::new_map(row));
            } else {
                break;
            }
        }
        unsafe { (a.fin)(stmt); }
        list_val(rows)
    }

    pub fn close(h: i64) {
        if let Some(a) = unsafe { api() } {
            let mut t = db_table().lock().unwrap();
            if let Some(slot) = t.get_mut(h as usize) {
                if let Some(DbSlot(p)) = slot.take() {
                    unsafe { (a.close)(p as *mut c_void); }
                }
            }
        }
    }
}

pub(crate) fn sqlite_available() -> bool {
    #[cfg(any(windows, unix))]
    { sqlite_sys::available() }
    #[cfg(not(any(windows, unix)))]
    { false }
}
pub(crate) fn sqlite_open(path: &str) -> i64 {
    #[cfg(any(windows, unix))]
    { sqlite_sys::open(path) }
    #[cfg(not(any(windows, unix)))]
    { let _ = path; -1 }
}
pub(crate) fn sqlite_exec(h: i64, sql: &str) -> bool {
    #[cfg(any(windows, unix))]
    { sqlite_sys::exec(h, sql) }
    #[cfg(not(any(windows, unix)))]
    { let _ = (h, sql); false }
}
pub(crate) fn sqlite_query(h: i64, sql: &str) -> Result<Value, String> {
    #[cfg(any(windows, unix))]
    { sqlite_sys::query(h, sql) }
    #[cfg(not(any(windows, unix)))]
    { let _ = (h, sql); Err("sqlite.query: unsupported on this platform".into()) }
}
pub(crate) fn sqlite_query_params(h: i64, sql: &str, params: &Value) -> Result<Value, String> {
    #[cfg(any(windows, unix))]
    { sqlite_sys::query_params(h, sql, params) }
    #[cfg(not(any(windows, unix)))]
    { let _ = (h, sql, params); Err("sqlite.query_params: unsupported on this platform".into()) }
}
pub(crate) fn sqlite_exec_params(h: i64, sql: &str, params: &Value) -> bool {
    #[cfg(any(windows, unix))]
    { sqlite_sys::exec_params(h, sql, params) }
    #[cfg(not(any(windows, unix)))]
    { let _ = (h, sql, params); false }
}
pub(crate) fn sqlite_error(h: i64) -> String {
    #[cfg(any(windows, unix))]
    { sqlite_sys::error(h) }
    #[cfg(not(any(windows, unix)))]
    { let _ = h; String::new() }
}
pub(crate) fn sqlite_close(h: i64) {
    #[cfg(any(windows, unix))]
    { sqlite_sys::close(h); }
    #[cfg(not(any(windows, unix)))]
    { let _ = h; }
}

#[cfg(all(test, any(windows, unix)))]
mod tests {
    #[test]
    fn sqlite_runtime_loader_uses_native_symbols_in_both_engines() {
        if !super::sqlite_available() {
            eprintln!("skipping SQLite loader test: system SQLite is not installed");
            return;
        }
        let source = r#"import sqlite
fn main():
    if not sqlite.available():
        raise "SQLite is unavailable"
    let db = sqlite.open(":memory:")
    if db <= 0:
        raise "SQLite open failed"
    let created = sqlite.exec(db, "CREATE TABLE t(id INTEGER, name TEXT)")
    let inserted = sqlite.exec(db, "INSERT INTO t VALUES (7, 'lumen')")
    let rows = sqlite.query(db, "SELECT id, name FROM t")
    sqlite.close(db)
    if not created or not inserted:
        raise "SQLite exec failed"
    if len(rows) != 1 or rows[0]["id"] != 7 or rows[0]["name"] != "lumen":
        raise "SQLite query failed"
"#;
        let program = crate::compile(source, std::path::Path::new("."), true).unwrap();
        crate::interp::Interp::new().run(&program).unwrap();
        // Calling vm::run directly is strict: it cannot fall back to Interp.
        crate::vm::run(&program).unwrap();
    }
}
