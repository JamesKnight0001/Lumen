
/* net: Winsock2 TCP/UDP sockets mirroring src/net.rs. A socket is an int handle
 * (-1 = error). recv/recvfrom return text (or nil on error); recvfrom returns a
 * map {data, host, port}. Windows-only (matches interp).
 * DO NOT TOUCH IF YOU DO NOT KNOW WHAT YOU ARE DOING!!!
 * DO NOT RENAME THE FUNCTIONS, THIS FUNCTIONS ARE NAMED LIKE THIS SPECFICALLY,
 * FOR COLLISION WITHIN OTHER FUNCTIONS!!!
 */

LumenVal lumen_map_new(void);
void lumen_map_set(LumenVal mv, LumenVal key, LumenVal val);

#ifdef _WIN32
static int net_started = 0;
static void net_start(void) {
    if (!net_started) {
        WSADATA d;
        WSAStartup(MAKEWORD(2, 2), &d);
        net_started = 1;
    }
}
#else
static void net_start(void) {}
#endif

/* Fill a sockaddr_in for host:port. host "" = INADDR_ANY. Returns 1 on success. */
static int net_addr(const char *host, int port, struct sockaddr_in *sa) {
    memset(sa, 0, sizeof(*sa));
    sa->sin_family = AF_INET;
    sa->sin_port = htons((unsigned short)port);
    if (!host || !host[0]) {
        sa->sin_addr.s_addr = INADDR_ANY;
        return 1;
    }
    struct addrinfo hints, *res = NULL;
    memset(&hints, 0, sizeof(hints));
    hints.ai_family = AF_INET;
    if (getaddrinfo(host, NULL, &hints, &res) != 0 || !res) return 0;
    struct sockaddr_in *r = (struct sockaddr_in *)res->ai_addr;
    sa->sin_addr = r->sin_addr;
    freeaddrinfo(res);
    return 1;
}

static LumenVal net_ipstr(struct in_addr a) {
    unsigned char *o = (unsigned char *)&a.s_addr;
    char buf[32];
    snprintf(buf, sizeof buf, "%u.%u.%u.%u", o[0], o[1], o[2], o[3]);
    return lumen_str_new(buf);
}

/* Pending-connection queue for listeners: the system maximum, which the kernel
   caps at its own limit, so a burst of new clients waits instead of being
   refused while the server is busy. Was 128. */
#ifndef LUMEN_LISTEN_BACKLOG
#define LUMEN_LISTEN_BACKLOG SOMAXCONN
#endif
LumenVal lumen_net_listen(LumenVal host, LumenVal port) {
    net_start();
    LumenSock s = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (s == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    int one = 1;
    setsockopt(s, SOL_SOCKET, SO_REUSEADDR, (const char *)&one, sizeof one);
    struct sockaddr_in sa;
    if (!net_addr(lumen_cstr(host), (int)lumen_to_int(port), &sa)
        || bind(s, (struct sockaddr *)&sa, sizeof sa) != 0
        || listen(s, LUMEN_LISTEN_BACKLOG) != 0) {
        lumen_sock_close(s);
        return lumen_from_int(-1);
    }
    return lumen_from_int((int64_t)s);
}

LumenVal lumen_net_accept(LumenVal sock) {
    LumenSock c = accept((LumenSock)lumen_to_int(sock), NULL, NULL);
    return lumen_from_int(c == LUMEN_BAD_SOCK ? -1 : (int64_t)c);
}

LumenVal lumen_net_connect(LumenVal host, LumenVal port) {
    net_start();
    LumenSock s = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (s == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    struct sockaddr_in sa;
    if (!net_addr(lumen_cstr(host), (int)lumen_to_int(port), &sa)
        || connect(s, (struct sockaddr *)&sa, sizeof sa) != 0) {
        lumen_sock_close(s);
        return lumen_from_int(-1);
    }
    return lumen_from_int((int64_t)s);
}

LumenVal lumen_net_udp(LumenVal host, LumenVal port) {
    net_start();
    LumenSock s = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    if (s == LUMEN_BAD_SOCK) return lumen_from_int(-1);
    const char *h = lumen_cstr(host);
    int p = (int)lumen_to_int(port);
    struct sockaddr_in sa;
    if (!net_addr(h, p, &sa)) { lumen_sock_close(s); return lumen_from_int(-1); }
    if ((h[0] || p != 0) && bind(s, (struct sockaddr *)&sa, sizeof sa) != 0) {
        lumen_sock_close(s);
        return lumen_from_int(-1);
    }
    return lumen_from_int((int64_t)s);
}

LumenVal lumen_net_send(LumenVal sock, LumenVal data) {
    /* send() takes an explicit length: embedded NUL is data, not a terminator
       (LB-09). Only the socket API's int limit applies. */
    size_t slen = 0;
    const char *p = str_bytes(data, &slen);
    int chunk = slen > INT_MAX ? INT_MAX : (int)slen;
    int n = (int)send((LumenSock)lumen_to_int(sock), p, (size_t)chunk, LUMEN_SEND_FLAGS);
    return lumen_from_int((int64_t)n);
}

static int net_recv_max(LumenVal max) {
    int64_t m = is_int(max) ? lumen_to_int(max) : 0;
    if (m < 0) m = 0;
    if (m > INT_MAX) m = INT_MAX;   /* (int)huge was wrapping negative -> clamped to 0 */
    return (int)m;
}

LumenVal lumen_net_recv(LumenVal sock, LumenVal max) {
    int m = net_recv_max(max);
    char *buf = xalloc(lumen_size_add((size_t)m, 1, "network buffer too large"));
    int n = (int)recv((LumenSock)lumen_to_int(sock), buf, (size_t)m, 0);
    if (n < 0) { xfree(buf); return lumen_nil(); }
    buf[n] = '\0';
    LumenVal r = lumen_str_new_len(buf, (size_t)n);
    xfree(buf);
    return r;
}

LumenVal lumen_net_sendto(LumenVal sock, LumenVal data, LumenVal host, LumenVal port) {
    struct sockaddr_in sa;
    if (!net_addr(lumen_cstr(host), (int)lumen_to_int(port), &sa)) return lumen_from_int(-1);
    size_t slen = 0;
    const char *p = str_bytes(data, &slen);
    int chunk = slen > INT_MAX ? INT_MAX : (int)slen;
    int n = (int)sendto((LumenSock)lumen_to_int(sock), p, (size_t)chunk, LUMEN_SEND_FLAGS,
                        (struct sockaddr *)&sa, sizeof sa);
    return lumen_from_int((int64_t)n);
}

LumenVal lumen_net_recvfrom(LumenVal sock, LumenVal max) {
    int m = net_recv_max(max);
    char *buf = xalloc(lumen_size_add((size_t)m, 1, "network buffer too large"));
    struct sockaddr_in from;
    socklen_t flen = (socklen_t)sizeof from;
    memset(&from, 0, sizeof from);
    int n = (int)recvfrom((LumenSock)lumen_to_int(sock), buf, (size_t)m, 0, (struct sockaddr *)&from, &flen);
    if (n < 0) { xfree(buf); return lumen_nil(); }
    buf[n] = '\0';
    LumenVal mp = lumen_map_new();
    lumen_map_set(mp, lumen_str_new("data"), lumen_str_new_len(buf, (size_t)n));
    lumen_map_set(mp, lumen_str_new("host"), net_ipstr(from.sin_addr));
    lumen_map_set(mp, lumen_str_new("port"), lumen_from_int((int64_t)ntohs(from.sin_port)));
    xfree(buf);
    return mp;
}

LumenVal lumen_net_close(LumenVal sock) {
    lumen_sock_close((LumenSock)lumen_to_int(sock));
    return lumen_nil();
}

LumenVal lumen_net_shutdown(LumenVal sock, LumenVal how) {
    int h = (int)lumen_to_int(how);
#ifndef _WIN32
    if (h == 0) h = SHUT_RD;
    else if (h == 1) h = SHUT_WR;
    else if (h == 2) h = SHUT_RDWR;
#endif
    return lumen_from_int((int64_t)shutdown((LumenSock)lumen_to_int(sock), h));
}

LumenVal lumen_net_set_timeout(LumenVal sock, LumenVal ms) {
    LumenSock s = (LumenSock)lumen_to_int(sock);
    int64_t raw_ms = lumen_to_int(ms);
    if (raw_ms < 0) raw_ms = 0;
#ifdef _WIN32
    DWORD t = (DWORD)raw_ms;
    int r1 = setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, (char *)&t, sizeof t);
    int r2 = setsockopt(s, SOL_SOCKET, SO_SNDTIMEO, (char *)&t, sizeof t);
#else
    struct timeval tv;
    tv.tv_sec = (long)(raw_ms / 1000);
    tv.tv_usec = (long)((raw_ms % 1000) * 1000);
    int r1 = setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof tv);
    int r2 = setsockopt(s, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof tv);
#endif
    return lumen_from_int((r1 == 0 && r2 == 0) ? 0 : -1);
}

LumenVal lumen_net_set_blocking(LumenVal sock, LumenVal blocking) {
#ifdef _WIN32
    u_long mode = lumen_to_int(blocking) ? 0 : 1;
    return lumen_from_int((int64_t)ioctlsocket((SOCKET)lumen_to_int(sock), (long)FIONBIO, &mode));
#else
    int fd = (int)lumen_to_int(sock);
    int flags = fcntl(fd, F_GETFL, 0);
    if (flags < 0) return lumen_from_int(-1);
    if (lumen_to_int(blocking)) flags &= ~O_NONBLOCK; else flags |= O_NONBLOCK;
    return lumen_from_int(fcntl(fd, F_SETFL, flags) == 0 ? 0 : -1);
#endif
}

LumenVal lumen_net_set_opt(LumenVal sock, LumenVal name, LumenVal val) {
    LumenSock s = (LumenSock)lumen_to_int(sock);
    const char *n = lumen_cstr(name);
    int v = (int)lumen_to_int(val);
    int level = SOL_SOCKET, opt = -1;
    if (!strcmp(n, "reuseaddr")) opt = SO_REUSEADDR;
    else if (!strcmp(n, "keepalive")) opt = SO_KEEPALIVE;
    else if (!strcmp(n, "broadcast")) opt = SO_BROADCAST;
    else if (!strcmp(n, "sndbuf")) opt = SO_SNDBUF;
    else if (!strcmp(n, "rcvbuf")) opt = SO_RCVBUF;
    else if (!strcmp(n, "nodelay")) { level = IPPROTO_TCP; opt = TCP_NODELAY; }
    else return lumen_from_int(-1);
    return lumen_from_int((int64_t)setsockopt(s, level, opt, (const char *)&v, sizeof v));
}

LumenVal lumen_net_poll(LumenVal sock, LumenVal ms) {
    LumenSock s = (LumenSock)lumen_to_int(sock);
    int64_t t = lumen_to_int(ms);
#ifdef _WIN32
    fd_set rd, wr;
    FD_ZERO(&rd); FD_ZERO(&wr);
    FD_SET(s, &rd); FD_SET(s, &wr);
    struct timeval tv;
    tv.tv_sec = (long)(t / 1000);
    tv.tv_usec = (long)((t % 1000) * 1000);
    int r = select(0, &rd, &wr, NULL, t < 0 ? NULL : &tv);
    if (r < 0) return lumen_from_int(-1);
    int64_t mask = 0;
    if (FD_ISSET(s, &rd)) mask |= 1;
    if (FD_ISSET(s, &wr)) mask |= 2;
    return lumen_from_int(mask);
#else
    struct pollfd pfd;
    pfd.fd = s;
    pfd.events = POLLIN | POLLOUT;
    pfd.revents = 0;
    int r = poll(&pfd, 1, t < 0 ? -1 : (t > INT_MAX ? INT_MAX : (int)t));
    if (r < 0) return lumen_from_int(-1);
    int64_t mask = 0;
    if (pfd.revents & (POLLIN | POLLHUP | POLLERR)) mask |= 1;
    if (pfd.revents & POLLOUT) mask |= 2;
    return lumen_from_int(mask);
#endif
}

LumenVal lumen_net_resolve(LumenVal host) {
    net_start();
    struct sockaddr_in sa;
    if (!net_addr(lumen_cstr(host), 0, &sa) || sa.sin_addr.s_addr == 0) return lumen_nil();
    return net_ipstr(sa.sin_addr);
}

LumenVal lumen_net_local_port(LumenVal sock) {
    struct sockaddr_storage ss;
    socklen_t len = (socklen_t)sizeof ss;
    memset(&ss, 0, sizeof ss);
    if (getsockname((LumenSock)lumen_to_int(sock), (struct sockaddr *)&ss, &len) != 0)
        return lumen_from_int(-1);
    if (ss.ss_family == AF_INET) {
        return lumen_from_int((int64_t)ntohs(((struct sockaddr_in *)&ss)->sin_port));
    }
    if (ss.ss_family == AF_INET6) {
        return lumen_from_int((int64_t)ntohs(((struct sockaddr_in6 *)&ss)->sin6_port));
    }
    return lumen_from_int(-1);
}

LumenVal lumen_net_errno(void) { return lumen_from_int(lumen_sock_errno()); }

static LUMEN_TLS uint64_t lumen_rng_state = 0x9E3779B97F4A7C15ull;
static uint64_t lumen_splitmix64(void) {
    lumen_rng_state += 0x9E3779B97F4A7C15ull;
    uint64_t z = lumen_rng_state;
    z = (z ^ (z >> 30)) * 0xBF58476D1CE4E5B9ull;
    z = (z ^ (z >> 27)) * 0x94D049BB133111EBull;
    return z ^ (z >> 31);
}

LumenVal lumen_rand_seed(LumenVal n) {
    lumen_rng_state = (uint64_t)(is_int(n) ? lumen_to_int(n) : 0);
    return lumen_nil();
}

LumenVal lumen_rand_int(LumenVal lov, LumenVal hiv) {
    int64_t lo = is_int(lov) ? lumen_to_int(lov) : 0;
    int64_t hi = is_int(hiv) ? lumen_to_int(hiv) : 0;
    if (hi < lo) return lumen_from_int(lo);
    /* (uint64_t)hi - (uint64_t)lo does the subtraction in unsigned (well-
       defined wraparound); the old (uint64_t)(hi - lo) was signed UB for
       ranges like [INT64_MIN, INT64_MAX]. When the span covers the full
       uint64 range span + 1 would wrap to 0 (modulo-by-zero UB), so use the
       raw 64-bit draw in that one case. */
    uint64_t span = (uint64_t)hi - (uint64_t)lo;
    uint64_t r = (span == UINT64_MAX) ? lumen_splitmix64()
                                      : lumen_splitmix64() % (span + 1ull);
    return lumen_from_int(lo + (int64_t)r);
}

LumenVal lumen_rand_float(void) {
    uint64_t r = lumen_splitmix64() >> 11;
    return lumen_from_double((double)r / 9007199254740992.0 );
}

LumenVal lumen_time_now(void) {
#ifdef _WIN32
    FILETIME ft;
    GetSystemTimeAsFileTime(&ft);
    ULARGE_INTEGER ticks;
    ticks.LowPart = ft.dwLowDateTime;
    ticks.HighPart = ft.dwHighDateTime;
    const uint64_t unix_epoch_100ns = UINT64_C(116444736000000000);
    if (ticks.QuadPart < unix_epoch_100ns) return lumen_from_int(0);
    return lumen_from_int((int64_t)((ticks.QuadPart - unix_epoch_100ns) / 10000));
#else
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    return lumen_from_int((int64_t)ts.tv_sec * 1000 + ts.tv_nsec / 1000000);
#endif
}

LumenVal lumen_time_format(LumenVal secs) {
    time_t t = (time_t)lumen_double_to_i64(as_num(secs), "time value out of range");
    struct tm tmv = {0};
#ifdef _WIN32
    if (gmtime_s(&tmv, &t) != 0) lumen_die("time value out of range");
#else
    if (!gmtime_r(&t, &tmv)) lumen_die("time value out of range");
#endif
    char buf[32];
    strftime(buf, sizeof buf, "%Y-%m-%d %H:%M:%S", &tmv);
    return lumen_str_new(buf);
}

LumenVal lumen_time_sleep(LumenVal ms) {
    int64_t m = lumen_double_to_i64(as_num(ms), "sleep duration out of range");
    if (m > 0) {
#ifdef _WIN32
        Sleep((unsigned long)m);
#else
        struct timespec req;
        req.tv_sec = m / 1000;
        req.tv_nsec = (m % 1000) * 1000000L;
        nanosleep(&req, NULL);
#endif
    }
    return lumen_nil();
}

LumenVal lumen_map_new(void);
void lumen_map_set(LumenVal mv, LumenVal key, LumenVal val);

typedef struct { char *p; size_t len, cap; } JBuf;
static void jb_init(JBuf *b) { b->cap = 64; b->len = 0; b->p = rt_scratch_add_counted(xalloc(b->cap)); b->p[0] = 0; }
static void jb_putc(JBuf *b, char c) {
    size_t needed = lumen_size_add(b->len, 2, "json output too large");
    if (needed > b->cap) {
        b->cap = lumen_size_capacity(b->cap, needed);
        b->p = rt_scratch_xrealloc(b->p, b->cap);
    }
    b->p[b->len] = c;
    b->len = lumen_size_add(b->len, 1, "json output too large");
    b->p[b->len] = 0;
}
static void jb_puts(JBuf *b, const char *s) {
    size_t n = strlen(s);
    size_t needed = lumen_size_add(lumen_size_add(b->len, n, "json output too large"),
                                   1, "json output too large");
    if (needed > b->cap) {
        b->cap = lumen_size_capacity(b->cap, needed);
        b->p = rt_scratch_xrealloc(b->p, b->cap);
    }
    memcpy(b->p + b->len, s, n);
    b->len = lumen_size_add(b->len, n, "json output too large");
    b->p[b->len] = 0;
}

static void jb_putstr_len(JBuf *b, const char *s, size_t n) {
    jb_putc(b, '"');
    for (size_t i = 0; i < n; i++) {
        unsigned char c = (unsigned char)s[i];
        if (c == '"') { jb_puts(b, "\\\""); }
        else if (c == '\\') { jb_puts(b, "\\\\"); }
        else if (c == '\n') { jb_puts(b, "\\n"); }
        else if (c == '\t') { jb_puts(b, "\\t"); }
        else if (c == 13) { jb_puts(b, "\\" "r"); }
        else if (c == '\b') { jb_puts(b, "\\b"); }
        else if (c == '\f') { jb_puts(b, "\\f"); }
        else if (c < 0x20) { char u[8]; snprintf(u, sizeof u, "\\u%04x", c); jb_puts(b, u); }
        else { jb_putc(b, (char)c); }
    }
    jb_putc(b, '"');
}

static void jb_putstr(JBuf *b, const char *s) {
    jb_putstr_len(b, s, strlen(s));
}

static void json_write(JBuf *b, LumenVal v, int depth) {
    // JSON has no truncation marker; a value nested past this bound is not
    // representable in any practical document. Fail cleanly instead of
    // overflowing the native stack on hostile input (P3-07).
    if (depth > 512) lumen_die("json: value nesting too deep");
    char num[512];
    if (is_int(v)) {
        snprintf(num, sizeof num, "%lld", (long long)lumen_to_int(v));
        jb_puts(b, num);
    } else if (is_double(v)) {
        fmt_double(lumen_to_double(v), num, sizeof num);
        jb_puts(b, num);
    } else if (lumen_is_bool(v)) {
        jb_puts(b, (v & 1) ? "true" : "false");
    } else if (lumen_is_nil(v)) {
        jb_puts(b, "null");
    } else if (lumen_is_ptr(v)) {
        LumenObj *o = unbox_ptr(v);
        if (o->kind == OBJ_STR) {
            LumenStr *s = (LumenStr *)o;
            jb_putstr_len(b, s->data, s->len);
        } else if (o->kind == OBJ_LIST) {
            LumenList *l = (LumenList *)o;
            jb_putc(b, '[');
            for (size_t i = 0; i < l->len; i++) { if (i) jb_putc(b, ','); json_write(b, l->items[i], depth + 1); }
            jb_putc(b, ']');
        } else if (o->kind == OBJ_MAP) {
            LumenMap *m = (LumenMap *)o;
            jb_putc(b, '{');
            size_t cursor = 0, remaining = m->len;
            const LumenMapEntry *entry;
            while ((entry = map_next_entry(m, &cursor))) {
                LumenVal ks = lumen_to_str(entry->key);
                LumenStr *kstr = unbox_ptr(ks);
                jb_putstr_len(b, kstr->data, kstr->len);
                jb_putc(b, ':');
                json_write(b, entry->val, depth + 1);
                if (--remaining) jb_putc(b, ',');
            }
            jb_putc(b, '}');
        } else {
            jb_puts(b, "null");
        }
    } else {
        jb_puts(b, "null");
    }
}

LumenVal lumen_json_stringify(LumenVal v) {
    JBuf b; jb_init(&b);
    json_write(&b, v, 0);
    LumenVal s = lumen_str_new_len(b.p, b.len);
    rt_scratch_xfree(b.p);
    return s;
}

typedef struct { const char *s; int ok; } JP;
static void jp_ws(JP *p) {
    while (*p->s == ' ' || *p->s == '\t' || *p->s == '\n' || *p->s == (char)13) p->s++;
}
static LumenVal jp_value_d(JP *p, int depth);
static LumenVal jp_value(JP *p) { return jp_value_d(p, 0); }

static void jp_put_utf8(JBuf *b, unsigned cp) {
    if (cp < 0x80) {
        jb_putc(b, (char)cp);
    } else if (cp < 0x800) {
        jb_putc(b, (char)(0xC0 | (cp >> 6)));
        jb_putc(b, (char)(0x80 | (cp & 0x3F)));
    } else if (cp < 0x10000) {
        jb_putc(b, (char)(0xE0 | (cp >> 12)));
        jb_putc(b, (char)(0x80 | ((cp >> 6) & 0x3F)));
        jb_putc(b, (char)(0x80 | (cp & 0x3F)));
    } else if (cp <= 0x10FFFF) {
        jb_putc(b, (char)(0xF0 | (cp >> 18)));
        jb_putc(b, (char)(0x80 | ((cp >> 12) & 0x3F)));
        jb_putc(b, (char)(0x80 | ((cp >> 6) & 0x3F)));
        jb_putc(b, (char)(0x80 | (cp & 0x3F)));
    } else {
        jb_putc(b, (char)0xEF);
        jb_putc(b, (char)0xBF);
        jb_putc(b, (char)0xBD);
    }
}

static LumenVal jp_string(JP *p) {

    p->s++;
    JBuf b; jb_init(&b);
    while (*p->s && *p->s != '"') {
        char c = *p->s++;
        if (c == '\\') {
            char e = *p->s++;
            switch (e) {
                case '"': jb_putc(&b, '"'); break;
                case '\\': jb_putc(&b, '\\'); break;
                case '/': jb_putc(&b, '/'); break;
                case 'n': jb_putc(&b, '\n'); break;
                case 't': jb_putc(&b, '\t'); break;
                case 'r': jb_putc(&b, (char)13); break;
                case 'b': jb_putc(&b, '\b'); break;
                case 'f': jb_putc(&b, '\f'); break;
                case 'u': {
                    char hex[5] = {0};
                    for (int i = 0; i < 4; i++) {
                        char hc = p->s[i];
                        if (!hc) { p->ok = 0; rt_scratch_xfree(b.p); return lumen_nil(); }
                        hex[i] = hc;
                    }
                    p->s += 4;
                    unsigned cp = (unsigned)strtoul(hex, NULL, 16);
                    if (cp >= 0xD800 && cp <= 0xDBFF && p->s[0] == '\\' && p->s[1] == 'u') {
                        char lo_hex[5] = {0};
                        int lo_ok = 1;
                        for (int i = 0; i < 4; i++) {
                            char hc = p->s[2 + i];
                            if (!hc) { lo_ok = 0; break; }
                            lo_hex[i] = hc;
                        }
                        if (lo_ok) {
                            unsigned lo = (unsigned)strtoul(lo_hex, NULL, 16);
                            if (lo >= 0xDC00 && lo <= 0xDFFF) {
                                p->s += 6;
                                cp = 0x10000u + ((cp - 0xD800u) << 10) + (lo - 0xDC00u);
                            }
                        }
                    }
                    jp_put_utf8(&b, cp);
                    break;
                }
                default: jb_putc(&b, e); break;
            }
        } else {
            jb_putc(&b, c);
        }
    }
    if (*p->s != '"') { p->ok = 0; rt_scratch_xfree(b.p); return lumen_nil(); }
    p->s++;
    LumenVal s = lumen_str_new_len(b.p, b.len); // \u0000 survives (LB-09)
    rt_scratch_xfree(b.p);
    return s;
}

static LumenVal jp_number(JP *p) {
    const char *start = p->s;
    int is_float = 0;
    if (*p->s == '-') p->s++;
    while ((*p->s >= '0' && *p->s <= '9')) p->s++;
    if (*p->s == '.') { is_float = 1; p->s++; while (*p->s >= '0' && *p->s <= '9') p->s++; }
    if (*p->s == 'e' || *p->s == 'E') {
        is_float = 1; p->s++;
        if (*p->s == '+' || *p->s == '-') p->s++;
        while (*p->s >= '0' && *p->s <= '9') p->s++;
    }
    char tmp[64];
    size_t n = (size_t)(p->s - start);
    if (n >= sizeof tmp) n = sizeof tmp - 1;
    memcpy(tmp, start, n); tmp[n] = 0;
    if (is_float) return lumen_from_double(strtod(tmp, NULL));
    return lumen_from_int((int64_t)strtoll(tmp, NULL, 10));
}

static LumenVal jp_array(JP *p, int depth) {
    p->s++;
    LumenVal list = lumen_list_new(4);
    jp_ws(p);
    if (*p->s == ']') { p->s++; return list; }
    for (;;) {
        LumenVal el = jp_value_d(p, depth + 1);
        if (!p->ok) return lumen_nil();
        lumen_list_push(list, el);
        jp_ws(p);
        if (*p->s == ',') { p->s++; jp_ws(p); continue; }
        if (*p->s == ']') { p->s++; break; }
        p->ok = 0; return lumen_nil();
    }
    return list;
}

static LumenVal jp_object(JP *p, int depth) {
    p->s++;
    LumenVal map = lumen_map_new();
    jp_ws(p);
    if (*p->s == '}') { p->s++; return map; }
    for (;;) {
        jp_ws(p);
        if (*p->s != '"') { p->ok = 0; return lumen_nil(); }
        LumenVal key = jp_string(p);
        if (!p->ok) return lumen_nil();
        jp_ws(p);
        if (*p->s != ':') { p->ok = 0; return lumen_nil(); }
        p->s++;
        LumenVal val = jp_value_d(p, depth + 1);
        if (!p->ok) return lumen_nil();
        lumen_map_set(map, key, val);
        jp_ws(p);
        if (*p->s == ',') { p->s++; continue; }
        if (*p->s == '}') { p->s++; break; }
        p->ok = 0; return lumen_nil();
    }
    return map;
}

static LumenVal jp_value_d(JP *p, int depth) {
    if (depth > 128) { p->ok = 0; return lumen_nil(); }
    jp_ws(p);
    char c = *p->s;
    if (c == '"') return jp_string(p);
    if (c == '{') return jp_object(p, depth);
    if (c == '[') return jp_array(p, depth);
    if (c == '-' || (c >= '0' && c <= '9')) return jp_number(p);
    if (strncmp(p->s, "true", 4) == 0)  { p->s += 4; return lumen_bool(1); }
    if (strncmp(p->s, "false", 5) == 0) { p->s += 5; return lumen_bool(0); }
    if (strncmp(p->s, "null", 4) == 0)  { p->s += 4; return lumen_nil(); }
    p->ok = 0;
    return lumen_nil();
}

LumenVal lumen_json_parse(LumenVal sv) {
    JP p = { lumen_cstr(sv), 1 };
    LumenVal v = jp_value(&p);
    if (!p.ok) return lumen_nil();
    jp_ws(&p);
    if (*p.s != 0) return lumen_nil();
    return v;
}

int64_t lumen_ffi_argint(LumenVal v) {
    if (is_int(v)) return lumen_to_int(v);
    if (lumen_is_bool(v)) return (v & 1);
    if (lumen_is_nil(v)) return 0;
    if (is_double(v)) return lumen_double_to_i64(lumen_to_double(v), "FFI integer argument out of range");
    if (lumen_is_ptr(v)) {
        LumenObj *o = unbox_ptr(v);

        if (o->kind == OBJ_CBUF) return (int64_t)(intptr_t)((LumenCBuf *)o)->data;
        return (int64_t)(intptr_t)lumen_cstr(v);
    }
    return 0;
}
