//! Windows networking (Winsock2) for the interpreter: the `net` builtin module.
//! TCP + UDP sockets plus the options advanced code needs (timeouts, blocking
//! mode, setsockopt, select-based poll, name resolution). The native backend
//! mirrors every function in lumen_rt.c (lumen_net_*) so both are identical.
//!
//! A socket is a Lumen int (the OS handle); -1 means error. Data is text
//! (UTF-8, same convention as os.read - use cffi for raw binary). recvfrom
//! returns a map {data, host, port}.

use crate::interp::Value;
#[cfg(windows)]
use std::rc::Rc;

fn ival(v: &Value) -> i64 {
    match v {
        Value::Int(n) => *n,
        Value::Bool(b) => *b as i64,
        Value::Float(x) => *x as i64,
        _ => 0,
    }
}
fn sval(v: &Value) -> String {
    match v {
        Value::Str(s) => s.to_string(),
        _ => String::new(),
    }
}
fn arg(a: &[Value], i: usize) -> &Value {
    a.get(i).unwrap_or(&Value::Nil)
}

#[cfg(windows)]
mod sys {
    use std::os::raw::{c_char, c_int, c_void};
    use std::sync::Once;

    pub type Socket = usize;
    pub const INVALID: Socket = usize::MAX;

    pub const AF_INET: c_int = 2;
    pub const SOCK_STREAM: c_int = 1;
    pub const SOCK_DGRAM: c_int = 2;
    pub const IPPROTO_TCP: c_int = 6;
    pub const IPPROTO_UDP: c_int = 17;
    pub const SOL_SOCKET: c_int = 0xffff;
    pub const SO_REUSEADDR: c_int = 0x0004;
    pub const SO_KEEPALIVE: c_int = 0x0008;
    pub const SO_BROADCAST: c_int = 0x0020;
    pub const SO_SNDBUF: c_int = 0x1001;
    pub const SO_RCVBUF: c_int = 0x1002;
    pub const SO_SNDTIMEO: c_int = 0x1005;
    pub const SO_RCVTIMEO: c_int = 0x1006;
    pub const TCP_NODELAY: c_int = 0x0001;
    pub const FIONBIO: i32 = -2147195266; // 0x8004667E
    pub const SOCKET_ERROR: c_int = -1;

    #[repr(C)]
    pub struct SockAddrIn {
        pub family: u16,
        pub port: u16, // network byte order
        pub addr: u32, // network byte order
        pub zero: [u8; 8],
    }

    #[repr(C)]
    pub struct AddrInfo {
        pub flags: c_int,
        pub family: c_int,
        pub socktype: c_int,
        pub protocol: c_int,
        pub addrlen: usize,
        pub canonname: *mut c_char,
        pub addr: *mut SockAddrIn,
        pub next: *mut AddrInfo,
    }

    #[repr(C)]
    pub struct TimeVal {
        pub sec: i32,
        pub usec: i32,
    }

    #[repr(C)]
    pub struct FdSet {
        pub count: u32,
        pub array: [Socket; 64],
    }

    #[link(name = "ws2_32")]
    extern "system" {
        pub fn WSAStartup(ver: u16, data: *mut c_void) -> c_int;
        pub fn WSAGetLastError() -> c_int;
        pub fn socket(af: c_int, ty: c_int, proto: c_int) -> Socket;
        pub fn bind(s: Socket, addr: *const SockAddrIn, len: c_int) -> c_int;
        pub fn listen(s: Socket, backlog: c_int) -> c_int;
        pub fn accept(s: Socket, addr: *mut SockAddrIn, len: *mut c_int) -> Socket;
        pub fn connect(s: Socket, addr: *const SockAddrIn, len: c_int) -> c_int;
        pub fn send(s: Socket, buf: *const c_char, len: c_int, flags: c_int) -> c_int;
        pub fn recv(s: Socket, buf: *mut c_char, len: c_int, flags: c_int) -> c_int;
        pub fn sendto(
            s: Socket,
            buf: *const c_char,
            len: c_int,
            flags: c_int,
            to: *const SockAddrIn,
            tolen: c_int,
        ) -> c_int;
        pub fn recvfrom(
            s: Socket,
            buf: *mut c_char,
            len: c_int,
            flags: c_int,
            from: *mut SockAddrIn,
            fromlen: *mut c_int,
        ) -> c_int;
        pub fn closesocket(s: Socket) -> c_int;
        pub fn shutdown(s: Socket, how: c_int) -> c_int;
        pub fn setsockopt(
            s: Socket,
            level: c_int,
            opt: c_int,
            val: *const c_char,
            len: c_int,
        ) -> c_int;
        pub fn getsockname(s: Socket, addr: *mut SockAddrIn, len: *mut c_int) -> c_int;
        pub fn ioctlsocket(s: Socket, cmd: i32, arg: *mut u32) -> c_int;
        pub fn select(
            nfds: c_int,
            rd: *mut FdSet,
            wr: *mut FdSet,
            ex: *mut FdSet,
            tv: *const TimeVal,
        ) -> c_int;
        pub fn getaddrinfo(
            node: *const c_char,
            svc: *const c_char,
            hints: *const AddrInfo,
            res: *mut *mut AddrInfo,
        ) -> c_int;
        pub fn freeaddrinfo(ai: *mut AddrInfo);
    }

    static INIT: Once = Once::new();
    pub fn startup() {
        INIT.call_once(|| unsafe {
            let mut data = [0u8; 512]; // WSADATA
            WSAStartup(0x0202, data.as_mut_ptr() as *mut c_void);
        });
    }

    pub fn htons(p: u16) -> u16 {
        p.to_be()
    }
    pub fn ntohs(p: u16) -> u16 {
        u16::from_be(p)
    }

    fn cstr(s: &str) -> std::ffi::CString {
        std::ffi::CString::new(s).unwrap_or_else(|_| std::ffi::CString::new("").unwrap())
    }

    // Resolve host (dotted IP or name) + port into a sockaddr_in. host "" =
    // INADDR_ANY (for bind). Returns None on failure.
    pub fn resolve_addr(host: &str, port: u16) -> Option<SockAddrIn> {
        let mut sa = SockAddrIn {
            family: AF_INET as u16,
            port: htons(port),
            addr: 0,
            zero: [0; 8],
        };
        if host.is_empty() {
            return Some(sa); // INADDR_ANY = 0
        }
        unsafe {
            let hints = AddrInfo {
                flags: 0,
                family: AF_INET,
                socktype: 0,
                protocol: 0,
                addrlen: 0,
                canonname: std::ptr::null_mut(),
                addr: std::ptr::null_mut(),
                next: std::ptr::null_mut(),
            };
            let node = cstr(host);
            let mut res: *mut AddrInfo = std::ptr::null_mut();
            if getaddrinfo(node.as_ptr(), std::ptr::null(), &hints, &mut res) != 0 || res.is_null()
            {
                return None;
            }
            let ai = &*res;
            if !ai.addr.is_null() {
                sa.addr = (*ai.addr).addr;
            }
            freeaddrinfo(res);
            Some(sa)
        }
    }

    // a.b.c.d from a network-order u32.
    pub fn ip_string(addr: u32) -> String {
        let o = addr.to_ne_bytes();
        format!("{}.{}.{}.{}", o[0], o[1], o[2], o[3])
    }

    pub fn last_error() -> i64 {
        unsafe { WSAGetLastError() as i64 }
    }
    pub use self::{
        accept as c_accept, bind as c_bind, closesocket as c_close, connect as c_connect,
        getsockname as c_getsockname, ioctlsocket as c_ioctl, listen as c_listen, recv as c_recv,
        recvfrom as c_recvfrom, select as c_select, send as c_send, sendto as c_sendto,
        setsockopt as c_setsockopt, shutdown as c_shutdown, socket as c_socket,
    };
}

#[cfg(windows)]
fn sv(s: String) -> Value {
    Value::Str(Rc::new(s))
}

// ---- public API: one fn per net.* builtin (all also exist in lumen_rt.c) ----

#[cfg(windows)]
pub fn listen(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    startup();
    let host = sval(arg(a, 0));
    let port = ival(arg(a, 1)) as u16;
    unsafe {
        let s = c_socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
        if s == INVALID {
            return Ok(Value::Int(-1));
        }
        let one: i32 = 1;
        c_setsockopt(
            s,
            SOL_SOCKET,
            SO_REUSEADDR,
            &one as *const i32 as *const _,
            4,
        );
        let Some(sa) = resolve_addr(&host, port) else {
            c_close(s);
            return Ok(Value::Int(-1));
        };
        if c_bind(s, &sa, 16) == SOCKET_ERROR || c_listen(s, 128) == SOCKET_ERROR {
            c_close(s);
            return Ok(Value::Int(-1));
        }
        Ok(Value::Int(s as i64))
    }
}

#[cfg(windows)]
pub fn accept(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    unsafe {
        let c = c_accept(s, std::ptr::null_mut(), std::ptr::null_mut());
        Ok(Value::Int(if c == INVALID { -1 } else { c as i64 }))
    }
}

#[cfg(windows)]
pub fn connect(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    startup();
    let host = sval(arg(a, 0));
    let port = ival(arg(a, 1)) as u16;
    unsafe {
        let s = c_socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
        if s == INVALID {
            return Ok(Value::Int(-1));
        }
        let Some(sa) = resolve_addr(&host, port) else {
            c_close(s);
            return Ok(Value::Int(-1));
        };
        if c_connect(s, &sa, 16) == SOCKET_ERROR {
            c_close(s);
            return Ok(Value::Int(-1));
        }
        Ok(Value::Int(s as i64))
    }
}

#[cfg(windows)]
pub fn udp(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    startup();
    let host = sval(arg(a, 0));
    let port = ival(arg(a, 1)) as u16;
    unsafe {
        let s = c_socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
        if s == INVALID {
            return Ok(Value::Int(-1));
        }
        let Some(sa) = resolve_addr(&host, port) else {
            c_close(s);
            return Ok(Value::Int(-1));
        };
        // bind only when a host or port was requested; "" + 0 = unbound client.
        if (!host.is_empty() || port != 0) && c_bind(s, &sa, 16) == SOCKET_ERROR {
            c_close(s);
            return Ok(Value::Int(-1));
        }
        Ok(Value::Int(s as i64))
    }
}

#[cfg(windows)]
pub fn send(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    let data = sval(arg(a, 1));
    unsafe {
        let n = c_send(s, data.as_ptr() as *const _, data.len() as i32, 0);
        Ok(Value::Int(n as i64))
    }
}

#[cfg(windows)]
pub fn recv(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    // Clamp like the compiled backends' net_recv_max: negative -> 0, huge ->
    // INT_MAX. Without the upper clamp `vec![0u8; max]` would attempt a
    // terabyte-scale allocation and abort the process (SEC-2).
    let max = ival(arg(a, 1)).clamp(0, i32::MAX as i64) as usize;
    let mut buf = vec![0u8; max];
    unsafe {
        let n = c_recv(s, buf.as_mut_ptr() as *mut _, max as i32, 0);
        if n < 0 {
            return Ok(Value::Nil);
        }
        Ok(sv(String::from_utf8_lossy(&buf[..n as usize]).into_owned()))
    }
}

#[cfg(windows)]
pub fn sendto(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    let data = sval(arg(a, 1));
    let host = sval(arg(a, 2));
    let port = ival(arg(a, 3)) as u16;
    unsafe {
        let Some(sa) = resolve_addr(&host, port) else {
            return Ok(Value::Int(-1));
        };
        let n = c_sendto(s, data.as_ptr() as *const _, data.len() as i32, 0, &sa, 16);
        Ok(Value::Int(n as i64))
    }
}

#[cfg(windows)]
pub fn recvfrom(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    // Same clamp as recv()/net_recv_max: negative -> 0, huge -> INT_MAX.
    // Without it, `vec![0u8; max]` and the `max as i32` cast could wrap.
    let max = ival(arg(a, 1)).clamp(0, i32::MAX as i64) as usize;
    let mut buf = vec![0u8; max];
    unsafe {
        let mut from: SockAddrIn = std::mem::zeroed();
        let mut flen: i32 = 16;
        let n = c_recvfrom(
            s,
            buf.as_mut_ptr() as *mut _,
            max as i32,
            0,
            &mut from,
            &mut flen,
        );
        if n < 0 {
            return Ok(Value::Nil);
        }
        let data = String::from_utf8_lossy(&buf[..n as usize]).into_owned();
        let e = vec![
            (sv("data".into()), sv(data)),
            (sv("host".into()), sv(ip_string(from.addr))),
            (sv("port".into()), Value::Int(ntohs(from.port) as i64)),
        ];
        Ok(Value::Map(crate::interp::lumen_map(e)))
    }
}

#[cfg(windows)]
pub fn close(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    unsafe {
        c_close(s);
    }
    Ok(Value::Nil)
}

#[cfg(windows)]
pub fn shutdown(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    let how = ival(arg(a, 1)) as i32;
    unsafe { Ok(Value::Int(c_shutdown(s, how) as i64)) }
}

#[cfg(windows)]
pub fn set_timeout(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    let ms = ival(arg(a, 1)) as i32;
    unsafe {
        let r1 = c_setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, &ms as *const i32 as *const _, 4);
        let r2 = c_setsockopt(s, SOL_SOCKET, SO_SNDTIMEO, &ms as *const i32 as *const _, 4);
        Ok(Value::Int(if r1 == 0 && r2 == 0 { 0 } else { -1 }))
    }
}

#[cfg(windows)]
pub fn set_blocking(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    let blocking = ival(arg(a, 1)) != 0;
    unsafe {
        let mut mode: u32 = if blocking { 0 } else { 1 };
        Ok(Value::Int(c_ioctl(s, FIONBIO, &mut mode) as i64))
    }
}

#[cfg(windows)]
pub fn set_opt(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    let name = sval(arg(a, 1));
    let val = ival(arg(a, 2)) as i32;
    let (level, opt) = match name.as_str() {
        "reuseaddr" => (SOL_SOCKET, SO_REUSEADDR),
        "keepalive" => (SOL_SOCKET, SO_KEEPALIVE),
        "broadcast" => (SOL_SOCKET, SO_BROADCAST),
        "sndbuf" => (SOL_SOCKET, SO_SNDBUF),
        "rcvbuf" => (SOL_SOCKET, SO_RCVBUF),
        "nodelay" => (IPPROTO_TCP, TCP_NODELAY),
        _ => return Ok(Value::Int(-1)),
    };
    unsafe {
        Ok(Value::Int(
            c_setsockopt(s, level, opt, &val as *const i32 as *const _, 4) as i64,
        ))
    }
}

#[cfg(windows)]
pub fn poll(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    let ms = ival(arg(a, 1));
    unsafe {
        let mk = || FdSet {
            count: 1,
            array: {
                let mut arr = [0usize; 64];
                arr[0] = s;
                arr
            },
        };
        let mut rd = mk();
        let mut wr = mk();
        let tv = TimeVal {
            sec: (ms / 1000) as i32,
            usec: ((ms % 1000) * 1000) as i32,
        };
        let tvp = if ms < 0 {
            std::ptr::null()
        } else {
            &tv as *const TimeVal
        };
        let r = c_select(0, &mut rd, &mut wr, std::ptr::null_mut(), tvp);
        if r < 0 {
            return Ok(Value::Int(-1));
        }
        let mut mask = 0i64;
        if (0..rd.count as usize).any(|i| rd.array[i] == s) {
            mask |= 1;
        }
        if (0..wr.count as usize).any(|i| wr.array[i] == s) {
            mask |= 2;
        }
        Ok(Value::Int(mask))
    }
}

#[cfg(windows)]
pub fn resolve(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    startup();
    let host = sval(arg(a, 0));
    match resolve_addr(&host, 0) {
        Some(sa) if sa.addr != 0 => Ok(sv(ip_string(sa.addr))),
        _ => Ok(Value::Nil),
    }
}

#[cfg(windows)]
pub fn local_port(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    unsafe {
        let mut sa: SockAddrIn = std::mem::zeroed();
        let mut len: i32 = 16;
        if c_getsockname(s, &mut sa, &mut len) == SOCKET_ERROR {
            return Ok(Value::Int(-1));
        }
        Ok(Value::Int(ntohs(sa.port) as i64))
    }
}

#[cfg(windows)]
pub fn errno(_a: &[Value]) -> Result<Value, String> {
    Ok(Value::Int(sys::last_error()))
}

#[cfg(target_os = "linux")]
mod linux {
    use super::{arg, ival, sval, Value};
    use std::cell::Cell;
    use std::collections::HashMap;
    use std::net::{TcpListener, TcpStream, ToSocketAddrs, UdpSocket};
    use std::os::fd::AsRawFd;
    use std::os::raw::{c_int, c_void};
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::time::{Duration, Instant};

    enum Socket {
        Listener(TcpListener),
        Stream(TcpStream),
        Udp(UdpSocket),
    }
    static NEXT: AtomicI64 = AtomicI64::new(1);
    static SOCKETS: OnceLock<Mutex<HashMap<i64, Socket>>> = OnceLock::new();
    thread_local! { static LAST_ERROR: Cell<i32> = const { Cell::new(0) }; }

    #[repr(C)]
    struct PollFd {
        fd: c_int,
        events: i16,
        revents: i16,
    }

    extern "C" {
        #[link_name = "poll"]
        fn c_poll(fds: *mut PollFd, nfds: usize, timeout: c_int) -> c_int;
        fn setsockopt(
            fd: c_int,
            level: c_int,
            name: c_int,
            value: *const c_void,
            len: u32,
        ) -> c_int;
    }

    fn sockets() -> &'static Mutex<HashMap<i64, Socket>> {
        SOCKETS.get_or_init(|| Mutex::new(HashMap::new()))
    }
    fn insert(s: Socket) -> i64 {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        sockets().lock().unwrap().insert(id, s);
        id
    }
    fn ret(n: i64) -> Result<Value, String> {
        Ok(Value::Int(n))
    }
    fn failed<T>(e: std::io::Error) -> Option<T> {
        LAST_ERROR.with(|last| last.set(e.raw_os_error().unwrap_or(-1)));
        None
    }
    fn addr(host: &str, port: i64) -> Option<std::net::SocketAddr> {
        match (host, port as u16).to_socket_addrs() {
            Ok(addrs) => preferred_addr(addrs),
            Err(e) => failed(e),
        }
    }
    fn preferred_addr(
        addrs: impl Iterator<Item = std::net::SocketAddr>,
    ) -> Option<std::net::SocketAddr> {
        let mut first = None;
        for address in addrs {
            if address.is_ipv4() {
                return Some(address);
            }
            first.get_or_insert(address);
        }
        first
    }
    fn bind_addr(host: &str, port: i64) -> String {
        if host.is_empty() {
            format!("0.0.0.0:{port}")
        } else if host.contains(':') && !host.starts_with('[') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        }
    }
    fn clone_socket(id: i64) -> Option<Socket> {
        let t = sockets().lock().unwrap();
        let cloned = match t.get(&id) {
            Some(Socket::Listener(s)) => s.try_clone().map(Socket::Listener),
            Some(Socket::Stream(s)) => s.try_clone().map(Socket::Stream),
            Some(Socket::Udp(s)) => s.try_clone().map(Socket::Udp),
            None => return None,
        };
        match cloned {
            Ok(s) => Some(s),
            Err(e) => failed(e),
        }
    }

    pub fn listen(a: &[Value]) -> Result<Value, String> {
        let host = sval(arg(a, 0));
        let port = ival(arg(a, 1));
        match TcpListener::bind(bind_addr(&host, port)) {
            Ok(s) => ret(insert(Socket::Listener(s))),
            Err(e) => {
                failed::<()>(e);
                ret(-1)
            }
        }
    }
    pub fn accept(a: &[Value]) -> Result<Value, String> {
        let id = ival(arg(a, 0));
        let listener = match clone_socket(id) {
            Some(Socket::Listener(s)) => s,
            _ => return ret(-1),
        };
        match listener.accept() {
            Ok((s, _)) => ret(insert(Socket::Stream(s))),
            Err(e) => {
                failed::<()>(e);
                ret(-1)
            }
        }
    }
    pub fn connect(a: &[Value]) -> Result<Value, String> {
        let host = sval(arg(a, 0));
        let port = ival(arg(a, 1));
        let s = match addr(&host, port) {
            Some(a) => TcpStream::connect(a),
            None => return ret(-1),
        };
        match s {
            Ok(s) => ret(insert(Socket::Stream(s))),
            Err(e) => {
                failed::<()>(e);
                ret(-1)
            }
        }
    }
    pub fn udp(a: &[Value]) -> Result<Value, String> {
        let host = sval(arg(a, 0));
        let port = ival(arg(a, 1));
        let bind = if host.is_empty() && port == 0 {
            "0.0.0.0:0".to_string()
        } else {
            bind_addr(&host, port)
        };
        match UdpSocket::bind(bind) {
            Ok(s) => ret(insert(Socket::Udp(s))),
            Err(e) => {
                failed::<()>(e);
                ret(-1)
            }
        }
    }
    pub fn send(a: &[Value]) -> Result<Value, String> {
        let id = ival(arg(a, 0));
        let data = sval(arg(a, 1));
        let n = match clone_socket(id) {
            Some(Socket::Stream(mut s)) => std::io::Write::write(&mut s, data.as_bytes()),
            Some(Socket::Udp(s)) => s.send(data.as_bytes()),
            _ => return ret(-1),
        };
        match n {
            Ok(n) => ret(n as i64),
            Err(e) => {
                failed::<()>(e);
                ret(-1)
            }
        }
    }
    pub fn recv(a: &[Value]) -> Result<Value, String> {
        let id = ival(arg(a, 0));
        let max = ival(arg(a, 1)).clamp(0, 16 * 1024 * 1024) as usize;
        let mut buf = vec![0; max];
        let n = match clone_socket(id) {
            Some(Socket::Stream(mut s)) => std::io::Read::read(&mut s, &mut buf),
            Some(Socket::Udp(s)) => s.recv(&mut buf),
            _ => return Ok(Value::Nil),
        };
        match n {
            Ok(n) => Ok(Value::Str(std::rc::Rc::new(
                String::from_utf8_lossy(&buf[..n]).into_owned(),
            ))),
            Err(e) => {
                failed::<()>(e);
                Ok(Value::Nil)
            }
        }
    }
    pub fn sendto(a: &[Value]) -> Result<Value, String> {
        let id = ival(arg(a, 0));
        let data = sval(arg(a, 1));
        let host = sval(arg(a, 2));
        let port = ival(arg(a, 3));
        let to = match addr(&host, port) {
            Some(a) => a,
            None => return ret(-1),
        };
        let s = match clone_socket(id) {
            Some(Socket::Udp(s)) => s,
            _ => return ret(-1),
        };
        match s.send_to(data.as_bytes(), to) {
            Ok(n) => ret(n as i64),
            Err(e) => {
                failed::<()>(e);
                ret(-1)
            }
        }
    }
    pub fn recvfrom(a: &[Value]) -> Result<Value, String> {
        let id = ival(arg(a, 0));
        let max = ival(arg(a, 1)).clamp(0, 16 * 1024 * 1024) as usize;
        let s = match clone_socket(id) {
            Some(Socket::Udp(s)) => s,
            _ => return Ok(Value::Nil),
        };
        let mut b = vec![0; max];
        let (n, from) = match s.recv_from(&mut b) {
            Ok(v) => v,
            Err(e) => {
                failed::<()>(e);
                return Ok(Value::Nil);
            }
        };
        let mut m = crate::interp::LumenMap::default();
        m.set(
            Value::Str(std::rc::Rc::new("data".into())),
            Value::Str(std::rc::Rc::new(
                String::from_utf8_lossy(&b[..n]).into_owned(),
            )),
        );
        m.set(
            Value::Str(std::rc::Rc::new("host".into())),
            Value::Str(std::rc::Rc::new(from.ip().to_string())),
        );
        m.set(
            Value::Str(std::rc::Rc::new("port".into())),
            Value::Int(from.port() as i64),
        );
        Ok(Value::Map(std::rc::Rc::new(std::cell::RefCell::new(m))))
    }
    pub fn close(a: &[Value]) -> Result<Value, String> {
        sockets().lock().unwrap().remove(&ival(arg(a, 0)));
        Ok(Value::Nil)
    }
    pub fn shutdown(a: &[Value]) -> Result<Value, String> {
        let id = ival(arg(a, 0));
        let how = match ival(arg(a, 1)) {
            0 => std::net::Shutdown::Read,
            1 => std::net::Shutdown::Write,
            _ => std::net::Shutdown::Both,
        };
        let t = sockets().lock().unwrap();
        match t.get(&id) {
            Some(Socket::Stream(s)) => match s.shutdown(how) {
                Ok(()) => ret(0),
                Err(e) => {
                    failed::<()>(e);
                    ret(-1)
                }
            },
            _ => ret(-1),
        }
    }
    pub fn set_timeout(a: &[Value]) -> Result<Value, String> {
        let id = ival(arg(a, 0));
        let ms = ival(arg(a, 1));
        let d = (ms > 0).then(|| Duration::from_millis(ms as u64));
        let t = sockets().lock().unwrap();
        let result = match t.get(&id) {
            Some(Socket::Stream(s)) => s.set_read_timeout(d).and_then(|_| s.set_write_timeout(d)),
            Some(Socket::Udp(s)) => s.set_read_timeout(d).and_then(|_| s.set_write_timeout(d)),
            _ => return ret(-1),
        };
        match result {
            Ok(()) => ret(0),
            Err(e) => {
                failed::<()>(e);
                ret(-1)
            }
        }
    }
    pub fn set_blocking(a: &[Value]) -> Result<Value, String> {
        let id = ival(arg(a, 0));
        let blocking = ival(arg(a, 1)) != 0;
        let t = sockets().lock().unwrap();
        let result = match t.get(&id) {
            Some(Socket::Listener(s)) => s.set_nonblocking(!blocking),
            Some(Socket::Stream(s)) => s.set_nonblocking(!blocking),
            Some(Socket::Udp(s)) => s.set_nonblocking(!blocking),
            None => return ret(-1),
        };
        match result {
            Ok(()) => ret(0),
            Err(e) => {
                failed::<()>(e);
                ret(-1)
            }
        }
    }
    pub fn set_opt(a: &[Value]) -> Result<Value, String> {
        let id = ival(arg(a, 0));
        let name = sval(arg(a, 1));
        let value = ival(arg(a, 2)) as c_int;
        let (fd, level, option) = {
            let t = sockets().lock().unwrap();
            let fd = match t.get(&id) {
                Some(Socket::Listener(s)) => s.as_raw_fd(),
                Some(Socket::Stream(s)) => s.as_raw_fd(),
                Some(Socket::Udp(s)) => s.as_raw_fd(),
                None => return ret(-1),
            };
            let pair = match name.as_str() {
                "reuseaddr" => (1, 2),
                "keepalive" => (1, 9),
                "broadcast" => (1, 6),
                "sndbuf" => (1, 7),
                "rcvbuf" => (1, 8),
                "nodelay" => (6, 1),
                _ => return ret(-1),
            };
            (fd, pair.0, pair.1)
        };
        let rc = unsafe {
            setsockopt(
                fd,
                level,
                option,
                &value as *const c_int as *const c_void,
                std::mem::size_of_val(&value) as u32,
            )
        };
        if rc == 0 {
            ret(0)
        } else {
            LAST_ERROR
                .with(|e| e.set(std::io::Error::last_os_error().raw_os_error().unwrap_or(-1)));
            ret(-1)
        }
    }
    pub fn poll(a: &[Value]) -> Result<Value, String> {
        let id = ival(arg(a, 0));
        let ms = ival(arg(a, 1));
        let fd = {
            let t = sockets().lock().unwrap();
            match t.get(&id) {
                Some(Socket::Listener(s)) => s.as_raw_fd(),
                Some(Socket::Stream(s)) => s.as_raw_fd(),
                Some(Socket::Udp(s)) => s.as_raw_fd(),
                None => return ret(-1),
            }
        };
        // poll(2) accepts a signed 32-bit timeout. Use elapsed time and issue
        // repeated bounded waits for longer Lumen timeouts; this avoids both
        // overflowing Instant for i64::MAX and shortening long waits.
        let started = Instant::now();
        let mut first_attempt = true;
        loop {
            let timeout = if ms < 0 {
                -1
            } else {
                let elapsed = started.elapsed().as_millis();
                let total = ms as u128;
                if !first_attempt && elapsed >= total {
                    return ret(0);
                }
                total.saturating_sub(elapsed).min(c_int::MAX as u128) as c_int
            };
            let mut pfd = PollFd {
                fd,
                events: 0x001 | 0x004,
                revents: 0,
            };
            let rc = unsafe { c_poll(&mut pfd, 1, timeout) };
            first_attempt = false;
            if rc >= 0 {
                if rc == 0 {
                    if ms < 0 || started.elapsed().as_millis() < ms as u128 {
                        continue;
                    }
                    return ret(0);
                }
                let mut ready = 0;
                if pfd.revents & (0x001 | 0x008 | 0x010) != 0 {
                    ready |= 1;
                }
                if pfd.revents & 0x004 != 0 {
                    ready |= 2;
                }
                return ret(ready);
            }
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                if ms < 0 || started.elapsed().as_millis() < ms as u128 {
                    continue;
                }
                return ret(0);
            }
            LAST_ERROR.with(|last| last.set(e.raw_os_error().unwrap_or(-1)));
            return ret(-1);
        }
    }
    pub fn resolve(a: &[Value]) -> Result<Value, String> {
        let host = sval(arg(a, 0));
        match (host.as_str(), 0).to_socket_addrs() {
            Ok(addrs) => match preferred_addr(addrs) {
                Some(a) => Ok(Value::Str(std::rc::Rc::new(a.ip().to_string()))),
                None => Ok(Value::Nil),
            },
            Err(e) => {
                failed::<()>(e);
                Ok(Value::Nil)
            }
        }
    }
    pub fn local_port(a: &[Value]) -> Result<Value, String> {
        let id = ival(arg(a, 0));
        let t = sockets().lock().unwrap();
        let port = match t.get(&id) {
            Some(Socket::Listener(s)) => s.local_addr().map(|a| a.port()),
            Some(Socket::Stream(s)) => s.local_addr().map(|a| a.port()),
            Some(Socket::Udp(s)) => s.local_addr().map(|a| a.port()),
            None => return ret(-1),
        };
        match port {
            Ok(p) => ret(p as i64),
            Err(e) => {
                failed::<()>(e);
                ret(-1)
            }
        }
    }
    pub fn errno(_a: &[Value]) -> Result<Value, String> {
        LAST_ERROR.with(|last| ret(last.get() as i64))
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod stub {
    use super::Value;
    pub fn err() -> Result<Value, String> {
        Err("net: only supported on Windows".into())
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
macro_rules! stubs {
    ($($name:ident),*) => { $( pub fn $name(_a: &[Value]) -> Result<Value, String> { stub::err() } )* };
}
#[cfg(not(any(windows, target_os = "linux")))]
stubs!(
    listen,
    accept,
    connect,
    udp,
    send,
    recv,
    sendto,
    recvfrom,
    close,
    shutdown,
    set_timeout,
    set_blocking,
    set_opt,
    poll,
    resolve,
    local_port,
    errno
);

#[cfg(target_os = "linux")]
macro_rules! linux_exports {($($name:ident),*)=>{$(pub fn $name(a:&[Value])->Result<Value,String>{linux::$name(a)})*};}
#[cfg(target_os = "linux")]
linux_exports!(
    listen,
    accept,
    connect,
    udp,
    send,
    recv,
    sendto,
    recvfrom,
    close,
    shutdown,
    set_timeout,
    set_blocking,
    set_opt,
    poll,
    resolve,
    local_port,
    errno
);
