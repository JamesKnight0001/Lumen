
/* ========================================================================= */
/* Wave L.2b: net extras, url.*, http.*, ws.*, sqlite.*                      */
/* ========================================================================= */

static void l2b_sha1_raw(const uint8_t *d, size_t len, uint8_t out[20]) {
    size_t rem = (len + 9) % 64;
    size_t plen = len + 9 + (rem ? (64 - rem) : 0);
    uint8_t *m = (uint8_t *)rt_alloc_zero(plen, 1);
    if (len) memcpy(m, d, len);
    m[len] = 0x80;
    l2_w64be(m + plen - 8, (uint64_t)len * 8ULL);
    uint32_t h[5] = {0x67452301U, 0xEFCDAB89U, 0x98BADCFEU, 0x10325476U, 0xC3D2E1F0U};
    for (size_t off = 0; off < plen; off += 64) {
        uint32_t w[80];
        for (int i = 0; i < 16; i++) w[i] = l2_r32be(m + off + i * 4);
        for (int i = 16; i < 80; i++) w[i] = l2_rotl32(w[i-3] ^ w[i-8] ^ w[i-14] ^ w[i-16], 1);
        uint32_t a=h[0], b=h[1], c=h[2], d0=h[3], e=h[4];
        for (int i = 0; i < 80; i++) {
            uint32_t f, k;
            if (i < 20) { f = (b & c) | ((~b) & d0); k = 0x5A827999U; }
            else if (i < 40) { f = b ^ c ^ d0; k = 0x6ED9EBA1U; }
            else if (i < 60) { f = (b & c) | (b & d0) | (c & d0); k = 0x8F1BBCDCU; }
            else { f = b ^ c ^ d0; k = 0xCA62C1D6U; }
            uint32_t tmp = l2_rotl32(a, 5) + f + e + k + w[i];
            e = d0; d0 = c; c = l2_rotl32(b, 30); b = a; a = tmp;
        }
        h[0]+=a; h[1]+=b; h[2]+=c; h[3]+=d0; h[4]+=e;
    }
    free(m);
    for (int i = 0; i < 5; i++) l2_w32be(out + i * 4, h[i]);
}

static LumenVal l2b_b64_encode_str(const uint8_t *d, size_t n) {
    static const char TBL[] = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    char *out = (char *)rt_alloc(((n + 2) / 3) * 4 + 1);
    size_t j = 0;
    for (size_t i = 0; i < n; i += 3) {
        uint32_t a = d[i], b = (i + 1 < n) ? d[i+1] : 0, c = (i + 2 < n) ? d[i+2] : 0;
        uint32_t v = (a << 16) | (b << 8) | c;
        out[j++] = TBL[(v >> 18) & 63];
        out[j++] = TBL[(v >> 12) & 63];
        out[j++] = (i + 1 < n) ? TBL[(v >> 6) & 63] : '=';
        out[j++] = (i + 2 < n) ? TBL[v & 63] : '=';
    }
    out[j] = 0;
    LumenVal res = lumen_str_new_len(out, j);
    free(out); return res;
}

static int l2b_ci_eq(const char *a, size_t al, const char *b) {
    size_t bl = strlen(b);
    if (al != bl) return 0;
    for (size_t i = 0; i < al; i++) {
        char ca = (a[i] >= 'A' && a[i] <= 'Z') ? (char)(a[i] + 32) : a[i];
        char cb = (b[i] >= 'A' && b[i] <= 'Z') ? (char)(b[i] + 32) : b[i];
        if (ca != cb) return 0;
    }
    return 1;
}

static void l2b_fmt_ipv6(const uint8_t a[16], char out[64]) {
    uint16_t w[8];
    for (int i = 0; i < 8; i++) w[i] = ((uint16_t)a[2*i] << 8) | a[2*i + 1];
    int best_s = -1, best_l = 0, cur_s = -1, cur_l = 0;
    for (int i = 0; i < 8; i++) {
        if (w[i] == 0) { if (cur_s < 0) cur_s = i; cur_l++; if (cur_l > best_l && cur_l >= 2) { best_s = cur_s; best_l = cur_l; } }
        else { cur_s = -1; cur_l = 0; }
    }
    int p = 0;
    for (int i = 0; i < 8; ) {
        if (i == best_s) {
            out[p++] = ':'; out[p++] = ':';
            i += best_l;
            continue;
        }
        if (i > 0 && i != best_s + best_l) out[p++] = ':';
        p += snprintf(out + p, 64 - (size_t)p, "%x", w[i]);
        i++;
    }
    out[p] = 0;
}

#ifdef _WIN32
typedef struct { unsigned short sun_family; char sun_path[108]; } L2SockAddrUn;
#endif

static int l2b_addr6(const char *host, int port, struct sockaddr_in6 *sa) {
    net_start();
    memset(sa, 0, sizeof *sa);
    sa->sin6_family = AF_INET6;
    sa->sin6_port = htons((unsigned short)port);
    if (!host || !host[0]) return 1;
    size_t hl = strlen(host);
    char clean[256];
    if (hl >= 2 && host[0] == '[' && host[hl - 1] == ']' && hl - 2 < sizeof clean) {
        memcpy(clean, host + 1, hl - 2); clean[hl - 2] = 0;
    } else {
        snprintf(clean, sizeof clean, "%s", host);
    }
    struct addrinfo hints, *res = NULL;
    memset(&hints, 0, sizeof hints);
    hints.ai_family = AF_INET6;
    if (getaddrinfo(clean, NULL, &hints, &res) != 0 || !res) return 0;
    if (res->ai_addrlen >= sizeof *sa && res->ai_addr) {
        memcpy(sa, res->ai_addr, sizeof *sa);
        sa->sin6_port = htons((unsigned short)port);
    }
    freeaddrinfo(res);
    return 1;
}

static int l2b_send_all(LumenSock s, const uint8_t *d, size_t n) {
    size_t off = 0;
    while (off < n) {
        int chunk = (n - off) > 65536 ? 65536 : (int)(n - off);
        int w = (int)send(s, (const char *)(d + off), (size_t)chunk, LUMEN_SEND_FLAGS);
        if (w <= 0) {
#ifndef _WIN32
            if (w < 0 && errno == EINTR) continue;
#endif
            return 0;
        }
        off += (size_t)w;
    }
    return 1;
}

static int l2b_recv_exact(LumenSock s, uint8_t *out, size_t need) {
    size_t got = 0;
    while (got < need) {
        int chunk = (need - got) > 65536 ? 65536 : (int)(need - got);
        int r = (int)recv(s, (char *)(out + got), (size_t)chunk, 0);
        if (r <= 0) {
#ifndef _WIN32
            if (r < 0 && errno == EINTR) continue;
#endif
            return 0;
        }
        got += (size_t)r;
    }
    return 1;
}

static LumenSock l2b_tcp_connect_any(const char *host, uint16_t port) {
    net_start();
    char pbuf[16]; snprintf(pbuf, sizeof pbuf, "%u", (unsigned)port);
    struct addrinfo hints, *res = NULL;
    memset(&hints, 0, sizeof hints);
    hints.ai_family = AF_UNSPEC; hints.ai_socktype = SOCK_STREAM; hints.ai_protocol = IPPROTO_TCP;
    if (getaddrinfo(host, pbuf, &hints, &res) != 0 || !res) return LUMEN_BAD_SOCK;
    LumenSock ok = LUMEN_BAD_SOCK;
    for (struct addrinfo *cur = res; cur; cur = cur->ai_next) {
        LumenSock s = socket(cur->ai_family, cur->ai_socktype, cur->ai_protocol);
        if (s != LUMEN_BAD_SOCK) {
            if (connect(s, cur->ai_addr, (socklen_t)cur->ai_addrlen) == 0) { ok = s; break; }
            lumen_sock_close(s);
        }
    }
    freeaddrinfo(res);
    return ok;
}

LumenVal lumen_net_tcp_listen6(LumenVal hv, LumenVal pv) {
    struct sockaddr_in6 sa;
    if (!l2b_addr6(rt_text_arg(hv), (int)lumen_to_int(pv), &sa)) return lumen_from_int(-1);
    LumenSock s = socket(AF_INET6, SOCK_STREAM, IPPROTO_TCP);
    if (s == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    int one = 1; setsockopt(s, SOL_SOCKET, SO_REUSEADDR, (const char *)&one, sizeof one);
    if (bind(s, (struct sockaddr *)&sa, sizeof sa) != 0 || listen(s, LUMEN_LISTEN_BACKLOG) != 0) {
        lumen_sock_close(s); return lumen_from_int(-1);
    }
    return lumen_from_int((int64_t)s);
}
LumenVal lumen_net_tcp_connect6(LumenVal hv, LumenVal pv) {
    struct sockaddr_in6 sa;
    if (!l2b_addr6(rt_text_arg(hv), (int)lumen_to_int(pv), &sa)) return lumen_from_int(-1);
    LumenSock s = socket(AF_INET6, SOCK_STREAM, IPPROTO_TCP);
    if (s == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    if (connect(s, (struct sockaddr *)&sa, sizeof sa) != 0) { lumen_sock_close(s); return lumen_from_int(-1); }
    return lumen_from_int((int64_t)s);
}
LumenVal lumen_net_udp_bind6(LumenVal hv, LumenVal pv) {
    const char *h = rt_text_arg(hv); int p = (int)lumen_to_int(pv);
    struct sockaddr_in6 sa;
    if (!l2b_addr6(h, p, &sa)) return lumen_from_int(-1);
    LumenSock s = socket(AF_INET6, SOCK_DGRAM, IPPROTO_UDP);
    if (s == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    if ((h[0] || p != 0) && bind(s, (struct sockaddr *)&sa, sizeof sa) != 0) {
        lumen_sock_close(s); return lumen_from_int(-1);
    }
    return lumen_from_int((int64_t)s);
}
LumenVal lumen_net_dns_lookup(LumenVal hv) {
    net_start();
    LumenVal lst = lumen_list_new(0);
    const char *host = rt_text_arg(hv);
    struct addrinfo hints, *res = NULL;
    memset(&hints, 0, sizeof hints);
    hints.ai_family = AF_UNSPEC; hints.ai_socktype = SOCK_STREAM;
    if (getaddrinfo(host, NULL, &hints, &res) != 0 || !res) return lst;
    for (struct addrinfo *cur = res; cur; cur = cur->ai_next) {
        char buf[64] = {0};
        if (cur->ai_family == AF_INET && cur->ai_addr && cur->ai_addrlen >= sizeof(struct sockaddr_in)) {
            const uint8_t *b = (const uint8_t *)&((struct sockaddr_in *)cur->ai_addr)->sin_addr;
            snprintf(buf, sizeof buf, "%u.%u.%u.%u", b[0], b[1], b[2], b[3]);
        } else if (cur->ai_family == AF_INET6 && cur->ai_addr && cur->ai_addrlen >= sizeof(struct sockaddr_in6)) {
            const uint8_t *b = (const uint8_t *)&((struct sockaddr_in6 *)cur->ai_addr)->sin6_addr;
            l2b_fmt_ipv6(b, buf);
        } else continue;
        int dup = 0;
        LumenList *xl = (LumenList *)unbox_ptr(lst);
        for (size_t i = 0; i < xl->len; i++) {
            if (strcmp(lumen_cstr(xl->items[i]), buf) == 0) { dup = 1; break; }
        }
        if (!dup) lumen_list_push(lst, lumen_str_new(buf));
    }
    freeaddrinfo(res);
    return lst;
}
/* Whether a path fits the address of a Unix socket and names a file. */
static int is_unix_path(const char *path, size_t n) {
    return n > 0 && n < 107 && !memchr(path, 0, n);
}
LumenVal lumen_net_unix_listen(LumenVal pv) {
    net_start();
    size_t pn = 0; const char *path = rt_str_ptr(pv, &pn);
    if (!is_unix_path(path, pn)) return lumen_from_int(-1);
#ifdef _WIN32
    lumen_win_unlink(path);
    L2SockAddrUn sa; memset(&sa, 0, sizeof sa);
    sa.sun_family = 1; memcpy(sa.sun_path, path, pn);
    LumenSock s = socket(1, SOCK_STREAM, 0);
    if (s == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    int alen = (int)(2 + pn + 1);
    if (bind(s, (const struct sockaddr *)&sa, alen) != 0 || listen(s, LUMEN_LISTEN_BACKLOG) != 0) {
        lumen_sock_close(s); return lumen_from_int(-1);
    }
#else
    unlink(path);
    struct sockaddr_un sa; memset(&sa, 0, sizeof sa);
    sa.sun_family = AF_UNIX; memcpy(sa.sun_path, path, pn);
    LumenSock s = socket(AF_UNIX, SOCK_STREAM, 0);
    if (s == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    socklen_t alen = (socklen_t)(offsetof(struct sockaddr_un, sun_path) + pn + 1);
    if (bind(s, (struct sockaddr *)&sa, alen) != 0 || listen(s, LUMEN_LISTEN_BACKLOG) != 0) {
        lumen_sock_close(s); return lumen_from_int(-1);
    }
#endif
    return lumen_from_int((int64_t)s);
}
LumenVal lumen_net_unix_connect(LumenVal pv) {
    net_start();
    size_t pn = 0; const char *path = rt_str_ptr(pv, &pn);
    if (!is_unix_path(path, pn)) return lumen_from_int(-1);
#ifdef _WIN32
    L2SockAddrUn sa; memset(&sa, 0, sizeof sa);
    sa.sun_family = 1; memcpy(sa.sun_path, path, pn);
    LumenSock s = socket(1, SOCK_STREAM, 0);
    if (s == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    int alen = (int)(2 + pn + 1);
    if (connect(s, (const struct sockaddr *)&sa, alen) != 0) { lumen_sock_close(s); return lumen_from_int(-1); }
#else
    struct sockaddr_un sa; memset(&sa, 0, sizeof sa);
    sa.sun_family = AF_UNIX; memcpy(sa.sun_path, path, pn);
    LumenSock s = socket(AF_UNIX, SOCK_STREAM, 0);
    if (s == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    socklen_t alen = (socklen_t)(offsetof(struct sockaddr_un, sun_path) + pn + 1);
    if (connect(s, (struct sockaddr *)&sa, alen) != 0) { lumen_sock_close(s); return lumen_from_int(-1); }
#endif
    return lumen_from_int((int64_t)s);
}
LumenVal lumen_net_poll_many(LumenVal fv, LumenVal tv) {
    LumenVal out = lumen_list_new(0);
    if (!lumen_is_ptr(fv) || obj_kind(fv) != OBJ_LIST) return out;
    LumenList *fl = list_steady(fv);
    if (fl->len == 0) return out;
    int64_t ms = lumen_to_int(tv);
#ifdef _WIN32
    /* WSAPoll, not select: an fd_set holds 64 sockets, and a server with more
       clients would never see the rest become readable. */
    WSAPOLLFD *pfds = (WSAPOLLFD *)calloc(fl->len, sizeof(WSAPOLLFD));
    if (!pfds) return out;
    for (size_t i = 0; i < fl->len; i++) {
        pfds[i].fd = (SOCKET)lumen_to_int(fl->items[i]);
        pfds[i].events = POLLRDNORM;
    }
    int r = WSAPoll(pfds, (ULONG)fl->len, ms < 0 ? -1 : (ms > INT_MAX ? INT_MAX : (int)ms));
    if (r > 0) {
        for (size_t i = 0; i < fl->len; i++) {
            if (pfds[i].revents & (POLLRDNORM | POLLHUP | POLLERR)) {
                lumen_list_push(out, lumen_from_int((int64_t)pfds[i].fd));
            }
        }
    }
    free(pfds);
#else
    struct pollfd *pfds = (struct pollfd *)calloc(fl->len, sizeof(struct pollfd));
    if (!pfds) return out;
    int sockets = 0;
    for (size_t i = 0; i < fl->len; i++) {
        pfds[i].fd = (int)lumen_to_int(fl->items[i]);
        pfds[i].events = POLLIN;
        sockets += pfds[i].fd >= 0;
    }
    if (!sockets) { free(pfds); return out; }   /* poll() would only wait */
    int r = poll(pfds, (nfds_t)fl->len, ms < 0 ? -1 : (ms > INT_MAX ? INT_MAX : (int)ms));
    if (r > 0) {
        for (size_t i = 0; i < fl->len; i++) {
            if (pfds[i].revents & (POLLIN | POLLHUP | POLLERR)) {
                lumen_list_push(out, lumen_from_int((int64_t)pfds[i].fd));
            }
        }
    }
    free(pfds);
#endif
    return out;
}

/* Held while the TLS library is loaded: a second thread must not see half of it. */
static LumenLock l2b_tls_lock = LUMEN_LOCK_INIT;

#ifdef _WIN32

/* Minimal Schannel TLS client over runtime-loaded secur32.dll */
typedef struct { uintptr_t dwLower, dwUpper; } L2SecHandle;
typedef struct { DWORD LowPart; LONG HighPart; } L2TimeStamp;
typedef struct { uint32_t cbBuffer; uint32_t BufferType; void *pvBuffer; } L2SecBuffer;
typedef struct { uint32_t ulVersion; uint32_t cBuffers; L2SecBuffer *pBuffers; } L2SecBufferDesc;
typedef struct {
    uint32_t dwVersion, cCreds; const void *paCred; void *hRootStore;
    uint32_t cMappers; const void *aphMappers; uint32_t cSupportedAlgs;
    const uint32_t *palgSupportedAlgs; uint32_t grbitEnabledProtocols,
    dwMinimumCipherStrength, dwMaximumCipherStrength, dwSessionLifespan,
    dwFlags, dwCredFormat;
} L2SchannelCred;
/* SCH_CREDENTIALS, which Windows 10 1809 and later take. */
typedef struct {
    uint32_t dwVersion, dwCredFormat, cCreds; const void *paCred; void *hRootStore;
    uint32_t cMappers; const void *aphMappers;
    uint32_t dwSessionLifespan, dwFlags, cTlsParameters; void *pTlsParameters;
} L2SchCredentials;
typedef struct { uint32_t cbHeader, cbTrailer, cbMaximumMessage, cBuffers, cbBlockSize; } L2StreamSizes;
typedef int32_t (WINAPI *L2_AcqCredA)(const char*,const char*,uint32_t,const void*,const void*,const void*,const void*,L2SecHandle*,L2TimeStamp*);
typedef int32_t (WINAPI *L2_InitSecA)(const L2SecHandle*,const L2SecHandle*,const char*,uint32_t,uint32_t,uint32_t,L2SecBufferDesc*,uint32_t,L2SecHandle*,L2SecBufferDesc*,uint32_t*,L2TimeStamp*);
typedef int32_t (WINAPI *L2_QryAttrA)(const L2SecHandle*,uint32_t,void*);
typedef int32_t (WINAPI *L2_Encrypt)(const L2SecHandle*,uint32_t,L2SecBufferDesc*,uint32_t);
typedef int32_t (WINAPI *L2_Decrypt)(const L2SecHandle*,L2SecBufferDesc*,uint32_t,uint32_t*);
typedef int32_t (WINAPI *L2_FreeH)(L2SecHandle*);
typedef int32_t (WINAPI *L2_FreeB)(void*);
typedef int32_t (WINAPI *L2_Apply)(L2SecHandle*,L2SecBufferDesc*);
typedef struct {
    int loaded; L2_AcqCredA acq; L2_InitSecA init; L2_QryAttrA qry;
    L2_Encrypt enc; L2_Decrypt dec; L2_FreeH del_ctx; L2_FreeH free_cred; L2_FreeB free_buf;
    L2_Apply apply;
} L2SecApi;
static L2SecApi l2b_sec = {0};
/* Under l2b_tls_lock. */
static int l2b_load_sec_once(void) {
    if (l2b_sec.loaded) return l2b_sec.acq != NULL;
    l2b_sec.loaded = 1;
    HMODULE m = system_library("secur32.dll");
    if (!m) return 0;
    l2b_sec.acq = (L2_AcqCredA)(void *)GetProcAddress(m, "AcquireCredentialsHandleA");
    l2b_sec.init = (L2_InitSecA)(void *)GetProcAddress(m, "InitializeSecurityContextA");
    l2b_sec.qry = (L2_QryAttrA)(void *)GetProcAddress(m, "QueryContextAttributesA");
    l2b_sec.enc = (L2_Encrypt)(void *)GetProcAddress(m, "EncryptMessage");
    l2b_sec.dec = (L2_Decrypt)(void *)GetProcAddress(m, "DecryptMessage");
    l2b_sec.del_ctx = (L2_FreeH)(void *)GetProcAddress(m, "DeleteSecurityContext");
    l2b_sec.free_cred = (L2_FreeH)(void *)GetProcAddress(m, "FreeCredentialsHandle");
    l2b_sec.free_buf = (L2_FreeB)(void *)GetProcAddress(m, "FreeContextBuffer");
    l2b_sec.apply = (L2_Apply)(void *)GetProcAddress(m, "ApplyControlToken");
    if (!l2b_sec.acq || !l2b_sec.init || !l2b_sec.qry || !l2b_sec.enc || !l2b_sec.dec || !l2b_sec.del_ctx || !l2b_sec.free_cred || !l2b_sec.free_buf || !l2b_sec.apply) {
        l2b_sec.acq = NULL; return 0;
    }
    return 1;
}
static int l2b_load_sec(void) {
    lumen_lock_acq(&l2b_tls_lock);
    int ok = l2b_load_sec_once();
    lumen_lock_rel(&l2b_tls_lock);
    return ok;
}
#define L2_TLS_REQUEST 0x0000811cU
#define L2_TLS_CUT ((int32_t)0x80090304)   /* the connection ended in the handshake */

/* 0 if the certificate of the server is for `host` and signed by one of
   `authorities` or by an authority of the system, else the error. */
static int32_t l2b_schannel_check(const L2SecHandle *ctx, void *authorities, const char *host) {
    const L2Certificate *certificate = NULL;
    int32_t st = l2b_sec.qry(ctx, 0x53 /* the certificate of the peer */, (void *)&certificate);
    if (st != 0 || !certificate) return st ? st : L2_TLS_CUT;
    st = (int32_t)l2b_certificate_error(authorities, certificate, host);
    l2b_crypt.free_certificate(certificate);
    return st;
}

/* One step of a handshake with the bytes of the peer at p + *at, of which it
   leaves what it did not use. Returns 0 at the end, 0x00090312 when another
   step has to follow, 0x80090318 when the message is not complete, or the
   error. */
static int32_t l2b_schannel_step(SOCKET s, const char *host, L2SecHandle *cred, L2SecHandle *ctx, int first,
                                 uint8_t *p, size_t *at, size_t *len) {
    L2SecBuffer ins[2] = { {(uint32_t)*len, 2, *len ? p + *at : NULL}, {0, 0, NULL} };
    L2SecBufferDesc ind = {0, 2, ins};
    L2SecBuffer outb = {0, 2, NULL};
    L2SecBufferDesc outd = {0, 1, &outb};
    L2TimeStamp until = {0, 0};
    uint32_t attrs = 0;
    int32_t st = l2b_sec.init(cred, first ? NULL : ctx, host, L2_TLS_REQUEST, 0, 0, first ? NULL : &ind, 0, ctx, &outd, &attrs, &until);
    if (outb.pvBuffer) {
        int sent = !outb.cbBuffer || l2b_send_all(s, (const uint8_t *)outb.pvBuffer, outb.cbBuffer);
        l2b_sec.free_buf(outb.pvBuffer);
        if (!sent) return L2_TLS_CUT;
    }
    if (st != (int32_t)0x80090318) {
        size_t rest = ins[1].BufferType == 5 && ins[1].cbBuffer <= *len ? ins[1].cbBuffer : 0;
        *at += *len - rest;
        *len = rest;
    }
    return st;
}

/* Makes the connected `s` a TLS connection to `host`, whose certificate is
   checked. Returns 0 or the error; `cred` and `ctx` are only in use after a 0.
   What the server sent after the handshake is in `inb`. */
static int32_t l2b_schannel_open(SOCKET s, const char *host, int trust_private, L2SecHandle *cred, L2SecHandle *ctx, L2BBuf *inb) {
    static const char package[] = "Microsoft Unified Security Protocol Provider";
    void *authorities = trust_private ? l2b_private_authorities() : NULL;
    /* Schannel checks the certificate, unless the program has to (0x8). */
    uint32_t flags = 0x10U | 0x80U | (authorities ? 0x8U : 0);
    L2TimeStamp ts = {0, 0};
    /* Only the newer structure allows TLS 1.3; an older Windows refuses it. */
    L2SchCredentials newer; memset(&newer, 0, sizeof newer);
    newer.dwVersion = 5; newer.dwFlags = flags;
    int32_t st = l2b_sec.acq(NULL, package, 2, NULL, &newer, NULL, NULL, cred, &ts);
    if (st != 0) {
        L2SchannelCred older; memset(&older, 0, sizeof older);
        older.dwVersion = 4; older.dwFlags = flags;
        st = l2b_sec.acq(NULL, package, 2, NULL, &older, NULL, NULL, cred, &ts);
    }
    int has_cred = st == 0, has_ctx = 0;
    while (has_cred) {
        size_t used = 0;
        st = l2b_schannel_step(s, host, cred, ctx, !has_ctx, inb->p, &used, &inb->len);
        has_ctx = 1;
        if (used && inb->len) memmove(inb->p, inb->p + used, inb->len);
        if (st != (int32_t)0x80090318 && st != 0x00090312) break;
        if (st == 0x00090312 && inb->len > 0) continue;
        uint8_t tmp[4096]; int r = recv(s, (char *)tmp, sizeof tmp, 0);
        if (r <= 0) { st = L2_TLS_CUT; break; }
        l2b_mem(inb, tmp, (size_t)r);
    }
    if (authorities) {
        if (st == 0) st = l2b_schannel_check(ctx, authorities, host);
        l2b_crypt.close_store(authorities, 0);
    }
    if (st != 0) {
        if (has_ctx) l2b_sec.del_ctx(ctx);
        if (has_cred) l2b_sec.free_cred(cred);
    }
    return st;
}

#else
/* Runtime-loaded OpenSSL TLS client for POSIX (zero link-time external deps). */
typedef const void *(*L2SslMethodFn)(void);
typedef void *(*L2SslCtxNewFn)(const void *);
typedef void (*L2SslCtxFreeFn)(void *);
typedef int (*L2SslCtxSetPathsFn)(void *);
typedef void (*L2SslCtxSetVerifyFn)(void *, int, void *);
typedef void *(*L2SslNewFn)(void *);
typedef void (*L2SslFreeFn)(void *);
typedef int (*L2SslSetFdFn)(void *, int);
typedef int (*L2SslConnectFn)(void *);
typedef int (*L2SslReadFn)(void *, void *, int);
typedef int (*L2SslWriteFn)(void *, const void *, int);
typedef int (*L2SslShutdownFn)(void *);
typedef long (*L2SslCtrlFn)(void *, int, long, void *);
typedef int (*L2SslSet1HostFn)(void *, const char *);
typedef int (*L2SslGetErrorFn)(const void *, int);
typedef long (*L2SslVerifyResultFn)(const void *);
typedef void (*L2ErrClearFn)(void);
typedef struct {
    int loaded;
    L2SslMethodFn tls_client_method;
    L2SslCtxNewFn ctx_new;
    L2SslCtxFreeFn ctx_free;
    L2SslCtxSetPathsFn ctx_default_paths;
    L2SslCtxSetVerifyFn ctx_set_verify;
    L2SslNewFn ssl_new;
    L2SslFreeFn ssl_free;
    L2SslSetFdFn ssl_set_fd;
    L2SslConnectFn ssl_connect;
    L2SslReadFn ssl_read;
    L2SslWriteFn ssl_write;
    L2SslShutdownFn ssl_shutdown;
    L2SslCtrlFn ssl_ctrl;
    L2SslSet1HostFn ssl_set1_host;
    L2SslGetErrorFn ssl_get_error;
    L2SslVerifyResultFn ssl_verify_result;
    L2ErrClearFn err_clear;
} L2OpenSslApi;
static L2OpenSslApi l2b_ossl = {0};
enum { WSS_CONNECT, WSS_READ, WSS_WRITE, WSS_GOODBYE };
/* One call of OpenSSL. A write to a connection that the peer closed raises
   SIGPIPE, which would end the program, and each of them can write. */
static int l2b_ossl_call(void *ssl, int what, void *p, int n) {
#ifndef SO_NOSIGPIPE
    sigset_t pipe, before, pending;
    sigemptyset(&pipe);
    sigaddset(&pipe, SIGPIPE);
    pthread_sigmask(SIG_BLOCK, &pipe, &before);
    sigemptyset(&pending);
    sigpending(&pending);
    int was_pending = sigismember(&pending, SIGPIPE) == 1;
#endif
    int done = what == WSS_CONNECT ? l2b_ossl.ssl_connect(ssl)
        : what == WSS_READ ? l2b_ossl.ssl_read(ssl, p, n)
        : what == WSS_WRITE ? l2b_ossl.ssl_write(ssl, p, n)
        : l2b_ossl.ssl_shutdown(ssl);
#ifndef SO_NOSIGPIPE
    int error = errno;   /* SSL_get_error reads it */
    if (!was_pending) {
        struct timespec now = {0, 0};
        while (sigtimedwait(&pipe, NULL, &now) < 0 && errno == EINTR) {}
    }
    pthread_sigmask(SIG_SETMASK, &before, NULL);
    errno = error;
#endif
    return done;
}
GC_WAITING(int, ossl_connect, (void *ssl), l2b_ossl_call(ssl, WSS_CONNECT, NULL, 0))
GC_WAITING(int, ossl_read, (void *ssl, void *p, int n), l2b_ossl_call(ssl, WSS_READ, p, n))
GC_WAITING_ON(int, ossl_write, (void *ssl, const void *p, int n), l2b_ossl_call(ssl, WSS_WRITE, (void *)(uintptr_t)p, n), p)
/* Under l2b_tls_lock. */
static int l2b_load_openssl_once(void) {
    if (l2b_ossl.loaded) return l2b_ossl.ssl_new != NULL;
    l2b_ossl.loaded = 1;
    static const char *CANDS[] = { "libssl.so.3", "libssl.so.1.1", "libssl.so", "libssl.dylib" };
    void *h = NULL;
    for (size_t i = 0; i < sizeof(CANDS)/sizeof(CANDS[0]); i++) {
        h = dlopen(CANDS[i], RTLD_LAZY);
        if (h) break;
    }
    if (!h) return 0;
    typedef int (*L2OsslInitFn)(uint64_t, const void *);
    L2OsslInitFn init_fn = (L2OsslInitFn)(uintptr_t)dlsym(h, "OPENSSL_init_ssl");
    if (init_fn) init_fn(0, NULL);
    l2b_ossl.tls_client_method = (L2SslMethodFn)(uintptr_t)dlsym(h, "TLS_client_method");
    if (!l2b_ossl.tls_client_method) l2b_ossl.tls_client_method = (L2SslMethodFn)(uintptr_t)dlsym(h, "SSLv23_client_method");
    l2b_ossl.ctx_new = (L2SslCtxNewFn)(uintptr_t)dlsym(h, "SSL_CTX_new");
    l2b_ossl.ctx_free = (L2SslCtxFreeFn)(uintptr_t)dlsym(h, "SSL_CTX_free");
    l2b_ossl.ctx_default_paths = (L2SslCtxSetPathsFn)(uintptr_t)dlsym(h, "SSL_CTX_set_default_verify_paths");
    l2b_ossl.ctx_set_verify = (L2SslCtxSetVerifyFn)(uintptr_t)dlsym(h, "SSL_CTX_set_verify");
    l2b_ossl.ssl_new = (L2SslNewFn)(uintptr_t)dlsym(h, "SSL_new");
    l2b_ossl.ssl_free = (L2SslFreeFn)(uintptr_t)dlsym(h, "SSL_free");
    l2b_ossl.ssl_set_fd = (L2SslSetFdFn)(uintptr_t)dlsym(h, "SSL_set_fd");
    l2b_ossl.ssl_connect = (L2SslConnectFn)(uintptr_t)dlsym(h, "SSL_connect");
    l2b_ossl.ssl_read = (L2SslReadFn)(uintptr_t)dlsym(h, "SSL_read");
    l2b_ossl.ssl_write = (L2SslWriteFn)(uintptr_t)dlsym(h, "SSL_write");
    l2b_ossl.ssl_shutdown = (L2SslShutdownFn)(uintptr_t)dlsym(h, "SSL_shutdown");
    l2b_ossl.ssl_ctrl = (L2SslCtrlFn)(uintptr_t)dlsym(h, "SSL_ctrl");
    l2b_ossl.ssl_set1_host = (L2SslSet1HostFn)(uintptr_t)dlsym(h, "SSL_set1_host");
    l2b_ossl.ssl_get_error = (L2SslGetErrorFn)(uintptr_t)dlsym(h, "SSL_get_error");
    l2b_ossl.ssl_verify_result = (L2SslVerifyResultFn)(uintptr_t)dlsym(h, "SSL_get_verify_result");
    l2b_ossl.err_clear = (L2ErrClearFn)(uintptr_t)dlsym(h, "ERR_clear_error");   /* of libcrypto, which libssl needs */
    if (!l2b_ossl.tls_client_method || !l2b_ossl.ctx_new || !l2b_ossl.ctx_free ||
        !l2b_ossl.ssl_new || !l2b_ossl.ssl_free || !l2b_ossl.ssl_set_fd ||
        !l2b_ossl.ssl_connect || !l2b_ossl.ssl_read || !l2b_ossl.ssl_write) {
        l2b_ossl.ssl_new = NULL;
        return 0;
    }
    return 1;
}
static int l2b_load_openssl(void) {
    lumen_lock_acq(&l2b_tls_lock);
    int ok = l2b_load_openssl_once();
    lumen_lock_rel(&l2b_tls_lock);
    return ok;
}
/* A TLS client on the connected `fd` that checks the certificate and the name
   of the server. Returns 0 without memory. */
static int l2b_ossl_prepare(int fd, const char *host, void **out_ctx, void **out_ssl) {
    void *ctx = l2b_ossl.ctx_new(l2b_ossl.tls_client_method());
    if (!ctx) return 0;
    if (l2b_ossl.ctx_default_paths) l2b_ossl.ctx_default_paths(ctx);
    if (l2b_ossl.ctx_set_verify) l2b_ossl.ctx_set_verify(ctx, 1, NULL);
    void *ssl = l2b_ossl.ssl_new(ctx);
    if (!ssl) { l2b_ossl.ctx_free(ctx); return 0; }
    l2b_ossl.ssl_set_fd(ssl, fd);
    if (l2b_ossl.ssl_ctrl) l2b_ossl.ssl_ctrl(ssl, 55 /* SSL_CTRL_SET_TLSEXT_HOSTNAME */, 0, (void *)(uintptr_t)host);
    if (l2b_ossl.ssl_set1_host && !l2b_ossl.ssl_set1_host(ssl, host)) {
        l2b_ossl.ssl_free(ssl); l2b_ossl.ctx_free(ctx); return 0;
    }
    *out_ctx = ctx; *out_ssl = ssl;
    return 1;
}
static int l2b_posix_tls_open(const char *host, uint16_t port, int64_t timeout_ms, int *out_fd, void **out_ctx, void **out_ssl) {
    if (!l2b_load_openssl()) return 0;
    LumenSock fd = l2b_tcp_connect_any(host, port);
    if (fd == LUMEN_BAD_SOCK) return 0;
    if (timeout_ms > 0) {
        struct timeval tv;
        tv.tv_sec = (long)(timeout_ms / 1000);
        tv.tv_usec = (long)((timeout_ms % 1000) * 1000);
        setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
        setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof tv);
    }
    void *ctx = NULL, *ssl = NULL;
    if (!l2b_ossl_prepare(fd, host, &ctx, &ssl)) { lumen_sock_close(fd); return 0; }
    if (gc_ossl_connect(ssl) != 1) {
        l2b_ossl.ssl_free(ssl); l2b_ossl.ctx_free(ctx); lumen_sock_close(fd); return 0;
    }
    *out_fd = fd; *out_ctx = ctx; *out_ssl = ssl;
    return 1;
}
#endif
