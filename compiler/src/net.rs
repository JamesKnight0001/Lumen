//! Cross-platform networking (Winsock2 on Windows, POSIX sockets on Unix) for
//! the interpreter: the `net` builtin module.
//! TCP + UDP sockets plus the options advanced code needs (timeouts, blocking
//! mode, setsockopt, select/poll-based poll, name resolution). The native
//! backend mirrors every function in lumen_rt.c (lumen_net_*) so both are identical.
//!
//! A socket is a Lumen int (the OS handle / fd); -1 means error. Data is text
//! (UTF-8, same convention as os.read - use cffi for raw binary). recvfrom
//! returns a map {data, host, port}.

use crate::interp::Value;

fn ival(v: &Value) -> i64 {
    match v {
        Value::Int(n) => *n,
        Value::Bool(b) => *b as i64,
        Value::Float(x) => *x as i64,
        _ => 0,
    }
}
fn arg(a: &[Value], i: usize) -> &Value {
    a.get(i).unwrap_or(&Value::Nil)
}

#[cfg(windows)]
pub(crate) mod sys {
    use std::os::raw::{c_char, c_int, c_void};
    use std::sync::Once;

    pub type Socket = usize;
    pub const INVALID: Socket = usize::MAX;
    /// Winsock's `SOMAXCONN`: the largest pending-connection queue the
    /// system allows, so a burst of new clients waits instead of being
    /// refused while the server is busy (Go also asks for the maximum).
    pub const BACKLOG: c_int = 0x7fff_ffff;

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

    /// `WSAPOLLFD`. `WSAPoll` has no socket-count limit, unlike `select`
    /// with its 64-entry `FdSet`.
    #[repr(C)]
    pub struct WsaPollFd {
        pub fd: Socket,
        pub events: i16,
        pub revents: i16,
    }
    pub const POLLRDNORM: i16 = 0x0100;
    pub const POLLERR: i16 = 0x0001;
    pub const POLLHUP: i16 = 0x0002;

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
        pub fn getsockopt(s: Socket, level: c_int, opt: c_int, val: *mut c_char, len: *mut c_int) -> c_int;
        pub fn getsockname(s: Socket, addr: *mut SockAddrIn, len: *mut c_int) -> c_int;
        pub fn getpeername(s: Socket, addr: *mut SockAddrIn, len: *mut c_int) -> c_int;
        pub fn ioctlsocket(s: Socket, cmd: i32, arg: *mut u32) -> c_int;
        pub fn WSAPoll(fds: *mut WsaPollFd, nfds: u32, timeout: c_int) -> c_int;
        pub fn select(
            nfds: c_int,
            rd: *mut FdSet,
            wr: *mut FdSet,
            ex: *mut FdSet,
            tv: *const TimeVal,
        ) -> c_int;
        fn GetAddrInfoW(
            node: *const u16,
            svc: *const u16,
            hints: *const AddrInfo,
            res: *mut *mut AddrInfo,
        ) -> c_int;
        #[link_name = "FreeAddrInfoW"]
        pub fn freeaddrinfo(ai: *mut AddrInfo);
    }

    /// The addresses of a name in UTF-8. `getaddrinfo` of Windows takes the code
    /// page of the computer, which loses `münchen.de`. The wide function has the
    /// same structures, except for the canonical name, which nobody asks for.
    ///
    /// # Safety
    /// The pointers are those of `getaddrinfo`.
    pub unsafe fn getaddrinfo(
        node: *const c_char,
        svc: *const c_char,
        hints: *const AddrInfo,
        res: *mut *mut AddrInfo,
    ) -> c_int {
        let wide = |text: *const c_char| -> Option<Vec<u16>> {
            let text = (!text.is_null()).then(|| std::ffi::CStr::from_ptr(text))?;
            Some(text.to_string_lossy().encode_utf16().chain([0]).collect())
        };
        let (node, svc) = (wide(node), wide(svc));
        let pointer = |text: &Option<Vec<u16>>| text.as_ref().map_or(std::ptr::null(), |t| t.as_ptr());
        GetAddrInfoW(pointer(&node), pointer(&svc), hints, res)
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

    pub type SockLen = c_int;

    pub fn last_error() -> i64 {
        unsafe { WSAGetLastError() as i64 }
    }
    /// The receive timeout in ms, 0 if there is none.
    pub unsafe fn recv_timeout_ms(s: Socket) -> u64 {
        let mut ms = 0i32;
        let mut len = 4;
        let r = getsockopt(s, SOL_SOCKET, SO_RCVTIMEO, &mut ms as *mut i32 as *mut _, &mut len);
        if r == 0 { ms.max(0) as u64 } else { 0 }
    }

    pub unsafe fn set_timeout_raw(s: Socket, ms: i32) -> c_int {
        let r1 = setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, &ms as *const i32 as *const _, 4);
        let r2 = setsockopt(s, SOL_SOCKET, SO_SNDTIMEO, &ms as *const i32 as *const _, 4);
        if r1 == 0 && r2 == 0 { 0 } else { -1 }
    }
    pub unsafe fn set_blocking_raw(s: Socket, blocking: bool) -> c_int {
        let mut mode: u32 = if blocking { 0 } else { 1 };
        ioctlsocket(s, FIONBIO, &mut mode)
    }
    pub unsafe fn poll_one(s: Socket, ms: i64) -> i64 {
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
        let tvp = if ms < 0 { std::ptr::null() } else { &tv as *const TimeVal };
        let r = select(0, &mut rd, &mut wr, std::ptr::null_mut(), tvp);
        if r < 0 {
            return -1;
        }
        let mut mask = 0i64;
        if (0..rd.count as usize).any(|i| rd.array[i] == s) {
            mask |= 1;
        }
        if (0..wr.count as usize).any(|i| wr.array[i] == s) {
            mask |= 2;
        }
        mask
    }
    pub unsafe fn sock_send(s: Socket, buf: *const u8, len: usize) -> isize {
        send(s, buf as *const c_char, len.min(i32::MAX as usize) as c_int, 0) as isize
    }
    pub unsafe fn sock_recv(s: Socket, buf: *mut u8, len: usize) -> isize {
        recv(s, buf as *mut c_char, len.min(i32::MAX as usize) as c_int, 0) as isize
    }
    pub unsafe fn sock_sendto(
        s: Socket,
        buf: *const u8,
        len: usize,
        to: *const SockAddrIn,
    ) -> isize {
        sendto(s, buf as *const c_char, len.min(i32::MAX as usize) as c_int, 0, to, 16) as isize
    }
    pub unsafe fn sock_recvfrom(
        s: Socket,
        buf: *mut u8,
        len: usize,
        from: *mut SockAddrIn,
        flen: *mut SockLen,
    ) -> isize {
        recvfrom(s, buf as *mut c_char, len.min(i32::MAX as usize) as c_int, 0, from, flen) as isize
    }
    pub unsafe fn c_bind(s: Socket, addr: *const u8, len: SockLen) -> c_int {
        bind(s, addr as *const SockAddrIn, len)
    }
    pub unsafe fn c_connect(s: Socket, addr: *const u8, len: SockLen) -> c_int {
        connect(s, addr as *const SockAddrIn, len)
    }
    pub use self::{
        accept as c_accept, closesocket as c_close, getpeername as c_getpeername, getsockname as c_getsockname,
        listen as c_listen, setsockopt as c_setsockopt, shutdown as c_shutdown,
        socket as c_socket,
    };
}

#[cfg(unix)]
pub(crate) mod sys {
    use std::os::raw::{c_char, c_int, c_long, c_void};

    pub type Socket = c_int;
    pub type SockLen = u32;
    pub const INVALID: Socket = -1;
    /// The largest pending-connection queue; the kernel caps it at its own
    /// limit (`net.core.somaxconn` on Linux). Was 128.
    pub const BACKLOG: c_int = 4096;
    pub const SOCKET_ERROR: c_int = -1;

    pub const AF_UNIX: c_int = 1;
    pub const AF_INET: c_int = 2;
    #[cfg(target_os = "linux")]
    pub const AF_INET6: c_int = 10;
    #[cfg(not(target_os = "linux"))]
    pub const AF_INET6: c_int = 30;
    pub const SOCK_STREAM: c_int = 1;
    pub const SOCK_DGRAM: c_int = 2;
    pub const IPPROTO_TCP: c_int = 6;
    pub const IPPROTO_UDP: c_int = 17;

    #[cfg(target_os = "linux")]
    pub const SOL_SOCKET: c_int = 1;
    #[cfg(target_os = "linux")]
    pub const SO_REUSEADDR: c_int = 2;
    #[cfg(target_os = "linux")]
    pub const SO_BROADCAST: c_int = 6;
    #[cfg(target_os = "linux")]
    pub const SO_SNDBUF: c_int = 7;
    #[cfg(target_os = "linux")]
    pub const SO_RCVBUF: c_int = 8;
    #[cfg(target_os = "linux")]
    pub const SO_KEEPALIVE: c_int = 9;
    #[cfg(target_os = "linux")]
    pub const SO_RCVTIMEO: c_int = 20;
    #[cfg(target_os = "linux")]
    pub const SO_SNDTIMEO: c_int = 21;
    #[cfg(not(target_os = "linux"))]
    pub const SOL_SOCKET: c_int = 0xffff;
    #[cfg(not(target_os = "linux"))]
    pub const SO_REUSEADDR: c_int = 0x0004;
    #[cfg(not(target_os = "linux"))]
    pub const SO_KEEPALIVE: c_int = 0x0008;
    #[cfg(not(target_os = "linux"))]
    pub const SO_BROADCAST: c_int = 0x0020;
    #[cfg(not(target_os = "linux"))]
    pub const SO_SNDBUF: c_int = 0x1001;
    #[cfg(not(target_os = "linux"))]
    pub const SO_RCVBUF: c_int = 0x1002;
    #[cfg(not(target_os = "linux"))]
    pub const SO_SNDTIMEO: c_int = 0x1005;
    #[cfg(not(target_os = "linux"))]
    pub const SO_RCVTIMEO: c_int = 0x1006;

    pub const TCP_NODELAY: c_int = 1;
    #[cfg(target_os = "linux")]
    pub const MSG_NOSIGNAL: c_int = 0x4000;
    #[cfg(not(target_os = "linux"))]
    pub const MSG_NOSIGNAL: c_int = 0;

    const F_GETFL: c_int = 3;
    const F_SETFL: c_int = 4;
    #[cfg(target_os = "linux")]
    const O_NONBLOCK: c_int = 0x800;
    #[cfg(not(target_os = "linux"))]
    const O_NONBLOCK: c_int = 0x0004;

    pub const POLLIN: i16 = 0x0001;
    pub const POLLOUT: i16 = 0x0004;
    pub const POLLERR: i16 = 0x0008;
    pub const POLLHUP: i16 = 0x0010;
    pub const POLLNVAL: i16 = 0x0020;

    #[repr(C)]
    pub struct SockAddrIn {
        #[cfg(not(target_os = "linux"))]
        pub len_family: u16,
        #[cfg(target_os = "linux")]
        pub family: u16,
        pub port: u16, // network byte order
        pub addr: u32, // network byte order
        pub zero: [u8; 8],
    }

    #[cfg(target_os = "linux")]
    #[repr(C)]
    pub struct AddrInfo {
        pub flags: c_int,
        pub family: c_int,
        pub socktype: c_int,
        pub protocol: c_int,
        pub addrlen: SockLen,
        pub addr: *mut SockAddrIn,
        pub canonname: *mut c_char,
        pub next: *mut AddrInfo,
    }

    #[cfg(not(target_os = "linux"))]
    #[repr(C)]
    pub struct AddrInfo {
        pub flags: c_int,
        pub family: c_int,
        pub socktype: c_int,
        pub protocol: c_int,
        pub addrlen: SockLen,
        pub canonname: *mut c_char,
        pub addr: *mut SockAddrIn,
        pub next: *mut AddrInfo,
    }

    #[repr(C)]
    pub struct TimeVal {
        pub sec: c_long,
        pub usec: c_long,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct PollFd {
        pub fd: c_int,
        pub events: i16,
        pub revents: i16,
    }

    extern "C" {
        pub fn socket(af: c_int, ty: c_int, proto: c_int) -> c_int;
        pub fn bind(s: c_int, addr: *const c_void, len: SockLen) -> c_int;
        pub fn listen(s: c_int, backlog: c_int) -> c_int;
        pub fn accept(s: c_int, addr: *mut c_void, len: *mut SockLen) -> c_int;
        pub fn connect(s: c_int, addr: *const c_void, len: SockLen) -> c_int;
        pub fn send(s: c_int, buf: *const c_void, len: usize, flags: c_int) -> isize;
        pub fn recv(s: c_int, buf: *mut c_void, len: usize, flags: c_int) -> isize;
        pub fn sendto(
            s: c_int,
            buf: *const c_void,
            len: usize,
            flags: c_int,
            to: *const c_void,
            tolen: SockLen,
        ) -> isize;
        pub fn recvfrom(
            s: c_int,
            buf: *mut c_void,
            len: usize,
            flags: c_int,
            from: *mut c_void,
            fromlen: *mut SockLen,
        ) -> isize;
        pub fn close(s: c_int) -> c_int;
        pub fn shutdown(s: c_int, how: c_int) -> c_int;
        pub fn setsockopt(
            s: c_int,
            level: c_int,
            opt: c_int,
            val: *const c_void,
            len: SockLen,
        ) -> c_int;
        pub fn getsockopt(s: c_int, level: c_int, opt: c_int, val: *mut c_void, len: *mut SockLen) -> c_int;
        pub fn getsockname(s: c_int, addr: *mut c_void, len: *mut SockLen) -> c_int;
        pub fn getpeername(s: c_int, addr: *mut c_void, len: *mut SockLen) -> c_int;
        pub fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
        pub fn poll(fds: *mut PollFd, nfds: usize, timeout: c_int) -> c_int;
        pub fn getaddrinfo(
            node: *const c_char,
            svc: *const c_char,
            hints: *const AddrInfo,
            res: *mut *mut AddrInfo,
        ) -> c_int;
        pub fn freeaddrinfo(ai: *mut AddrInfo);
        #[cfg(target_os = "linux")]
        fn __errno_location() -> *mut c_int;
        #[cfg(not(target_os = "linux"))]
        fn __error() -> *mut c_int;
    }

    pub fn startup() {}
    pub fn htons(p: u16) -> u16 {
        p.to_be()
    }
    pub fn ntohs(p: u16) -> u16 {
        u16::from_be(p)
    }

    fn cstr(s: &str) -> std::ffi::CString {
        std::ffi::CString::new(s).unwrap_or_else(|_| std::ffi::CString::new("").unwrap())
    }

    pub fn resolve_addr(host: &str, port: u16) -> Option<SockAddrIn> {
        let mut sa = SockAddrIn {
            #[cfg(target_os = "linux")]
            family: AF_INET as u16,
            #[cfg(not(target_os = "linux"))]
            len_family: ((AF_INET as u16) << 8) | 16,
            port: htons(port),
            addr: 0,
            zero: [0; 8],
        };
        if host.is_empty() {
            return Some(sa);
        }
        unsafe {
            let hints = AddrInfo {
                flags: 0,
                family: AF_INET,
                socktype: 0,
                protocol: 0,
                addrlen: 0,
                #[cfg(target_os = "linux")]
                addr: std::ptr::null_mut(),
                canonname: std::ptr::null_mut(),
                #[cfg(not(target_os = "linux"))]
                addr: std::ptr::null_mut(),
                next: std::ptr::null_mut(),
            };
            let node = cstr(host);
            let mut res: *mut AddrInfo = std::ptr::null_mut();
            if getaddrinfo(node.as_ptr(), std::ptr::null(), &hints, &mut res) != 0 || res.is_null() {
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

    pub fn ip_string(addr: u32) -> String {
        let o = addr.to_ne_bytes();
        format!("{}.{}.{}.{}", o[0], o[1], o[2], o[3])
    }

    pub fn last_error() -> i64 {
        unsafe {
            #[cfg(target_os = "linux")]
            { *__errno_location() as i64 }
            #[cfg(not(target_os = "linux"))]
            { *__error() as i64 }
        }
    }

    /// The receive timeout in ms, 0 if there is none.
    pub unsafe fn recv_timeout_ms(s: Socket) -> u64 {
        let mut tv = TimeVal { sec: 0, usec: 0 };
        let mut len = std::mem::size_of::<TimeVal>() as SockLen;
        let r = getsockopt(s, SOL_SOCKET, SO_RCVTIMEO, &mut tv as *mut TimeVal as *mut c_void, &mut len);
        if r == 0 { tv.sec as u64 * 1000 + tv.usec as u64 / 1000 } else { 0 }
    }

    pub unsafe fn set_timeout_raw(s: Socket, ms: i32) -> c_int {
        let tv = if ms > 0 {
            TimeVal {
                sec: (ms / 1000) as c_long,
                usec: ((ms % 1000) * 1000) as c_long,
            }
        } else {
            TimeVal { sec: 0, usec: 0 }
        };
        let sz = std::mem::size_of::<TimeVal>() as SockLen;
        let r1 = setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, &tv as *const TimeVal as *const c_void, sz);
        let r2 = setsockopt(s, SOL_SOCKET, SO_SNDTIMEO, &tv as *const TimeVal as *const c_void, sz);
        if r1 == 0 && r2 == 0 { 0 } else { -1 }
    }

    pub unsafe fn set_blocking_raw(s: Socket, blocking: bool) -> c_int {
        let flags = fcntl(s, F_GETFL, 0);
        if flags < 0 {
            return -1;
        }
        let next = if blocking {
            flags & !O_NONBLOCK
        } else {
            flags | O_NONBLOCK
        };
        if fcntl(s, F_SETFL, next) < 0 { -1 } else { 0 }
    }

    pub unsafe fn poll_one(s: Socket, ms: i64) -> i64 {
        if s < 0 {
            return -1; // poll() would wait without a socket
        }
        let mut pfd = PollFd {
            fd: s,
            events: POLLIN | POLLOUT,
            revents: 0,
        };
        let tmo = if ms < 0 { -1 } else { ms.min(i32::MAX as i64) as c_int };
        let r = poll(&mut pfd, 1, tmo);
        if r < 0 || pfd.revents & POLLNVAL != 0 {
            return -1;
        }
        let mut mask = 0i64;
        if (pfd.revents & (POLLIN | POLLERR | POLLHUP)) != 0 {
            mask |= 1;
        }
        if (pfd.revents & POLLOUT) != 0 {
            mask |= 2;
        }
        mask
    }

    pub unsafe fn sock_send(s: Socket, buf: *const u8, len: usize) -> isize {
        send(s, buf as *const c_void, len, MSG_NOSIGNAL)
    }
    pub unsafe fn sock_recv(s: Socket, buf: *mut u8, len: usize) -> isize {
        recv(s, buf as *mut c_void, len, 0)
    }
    pub unsafe fn sock_sendto(
        s: Socket,
        buf: *const u8,
        len: usize,
        to: *const SockAddrIn,
    ) -> isize {
        sendto(
            s,
            buf as *const c_void,
            len,
            MSG_NOSIGNAL,
            to as *const c_void,
            std::mem::size_of::<SockAddrIn>() as SockLen,
        )
    }
    pub unsafe fn sock_recvfrom(
        s: Socket,
        buf: *mut u8,
        len: usize,
        from: *mut SockAddrIn,
        flen: *mut SockLen,
    ) -> isize {
        recvfrom(s, buf as *mut c_void, len, 0, from as *mut c_void, flen)
    }
    pub unsafe fn c_bind(s: Socket, addr: *const u8, len: SockLen) -> c_int {
        bind(s, addr as *const c_void, len)
    }
    pub unsafe fn c_accept(s: Socket, addr: *mut SockAddrIn, len: *mut SockLen) -> Socket {
        accept(s, addr as *mut c_void, len)
    }
    pub unsafe fn c_connect(s: Socket, addr: *const u8, len: SockLen) -> c_int {
        connect(s, addr as *const c_void, len)
    }
    pub unsafe fn c_getsockname(s: Socket, addr: *mut SockAddrIn, len: *mut SockLen) -> c_int {
        getsockname(s, addr as *mut c_void, len)
    }
    pub unsafe fn c_getpeername(s: Socket, addr: *mut SockAddrIn, len: *mut SockLen) -> c_int {
        getpeername(s, addr as *mut c_void, len)
    }
    pub unsafe fn c_setsockopt(
        s: Socket,
        level: c_int,
        opt: c_int,
        val: *const c_char,
        len: c_int,
    ) -> c_int {
        setsockopt(s, level, opt, val as *const c_void, len as SockLen)
    }
    pub use self::{
        close as c_close, listen as c_listen, shutdown as c_shutdown, socket as c_socket,
    };
}

#[cfg(any(windows, unix))]
fn sv(s: impl Into<crate::lstr::LStr>) -> Value {
    Value::text(s)
}

// ---- public API: one fn per net.* builtin (all also exist in lumen_rt.c) ----

#[cfg(any(windows, unix))]
pub fn listen(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    startup();
    let host = crate::builtins::str_arg(a, 0)?;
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
        if c_bind(
            s,
            &sa as *const SockAddrIn as *const u8,
            std::mem::size_of::<SockAddrIn>() as SockLen,
        ) == SOCKET_ERROR
            || c_listen(s, sys::BACKLOG) == SOCKET_ERROR
        {
            c_close(s);
            return Ok(Value::Int(-1));
        }
        Ok(Value::Int(s as i64))
    }
}

#[cfg(any(windows, unix))]
pub fn accept(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    unsafe {
        let c = c_accept(s, std::ptr::null_mut(), std::ptr::null_mut());
        Ok(Value::Int(if c == INVALID { -1 } else { c as i64 }))
    }
}

#[cfg(any(windows, unix))]
pub fn connect(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    startup();
    let host = crate::builtins::str_arg(a, 0)?;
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
        if c_connect(
            s,
            &sa as *const SockAddrIn as *const u8,
            std::mem::size_of::<SockAddrIn>() as SockLen,
        ) == SOCKET_ERROR
        {
            c_close(s);
            return Ok(Value::Int(-1));
        }
        Ok(Value::Int(s as i64))
    }
}

#[cfg(any(windows, unix))]
pub fn udp(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    startup();
    let host = crate::builtins::str_arg(a, 0)?;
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
        if (!host.is_empty() || port != 0)
            && c_bind(
                s,
                &sa as *const SockAddrIn as *const u8,
                std::mem::size_of::<SockAddrIn>() as SockLen,
            ) == SOCKET_ERROR
        {
            c_close(s);
            return Ok(Value::Int(-1));
        }
        Ok(Value::Int(s as i64))
    }
}

#[cfg(any(windows, unix))]
pub fn send(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    let data = crate::builtins::data_arg(a, 1)?;
    unsafe {
        let n = sock_send(s, data.as_ptr(), data.len());
        Ok(Value::Int(n as i64))
    }
}

/// The receive timeout of `sock` in ms (`net.set_timeout`), 0 if there is none.
pub fn recv_timeout_ms(sock: i64) -> u64 {
    unsafe { sys::recv_timeout_ms(sock as sys::Socket) }
}

#[cfg(any(windows, unix))]
pub fn recv(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    // Clamp like the compiled backends' net_recv_max: negative -> 0, huge ->
    // INT_MAX. Without the upper clamp `vec![0u8; max]` would attempt a
    // terabyte-scale allocation and abort the process (SEC-2).
    let max = ival(arg(a, 1)).clamp(0, i32::MAX as i64) as usize;
    let mut buf = vec![0u8; max];
    unsafe {
        let n = sock_recv(s, buf.as_mut_ptr(), max);
        if n < 0 {
            return Ok(Value::Nil);
        }
        Ok(sv(&buf[..n as usize]))
    }
}

#[cfg(any(windows, unix))]
pub fn sendto(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    let data = crate::builtins::data_arg(a, 1)?;
    let host = crate::builtins::str_arg(a, 2)?;
    let port = ival(arg(a, 3)) as u16;
    unsafe {
        let Some(sa) = resolve_addr(&host, port) else {
            return Ok(Value::Int(-1));
        };
        let n = sock_sendto(s, data.as_ptr(), data.len(), &sa);
        Ok(Value::Int(n as i64))
    }
}

#[cfg(any(windows, unix))]
pub fn recvfrom(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    // Same clamp as recv()/net_recv_max: negative -> 0, huge -> INT_MAX.
    // Without it, `vec![0u8; max]` and the `max as i32` cast could wrap.
    let max = ival(arg(a, 1)).clamp(0, i32::MAX as i64) as usize;
    let mut buf = vec![0u8; max];
    unsafe {
        let mut from: SockAddrIn = std::mem::zeroed();
        let mut flen: SockLen = std::mem::size_of::<SockAddrIn>() as SockLen;
        let n = sock_recvfrom(s, buf.as_mut_ptr(), max, &mut from, &mut flen);
        if n < 0 {
            return Ok(Value::Nil);
        }
        let e = vec![
            (sv("data"), sv(&buf[..n as usize])),
            (sv("host"), sv(ip_string(from.addr))),
            (sv("port"), Value::Int(ntohs(from.port) as i64)),
        ];
        Ok(Value::Map(crate::interp::lumen_map(e)))
    }
}

#[cfg(any(windows, unix))]
pub fn close(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    unsafe {
        c_close(s);
    }
    Ok(Value::Nil)
}

#[cfg(any(windows, unix))]
pub fn shutdown(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    let how = ival(arg(a, 1)) as i32;
    unsafe { Ok(Value::Int(c_shutdown(s, how) as i64)) }
}

#[cfg(any(windows, unix))]
pub fn set_timeout(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    let ms = ival(arg(a, 1)).clamp(0, i32::MAX as i64) as i32;
    unsafe { Ok(Value::Int(set_timeout_raw(s, ms) as i64)) }
}

#[cfg(any(windows, unix))]
pub fn set_blocking(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    let blocking = ival(arg(a, 1)) != 0;
    unsafe { Ok(Value::Int(set_blocking_raw(s, blocking) as i64)) }
}

#[cfg(any(windows, unix))]
pub fn set_opt(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    let name = crate::builtins::str_arg(a, 1)?;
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
        Ok(Value::Int(c_setsockopt(
            s,
            level,
            opt,
            &val as *const i32 as *const _,
            4,
        ) as i64))
    }
}

#[cfg(any(windows, unix))]
pub fn poll(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    let ms = ival(arg(a, 1));
    unsafe { Ok(Value::Int(poll_one(s, ms))) }
}

#[cfg(any(windows, unix))]
pub fn resolve(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    startup();
    let host = crate::builtins::str_arg(a, 0)?;
    match resolve_addr(&host, 0) {
        Some(sa) if sa.addr != 0 => Ok(sv(ip_string(sa.addr))),
        _ => Ok(Value::Nil),
    }
}

#[cfg(any(windows, unix))]
pub fn local_port(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let s = ival(arg(a, 0)) as Socket;
    unsafe {
        let mut buf = [0u8; 128];
        let mut len: SockLen = 128;
        if c_getsockname(s, buf.as_mut_ptr() as *mut SockAddrIn, &mut len) == SOCKET_ERROR
            || len < 4
        {
            return Ok(Value::Int(-1));
        }
        let port_be = u16::from_ne_bytes([buf[2], buf[3]]);
        Ok(Value::Int(u16::from_be(port_be) as i64))
    }
}

/// `{"host": .., "port": ..}` of the other side, or nil without one.
#[cfg(any(windows, unix))]
pub fn peer_addr(a: &[Value]) -> Result<Value, String> {
    use sys::*;
    let mut buf = [0u8; 128];
    let mut len: SockLen = 128;
    let failed = unsafe {
        c_getpeername(ival(arg(a, 0)) as Socket, buf.as_mut_ptr() as *mut SockAddrIn, &mut len) == SOCKET_ERROR
    };
    // macOS has a byte for the length in front of the family.
    let family = if cfg!(target_os = "macos") { buf[1].into() } else { u16::from_ne_bytes([buf[0], buf[1]]) };
    let host = match family {
        _ if failed => return Ok(Value::Nil),
        2 => std::net::Ipv4Addr::new(buf[4], buf[5], buf[6], buf[7]).to_string(),
        10 | 23 | 30 => {
            let mut ip = [0u8; 16];
            ip.copy_from_slice(&buf[8..24]);
            std::net::Ipv6Addr::from(ip).to_string()
        }
        _ => return Ok(Value::Nil),
    };
    let port = u16::from_be_bytes([buf[2], buf[3]]);
    Ok(Value::Map(crate::interp::lumen_map(vec![(sv("host"), sv(host)), (sv("port"), Value::Int(port.into()))])))
}

#[cfg(any(windows, unix))]
pub fn errno(_a: &[Value]) -> Result<Value, String> {
    Ok(Value::Int(sys::last_error()))
}

#[cfg(not(any(windows, unix)))]
mod stub {
    use super::Value;
    pub fn err() -> Result<Value, String> {
        Err("net: not supported on this platform".into())
    }
}

#[cfg(not(any(windows, unix)))]
macro_rules! stubs {
    ($($name:ident),*) => { $( pub fn $name(_a: &[Value]) -> Result<Value, String> { stub::err() } )* };
}
#[cfg(not(any(windows, unix)))]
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
    peer_addr,
    errno
);
