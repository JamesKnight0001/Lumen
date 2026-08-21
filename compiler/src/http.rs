//! Internal WinHTTP client used by the package manager (`lumen install`,
//! `lumen update`) to download files. NOT exposed to Lumen programs - the
//! language-level networking module is `net` (TCP/UDP). Windows-only.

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
            let wverb = wide("GET");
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
            let mut ok =
                WinHttpSendRequest(req, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0) != 0;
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
            }
            WinHttpCloseHandle(req);
            WinHttpCloseHandle(con);
            WinHttpCloseHandle(ses);
            Ok((status as i64, data))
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

    #[cfg(not(windows))]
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
