//! Internal WinHTTP client used by the package manager (`lumen install`,
//! `lumen update`) AND the language-level `http` stdlib module.

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: i64,
    pub body: String,
    pub headers: Vec<(String, String)>,
}

pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex_val(b[i + 1]), hex_val(b[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        } else if b[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn request(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Result<HttpResponse, String> {
    request_with_timeout(method, url, headers, body, None)
}

pub fn request_with_timeout(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: &[u8],
    timeout_ms: Option<u32>,
) -> Result<HttpResponse, String> {
    #[cfg(windows)]
    {
        let (status, raw, resp_headers) = win::request_raw(
            method,
            url,
            headers,
            body,
            usize::MAX,
            timeout_ms.unwrap_or(30_000),
        )?;
        Ok(HttpResponse {
            status,
            body: String::from_utf8_lossy(&raw).into_owned(),
            headers: resp_headers,
        })
    }
    #[cfg(unix)]
    {
        let (status, raw, resp_headers) = unix::request_raw(
            method,
            url,
            headers,
            body,
            usize::MAX,
            timeout_ms.unwrap_or(30_000),
        )?;
        Ok(HttpResponse {
            status,
            body: String::from_utf8_lossy(&raw).into_owned(),
            headers: resp_headers,
        })
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (method, url, headers, body, timeout_ms);
        Err("http.request is only supported on Windows and Unix".into())
    }
}

#[cfg(windows)]
mod win {
    use std::os::raw::c_void;

    type H = *mut c_void;

    #[link(name = "winhttp")]
    extern "system" {
        fn WinHttpOpen(
            agent: *const u16,
            atype: u32,
            proxy: *const u16,
            byp: *const u16,
            fl: u32,
        ) -> H;
        fn WinHttpConnect(ses: H, host: *const u16, port: u16, res: u32) -> H;
        fn WinHttpOpenRequest(
            con: H,
            verb: *const u16,
            path: *const u16,
            ver: *const u16,
            refr: *const u16,
            acc: *const *const u16,
            fl: u32,
        ) -> H;
        fn WinHttpSendRequest(
            req: H,
            hdr: *const u16,
            hlen: u32,
            body: *const c_void,
            blen: u32,
            tot: u32,
            ctx: usize,
        ) -> i32;
        fn WinHttpReceiveResponse(req: H, res: *mut c_void) -> i32;
        fn WinHttpQueryHeaders(
            req: H,
            info: u32,
            name: *const u16,
            buf: *mut c_void,
            blen: *mut u32,
            idx: *mut u32,
        ) -> i32;
        fn WinHttpQueryDataAvailable(req: H, av: *mut u32) -> i32;
        fn WinHttpReadData(req: H, buf: *mut c_void, len: u32, got: *mut u32) -> i32;
        fn WinHttpCloseHandle(h: H) -> i32;
        fn WinHttpCrackUrl(url: *const u16, len: u32, fl: u32, uc: *mut UrlComp) -> i32;
        fn WinHttpSetOption(h: H, option: u32, buf: *const c_void, len: u32) -> i32;
    }

    // Matches Win32 URL_COMPONENTS (repr(C) handles padding).
    #[repr(C)]
    struct UrlComp {
        size: u32,
        scheme: *mut u16,
        scheme_len: u32,
        n_scheme: i32,
        host: *mut u16,
        host_len: u32,
        port: u16,
        user: *mut u16,
        user_len: u32,
        pass: *mut u16,
        pass_len: u32,
        path: *mut u16,
        path_len: u32,
        extra: *mut u16,
        extra_len: u32,
    }

    const AUTO_PROXY: u32 = 4; // WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY
    const FLAG_SECURE: u32 = 0x0080_0000;
    const SCHEME_HTTPS: i32 = 2; // INTERNET_SCHEME_HTTPS
    const Q_STATUS: u32 = 19 | 0x2000_0000; // STATUS_CODE | FLAG_NUMBER
    const Q_RAW_HEADERS_CRLF: u32 = 22;
    const OPTION_CONNECT_TIMEOUT: u32 = 2;
    const OPTION_SEND_TIMEOUT: u32 = 5;
    const OPTION_RECEIVE_TIMEOUT: u32 = 6;
    const OPTION_REDIRECT_POLICY: u32 = 88; // WINHTTP_OPTION_REDIRECT_POLICY
    const REDIRECT_DISALLOW_HTTPS_TO_HTTP: u32 = 1;
    const REQUEST_TIMEOUT_MS: u32 = 30_000;

    fn wide(s: &str) -> Vec<u16> {
        let mut v: Vec<u16> = s.encode_utf16().collect();
        v.push(0);
        v
    }

    // GET a URL; returns (status, body). Never panics - failures become errors.
    pub fn get(url: &str, max_bytes: usize) -> Result<(i64, Vec<u8>), String> {
        let (status, data, _) = request_raw("GET", url, &[], &[], max_bytes, REQUEST_TIMEOUT_MS)?;
        Ok((status, data))
    }

    pub type RawHttpResult = (i64, Vec<u8>, Vec<(String, String)>);

    pub fn request_raw(
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: &[u8],
        max_bytes: usize,
        timeout_ms: u32,
    ) -> Result<RawHttpResult, String> {
        unsafe {
            let wurl = wide(url);
            let mut host = [0u16; 256];
            let mut path = [0u16; 4096];
            let mut uc: UrlComp = std::mem::zeroed();
            uc.size = std::mem::size_of::<UrlComp>() as u32;
            uc.host = host.as_mut_ptr();
            uc.host_len = 255;
            uc.path = path.as_mut_ptr();
            uc.path_len = 4095;
            if WinHttpCrackUrl(wurl.as_ptr(), 0, 0, &mut uc) == 0 {
                return Err(format!("could not parse URL {url}"));
            }
            let agent = wide("lumen-pkg/1.0");
            let ses = WinHttpOpen(
                agent.as_ptr(),
                AUTO_PROXY,
                std::ptr::null(),
                std::ptr::null(),
                0,
            );
            if ses.is_null() {
                return Err(format!("could not open HTTP session for {url}"));
            }
            let con = WinHttpConnect(ses, host.as_ptr(), uc.port, 0);
            if con.is_null() {
                WinHttpCloseHandle(ses);
                return Err(format!("could not connect to {url}"));
            }
            let sec = if uc.n_scheme == SCHEME_HTTPS {
                FLAG_SECURE
            } else {
                0
            };
            let wverb = wide(method);
            let req = WinHttpOpenRequest(
                con,
                wverb.as_ptr(),
                path.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                sec,
            );
            if req.is_null() {
                WinHttpCloseHandle(con);
                WinHttpCloseHandle(ses);
                return Err(format!("could not create HTTP request for {url}"));
            }
            let tmo = if timeout_ms == 0 {
                REQUEST_TIMEOUT_MS
            } else {
                timeout_ms
            };
            for option in [
                OPTION_CONNECT_TIMEOUT,
                OPTION_SEND_TIMEOUT,
                OPTION_RECEIVE_TIMEOUT,
            ] {
                if WinHttpSetOption(
                    req,
                    option,
                    &tmo as *const u32 as *const c_void,
                    std::mem::size_of_val(&tmo) as u32,
                ) == 0
                {
                    WinHttpCloseHandle(req);
                    WinHttpCloseHandle(con);
                    WinHttpCloseHandle(ses);
                    return Err(format!("could not configure HTTP timeout for {url}"));
                }
            }
            let redirect_policy = REDIRECT_DISALLOW_HTTPS_TO_HTTP;
            if WinHttpSetOption(
                req,
                OPTION_REDIRECT_POLICY,
                &redirect_policy as *const u32 as *const c_void,
                std::mem::size_of_val(&redirect_policy) as u32,
            ) == 0
            {
                WinHttpCloseHandle(req);
                WinHttpCloseHandle(con);
                WinHttpCloseHandle(ses);
                return Err(format!("could not configure secure redirects for {url}"));
            }
            let mut hdr_str = String::new();
            for (k, v) in headers {
                hdr_str.push_str(k);
                hdr_str.push_str(": ");
                hdr_str.push_str(v);
                hdr_str.push_str("\r\n");
            }
            let whdr = wide(&hdr_str);
            let (hdr_ptr, hdr_len) = if hdr_str.is_empty() {
                (std::ptr::null(), 0u32)
            } else {
                (whdr.as_ptr(), (whdr.len() - 1) as u32)
            };
            let (body_ptr, body_len) = if body.is_empty() {
                (std::ptr::null(), 0u32)
            } else {
                (body.as_ptr() as *const c_void, body.len() as u32)
            };
            let mut ok =
                WinHttpSendRequest(req, hdr_ptr, hdr_len, body_ptr, body_len, body_len, 0) != 0;
            if ok {
                ok = WinHttpReceiveResponse(req, std::ptr::null_mut()) != 0;
            }
            let mut status: u32 = 0;
            let mut slen = 4u32;
            if ok
                && WinHttpQueryHeaders(
                    req,
                    Q_STATUS,
                    std::ptr::null(),
                    &mut status as *mut u32 as *mut c_void,
                    &mut slen,
                    std::ptr::null_mut(),
                ) == 0
            {
                WinHttpCloseHandle(req);
                WinHttpCloseHandle(con);
                WinHttpCloseHandle(ses);
                return Err(format!("could not read HTTP status from {url}"));
            }
            let mut resp_headers = Vec::new();
            if ok {
                let mut hlen: u32 = 0;
                WinHttpQueryHeaders(
                    req,
                    Q_RAW_HEADERS_CRLF,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    &mut hlen,
                    std::ptr::null_mut(),
                );
                if hlen > 2 {
                    let mut hbuf = vec![0u16; (hlen as usize / 2) + 1];
                    if WinHttpQueryHeaders(
                        req,
                        Q_RAW_HEADERS_CRLF,
                        std::ptr::null(),
                        hbuf.as_mut_ptr() as *mut c_void,
                        &mut hlen,
                        std::ptr::null_mut(),
                    ) != 0
                    {
                        let raw = String::from_utf16_lossy(&hbuf[..(hlen as usize / 2)]);
                        for line in raw.lines().skip(1) {
                            let line = line.trim();
                            if line.is_empty() {
                                continue;
                            }
                            if let Some((k, v)) = line.split_once(':') {
                                resp_headers
                                    .push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
                            }
                        }
                    }
                }
            }
            let mut data = Vec::new();
            if ok {
                loop {
                    let mut avail: u32 = 0;
                    if WinHttpQueryDataAvailable(req, &mut avail) == 0 {
                        WinHttpCloseHandle(req);
                        WinHttpCloseHandle(con);
                        WinHttpCloseHandle(ses);
                        return Err(format!("could not read response from {url}"));
                    }
                    if avail == 0 {
                        break;
                    }
                    if (avail as usize) > max_bytes.saturating_sub(data.len()) {
                        WinHttpCloseHandle(req);
                        WinHttpCloseHandle(con);
                        WinHttpCloseHandle(ses);
                        return Err(format!("response from {url} exceeds {max_bytes} bytes"));
                    }
                    let mut buf = vec![0u8; avail as usize];
                    let mut got: u32 = 0;
                    if WinHttpReadData(req, buf.as_mut_ptr() as *mut c_void, avail, &mut got) == 0
                        || got == 0
                        || got > avail
                    {
                        WinHttpCloseHandle(req);
                        WinHttpCloseHandle(con);
                        WinHttpCloseHandle(ses);
                        return Err(format!("could not read response body from {url}"));
                    }
                    data.extend_from_slice(&buf[..got as usize]);
                }
            } else {
                WinHttpCloseHandle(req);
                WinHttpCloseHandle(con);
                WinHttpCloseHandle(ses);
                return Err(format!("request failed for {url}"));
            }
            WinHttpCloseHandle(req);
            WinHttpCloseHandle(con);
            WinHttpCloseHandle(ses);
            Ok((status as i64, data, resp_headers))
        }
    }
}

#[cfg(unix)]
mod unix {
    use crate::net::sys::{set_timeout_raw, sock_recv};
    use crate::stdlib_l2b::unix::{
        closesocket, send_all, tcp_connect_any, tls_close, tls_open_fd, tls_recv_bytes,
        tls_send, Socket,
    };

    type RawResponse = (i64, Vec<u8>, Vec<(String, String)>);

    enum Transport {
        Plain(Socket),
        Tls(i64),
    }

    impl Transport {
        fn send_all(&self, data: &[u8]) -> bool {
            match *self {
                Transport::Plain(s) => send_all(s, data),
                Transport::Tls(h) => tls_send(h, data) >= 0,
            }
        }
        fn recv(&self, buf: &mut [u8]) -> isize {
            match *self {
                Transport::Plain(s) => unsafe { sock_recv(s, buf.as_mut_ptr(), buf.len()) },
                Transport::Tls(h) => tls_recv_bytes(h, buf),
            }
        }
        fn close(self) {
            match self {
                Transport::Plain(s) => unsafe {
                    closesocket(s);
                },
                Transport::Tls(h) => tls_close(h),
            }
        }
    }

    struct ParsedUrl {
        https: bool,
        host: String,
        host_header: String,
        port: u16,
        target: String,
    }

    fn parse_url(url: &str) -> Result<ParsedUrl, String> {
        if url.chars().any(|c| c.is_ascii_control() || c.is_whitespace()) {
            return Err("invalid control or whitespace character in URL".into());
        }
        let (scheme, rest) = url
            .split_once("://")
            .ok_or_else(|| format!("URL missing scheme: {url}"))?;
        let https = if scheme.eq_ignore_ascii_case("https") {
            true
        } else if scheme.eq_ignore_ascii_case("http") {
            false
        } else {
            return Err(format!("unsupported URL scheme: {scheme}"));
        };
        let rest_no_frag = rest.split('#').next().unwrap_or(rest);
        let (auth, path) = match rest_no_frag.find(['/', '?']) {
            Some(i) => {
                let tail = &rest_no_frag[i..];
                let tgt = if tail.starts_with('?') {
                    format!("/{tail}")
                } else {
                    tail.to_string()
                };
                (&rest_no_frag[..i], tgt)
            }
            None => (rest_no_frag, "/".to_string()),
        };
        let hostport = auth.rsplit_once('@').map(|(_, hp)| hp).unwrap_or(auth);
        let default_port = if https { 443 } else { 80 };
        let (host, host_hdr_name, port) = if let Some(after) = hostport.strip_prefix('[') {
            let close = after
                .find(']')
                .ok_or_else(|| format!("unterminated IPv6 host in URL: {url}"))?;
            let h = &after[..close];
            let tail = &after[close + 1..];
            let p = if let Some(ps) = tail.strip_prefix(':') {
                ps.parse::<u16>()
                    .map_err(|_| format!("invalid port in URL: {url}"))?
            } else if tail.is_empty() {
                default_port
            } else {
                return Err(format!("invalid authority in URL: {url}"));
            };
            (h.to_string(), format!("[{h}]"), p)
        } else if let Some((h, ps)) = hostport.rsplit_once(':') {
            let p = ps
                .parse::<u16>()
                .map_err(|_| format!("invalid port in URL: {url}"))?;
            (h.to_string(), h.to_string(), p)
        } else {
            (hostport.to_string(), hostport.to_string(), default_port)
        };
        if host.is_empty() {
            return Err(format!("URL has empty host: {url}"));
        }
        let host_header = if port == default_port {
            host_hdr_name
        } else {
            format!("{host_hdr_name}:{port}")
        };
        Ok(ParsedUrl {
            https,
            host,
            host_header,
            port,
            target: path,
        })
    }

    fn resolve_redirect(base: &ParsedUrl, location: &str) -> Result<String, String> {
        let loc = location.trim();
        let scheme = if base.https { "https" } else { "http" };
        if loc.contains("://") {
            return Ok(loc.to_string());
        }
        if loc.starts_with("//") {
            return Ok(format!("{scheme}:{loc}"));
        }
        if loc.starts_with('/') {
            return Ok(format!("{scheme}://{}{loc}", base.host_header));
        }
        Ok(format!("{scheme}://{}/{loc}", base.host_header))
    }

    fn ensure_bytes(
        tr: &Transport,
        buf: &mut Vec<u8>,
        tmp: &mut [u8],
        need: usize,
    ) -> Result<bool, String> {
        while buf.len() < need {
            let n = tr.recv(tmp);
            if n <= 0 {
                return Ok(false);
            }
            buf.extend_from_slice(&tmp[..n as usize]);
        }
        Ok(true)
    }

    fn decode_chunked(
        tr: &Transport,
        initial: &[u8],
        max_bytes: usize,
    ) -> Result<Vec<u8>, String> {
        let mut buf = initial.to_vec();
        let mut out = Vec::new();
        let mut tmp = [0u8; 8192];
        loop {
            let line_end = loop {
                if let Some(p) = buf.windows(2).position(|w| w == b"\r\n") {
                    break p;
                }
                if buf.len() > 4096 {
                    return Err("http: malformed chunked header".into());
                }
                let n = tr.recv(&mut tmp);
                if n <= 0 {
                    return Ok(out);
                }
                buf.extend_from_slice(&tmp[..n as usize]);
            };
            let line = String::from_utf8_lossy(&buf[..line_end]);
            let hex_part = line.split(';').next().unwrap_or("").trim();
            let sz = usize::from_str_radix(hex_part, 16)
                .map_err(|_| "http: invalid chunk size".to_string())?;
            buf.drain(..line_end + 2);
            if sz == 0 {
                break;
            }
            if out.len().saturating_add(sz) > max_bytes {
                return Err(format!("download exceeded {} MB limit", max_bytes / (1024 * 1024)));
            }
            if !ensure_bytes(tr, &mut buf, &mut tmp, sz + 2)? {
                return Err("http: unexpected EOF in chunked body".into());
            }
            out.extend_from_slice(&buf[..sz]);
            buf.drain(..sz + 2);
        }
        Ok(out)
    }

    fn single_request(
        method: &str,
        parsed: &ParsedUrl,
        headers: &[(String, String)],
        body: &[u8],
        max_bytes: usize,
        timeout_ms: u32,
    ) -> Result<RawResponse, String> {
        let sock = tcp_connect_any(&parsed.host, parsed.port)
            .ok_or_else(|| format!("could not connect to {}:{}", parsed.host, parsed.port))?;
        let tmo = timeout_ms.min(i32::MAX as u32) as i32;
        unsafe {
            let _ = set_timeout_raw(sock, tmo);
        }
        let tr = if parsed.https {
            Transport::Tls(tls_open_fd(sock, &parsed.host)?)
        } else {
            Transport::Plain(sock)
        };

        let mut req = format!(
            "{} {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: lumen\r\nConnection: close\r\n",
            method.to_ascii_uppercase(),
            parsed.target,
            parsed.host_header
        );
        let mut has_cl = false;
        for (k, v) in headers {
            if k.contains(['\r', '\n']) || v.contains(['\r', '\n']) {
                tr.close();
                return Err("http: header contains CR/LF".into());
            }
            if k.eq_ignore_ascii_case("content-length") {
                has_cl = true;
            }
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        if !body.is_empty() && !has_cl {
            req.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        req.push_str("\r\n");

        if !tr.send_all(req.as_bytes()) || (!body.is_empty() && !tr.send_all(body)) {
            tr.close();
            return Err("http: failed sending request".into());
        }

        let mut raw = Vec::new();
        let mut tmp = [0u8; 8192];
        let hdr_end = loop {
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            let n = tr.recv(&mut tmp);
            if n <= 0 {
                tr.close();
                return Err("http: EOF before response headers".into());
            }
            raw.extend_from_slice(&tmp[..n as usize]);
            if raw.len() > 262_144 {
                tr.close();
                return Err("http: response headers too large".into());
            }
        };

        let head_str = String::from_utf8_lossy(&raw[..hdr_end]).into_owned();
        let rest = raw[hdr_end + 4..].to_vec();
        let mut lines = head_str.split("\r\n");
        let status_line = lines.next().unwrap_or("");
        let status = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<i64>().ok())
            .ok_or_else(|| format!("http: malformed status line: {status_line}"))?;

        let mut resp_headers = Vec::new();
        let mut content_len: Option<usize> = None;
        let mut chunked = false;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                let lk = k.trim().to_ascii_lowercase();
                let lv = v.trim().to_string();
                if lk == "content-length" {
                    content_len = lv.parse::<usize>().ok();
                } else if lk == "transfer-encoding"
                    && lv.to_ascii_lowercase().contains("chunked")
                {
                    chunked = true;
                }
                resp_headers.push((lk, lv));
            }
        }

        let data_res = if method.eq_ignore_ascii_case("HEAD") {
            Ok(Vec::new())
        } else if chunked {
            decode_chunked(&tr, &rest, max_bytes)
        } else if let Some(cl) = content_len {
            if cl > max_bytes {
                Err(format!("download exceeded {} MB limit", max_bytes / (1024 * 1024)))
            } else {
                let mut data = rest;
                if data.len() > max_bytes {
                    data.truncate(max_bytes);
                }
                while data.len() < cl {
                    let want = (cl - data.len()).min(tmp.len());
                    let n = tr.recv(&mut tmp[..want]);
                    if n <= 0 {
                        break;
                    }
                    data.extend_from_slice(&tmp[..n as usize]);
                }
                data.truncate(cl);
                Ok(data)
            }
        } else {
            let mut data = rest;
            if data.len() > max_bytes {
                tr.close();
                return Err(format!("download exceeded {} MB limit", max_bytes / (1024 * 1024)));
            }
            loop {
                let n = tr.recv(&mut tmp);
                if n <= 0 {
                    break;
                }
                if data.len().saturating_add(n as usize) > max_bytes {
                    tr.close();
                    return Err(format!("download exceeded {} MB limit", max_bytes / (1024 * 1024)));
                }
                data.extend_from_slice(&tmp[..n as usize]);
            }
            Ok(data)
        };
        tr.close();
        let data = data_res?;
        Ok((status, data, resp_headers))
    }

    pub fn request_raw(
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: &[u8],
        max_bytes: usize,
        timeout_ms: u32,
    ) -> Result<RawResponse, String> {
        let mut cur_url = url.to_string();
        let mut cur_method = method.to_string();
        let mut cur_body = body.to_vec();
        for _ in 0..=5 {
            let parsed = parse_url(&cur_url)?;
            let (status, data, hdrs) =
                single_request(&cur_method, &parsed, headers, &cur_body, max_bytes, timeout_ms)?;
            if matches!(status, 301..=303 | 307 | 308) {
                if let Some((_, loc)) = hdrs.iter().find(|(k, _)| k == "location") {
                    let next_url = resolve_redirect(&parsed, loc)?;
                    let next_parsed = parse_url(&next_url)?;
                    if parsed.https && !next_parsed.https {
                        return Err(format!(
                            "refused insecure HTTPS->HTTP redirect to {next_url}"
                        ));
                    }
                    cur_url = next_url;
                    if matches!(status, 301..=303) && !cur_method.eq_ignore_ascii_case("HEAD")
                    {
                        cur_method = "GET".to_string();
                        cur_body.clear();
                    }
                    continue;
                }
            }
            return Ok((status, data, hdrs));
        }
        Err("http: too many redirects".into())
    }
}

pub const MAX_PACKAGE_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_UPDATE_BYTES: usize = 128 * 1024 * 1024;

pub fn validate_https_url(url: &str) -> Result<(), String> {
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err(format!("URL must use HTTPS: {url}"));
    };
    if !scheme.eq_ignore_ascii_case("https") {
        return Err(format!("only HTTPS URLs are allowed: {url}"));
    }
    if url
        .chars()
        .any(|c| c.is_ascii_control() || c.is_whitespace())
    {
        return Err(format!(
            "URL contains whitespace or control characters: {url}"
        ));
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() {
        return Err(format!("URL has no host: {url}"));
    }
    Ok(())
}

// GET url, return raw body bytes on 2xx, else Err. The limit is enforced while
// reading so a hostile response cannot grow memory without bound.
pub fn fetch(url: &str) -> Result<Vec<u8>, String> {
    fetch_limited(url, MAX_PACKAGE_BYTES)
}

pub fn fetch_limited(url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    validate_https_url(url)?;
    if max_bytes == 0 {
        return Err("response size limit must be positive".into());
    }

    #[cfg(windows)]
    {
        let (status, data) = win::get(url, max_bytes)?;
        match status {
            0 => Err(format!("could not reach {url}")),
            s if (200..300).contains(&s) => Ok(data),
            s => Err(format!("{url} returned HTTP {s}")),
        }
    }

    #[cfg(unix)]
    {
        let (status, data, _) = unix::request_raw("GET", url, &[], &[], max_bytes, 30_000)?;
        match status {
            0 => Err(format!("could not reach {url}")),
            s if (200..300).contains(&s) => Ok(data),
            s => Err(format!("{url} returned HTTP {s}")),
        }
    }

    #[cfg(not(any(windows, unix)))]
    {
        let _ = (url, max_bytes);
        Err("package downloads are only supported on Windows and Unix".into())
    }
}

#[cfg(test)]
mod tests {
    use super::validate_https_url;

    #[test]
    fn reject_non_https_urls() {
        for url in [
            "http://example.com/pkg.lm",
            "ftp://example.com/pkg.lm",
            "example.com/pkg.lm",
            "https:///pkg.lm",
        ] {
            assert!(validate_https_url(url).is_err(), "should reject {url}");
        }
    }

    #[test]
    fn accept_https_urls() {
        assert!(validate_https_url("https://example.com/pkg.lm").is_ok());
        assert!(validate_https_url("HTTPS://example.com/pkg.lm").is_ok());
    }
}
