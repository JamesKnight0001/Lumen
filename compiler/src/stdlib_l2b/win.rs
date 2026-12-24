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
    fn LoadLibraryExA(name: *const c_char, file: *mut c_void, flags: u32) -> *mut c_void;
    pub fn GetProcAddress(mod_h: *mut c_void, name: *const c_char) -> *mut c_void;
}

/// Loads a library that belongs to Windows. `LoadLibraryA` with a bare name
/// looks beside the program first, where anybody may have put a file.
pub unsafe fn system_library(name: &str) -> *mut c_void {
    const SEARCH_SYSTEM32: u32 = 0x800;
    let Ok(name) = std::ffi::CString::new(name) else { return std::ptr::null_mut() };
    LoadLibraryExA(name.as_ptr(), std::ptr::null_mut(), SEARCH_SYSTEM32)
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
type FnApply = unsafe extern "system" fn(*mut SecHandle, *mut SecBufferDesc) -> i32;

struct SecApi {
    acq: FnAcqCred,
    init: FnInitSec,
    qry: FnQryAttr,
    enc: FnEncrypt,
    dec: FnDecrypt,
    del_ctx: FnFree,
    free_cred: FnFree,
    free_buf: FnFreeBuf,
    apply: FnApply,
}

unsafe fn sec_api() -> Option<&'static SecApi> {
    static API: OnceLock<Option<SecApi>> = OnceLock::new();
    API.get_or_init(|| {
        let m = system_library("secur32.dll");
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
        let apply = sym(b"ApplyControlToken\0");
        if [acq, init, qry, enc, dec, del_ctx, free_cred, free_buf, apply]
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
            apply: std::mem::transmute::<*mut c_void, FnApply>(apply),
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

const SEC_E_INCOMPLETE_MESSAGE: i32 = 0x80090318u32 as i32;
const TLS_REQUEST: u32 = 0x0000_811c;
/// The connection ended in the handshake.
const TLS_CUT: i32 = 0x80090304u32 as i32;

fn empty_buffer(buffer_type: u32) -> SecBuffer {
    SecBuffer { cb_buffer: 0, buffer_type, pv_buffer: std::ptr::null_mut() }
}

impl TlsSession {
    /// Makes the connected `sock` a TLS connection to `host`, whose certificate
    /// is checked. The socket stays with the caller after an error.
    /// `private` also trusts the authorities in the file of `SSL_CERT_FILE`.
    pub(super) fn open(sock: Socket, host: &str, private: bool) -> Result<TlsSession, i32> {
        let api = unsafe { sec_api() }.ok_or(TLS_CUT)?;
        let target = CString::new(host).map_err(|_| TLS_CUT)?;
        let authorities = if private { certificates::Authorities::private() } else { None };
        let cred_cfg = SchannelCred {
            dw_version: 4,
            // Schannel checks the certificate, unless the program has to (0x8).
            dw_flags: 0x00000010 | 0x00000080 | if authorities.is_some() { 0x8 } else { 0 },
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
            return Err(rc);
        }
        let mut ctx = SecHandle::default();
        let mut has_ctx = false;
        let mut in_buf: Vec<u8> = Vec::new();
        let mut result = handshake(api, sock, &target, &cred, &mut ctx, &mut has_ctx, &mut in_buf);
        if let (Ok(()), Some(authorities)) = (result, &authorities) {
            let mut certificate: *mut c_void = std::ptr::null_mut();
            let rc = unsafe { (api.qry)(&ctx, 0x53, (&raw mut certificate).cast()) };
            result = if rc != 0 {
                Err(rc)
            } else if certificate.is_null() {
                Err(TLS_CUT)
            } else {
                unsafe { authorities.check(certificate, host) }
            };
        }
        let mut sizes = StreamSizes::default();
        if result.is_ok() {
            let rc = unsafe { (api.qry)(&ctx, 4, &mut sizes as *mut StreamSizes as *mut c_void) };
            if rc != 0 {
                result = Err(rc);
            }
        }
        if let Err(error) = result {
            unsafe {
                if has_ctx { (api.del_ctx)(&mut ctx); }
                (api.free_cred)(&mut cred);
            }
            return Err(error);
        }
        Ok(TlsSession { sock, cred, ctx, sizes, extra: in_buf })
    }

    pub(super) fn send(&mut self, data: &[u8]) -> bool {
        let Some(api) = (unsafe { sec_api() }) else { return false };
        let hdr_sz = self.sizes.cb_header as usize;
        let trl_sz = self.sizes.cb_trailer as usize;
        for chunk in data.chunks((self.sizes.cb_max_msg as usize).max(1024)) {
            let mut io = vec![0u8; hdr_sz + chunk.len() + trl_sz];
            io[hdr_sz..hdr_sz + chunk.len()].copy_from_slice(chunk);
            let at = |i: usize| unsafe { io.as_ptr().add(i) as *mut c_void };
            let mut bufs = [
                SecBuffer { cb_buffer: hdr_sz as u32, buffer_type: 7, pv_buffer: at(0) },
                SecBuffer { cb_buffer: chunk.len() as u32, buffer_type: 1, pv_buffer: at(hdr_sz) },
                SecBuffer { cb_buffer: trl_sz as u32, buffer_type: 6, pv_buffer: at(hdr_sz + chunk.len()) },
                empty_buffer(0),
            ];
            let mut desc = SecBufferDesc { ul_version: 0, c_buffers: 4, p_buffers: bufs.as_mut_ptr() };
            if unsafe { (api.enc)(&self.ctx, 0, &mut desc, 0) } != 0 {
                return false;
            }
            let total = (bufs[0].cb_buffer + bufs[1].cb_buffer + bufs[2].cb_buffer) as usize;
            if !send_all(self.sock, &io[..total]) {
                return false;
            }
        }
        true
    }

    /// Waits for a record and returns its bytes, which may be none. `None` at
    /// the end of the connection and after an error.
    pub(super) fn recv_record(&mut self) -> Option<Vec<u8>> {
        let api = unsafe { sec_api() }?;
        loop {
            if !self.extra.is_empty() {
                let mut bufs = [
                    SecBuffer {
                        cb_buffer: self.extra.len() as u32,
                        buffer_type: 1,
                        pv_buffer: self.extra.as_mut_ptr() as *mut c_void,
                    },
                    empty_buffer(0),
                    empty_buffer(0),
                    empty_buffer(0),
                ];
                let mut desc = SecBufferDesc { ul_version: 0, c_buffers: 4, p_buffers: bufs.as_mut_ptr() };
                let rc = unsafe { (api.dec)(&self.ctx, &mut desc, 0, std::ptr::null_mut()) };
                if rc == 0 {
                    let part = |kind: u32| {
                        bufs.iter()
                            .filter(|b| b.buffer_type == kind && b.cb_buffer > 0 && !b.pv_buffer.is_null())
                            .flat_map(|b| unsafe {
                                std::slice::from_raw_parts(b.pv_buffer as *const u8, b.cb_buffer as usize)
                            })
                            .copied()
                            .collect::<Vec<u8>>()
                    };
                    let (plain, next) = (part(1), part(5));
                    self.extra = next;
                    return Some(plain);
                }
                if rc != SEC_E_INCOMPLETE_MESSAGE {
                    self.extra.clear();
                    return None;
                }
            }
            let mut tmp = [0u8; 4096];
            let n = unsafe { recv_raw(self.sock, tmp.as_mut_ptr(), tmp.len() as c_int) };
            if n <= 0 {
                return None;
            }
            self.extra.extend_from_slice(&tmp[..n as usize]);
        }
    }

    /// Tells the peer that this is the end, and not a cut in the line.
    pub(super) fn goodbye(&mut self) {
        let Some(api) = (unsafe { sec_api() }) else { return };
        let mut shut_down = 1u32;
        let mut token =
            SecBuffer { cb_buffer: 4, buffer_type: 2, pv_buffer: &mut shut_down as *mut u32 as *mut c_void };
        let mut out = empty_buffer(2);
        let mut in_desc = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut token };
        let mut out_desc = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut out };
        let (mut attrs, mut ts) = (0u32, TimeStamp::default());
        unsafe {
            if (api.apply)(&mut self.ctx, &mut in_desc) != 0 {
                return;
            }
            let ctx: *mut SecHandle = &mut self.ctx;
            (api.init)(
                &self.cred, ctx, std::ptr::null(), TLS_REQUEST, 0, 0, std::ptr::null_mut(), 0, ctx, &mut out_desc,
                &mut attrs, &mut ts,
            );
            if !out.pv_buffer.is_null() {
                send_all(self.sock, std::slice::from_raw_parts(out.pv_buffer as *const u8, out.cb_buffer as usize));
                (api.free_buf)(out.pv_buffer);
            }
        }
    }

    pub(super) fn close(mut self) {
        unsafe {
            if let Some(api) = sec_api() {
                (api.del_ctx)(&mut self.ctx);
                (api.free_cred)(&mut self.cred);
            }
            closesocket(self.sock);
        }
    }
}

fn handshake(
    api: &SecApi,
    sock: Socket,
    target: &CString,
    cred: &SecHandle,
    ctx: &mut SecHandle,
    has_ctx: &mut bool,
    in_buf: &mut Vec<u8>,
) -> Result<(), i32> {
    const SEC_I_CONTINUE_NEEDED: i32 = 0x00090312;
    let (mut attrs, mut ts) = (0u32, TimeStamp::default());
    loop {
        let mut in_secs = [empty_buffer(2 /* SECBUFFER_TOKEN */), empty_buffer(0)];
        if !in_buf.is_empty() {
            in_secs[0].cb_buffer = in_buf.len() as u32;
            in_secs[0].pv_buffer = in_buf.as_mut_ptr() as *mut c_void;
        }
        let mut in_desc = SecBufferDesc { ul_version: 0, c_buffers: 2, p_buffers: in_secs.as_mut_ptr() };
        let mut out_sec = empty_buffer(2);
        let mut out_desc = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut out_sec };
        let ctx: *mut SecHandle = ctx;
        let status = unsafe {
            (api.init)(
                cred,
                if *has_ctx { ctx } else { std::ptr::null() },
                target.as_ptr() as *const u8,
                TLS_REQUEST,
                0,
                0,
                if *has_ctx { &mut in_desc } else { std::ptr::null_mut() },
                0,
                ctx,
                &mut out_desc,
                &mut attrs,
                &mut ts,
            )
        };
        *has_ctx = true;
        if out_sec.cb_buffer > 0 && !out_sec.pv_buffer.is_null() {
            let bytes =
                unsafe { std::slice::from_raw_parts(out_sec.pv_buffer as *const u8, out_sec.cb_buffer as usize) };
            let sent_ok = send_all(sock, bytes);
            unsafe { (api.free_buf)(out_sec.pv_buffer); }
            if !sent_ok {
                return Err(TLS_CUT);
            }
        }
        if status != SEC_E_INCOMPLETE_MESSAGE {
            // What follows the part that was used (SECBUFFER_EXTRA) stays.
            let rest = if in_secs[1].buffer_type == 5 { in_secs[1].cb_buffer as usize } else { 0 };
            in_buf.drain(..in_buf.len().saturating_sub(rest));
            if status != SEC_I_CONTINUE_NEEDED {
                return if status == 0 { Ok(()) } else { Err(status) };
            }
            if !in_buf.is_empty() {
                continue;
            }
        }
        let mut tmp = [0u8; 4096];
        let n = unsafe { recv_raw(sock, tmp.as_mut_ptr(), tmp.len() as c_int) };
        if n <= 0 {
            return Err(TLS_CUT);
        }
        in_buf.extend_from_slice(&tmp[..n as usize]);
    }
}

pub fn tls_connect(host: &str, port: u16) -> i64 {
    let Some(sock) = tcp_connect_any(host, port) else { return -1 };
    let Ok(sess) = TlsSession::open(sock, host, false) else {
        unsafe { closesocket(sock); }
        return -1;
    };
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
    let mut t = tls_table().lock().unwrap();
    let Some(sess) = t.get_mut(h as usize).and_then(|s| s.as_mut()) else { return -1 };
    if sess.send(data) { data.len() as i64 } else { -1 }
}

pub fn tls_recv(h: i64, max_bytes: usize) -> Vec<u8> {
    let mut t = tls_table().lock().unwrap();
    let Some(sess) = t.get_mut(h as usize).and_then(|s| s.as_mut()) else { return Vec::new() };
    let mut out = sess.recv_record().unwrap_or_default();
    out.truncate(max_bytes);
    out
}

pub fn tls_close(h: i64) {
    let mut t = tls_table().lock().unwrap();
    if let Some(sess) = t.get_mut(h as usize).and_then(|slot| slot.take()) {
        sess.close();
    }
}
