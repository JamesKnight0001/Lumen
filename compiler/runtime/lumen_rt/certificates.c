
/* ---- Certificates of private authorities on Windows -----------------------
   A program that uses OpenSSL also trusts the certificates in the file that
   SSL_CERT_FILE names. Schannel knows only the store of the system, so while
   that variable names such a file, the program checks the certificate of the
   server itself: against the file, then against the system. Both times it
   checks what Schannel does: the chain, the dates, the purpose and the name. */
#ifdef _WIN32
typedef struct { DWORD encoding; BYTE *der; DWORD der_len; void *info; void *store; } L2Certificate;
typedef struct { DWORD count; char **names; } L2Usages;
typedef struct { DWORD all_or_any; L2Usages usages; } L2UsageMatch;
typedef struct { DWORD size; L2UsageMatch wanted; } L2ChainPara;
typedef struct {
    DWORD size; void *restricted_root, *restricted_trust, *restricted_other;
    DWORD more_stores; void **more; DWORD flags, url_timeout, max_cached, cycle_modulus;
    void *exclusive_root, *exclusive_people;
} L2ChainEngineConfig;
typedef struct { DWORD size, auth_type, checks; wchar_t *server; } L2SslPolicy;
typedef struct { DWORD size, flags; void *extra; } L2PolicyPara;
typedef struct { DWORD size, error; LONG chain, element; void *extra; } L2PolicyStatus;
typedef struct {
    int loaded;
    void *(WINAPI *open_store)(const char *, DWORD, ULONG_PTR, DWORD, const void *);
    BOOL (WINAPI *close_store)(void *, DWORD);
    BOOL (WINAPI *from_base64)(const char *, DWORD, DWORD, BYTE *, DWORD *, DWORD *, DWORD *);
    BOOL (WINAPI *add)(void *, DWORD, const BYTE *, DWORD, DWORD, const void **);
    BOOL (WINAPI *new_engine)(L2ChainEngineConfig *, void **);
    void (WINAPI *free_engine)(void *);
    BOOL (WINAPI *get_chain)(void *, const L2Certificate *, FILETIME *, void *, L2ChainPara *, DWORD, void *, const void **);
    void (WINAPI *free_chain)(const void *);
    BOOL (WINAPI *check_policy)(const char *, const void *, L2PolicyPara *, L2PolicyStatus *);
    BOOL (WINAPI *free_certificate)(const L2Certificate *);
} L2CryptApi;
static L2CryptApi l2b_crypt = {0};
static LumenLock l2b_crypt_lock = LUMEN_LOCK_INIT;
static int l2b_load_crypt(void) {
    lumen_lock_acq(&l2b_crypt_lock);
    if (!l2b_crypt.loaded) {
        HMODULE m = system_library("crypt32.dll");
        L2CryptApi *a = &l2b_crypt;
#define L2_CRYPT(field, name) (a->field = (__typeof__(a->field))(void *)GetProcAddress(m, name))
        a->loaded = m && L2_CRYPT(open_store, "CertOpenStore") && L2_CRYPT(close_store, "CertCloseStore")
            && L2_CRYPT(from_base64, "CryptStringToBinaryA") && L2_CRYPT(add, "CertAddEncodedCertificateToStore")
            && L2_CRYPT(new_engine, "CertCreateCertificateChainEngine")
            && L2_CRYPT(free_engine, "CertFreeCertificateChainEngine")
            && L2_CRYPT(get_chain, "CertGetCertificateChain") && L2_CRYPT(free_chain, "CertFreeCertificateChain")
            && L2_CRYPT(check_policy, "CertVerifyCertificateChainPolicy")
            && L2_CRYPT(free_certificate, "CertFreeCertificateContext");
#undef L2_CRYPT
    }
    int ok = l2b_crypt.loaded;
    lumen_lock_rel(&l2b_crypt_lock);
    return ok;
}

/* The text of the file that SSL_CERT_FILE names, or NULL. */
static char *l2b_authorities_text(void) {
    DWORD n = GetEnvironmentVariableW(L"SSL_CERT_FILE", NULL, 0);
    if (n < 2) return NULL;
    wchar_t *path = (wchar_t *)malloc(n * sizeof(wchar_t));
    if (!path) return NULL;
    DWORD got = GetEnvironmentVariableW(L"SSL_CERT_FILE", path, n);
    FILE *f = got > 0 && got < n ? _wfopen(path, L"rb") : NULL;
    free(path);
    if (!f) return NULL;
    char *text = NULL;
    long size = fseek(f, 0, SEEK_END) == 0 ? ftell(f) : -1;
    if (size > 0 && fseek(f, 0, SEEK_SET) == 0 && (text = (char *)malloc((size_t)size + 1)))
        text[fread(text, 1, (size_t)size, f)] = 0;
    fclose(f);
    return text;
}

/* A store with the certificates of that file, or NULL if there are none. */
static void *l2b_private_authorities(void) {
    static const char BEGIN[] = "-----BEGIN CERTIFICATE-----", END[] = "-----END CERTIFICATE-----";
    char *text = l2b_authorities_text();
    void *store = text && l2b_load_crypt() ? l2b_crypt.open_store((const char *)2 /* in memory */, 0, 0, 0, NULL) : NULL;
    int found = 0;
    for (char *at = text; store && (at = strstr(at, BEGIN)); ) {
        char *end = strstr(at, END);
        if (!end) break;
        end += sizeof END - 1;
        DWORD chars = (DWORD)(end - at), size = chars;   /* the bytes are fewer than their base64 */
        BYTE *der = (BYTE *)malloc(size);
        if (der && l2b_crypt.from_base64(at, chars, 0 /* with a header */, der, &size, NULL, NULL)
            && l2b_crypt.add(store, 1 /* X.509 */, der, size, 2 /* once */, NULL)) found = 1;
        free(der);
        at = end;
    }
    free(text);
    if (store && !found) { l2b_crypt.close_store(store, 0); store = NULL; }
    return store;
}

/* 0 if `certificate` belongs to `host` for the roots of `engine` (NULL: those
   of the system), else the error. */
static uint32_t l2b_chain_error(void *engine, const L2Certificate *certificate, wchar_t *host) {
    char *server_auth = "1.3.6.1.5.5.7.3.1";
    L2ChainPara para = { sizeof para, {0, {1, &server_auth}} };
    const void *chain = NULL;
    if (!l2b_crypt.get_chain(engine, certificate, NULL, certificate->store, &para, 0, NULL, &chain))
        return 0x800B010AU;   /* CERT_E_CHAINING */
    L2SslPolicy ssl = { sizeof ssl, 2 /* the certificate of a server */, 0, host };
    L2PolicyPara policy = { sizeof policy, 0, &ssl };
    L2PolicyStatus status = { sizeof status, 0, 0, 0, NULL };
    BOOL checked = l2b_crypt.check_policy((const char *)4 /* SSL */, chain, &policy, &status);
    l2b_crypt.free_chain(chain);
    return checked ? status.error : 0x800B010AU;
}

/* The same for the roots in `authorities` and, if it is none of theirs, for
   those of the system. */
static uint32_t l2b_certificate_error(void *authorities, const L2Certificate *certificate, const char *host) {
    int n = MultiByteToWideChar(CP_UTF8, 0, host, -1, NULL, 0);
    wchar_t *name = n > 0 ? (wchar_t *)malloc((size_t)n * sizeof(wchar_t)) : NULL;
    uint32_t error = 0x800B010AU;
    if (name && MultiByteToWideChar(CP_UTF8, 0, host, -1, name, n) == n) {
        L2ChainEngineConfig config;
        memset(&config, 0, sizeof config);
        config.size = sizeof config;
        config.exclusive_root = authorities;
        void *engine = NULL;
        if (l2b_crypt.new_engine(&config, &engine)) {
            error = l2b_chain_error(engine, certificate, name);
            l2b_crypt.free_engine(engine);
        }
        if (error == 0x800B0109U /* CERT_E_UNTRUSTEDROOT */ || error == 0x800B010AU)
            error = l2b_chain_error(NULL, certificate, name);
    }
    free(name);
    return error;
}
#endif
