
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
    if (!net_addr(rt_text_arg(host), (int)lumen_to_int(port), &sa)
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
    if (!net_addr(rt_text_arg(host), (int)lumen_to_int(port), &sa)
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
    const char *h = rt_text_arg(host);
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
    if (!net_addr(rt_text_arg(host), (int)lumen_to_int(port), &sa)) return lumen_from_int(-1);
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
    const char *n = rt_text_arg(name);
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
    if (s < 0) return lumen_from_int(-1);   /* poll() would wait without a socket */
    struct pollfd pfd;
    pfd.fd = s;
    pfd.events = POLLIN | POLLOUT;
    pfd.revents = 0;
    int r = poll(&pfd, 1, t < 0 ? -1 : (t > INT_MAX ? INT_MAX : (int)t));
    if (r < 0 || (pfd.revents & POLLNVAL)) return lumen_from_int(-1);
    int64_t mask = 0;
    if (pfd.revents & (POLLIN | POLLHUP | POLLERR)) mask |= 1;
    if (pfd.revents & POLLOUT) mask |= 2;
    return lumen_from_int(mask);
#endif
}

LumenVal lumen_net_resolve(LumenVal host) {
    net_start();
    struct sockaddr_in sa;
    if (!net_addr(rt_text_arg(host), 0, &sa) || sa.sin_addr.s_addr == 0) return lumen_nil();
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

/* {"host": .., "port": ..} of the other side, or nil without one. */
LumenVal lumen_net_peer_addr(LumenVal sock) {
    struct sockaddr_storage ss;
    socklen_t len = (socklen_t)sizeof ss;
    char host[INET6_ADDRSTRLEN];
    const void *ip;
    uint16_t port;
    memset(&ss, 0, sizeof ss);
    if (getpeername((LumenSock)lumen_to_int(sock), (struct sockaddr *)&ss, &len) != 0) return lumen_nil();
    if (ss.ss_family == AF_INET) {
        ip = &((struct sockaddr_in *)&ss)->sin_addr;
        port = ((struct sockaddr_in *)&ss)->sin_port;
    } else if (ss.ss_family == AF_INET6) {
        ip = &((struct sockaddr_in6 *)&ss)->sin6_addr;
        port = ((struct sockaddr_in6 *)&ss)->sin6_port;
    } else {
        return lumen_nil();
    }
    if (!inet_ntop(ss.ss_family, ip, host, sizeof host)) return lumen_nil();
    LumenVal out = lumen_map_new();
    lumen_map_set(out, lumen_str_new("host"), lumen_str_new(host));
    lumen_map_set(out, lumen_str_new("port"), lumen_from_int((int64_t)ntohs(port)));
    return out;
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

static void l2_split_unix(int64_t secs, int64_t *yr, int *mo, int *da, int *hr, int *mi, int *sc, int *wd);

LumenVal lumen_time_format(LumenVal secs) {
    if (!is_int(secs) && !is_double(secs)) lumen_die("time.format: expected a number");
    int64_t t = lumen_double_to_i64(as_num(secs), "time value out of range");
    /* Not gmtime: its range differs from one system to another. */
    int64_t yr = 0; int mo = 0, da = 0, hr = 0, mi = 0, sc = 0, wd = 0;
    l2_split_unix(t, &yr, &mo, &da, &hr, &mi, &sc, &wd);
    char buf[48];
    snprintf(buf, sizeof buf, "%04lld-%02d-%02d %02d:%02d:%02d", (long long)yr, mo, da, hr, mi, sc);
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

/* Lists and maps inside each other that JSON text can hold, read or written.
   The limit keeps hostile text and a value that contains itself from using up
   the stack. */
#define JSON_MAX_DEPTH 512
static void json_check_depth(int depth) {
    if (depth < JSON_MAX_DEPTH) return;
    char message[96];
    snprintf(message, sizeof message, "json: the value is nested more than %d deep, or contains itself", JSON_MAX_DEPTH);
    lumen_die(message);
}

static void json_write(JBuf *b, LumenVal v, int depth) {
    char num[512];
    if (is_int(v)) {
        snprintf(num, sizeof num, "%lld", (long long)lumen_to_int(v));
        jb_puts(b, num);
    } else if (is_double(v)) {
        double d = lumen_to_double(v);
        // JSON has no infinity and no NaN.
        if (isfinite(d)) fmt_double(d, num, sizeof num);
        jb_puts(b, isfinite(d) ? num : "null");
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
            json_check_depth(depth);
            LumenList *l = list_steady(box_ptr(o));
            jb_putc(b, '[');
            for (size_t i = 0; i < l->len; i++) { if (i) jb_putc(b, ','); json_write(b, l->items[i], depth + 1); }
            jb_putc(b, ']');
        } else if (o->kind == OBJ_MAP) {
            json_check_depth(depth);
            LumenMap *m = map_steady(box_ptr(o));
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
