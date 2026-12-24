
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
    if (!l2b_addr6(lumen_cstr(hv), (int)lumen_to_int(pv), &sa)) return lumen_from_int(-1);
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
    if (!l2b_addr6(lumen_cstr(hv), (int)lumen_to_int(pv), &sa)) return lumen_from_int(-1);
    LumenSock s = socket(AF_INET6, SOCK_STREAM, IPPROTO_TCP);
    if (s == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    if (connect(s, (struct sockaddr *)&sa, sizeof sa) != 0) { lumen_sock_close(s); return lumen_from_int(-1); }
    return lumen_from_int((int64_t)s);
}
LumenVal lumen_net_udp_bind6(LumenVal hv, LumenVal pv) {
    const char *h = lumen_cstr(hv); int p = (int)lumen_to_int(pv);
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
    const char *host = lumen_cstr(hv);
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
LumenVal lumen_net_unix_listen(LumenVal pv) {
    net_start();
    size_t pn = 0; const char *path = rt_str_ptr(pv, &pn);
    if (pn == 0 || pn >= 107) return lumen_from_int(-1);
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
    if (pn == 0 || pn >= 107) return lumen_from_int(-1);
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
typedef struct {
    int active; SOCKET sock; L2SecHandle cred; L2SecHandle ctx; L2StreamSizes sizes;
    uint8_t *extra; size_t extra_len, extra_cap;
} L2TlsSlot;
static L2TlsSlot *l2b_tls[LUMEN_HANDLE_SLOTS]; static size_t l2b_tls_cap = 0;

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

/* Makes the connected `s` a TLS connection to `host`, whose certificate is
   checked. Returns 0 or the error; `cred` and `ctx` are only in use after a 0.
   What the server sent after the handshake is in `inb`. */
static int32_t l2b_schannel_open(SOCKET s, const char *host, int trust_private, L2SecHandle *cred, L2SecHandle *ctx, L2BBuf *inb) {
    void *authorities = trust_private ? l2b_private_authorities() : NULL;
    L2SchannelCred cfg; memset(&cfg, 0, sizeof cfg);
    /* Schannel checks the certificate, unless the program has to (0x8). */
    cfg.dwVersion = 4; cfg.dwFlags = 0x10U | 0x80U | (authorities ? 0x8U : 0);
    L2TimeStamp ts = {0, 0};
    int32_t st = l2b_sec.acq(NULL, "Microsoft Unified Security Protocol Provider", 2, NULL, &cfg, NULL, NULL, cred, &ts);
    int has_cred = st == 0, has_ctx = 0;
    while (has_cred) {
        L2SecBuffer ins[2] = { {(uint32_t)inb->len, 2, inb->len ? inb->p : NULL}, {0, 0, NULL} };
        L2SecBufferDesc ind = {0, 2, ins};
        L2SecBuffer outb = {0, 2, NULL};
        L2SecBufferDesc outd = {0, 1, &outb};
        uint32_t attrs = 0;
        st = l2b_sec.init(cred, has_ctx ? ctx : NULL, host, L2_TLS_REQUEST, 0, 0, has_ctx ? &ind : NULL, 0, ctx, &outd, &attrs, &ts);
        has_ctx = 1;
        if (outb.cbBuffer > 0 && outb.pvBuffer) {
            int sent = l2b_send_all(s, (const uint8_t *)outb.pvBuffer, outb.cbBuffer);
            l2b_sec.free_buf(outb.pvBuffer);
            if (!sent) { st = L2_TLS_CUT; break; }
        }
        if (st != (int32_t)0x80090318) {
            if (ins[1].BufferType == 5 && ins[1].cbBuffer > 0 && ins[1].cbBuffer <= inb->len) {
                size_t rem = ins[1].cbBuffer;
                memmove(inb->p, inb->p + (inb->len - rem), rem); inb->len = rem;
            } else { inb->len = 0; }
            if (st != 0x00090312) break;
            if (inb->len > 0) continue;
        }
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

LumenVal lumen_net_tls_connect(LumenVal hv, LumenVal pv) {
    if (!l2b_load_sec()) return lumen_from_int(-1);
    const char *host = lumen_cstr(hv); uint16_t port = (uint16_t)lumen_to_int(pv);
    SOCKET s = l2b_tcp_connect_any(host, port);
    if (s == INVALID_SOCKET) return lumen_from_int(-1);
    L2SecHandle cred = {0, 0}, ctx = {0, 0};
    L2BBuf inb; l2b_init(&inb);
    if (l2b_schannel_open(s, host, 0, &cred, &ctx, &inb) != 0) {
        closesocket(s); rt_scratch_free(inb.p); return lumen_from_int(-1);
    }
    L2StreamSizes sizes; memset(&sizes, 0, sizeof sizes);
    l2b_sec.qry(&ctx, 4, &sizes);
    lumen_lock_acq(&lumen_slot_tables_lock);
    size_t idx = 0;
    for (size_t i = 1; i < l2b_tls_cap; i++) if (!l2b_tls[i]->active) { idx = i; break; }
    if (!idx) {
        size_t nc = l2b_tls_cap ? l2b_tls_cap * 2 : 16;
        if (nc > LUMEN_HANDLE_SLOTS) nc = LUMEN_HANDLE_SLOTS;
        if (l2b_tls_cap >= nc) lumen_die_unlock(&lumen_slot_tables_lock, "too many open handles");
        for (size_t j = l2b_tls_cap; j < nc; j++) { l2b_tls[j] = (L2TlsSlot *)calloc(1, sizeof(L2TlsSlot)); if (!l2b_tls[j]) lumen_die_unlock(&lumen_slot_tables_lock, "out of memory"); }
        idx = l2b_tls_cap ? l2b_tls_cap : 1; l2b_tls_cap = nc;
    }
    l2b_tls[idx]->active = 1; l2b_tls[idx]->sock = s; l2b_tls[idx]->cred = cred;
    l2b_tls[idx]->ctx = ctx; l2b_tls[idx]->sizes = sizes;
    l2b_tls[idx]->extra = rt_scratch_forget(inb.p); l2b_tls[idx]->extra_len = inb.len; l2b_tls[idx]->extra_cap = inb.cap;
    lumen_lock_rel(&lumen_slot_tables_lock);
    return lumen_from_int((int64_t)idx);
}

LumenVal lumen_net_tls_send(LumenVal hv, LumenVal dv) {
    int64_t h = lumen_to_int(hv);
    if (h <= 0 || (size_t)h >= l2b_tls_cap || !l2b_tls[h]->active || !l2b_load_sec()) return lumen_from_int(-1);
    L2TlsSlot *sl = l2b_tls[h];
    size_t dn = 0; const uint8_t *d = (const uint8_t *)rt_str_ptr(dv, &dn);
    size_t maxm = sl->sizes.cbMaximumMessage > 1024 ? sl->sizes.cbMaximumMessage : 1024;
    size_t off = 0;
    while (off < dn) {
        size_t ch = dn - off < maxm ? dn - off : maxm;
        size_t hsz = sl->sizes.cbHeader, tsz = sl->sizes.cbTrailer;
        uint8_t *io = (uint8_t *)rt_alloc(hsz + ch + tsz);
        memcpy(io + hsz, d + off, ch);
        L2SecBuffer bufs[4] = {
            {(uint32_t)hsz, 7, io}, {(uint32_t)ch, 1, io + hsz},
            {(uint32_t)tsz, 6, io + hsz + ch}, {0, 0, NULL}
        };
        L2SecBufferDesc desc = {0, 4, bufs};
        if (l2b_sec.enc(&sl->ctx, 0, &desc, 0) != 0) { free(io); return lumen_from_int(-1); }
        size_t tot = bufs[0].cbBuffer + bufs[1].cbBuffer + bufs[2].cbBuffer;
        int ok = l2b_send_all(sl->sock, io, tot);
        free(io);
        if (!ok) return lumen_from_int(-1);
        off += ch;
    }
    return lumen_from_int((int64_t)dn);
}

LumenVal lumen_net_tls_recv(LumenVal hv, LumenVal mv) {
    int64_t h = lumen_to_int(hv);
    if (h <= 0 || (size_t)h >= l2b_tls_cap || !l2b_tls[h]->active || !l2b_load_sec()) return lumen_str_new("");
    L2TlsSlot *sl = l2b_tls[h];
    int64_t maxb = lumen_to_int(mv); if (maxb < 0) maxb = 0;
    for (;;) {
        if (sl->extra_len > 0) {
            L2SecBuffer bufs[4] = { {(uint32_t)sl->extra_len, 1, sl->extra}, {0,0,NULL}, {0,0,NULL}, {0,0,NULL} };
            L2SecBufferDesc desc = {0, 4, bufs};
            int32_t rc = l2b_sec.dec(&sl->ctx, &desc, 0, NULL);
            if (rc == 0) {
                L2BBuf out; l2b_init(&out);
                uint8_t *ne = NULL; size_t nel = 0;
                for (int i = 0; i < 4; i++) {
                    if (bufs[i].BufferType == 1 && bufs[i].cbBuffer > 0 && bufs[i].pvBuffer) l2b_mem(&out, bufs[i].pvBuffer, bufs[i].cbBuffer);
                    else if (bufs[i].BufferType == 5 && bufs[i].cbBuffer > 0 && bufs[i].pvBuffer) {
                        nel = bufs[i].cbBuffer; ne = (uint8_t *)rt_alloc(nel); memcpy(ne, bufs[i].pvBuffer, nel);
                    }
                }
                free(sl->extra); sl->extra = ne; sl->extra_len = nel; sl->extra_cap = nel;
                size_t retl = out.len > (size_t)maxb ? (size_t)maxb : out.len;
                LumenVal v = lumen_str_new_len((const char *)out.p, retl);
                rt_scratch_free(out.p); return v;
            }
            if (rc != (int32_t)0x80090318) { sl->extra_len = 0; return lumen_str_new(""); }
        }
        uint8_t tmp[4096]; int r = recv(sl->sock, (char *)tmp, sizeof tmp, 0);
        if (r <= 0) return lumen_str_new("");
        if (sl->extra_len + (size_t)r > sl->extra_cap) {
            while (sl->extra_cap < sl->extra_len + (size_t)r) sl->extra_cap = sl->extra_cap ? sl->extra_cap * 2 : 4096;
            sl->extra = (uint8_t *)rt_grow(sl->extra, sl->extra_cap);
        }
        memcpy(sl->extra + sl->extra_len, tmp, (size_t)r); sl->extra_len += (size_t)r;
    }
}

LumenVal lumen_net_tls_close(LumenVal hv) {
    int64_t h = lumen_to_int(hv);
    if (h > 0 && (size_t)h < l2b_tls_cap && l2b_tls[h]->active && l2b_load_sec()) {
        l2b_sec.del_ctx(&l2b_tls[h]->ctx);
        l2b_sec.free_cred(&l2b_tls[h]->cred);
        closesocket(l2b_tls[h]->sock);
        free(l2b_tls[h]->extra);
        memset(l2b_tls[h], 0, sizeof(L2TlsSlot));
    }
    return lumen_nil();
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
GC_WAITING(int, ossl_connect, (void *ssl), l2b_ossl.ssl_connect(ssl))
GC_WAITING(int, ossl_read, (void *ssl, void *p, int n), l2b_ossl.ssl_read(ssl, p, n))
GC_WAITING_ON(int, ossl_write, (void *ssl, const void *p, int n), l2b_ossl.ssl_write(ssl, p, n), p)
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
typedef struct { int active; int sock; void *ctx; void *ssl; } L2PosixTlsSlot;
static L2PosixTlsSlot *l2b_ptls[LUMEN_HANDLE_SLOTS]; static size_t l2b_ptls_cap = 0;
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
LumenVal lumen_net_tls_connect(LumenVal hv, LumenVal pv) {
    const char *host = lumen_cstr(hv); uint16_t port = (uint16_t)lumen_to_int(pv);
    int fd = -1; void *ctx = NULL, *ssl = NULL;
    if (!l2b_posix_tls_open(host, port, 0, &fd, &ctx, &ssl)) return lumen_from_int(-1);
    lumen_lock_acq(&lumen_slot_tables_lock);
    size_t idx = 0;
    for (size_t i = 1; i < l2b_ptls_cap; i++) if (!l2b_ptls[i]->active) { idx = i; break; }
    if (!idx) {
        size_t nc = l2b_ptls_cap ? l2b_ptls_cap * 2 : 16;
        if (nc > LUMEN_HANDLE_SLOTS) nc = LUMEN_HANDLE_SLOTS;
        if (l2b_ptls_cap >= nc) lumen_die_unlock(&lumen_slot_tables_lock, "too many open handles");
        for (size_t j = l2b_ptls_cap; j < nc; j++) { l2b_ptls[j] = (L2PosixTlsSlot *)calloc(1, sizeof(L2PosixTlsSlot)); if (!l2b_ptls[j]) lumen_die_unlock(&lumen_slot_tables_lock, "out of memory"); }
        idx = l2b_ptls_cap ? l2b_ptls_cap : 1; l2b_ptls_cap = nc;
    }
    l2b_ptls[idx]->active = 1; l2b_ptls[idx]->sock = fd; l2b_ptls[idx]->ctx = ctx; l2b_ptls[idx]->ssl = ssl;
    lumen_lock_rel(&lumen_slot_tables_lock);
    return lumen_from_int((int64_t)idx);
}
LumenVal lumen_net_tls_send(LumenVal hv, LumenVal dv) {
    int64_t h = lumen_to_int(hv);
    if (h <= 0 || (size_t)h >= l2b_ptls_cap || !l2b_ptls[h]->active || !l2b_load_openssl()) return lumen_from_int(-1);
    size_t dn = 0; const char *d = rt_str_ptr(dv, &dn);
    size_t off = 0;
    while (off < dn) {
        int ch = (dn - off) > 16384 ? 16384 : (int)(dn - off);
        int w = gc_ossl_write(l2b_ptls[h]->ssl, d + off, ch);
        if (w <= 0) return lumen_from_int(-1);
        off += (size_t)w;
    }
    return lumen_from_int((int64_t)dn);
}
LumenVal lumen_net_tls_recv(LumenVal hv, LumenVal mv) {
    int64_t h = lumen_to_int(hv);
    if (h <= 0 || (size_t)h >= l2b_ptls_cap || !l2b_ptls[h]->active || !l2b_load_openssl()) return lumen_str_new("");
    int64_t maxb = lumen_to_int(mv);
    if (maxb <= 0) return lumen_str_new("");
    if (maxb > 1048576) maxb = 1048576;
    char *buf = (char *)malloc((size_t)maxb);
    if (!buf) return lumen_str_new("");
    int r = gc_ossl_read(l2b_ptls[h]->ssl, buf, (int)maxb);
    LumenVal v = r > 0 ? lumen_str_new_len(buf, (size_t)r) : lumen_str_new("");
    free(buf);
    return v;
}
LumenVal lumen_net_tls_close(LumenVal hv) {
    int64_t h = lumen_to_int(hv);
    if (h > 0 && (size_t)h < l2b_ptls_cap && l2b_ptls[h]->active) {
        if (l2b_ossl.ssl_shutdown && l2b_ptls[h]->ssl) l2b_ossl.ssl_shutdown(l2b_ptls[h]->ssl);
        if (l2b_ossl.ssl_free && l2b_ptls[h]->ssl) l2b_ossl.ssl_free(l2b_ptls[h]->ssl);
        if (l2b_ossl.ctx_free && l2b_ptls[h]->ctx) l2b_ossl.ctx_free(l2b_ptls[h]->ctx);
        lumen_sock_close(l2b_ptls[h]->sock);
        memset(l2b_ptls[h], 0, sizeof(L2PosixTlsSlot));
    }
    return lumen_nil();
}
#endif
