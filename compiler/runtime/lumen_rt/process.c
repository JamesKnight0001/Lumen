
/* ---- proc.* ------------------------------------------------------------- */

static LumenVal rt_proc_map(int64_t status, const char *so, size_t sol, const char *se, size_t sel) {
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("status"), lumen_from_int(status));
    lumen_map_set(m, lumen_str_new("stdout"), lumen_str_new_len(so ? so : "", sol));
    lumen_map_set(m, lumen_str_new("stderr"), lumen_str_new_len(se ? se : "", sel));
    lumen_map_set(m, lumen_str_new("ok"), lumen_bool(status == 0));
    return m;
}

#ifdef _WIN32
typedef struct {
    HANDLE h;
    char *buf;
    size_t len;
} RtPipeRead;

static DWORD WINAPI rt_pipe_reader(LPVOID p) {
    RtPipeRead *rp = (RtPipeRead *)p;
    size_t cap = 256, len = 0;
    char *buf = (char *)rt_alloc(cap);
    char tmp[4096];
    DWORD got = 0;
    while (ReadFile(rp->h, tmp, sizeof(tmp), &got, NULL) && got > 0) {
        if (len + got + 1 > cap) { while (cap < len + got + 1) cap *= 2; buf = (char *)rt_grow(buf, cap); }
        memcpy(buf + len, tmp, got);
        len += got;
    }
    buf[len] = '\0';
    rp->buf = buf;
    rp->len = len;
    return 0;
}

static void rt_win_quote_arg(const char *s, size_t slen, char **out, size_t *len, size_t *cap) {
    int need_q = (slen == 0);
    for (size_t i = 0; i < slen && !need_q; i++) {
        if (s[i] == ' ' || s[i] == '\t' || s[i] == '"') need_q = 1;
    }
    size_t worst = *len + slen * 2 + 8;
    if (worst > *cap) { while (*cap < worst) *cap *= 2; *out = (char *)rt_grow(*out, *cap); }
    if (!need_q) {
        memcpy(*out + *len, s, slen);
        *len += slen;
        return;
    }
    (*out)[(*len)++] = '"';
    size_t bs = 0;
    for (size_t i = 0; i < slen; i++) {
        if (s[i] == '\\') bs++;
        else if (s[i] == '"') {
            for (size_t k = 0; k < bs * 2 + 1; k++) (*out)[(*len)++] = '\\';
            (*out)[(*len)++] = '"';
            bs = 0;
        } else {
            for (size_t k = 0; k < bs; k++) (*out)[(*len)++] = '\\';
            bs = 0;
            (*out)[(*len)++] = s[i];
        }
    }
    for (size_t k = 0; k < bs * 2; k++) (*out)[(*len)++] = '\\';
    (*out)[(*len)++] = '"';
}

/* Why CreateProcess failed, in the words the interpreter and VM use. Release
   with free. */
static char *rt_win_spawn_error(DWORD code, const char *program) {
    size_t length = strlen(program);
    if (!length || strchr("/\\", program[length - 1])) return strdup("program path has no file name");
    if (code == ERROR_FILE_NOT_FOUND) {
        if (!strpbrk(program, "/\\")) return strdup("program not found");
        /* CreateProcess says this for a missing folder too; the path says which. */
        if (lumen_win_file_attributes(program) == INVALID_FILE_ATTRIBUTES) code = GetLastError();
    }
    wchar_t wide[512];
    DWORD n = FormatMessageW(FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS, NULL, code,
                             0, wide, 512, NULL);
    while (n > 0 && iswspace(wide[n - 1])) n--;
    wide[n] = 0;
    char *text = lumen_narrow(wide, 0);
    char out[1600];
    snprintf(out, sizeof(out), "%s (os error %lu)", text && *text ? text : "process spawn failed",
             (unsigned long)code);
    free(text);
    return strdup(out);
}

static void rt_win_spawn(const char *program, const char *cmdline, int64_t *out_status, char **so, size_t *sol, char **se, size_t *sel) {
    SECURITY_ATTRIBUTES sa;
    sa.nLength = sizeof(sa);
    sa.lpSecurityDescriptor = NULL;
    sa.bInheritHandle = TRUE;

    HANDLE outRd = NULL, outWr = NULL, errRd = NULL, errWr = NULL;
    if (!CreatePipe(&outRd, &outWr, &sa, 0) || !CreatePipe(&errRd, &errWr, &sa, 0)) {
        if (outRd) CloseHandle(outRd);
        if (outWr) CloseHandle(outWr);
        if (errRd) CloseHandle(errRd);
        if (errWr) CloseHandle(errWr);
        *out_status = -1;
        *so = (char *)calloc(1, 1); *sol = 0;
        *se = strdup("CreatePipe failed"); *sel = strlen(*se);
        return;
    }
    SetHandleInformation(outRd, HANDLE_FLAG_INHERIT, 0);
    SetHandleInformation(errRd, HANDLE_FLAG_INHERIT, 0);

    STARTUPINFOW si;
    PROCESS_INFORMATION pi;
    memset(&si, 0, sizeof(si));
    memset(&pi, 0, sizeof(pi));
    si.cb = sizeof(si);
    si.dwFlags = STARTF_USESTDHANDLES;
    si.hStdOutput = outWr;
    si.hStdError = errWr;
    si.hStdInput = GetStdHandle(STD_INPUT_HANDLE);

    wchar_t *wide_cmd = lumen_wide(cmdline);
    BOOL ok = wide_cmd && CreateProcessW(NULL, wide_cmd, NULL, NULL, TRUE, 0, NULL, NULL, &si, &pi);
    DWORD err = wide_cmd ? GetLastError() : ERROR_NOT_ENOUGH_MEMORY;
    free(wide_cmd);
    CloseHandle(outWr);
    CloseHandle(errWr);
    if (!ok) {
        CloseHandle(outRd);
        CloseHandle(errRd);
        *out_status = -1;
        *so = (char *)calloc(1, 1); *sol = 0;
        *se = rt_win_spawn_error(err, program); *sel = strlen(*se);
        return;
    }

    RtPipeRead r_out = {outRd, NULL, 0};
    RtPipeRead r_err = {errRd, NULL, 0};
    HANDLE th_err = CreateThread(NULL, 0, rt_pipe_reader, &r_err, 0, NULL);
    rt_pipe_reader(&r_out);
    if (th_err) { WaitForSingleObject(th_err, INFINITE); CloseHandle(th_err); }
    CloseHandle(outRd);
    CloseHandle(errRd);

    WaitForSingleObject(pi.hProcess, INFINITE);
    DWORD code = (DWORD)-1;
    GetExitCodeProcess(pi.hProcess, &code);
    CloseHandle(pi.hProcess);
    CloseHandle(pi.hThread);

    *out_status = (int64_t)(int32_t)code;
    *so = r_out.buf; *sol = r_out.len;
    *se = r_err.buf; *sel = r_err.len;
}
#endif

#ifndef _WIN32
/* A started program closes this pipe. One that cannot start sends its errno
   through it, so that the caller learns of it, as `lumen run` does. */
static int rt_start_pipe(int start[2]) {
    if (pipe(start) != 0) return -1;
    fcntl(start[0], F_SETFD, FD_CLOEXEC);
    fcntl(start[1], F_SETFD, FD_CLOEXEC);
    return 0;
}
static void rt_start_program(const char *cmd, char **argv, int start[2]) {
    execvp(cmd, argv);
    int error = errno;
    if (write(start[1], &error, sizeof error) < 0) _exit(126);
    _exit(127);
}
/* 0, or the errno of the program that did not start. */
static int rt_start_error(pid_t pid, int start[2]) {
    int error = 0;
    ssize_t n = 0;
    close(start[1]);
    if (pid > 0) do n = read(start[0], &error, sizeof error); while (n < 0 && errno == EINTR);
    close(start[0]);
    if (n != (ssize_t)sizeof error) return 0;
    waitpid(pid, NULL, 0);
    return error;
}
#endif

static LumenVal proc_run_as(LumenVal cmdv, LumenVal argsv, const char *not_a_list) {
    rt_text_arg(cmdv);   /* raises when it is no string */
    if (!lumen_is_ptr(argsv) || ((LumenObj *)unbox_ptr(argsv))->kind != OBJ_LIST) {
        lumen_die(not_a_list);
    }
    LumenList *args = list_steady(argsv);
    size_t cn = 0;
    const char *cmd = rt_str_ptr(cmdv, &cn);
#ifdef _WIN32
    size_t cap = cn + 128, len = 0;
    char *cmdline = (char *)rt_alloc(cap);
    rt_win_quote_arg(cmd, cn, &cmdline, &len, &cap);
    for (size_t i = 0; i < args->len; i++) {
        if (len + 2 > cap) { cap *= 2; cmdline = (char *)rt_grow(cmdline, cap); }
        cmdline[len++] = ' ';
        size_t an = 0;
        const char *ap = rt_str_ptr(args->items[i], &an);
        rt_win_quote_arg(ap, an, &cmdline, &len, &cap);
    }
    cmdline[len] = '\0';
    int64_t st = -1;
    char *so = NULL, *se = NULL;
    size_t sol = 0, sel = 0;
    rt_win_spawn(cmd, cmdline, &st, &so, &sol, &se, &sel);
    free(cmdline);
    LumenVal m = rt_proc_map(st, so, sol, se, sel);
    free(so); free(se);
    return m;
#else
    char **argv = (char **)calloc(args->len + 2, sizeof(char *));
    if (!argv) return rt_proc_map(-1, "", 0, "out of memory", 13);
    argv[0] = (char *)cmd;
    for (size_t i = 0; i < args->len; i++) argv[i + 1] = (char *)rt_text_arg(args->items[i]);
    int op[2], ep[2];
    if (pipe(op) != 0) { free(argv); return rt_proc_map(-1, "", 0, "pipe failed", 11); }
    if (pipe(ep) != 0) { close(op[0]); close(op[1]); free(argv); return rt_proc_map(-1, "", 0, "pipe failed", 11); }
    int start[2];
    if (rt_start_pipe(start) != 0) { close(op[0]); close(op[1]); close(ep[0]); close(ep[1]); free(argv); return rt_proc_map(-1, "", 0, "pipe failed", 11); }
    pid_t pid = fork();
    if (pid == 0) {
        dup2(op[1], STDOUT_FILENO);
        dup2(ep[1], STDERR_FILENO);
        close(op[0]); close(op[1]); close(ep[0]); close(ep[1]);
        rt_start_program(cmd, argv, start);
    }
    free(argv);
    close(op[1]); close(ep[1]);
    int start_error = rt_start_error(pid, start);
    if (start_error) {
        close(op[0]); close(ep[0]);
        char why[256];
        int why_len = snprintf(why, sizeof why, "%s (os error %d)", strerror(start_error), start_error);
        return rt_proc_map(-1, "", 0, why, (size_t)why_len);
    }
    if (pid < 0) {
        close(op[0]); close(ep[0]);
        return rt_proc_map(-1, "", 0, "fork failed", 11);
    }
    size_t ocap=256, olen=0, ecap=256, elen=0;
    char *ob = (char *)rt_alloc(ocap), *eb = (char *)rt_alloc(ecap), tmp[4096];
    struct pollfd fds[2];
    fds[0].fd = op[0]; fds[0].events = POLLIN;
    fds[1].fd = ep[0]; fds[1].events = POLLIN;
    int open_cnt = 2;
    while (open_cnt > 0) {
        int pr = poll(fds, 2, -1);
        if (pr < 0) {
            if (errno == EINTR) continue;
            break;
        }
        for (int k = 0; k < 2; k++) {
            if (fds[k].fd >= 0 && (fds[k].revents & (POLLIN | POLLHUP | POLLERR))) {
                ssize_t r = read(fds[k].fd, tmp, sizeof(tmp));
                if (r < 0 && errno == EINTR) continue;
                if (r > 0) {
                    if (k == 0) {
                        if (olen + (size_t)r + 1 > ocap) { while (ocap < olen + (size_t)r + 1) ocap *= 2; ob = (char *)rt_grow(ob, ocap); }
                        memcpy(ob + olen, tmp, (size_t)r); olen += (size_t)r;
                    } else {
                        if (elen + (size_t)r + 1 > ecap) { while (ecap < elen + (size_t)r + 1) ecap *= 2; eb = (char *)rt_grow(eb, ecap); }
                        memcpy(eb + elen, tmp, (size_t)r); elen += (size_t)r;
                    }
                } else {
                    close(fds[k].fd);
                    fds[k].fd = -1;
                    open_cnt--;
                }
            }
        }
    }
    if (fds[0].fd >= 0) close(fds[0].fd);
    if (fds[1].fd >= 0) close(fds[1].fd);
    int wst = 0;
    while (waitpid(pid, &wst, 0) < 0 && errno == EINTR) {}
    int64_t code = WIFEXITED(wst) ? WEXITSTATUS(wst) : (WIFSIGNALED(wst) ? (128 + WTERMSIG(wst)) : -1);
    LumenVal m = rt_proc_map(code, ob, olen, eb, elen);
    free(ob); free(eb);
    return m;
#endif
}

LumenVal lumen_proc_run(LumenVal cmdv, LumenVal argsv);

LumenVal lumen_proc_shell(LumenVal cmdv) {
#ifdef _WIN32
    size_t cn = 0;
    const char *cmd = rt_str_ptr(cmdv, &cn);
    size_t total = cn + 16;
    char *cmdline = (char *)rt_alloc(total);
    /* cmd removes these quotes and leaves those in the command. */
    snprintf(cmdline, total, "cmd.exe /C \"%s\"", cmd);
    int64_t st = -1;
    char *so = NULL, *se = NULL;
    size_t sol = 0, sel = 0;
    rt_win_spawn("cmd.exe", cmdline, &st, &so, &sol, &se, &sel);
    free(cmdline);
    LumenVal m = rt_proc_map(st, so, sol, se, sel);
    free(so); free(se);
    return m;
#else
    rt_str_ptr(cmdv, NULL);   /* raises when it is not a string */
    LumenVal lst = lumen_list_new(2);
    lumen_list_push(lst, lumen_str_new("-c"));
    lumen_list_push(lst, cmdv);
    return lumen_proc_run(lumen_str_new("/bin/sh"), lst);
#endif
}

LumenVal lumen_proc_run(LumenVal cmdv, LumenVal argsv) {
    return proc_run_as(cmdv, argsv, "proc.run: second argument must be list<str>");
}
LumenVal lumen_proc_output(LumenVal cmdv, LumenVal argsv) {
    LumenVal m = proc_run_as(cmdv, argsv, "proc.output: second argument must be list<str>");
    LumenVal st = lumen_map_get(m, lumen_str_new("status"));
    if (is_int(st) && lumen_to_int(st) == 0) return lumen_map_get(m, lumen_str_new("stdout"));
    return lumen_nil();
}

LumenVal lumen_proc_which(LumenVal nv) {
    size_t nn = 0;
    const char *name = rt_str_ptr(nv, &nn);
    if (nn == 0) return lumen_nil();
    for (size_t i = 0; i < nn; i++) {
        if (name[i] == '/' || name[i] == '\\') {
            struct stat st;
            if (stat(name, &st) == 0 && (st.st_mode & S_IFMT) == S_IFREG
#ifndef _WIN32
                && access(name, X_OK) == 0
#endif
            ) return lumen_path_normalize(nv);
            return lumen_nil();
        }
    }
    char *pcopy = rt_getenv_dup("PATH");
    if (!pcopy) return lumen_nil();
#ifdef _WIN32
    const char *sep = ";";
    const char *exts[4] = {"", ".exe", ".cmd", ".bat"};
    int nexts = 4;
#else
    const char *sep = ":";
    const char *exts[1] = {""};
    int nexts = 1;
#endif
    char *ctx_tok = NULL;
#ifdef _WIN32
    char *dir = strtok(pcopy, sep);
#else
    char *dir = strtok_r(pcopy, sep, &ctx_tok);
#endif
    (void)ctx_tok;
    while (dir) {
        size_t dl = strlen(dir);
        for (int ei = 0; ei < nexts; ei++) {
            size_t el = strlen(exts[ei]);
            char *cand = (char *)rt_alloc(dl + nn + el + 4);
            snprintf(cand, dl + nn + el + 4, "%s/%s%s", dir, name, exts[ei]);
            struct stat st;
            if (stat(cand, &st) == 0 && (st.st_mode & S_IFMT) == S_IFREG
#ifndef _WIN32
                && access(cand, X_OK) == 0
#endif
            ) {
                size_t on = 0;
                char *norm = rt_path_normalize_cstr(cand, strlen(cand), &on);
                LumenVal out = lumen_str_new_len(norm, on);
                free(norm); free(cand); free(pcopy);
                return out;
            }
            free(cand);
        }
#ifdef _WIN32
        dir = strtok(NULL, sep);
#else
        dir = strtok_r(NULL, sep, &ctx_tok);
#endif
    }
    free(pcopy);
    return lumen_nil();
}

/* ---- http.* ------------------------------------------------------------- */

LumenVal lumen_http_url_encode(LumenVal sv) {
    static const char HEX[] = "0123456789ABCDEF";
    size_t n = 0;
    const char *s = rt_str_ptr(sv, &n);
    char *out = (char *)rt_alloc(n * 3 + 1);
    size_t j = 0;
    for (size_t i = 0; i < n; i++) {
        uint8_t c = (uint8_t)s[i];
        if ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') ||
            c == '-' || c == '_' || c == '.' || c == '~') {
            out[j++] = (char)c;
        } else {
            out[j++] = '%';
            out[j++] = HEX[(c >> 4) & 0xF];
            out[j++] = HEX[c & 0xF];
        }
    }
    out[j] = '\0';
    LumenVal v = lumen_str_new_len(out, j);
    free(out);
    return v;
}

LumenVal lumen_http_url_decode(LumenVal sv) {
    size_t n = 0;
    const char *s = rt_str_ptr(sv, &n);
    char *out = (char *)rt_alloc(n + 1);
    size_t j = 0;
    for (size_t i = 0; i < n; i++) {
        if (s[i] == '%' && i + 2 < n) {
            int hi = rt_hex_nibble(s[i + 1]);
            int lo = rt_hex_nibble(s[i + 2]);
            if (hi >= 0 && lo >= 0) {
                out[j++] = (char)((hi << 4) | lo);
                i += 2;
                continue;
            }
        } else if (s[i] == '+') {
            out[j++] = ' ';
            continue;
        }
        out[j++] = s[i];
    }
    out[j] = '\0';
    LumenVal v = lumen_str_new_len(out, j);
    free(out);
    return v;
}

#ifdef _WIN32
typedef void *LumenHInternet;
typedef struct {
    DWORD dwStructSize;
    wchar_t *lpszScheme; DWORD dwSchemeLength;
    int nScheme;
    wchar_t *lpszHostName; DWORD dwHostNameLength;
    WORD nPort;
    wchar_t *lpszUserName; DWORD dwUserNameLength;
    wchar_t *lpszPassword; DWORD dwPasswordLength;
    wchar_t *lpszUrlPath; DWORD dwUrlPathLength;
    wchar_t *lpszExtraInfo; DWORD dwExtraInfoLength;
} RtUrlComponents;

/* The answer for a request that failed: `msg` and the address, in the words of
   src/http.rs. */
static LumenVal rt_winhttp_err(const char *msg, const char *url, int wrap_result) {
    if (!wrap_result) return lumen_nil();
    size_t size = strlen(msg) + strlen(url) + 1;
    char *text = (char *)rt_alloc(size);
    snprintf(text, size, "%s%s", msg, url);
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("ok"), lumen_false());
    lumen_map_set(m, lumen_str_new("error"), lumen_str_new(text));
    free(text);
    return m;
}

static LumenVal rt_winhttp_request_ex_impl(const char *method, const char *url, LumenVal headers_val, const char *body, size_t body_len, int64_t timeout_ms, int wrap_result) {
    HMODULE hm = system_library("winhttp.dll");
    if (!hm) return rt_winhttp_err("could not load winhttp.dll for ", url, wrap_result);
    typedef LumenHInternet (WINAPI *F_Open)(const wchar_t*, DWORD, const wchar_t*, const wchar_t*, DWORD);
    typedef LumenHInternet (WINAPI *F_Connect)(LumenHInternet, const wchar_t*, WORD, DWORD);
    typedef LumenHInternet (WINAPI *F_OpenReq)(LumenHInternet, const wchar_t*, const wchar_t*, const wchar_t*, const wchar_t*, const wchar_t**, DWORD);
    typedef BOOL (WINAPI *F_SetOpt)(LumenHInternet, DWORD, void*, DWORD);
    typedef BOOL (WINAPI *F_Send)(LumenHInternet, const wchar_t*, DWORD, void*, DWORD, DWORD, DWORD_PTR);
    typedef BOOL (WINAPI *F_Recv)(LumenHInternet, void*);
    typedef BOOL (WINAPI *F_QryHdr)(LumenHInternet, DWORD, const wchar_t*, void*, DWORD*, DWORD*);
    typedef BOOL (WINAPI *F_QryAvail)(LumenHInternet, DWORD*);
    typedef BOOL (WINAPI *F_Read)(LumenHInternet, void*, DWORD, DWORD*);
    typedef BOOL (WINAPI *F_Close)(LumenHInternet);
    typedef BOOL (WINAPI *F_Crack)(const wchar_t*, DWORD, DWORD, RtUrlComponents*);

    F_Open pOpen = (F_Open)(void *)GetProcAddress(hm, "WinHttpOpen");
    F_Connect pConnect = (F_Connect)(void *)GetProcAddress(hm, "WinHttpConnect");
    F_OpenReq pOpenReq = (F_OpenReq)(void *)GetProcAddress(hm, "WinHttpOpenRequest");
    F_SetOpt pSetOpt = (F_SetOpt)(void *)GetProcAddress(hm, "WinHttpSetOption");
    F_Send pSend = (F_Send)(void *)GetProcAddress(hm, "WinHttpSendRequest");
    F_Recv pRecv = (F_Recv)(void *)GetProcAddress(hm, "WinHttpReceiveResponse");
    F_QryHdr pQryHdr = (F_QryHdr)(void *)GetProcAddress(hm, "WinHttpQueryHeaders");
    F_QryAvail pQryAvail = (F_QryAvail)(void *)GetProcAddress(hm, "WinHttpQueryDataAvailable");
    F_Read pRead = (F_Read)(void *)GetProcAddress(hm, "WinHttpReadData");
    F_Close pClose = (F_Close)(void *)GetProcAddress(hm, "WinHttpCloseHandle");
    F_Crack pCrack = (F_Crack)(void *)GetProcAddress(hm, "WinHttpCrackUrl");
    if (!pOpen || !pConnect || !pOpenReq || !pSetOpt || !pSend || !pRecv || !pQryHdr || !pQryAvail || !pRead || !pClose || !pCrack) {
        return rt_winhttp_err("winhttp.dll misses functions for ", url, wrap_result);
    }

    size_t ulen = strlen(url), mlen = strlen(method);
    wchar_t *wurl = rt_to_wide(url, ulen, NULL);
    wchar_t *wmethod = rt_to_wide(method, mlen, NULL);
    wchar_t host[256] = {0}, path[4096] = {0};
    RtUrlComponents uc;
    memset(&uc, 0, sizeof(uc));
    uc.dwStructSize = sizeof(uc);
    uc.lpszHostName = host; uc.dwHostNameLength = 255;
    uc.lpszUrlPath = path; uc.dwUrlPathLength = 4095;
    if (!pCrack(wurl, 0, 0, &uc)) { free(wurl); free(wmethod); return rt_winhttp_err("could not parse URL ", url, wrap_result); }

    const wchar_t wagent[] = { 'l','u','m','e','n', 0 };
    LumenHInternet ses = pOpen(wagent, 4, NULL, NULL, 0);
    if (!ses) { free(wurl); free(wmethod); return rt_winhttp_err("could not open HTTP session for ", url, wrap_result); }
    LumenHInternet con = pConnect(ses, host, uc.nPort, 0);
    if (!con) { pClose(ses); free(wurl); free(wmethod); return rt_winhttp_err("could not connect to ", url, wrap_result); }
    DWORD sec = (uc.nScheme == 2) ? 0x00800000U : 0;
    LumenHInternet req = pOpenReq(con, wmethod, path, NULL, NULL, NULL, sec);
    free(wurl); free(wmethod);
    if (!req) { pClose(con); pClose(ses); return rt_winhttp_err("could not create HTTP request for ", url, wrap_result); }

    DWORD tmo = (timeout_ms > 0) ? (DWORD)timeout_ms : 30000U;
    pSetOpt(req, 2, &tmo, sizeof(tmo));
    pSetOpt(req, 5, &tmo, sizeof(tmo));
    pSetOpt(req, 6, &tmo, sizeof(tmo));
    DWORD redir = 1U;
    pSetOpt(req, 88, &redir, sizeof(redir));

    size_t hcap = 64, hlen_str = 0;
    char *hdrs = (char *)rt_alloc_zero(1, hcap);
    if (lumen_is_ptr(headers_val) && ((LumenObj *)unbox_ptr(headers_val))->kind == OBJ_MAP) {
        LumenMap *mp = map_steady(headers_val);
        size_t cur = 0;
        const LumenMapEntry *ent;
        while ((ent = map_next_entry(mp, &cur)) != NULL) {
            size_t kn = 0, vn = 0;
            const char *ks = rt_str_ptr(ent->key, &kn);
            const char *vs = rt_str_ptr(ent->val, &vn);
            size_t need = hlen_str + kn + vn + 8;
            if (need > hcap) { while (hcap < need) hcap *= 2; hdrs = (char *)rt_grow(hdrs, hcap); }
            if (kn) memcpy(hdrs + hlen_str, ks, kn);
            hlen_str += kn;
            hdrs[hlen_str++] = ':'; hdrs[hlen_str++] = ' ';
            if (vn) memcpy(hdrs + hlen_str, vs, vn);
            hlen_str += vn;
            hdrs[hlen_str++] = '\r'; hdrs[hlen_str++] = '\n';
        }
    }
    size_t whlen = 0;
    wchar_t *whdrs = hlen_str ? rt_to_wide(hdrs, hlen_str, &whlen) : NULL;
    free(hdrs);

    BOOL ok = pSend(req, whdrs, (DWORD)whlen, (void *)body, (DWORD)body_len, (DWORD)body_len, 0) && pRecv(req, NULL);
    free(whdrs);
    if (!ok) { pClose(req); pClose(con); pClose(ses); return rt_winhttp_err("request failed for ", url, wrap_result); }

    DWORD status = 0, slen = sizeof(status);
    if (!pQryHdr(req, 19U | 0x20000000U, NULL, &status, &slen, NULL)) {
        pClose(req); pClose(con); pClose(ses);
        return rt_winhttp_err("could not read HTTP status from ", url, wrap_result);
    }

    LumenVal resp_hdrs = lumen_map_new();
    LumenVal resp_hdrs_all = lumen_map_new();
    DWORD rhl = 0;
    pQryHdr(req, 22U, NULL, NULL, &rhl, NULL);
    if (rhl > 2) {
        wchar_t *rhw = (wchar_t *)rt_alloc_zero((size_t)(rhl / 2) + 2, sizeof(wchar_t));
        if (pQryHdr(req, 22U, NULL, rhw, &rhl, NULL)) {
            int utf8l = WideCharToMultiByte(CP_UTF8, 0, rhw, (int)(rhl / 2), NULL, 0, NULL, NULL);
            if (utf8l > 0) {
                char *u8 = (char *)rt_alloc((size_t)utf8l + 1);
                WideCharToMultiByte(CP_UTF8, 0, rhw, (int)(rhl / 2), u8, utf8l, NULL, NULL);
                u8[utf8l] = '\0';
                char *line = strtok(u8, "\r\n");
                int first = 1;
                while (line) {
                    if (!first) {
                        char *col = strchr(line, ':');
                        if (col) {
                            *col = '\0';
                            char *val = col + 1;
                            while (*val == ' ' || *val == '\t') val++;
                            for (char *q = line; *q; q++) if (*q >= 'A' && *q <= 'Z') *q = (char)(*q - 'A' + 'a');
                            LumenVal ks = lumen_str_new(line);
                            LumenVal vs = lumen_str_new(val);
                            lumen_map_set(resp_hdrs, ks, vs);
                            LumenVal lst = lumen_map_get(resp_hdrs_all, ks);
                            if (!lumen_is_ptr(lst) || obj_kind(lst) != OBJ_LIST) {
                                lst = lumen_list_new(1);
                                lumen_map_set(resp_hdrs_all, ks, lst);
                            }
                            lumen_list_push(lst, vs);
                        }
                    }
                    first = 0;
                    line = strtok(NULL, "\r\n");
                }
                free(u8);
            }
        }
        free(rhw);
    }

    size_t dcap = 4096, dlen = 0;
    char *dbuf = (char *)rt_alloc(dcap);
    for (;;) {
        DWORD avail = 0;
        if (!pQryAvail(req, &avail)) { free(dbuf); pClose(req); pClose(con); pClose(ses); return rt_winhttp_err("could not read response from ", url, wrap_result); }
        if (avail == 0) break;
        if (dlen + avail + 1 > dcap) { while (dcap < dlen + avail + 1) dcap *= 2; dbuf = (char *)rt_grow(dbuf, dcap); }
        DWORD got = 0;
        if (!pRead(req, dbuf + dlen, avail, &got) || got == 0) { free(dbuf); pClose(req); pClose(con); pClose(ses); return rt_winhttp_err("could not read response body from ", url, wrap_result); }
        dlen += got;
    }
    pClose(req); pClose(con); pClose(ses);

    LumenVal res = lumen_map_new();
    lumen_map_set(res, lumen_str_new("status"), lumen_from_int((int64_t)status));
    lumen_map_set(res, lumen_str_new("body"), lumen_str_new_len(dbuf, dlen));
    lumen_map_set(res, lumen_str_new("headers"), resp_hdrs);
    if (wrap_result) {
        lumen_map_set(res, lumen_str_new("headers_all"), resp_hdrs_all);
        lumen_map_set(res, lumen_str_new("ok"), lumen_true());
    } else {
        lumen_map_set(res, lumen_str_new("ok"), lumen_bool(status >= 200 && status < 300));
    }
    free(dbuf);
    return res;
}

static LumenVal rt_winhttp_request(const char *method, const char *url, LumenVal headers_val, const char *body, size_t body_len) {
    return rt_winhttp_request_ex_impl(method, url, headers_val, body, body_len, 0, 0);
}
#else
static LumenVal rt_posix_http_request_ex_impl(const char *method, const char *url, LumenVal headers_val, const char *body, size_t body_len, int64_t timeout_ms, int wrap_result);
#endif

LumenVal lumen_http_request(LumenVal mv, LumenVal uv, LumenVal hv, LumenVal bv) {
    size_t bn = 0;
    const char *method = rt_text_arg(mv);
    const char *url = rt_text_arg(uv);
    const char *body = rt_opt_str_ptr(bv, &bn);
#ifdef _WIN32
    return rt_winhttp_request(method, url, hv, body, bn);
#else
    return rt_posix_http_request_ex_impl(method, url, hv, body, bn, 0, 0);
#endif
}

LumenVal lumen_http_get(LumenVal uv) {
    return lumen_http_request(lumen_str_new("GET"), uv, lumen_nil(), lumen_str_new(""));
}

LumenVal lumen_http_post(LumenVal uv, LumenVal bv, LumenVal ctv) {
    size_t ctn = 0;
    rt_opt_str_ptr(ctv, &ctn);
    LumenVal hm = lumen_nil();
    if (ctn > 0) {
        hm = lumen_map_new();
        lumen_map_set(hm, lumen_str_new("Content-Type"), ctv);
    }
    return lumen_http_request(lumen_str_new("POST"), uv, hm, bv);
}
