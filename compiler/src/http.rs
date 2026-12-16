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
    #[cfg(windows)]
    {
        let (status, raw, resp_headers) =
            win::request_raw(method, url, headers, body, MAX_PACKAGE_BYTES)?;
        Ok(HttpResponse {
            status,
            body: String::from_utf8_lossy(&raw).into_owned(),
            headers: resp_headers,
        })
    }
    #[cfg(target_os = "linux")]
    {
        linux::request(method, url, headers, body, MAX_PACKAGE_BYTES)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (method, url, headers, body);
        Err("http.request is currently supported on Windows".into())
    }
}

#[cfg(target_os = "linux")]
mod linux {
    pub type RawHttpResult = (i64, Vec<u8>, Vec<(String, String)>);

    pub fn request(
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: &[u8],
        max: usize,
    ) -> Result<super::HttpResponse, String> {
        let (status, body, headers) = curl_request(method, url, headers, body, max)?;
        Ok(super::HttpResponse {
            status,
            body: String::from_utf8_lossy(&body).into_owned(),
            headers,
        })
    }
    pub fn get(url: &str, max: usize) -> Result<(i64, Vec<u8>), String> {
        let (status, body, _) = curl_request("GET", url, &[], &[], max)?;
        if (200..300).contains(&status) {
            Ok((status, body))
        } else {
            Err(format!("{url} returned HTTP {status}"))
        }
    }

    fn curl_request(
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: &[u8],
        max: usize,
    ) -> Result<RawHttpResult, String> {
        use std::io::Write;
        use std::process::{Command, Stdio};
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        if method.is_empty()
            || method
                .bytes()
                .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
        {
            return Err("invalid HTTP method".into());
        }
        for (key, value) in headers {
            if key.is_empty() || key.contains(['\r', '\n', ':']) || value.contains(['\r', '\n']) {
                return Err("HTTP header contains invalid characters".into());
            }
        }
        let temp = std::env::temp_dir();
        let (header_path, body_path) = loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let base = temp.join(format!("lumen-http-{}-{id}", std::process::id()));
            let hp = base.with_extension("headers");
            let bp = base.with_extension("body");
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&hp)
            {
                Ok(file) => drop(file),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(format!("cannot create temporary HTTP headers: {error}")),
            }
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&bp)
            {
                Ok(f) => {
                    drop(f);
                    break (hp, bp);
                }
                Err(error) => {
                    let _ = std::fs::remove_file(hp);
                    if error.kind() == std::io::ErrorKind::AlreadyExists {
                        continue;
                    }
                    return Err(format!("cannot create temporary HTTP body: {error}"));
                }
            }
        };
        struct TempFiles(std::path::PathBuf, std::path::PathBuf);
        impl Drop for TempFiles {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
                let _ = std::fs::remove_file(&self.1);
            }
        }
        let _cleanup = TempFiles(header_path.clone(), body_path.clone());
        let mut child = Command::new("curl");
        child
            .args([
                "--silent",
                "--show-error",
                "--location",
                "--proto",
                "=http,https",
                "--proto-redir",
                "=http,https",
                "--max-redirs",
                "5",
                "--connect-timeout",
                "15",
                "--max-time",
                "30",
                "--max-filesize",
            ])
            .arg(max.to_string())
            .arg("--dump-header")
            .arg(&header_path)
            .arg("--output")
            .arg(&body_path)
            .args(["--write-out", "%{http_code}", "--request", method]);
        for (key, value) in headers {
            child.arg("--header").arg(format!("{key}: {value}"));
        }
        if method != "GET" || !body.is_empty() {
            child.args(["--data-binary", "@-"]);
        }
        child
            .arg("--")
            .arg(url)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut process = child
            .spawn()
            .map_err(|e| format!("cannot start curl for HTTP request: {e}"))?;
        if let Some(mut stdin) = process.stdin.take() {
            stdin
                .write_all(body)
                .map_err(|e| format!("cannot send HTTP request body: {e}"))?;
        }
        let output = process
            .wait_with_output()
            .map_err(|e| format!("cannot wait for curl: {e}"))?;
        if !output.status.success() {
            return Err(format!(
                "HTTP request failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        let code = String::from_utf8_lossy(&output.stdout);
        let status = code
            .trim()
            .parse::<i64>()
            .map_err(|_| format!("curl returned an invalid HTTP status: {code:?}"))?;
        let data = std::fs::read(&body_path)
            .map_err(|e| format!("cannot read HTTP response body: {e}"))?;
        if data.len() > max {
            return Err(format!("HTTP response exceeds {max} bytes"));
        }
        let raw_headers = std::fs::read_to_string(&header_path)
            .map_err(|e| format!("cannot read HTTP response headers: {e}"))?;
        let mut response_headers = Vec::new();
        for line in raw_headers.lines() {
            if line.starts_with("HTTP/") {
                response_headers.clear();
                continue;
            }
            if let Some((key, value)) = line.split_once(':') {
                response_headers.push((key.trim().to_ascii_lowercase(), value.trim().to_string()));
            }
        }
        Ok((status, data, response_headers))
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
        let (status, data, _) = request_raw("GET", url, &[], &[], max_bytes)?;
        Ok((status, data))
    }

    pub type RawHttpResult = (i64, Vec<u8>, Vec<(String, String)>);

    pub fn request_raw(
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: &[u8],
        max_bytes: usize,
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
            for option in [
                OPTION_CONNECT_TIMEOUT,
                OPTION_SEND_TIMEOUT,
                OPTION_RECEIVE_TIMEOUT,
            ] {
                if WinHttpSetOption(
                    req,
                    option,
                    &REQUEST_TIMEOUT_MS as *const u32 as *const c_void,
                    std::mem::size_of_val(&REQUEST_TIMEOUT_MS) as u32,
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

    #[cfg(target_os = "linux")]
    {
        let (status, data) = linux::get(url, max_bytes)?;
        match status {
            0 => Err(format!("could not reach {url}")),
            s if (200..300).contains(&s) => Ok(data),
            s => Err(format!("{url} returned HTTP {s}")),
        }
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (url, max_bytes);
        Err("package downloads are only supported on Windows".into())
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
