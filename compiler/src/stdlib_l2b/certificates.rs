//! Certificates of private authorities on Windows, as in
//! `runtime/lumen_rt/certificates.c`.
//!
//! A program that uses OpenSSL also trusts the certificates in the file that
//! `SSL_CERT_FILE` names. Schannel knows only the store of the system, so while
//! that variable names such a file, the program checks the certificate of the
//! server itself: against the file, then against the system. Both times it
//! checks what Schannel does: the chain, the dates, the purpose and the name.

use super::win::{c_char, c_void, system_library, GetProcAddress};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

#[repr(C)]
struct Certificate {
    encoding: u32,
    der: *const u8,
    der_len: u32,
    info: *const c_void,
    store: *mut c_void,
}
#[repr(C)]
struct Usages {
    count: u32,
    names: *const *const c_char,
}
#[repr(C)]
struct UsageMatch {
    all_or_any: u32,
    usages: Usages,
}
#[repr(C)]
struct ChainPara {
    size: u32,
    wanted: UsageMatch,
}
#[repr(C)]
struct ChainEngineConfig {
    size: u32,
    restricted: [*mut c_void; 3],
    more_stores: u32,
    more: *mut *mut c_void,
    flags: u32,
    url_timeout: u32,
    max_cached: u32,
    cycle_modulus: u32,
    exclusive_root: *mut c_void,
    exclusive_people: *mut c_void,
}
#[repr(C)]
struct SslPolicy {
    size: u32,
    auth_type: u32,
    checks: u32,
    server: *const u16,
}
#[repr(C)]
struct PolicyPara {
    size: u32,
    flags: u32,
    extra: *const c_void,
}
#[repr(C)]
struct PolicyStatus {
    size: u32,
    error: u32,
    chain: i32,
    element: i32,
    extra: *mut c_void,
}

type FnOpenStore = unsafe extern "system" fn(*const c_char, u32, usize, u32, *const c_void) -> *mut c_void;
type FnCloseStore = unsafe extern "system" fn(*mut c_void, u32) -> i32;
type FnFromBase64 = unsafe extern "system" fn(*const u8, u32, u32, *mut u8, *mut u32, *mut u32, *mut u32) -> i32;
type FnAdd = unsafe extern "system" fn(*mut c_void, u32, *const u8, u32, u32, *mut *const c_void) -> i32;
type FnNewEngine = unsafe extern "system" fn(*mut ChainEngineConfig, *mut *mut c_void) -> i32;
type FnFreeEngine = unsafe extern "system" fn(*mut c_void);
type FnGetChain = unsafe extern "system" fn(
    *mut c_void, *const Certificate, *const c_void, *mut c_void, *const ChainPara, u32, *mut c_void,
    *mut *const c_void,
) -> i32;
type FnFreeChain = unsafe extern "system" fn(*const c_void);
type FnCheckPolicy =
    unsafe extern "system" fn(*const c_char, *const c_void, *const PolicyPara, *mut PolicyStatus) -> i32;
type FnFreeCertificate = unsafe extern "system" fn(*const Certificate) -> i32;

struct CryptApi {
    open_store: FnOpenStore,
    close_store: FnCloseStore,
    from_base64: FnFromBase64,
    add: FnAdd,
    new_engine: FnNewEngine,
    free_engine: FnFreeEngine,
    get_chain: FnGetChain,
    free_chain: FnFreeChain,
    check_policy: FnCheckPolicy,
    free_certificate: FnFreeCertificate,
}

fn crypt_api() -> Option<&'static CryptApi> {
    static API: OnceLock<Option<CryptApi>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let library = system_library("crypt32.dll");
        if library.is_null() {
            return None;
        }
        let find = |name: &[u8]| {
            let found = GetProcAddress(library, name.as_ptr() as *const c_char);
            (!found.is_null()).then_some(found)
        };
        use std::mem::transmute;
        Some(CryptApi {
            open_store: transmute::<*mut c_void, FnOpenStore>(find(b"CertOpenStore\0")?),
            close_store: transmute::<*mut c_void, FnCloseStore>(find(b"CertCloseStore\0")?),
            from_base64: transmute::<*mut c_void, FnFromBase64>(find(b"CryptStringToBinaryA\0")?),
            add: transmute::<*mut c_void, FnAdd>(find(b"CertAddEncodedCertificateToStore\0")?),
            new_engine: transmute::<*mut c_void, FnNewEngine>(find(b"CertCreateCertificateChainEngine\0")?),
            free_engine: transmute::<*mut c_void, FnFreeEngine>(find(b"CertFreeCertificateChainEngine\0")?),
            get_chain: transmute::<*mut c_void, FnGetChain>(find(b"CertGetCertificateChain\0")?),
            free_chain: transmute::<*mut c_void, FnFreeChain>(find(b"CertFreeCertificateChain\0")?),
            check_policy: transmute::<*mut c_void, FnCheckPolicy>(find(b"CertVerifyCertificateChainPolicy\0")?),
            free_certificate: transmute::<*mut c_void, FnFreeCertificate>(find(b"CertFreeCertificateContext\0")?),
        })
    })
    .as_ref()
}

const CERT_E_UNTRUSTEDROOT: i32 = 0x800B0109u32 as i32;
const CERT_E_CHAINING: i32 = 0x800B010Au32 as i32;

/// The certificates of the file that `SSL_CERT_FILE` names.
pub(super) struct Authorities {
    api: &'static CryptApi,
    store: *mut c_void,
}

impl Authorities {
    /// `None` without the variable, or if its file has no certificate.
    pub(super) fn private() -> Option<Authorities> {
        const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
        const END: &str = "-----END CERTIFICATE-----";
        let path = std::env::var_os("SSL_CERT_FILE").filter(|path| !path.is_empty())?;
        let bytes = std::fs::read(path).ok()?;
        let text = String::from_utf8_lossy(&bytes);
        let api = crypt_api()?;
        // In memory only.
        let store = unsafe { (api.open_store)(2 as *const c_char, 0, 0, 0, null()) };
        if store.is_null() {
            return None;
        }
        let authorities = Authorities { api, store };
        let mut found = false;
        for part in text.split(BEGIN).skip(1) {
            let Some((base64, _)) = part.split_once(END) else { continue };
            let mut der = vec![0u8; base64.len()]; // the bytes are fewer than their base64
            let mut size = der.len() as u32;
            found |= unsafe {
                (api.from_base64)(
                    base64.as_ptr(), base64.len() as u32, 1, der.as_mut_ptr(), &mut size, null_mut(), null_mut(),
                ) != 0
                    && (api.add)(store, 1 /* X.509 */, der.as_ptr(), size, 2 /* once */, null_mut()) != 0
            };
        }
        found.then_some(authorities)
    }

    /// Whether `certificate`, which it frees, belongs to `host` and is signed
    /// by one of these authorities or by one of the system.
    ///
    /// # Safety
    /// `certificate` is a `PCCERT_CONTEXT` that belongs to the caller.
    pub(super) unsafe fn check(&self, certificate: *mut c_void, host: &str) -> Result<(), i32> {
        let certificate = certificate as *const Certificate;
        let mut config: ChainEngineConfig = std::mem::zeroed();
        config.size = size_of::<ChainEngineConfig>() as u32;
        config.exclusive_root = self.store;
        let mut engine = null_mut();
        let mut result = Err(CERT_E_CHAINING);
        if (self.api.new_engine)(&mut config, &mut engine) != 0 {
            result = self.check_chain(engine, certificate, host);
            (self.api.free_engine)(engine);
        }
        if matches!(result, Err(CERT_E_UNTRUSTEDROOT | CERT_E_CHAINING)) {
            result = self.check_chain(null_mut(), certificate, host);
        }
        (self.api.free_certificate)(certificate);
        result
    }

    /// With the roots of `engine`, or with those of the system if it is null.
    unsafe fn check_chain(&self, engine: *mut c_void, certificate: *const Certificate, host: &str) -> Result<(), i32> {
        let usage = [c"1.3.6.1.5.5.7.3.1".as_ptr()]; // to identify a server
        let para = ChainPara {
            size: size_of::<ChainPara>() as u32,
            wanted: UsageMatch { all_or_any: 0, usages: Usages { count: 1, names: usage.as_ptr() } },
        };
        let mut chain = null();
        let store = (*certificate).store;
        if (self.api.get_chain)(engine, certificate, null(), store, &para, 0, null_mut(), &mut chain) == 0 {
            return Err(CERT_E_CHAINING);
        }
        let name: Vec<u16> = host.encode_utf16().chain([0]).collect();
        // 2: the certificate of a server
        let ssl = SslPolicy { size: size_of::<SslPolicy>() as u32, auth_type: 2, checks: 0, server: name.as_ptr() };
        let policy = PolicyPara {
            size: size_of::<PolicyPara>() as u32,
            flags: 0,
            extra: &ssl as *const SslPolicy as *const c_void,
        };
        let mut status =
            PolicyStatus { size: size_of::<PolicyStatus>() as u32, error: 0, chain: 0, element: 0, extra: null_mut() };
        // 4: CERT_CHAIN_POLICY_SSL
        let checked = (self.api.check_policy)(4 as *const c_char, chain, &policy, &mut status);
        (self.api.free_chain)(chain);
        match (checked, status.error) {
            (0, _) => Err(CERT_E_CHAINING),
            (_, 0) => Ok(()),
            (_, error) => Err(error as i32),
        }
    }
}

impl Drop for Authorities {
    fn drop(&mut self) {
        unsafe { (self.api.close_store)(self.store, 0) };
    }
}
