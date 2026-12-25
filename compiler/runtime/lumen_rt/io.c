
/* ---- streaming io.*, fs.* extras, os.* extras, proc.spawn --------------- */
/* What a file was last used for. */
enum { IO_NOTHING, IO_READING, IO_WRITING };
typedef struct { int active, last; FILE *fp; } LumenIoSlot;
static LumenIoSlot *lumen_io_files = NULL;
static size_t lumen_io_cap = 0;
static volatile uint32_t lumen_sig_flags[64] = {0};
static void lumen_sig_handler(int sig) {
    if (sig >= 0 && sig < 64) lumen_sig_flags[sig] = 1;
}

LumenVal lumen_io_open(LumenVal pv, LumenVal mv) {
    const char *p = rt_text_arg(pv), *m = is_str(mv) ? rt_text_arg(mv) : "";
    /* `r`, `w` or `a`, then `+` and `b` or `t`. Every mode opens the file as
       bytes, so `b` and `t` change nothing. */
    const char *rest = m && *m && strchr("rwa", *m) ? m + 1 : NULL;
    int plus = 0;
    if (rest && (!strcmp(rest, "+") || !strcmp(rest, "+b") || !strcmp(rest, "b+") || !strcmp(rest, "+t") || !strcmp(rest, "t+"))) plus = 1;
    else if (!rest || (*rest && strcmp(rest, "b") && strcmp(rest, "t"))) lumen_die("io.open: mode must be r, w or a, with an optional + and b");
    if (!p) return lumen_from_int(0);
    char mode[4];
    snprintf(mode, sizeof(mode), "%c%sb", *m, plus ? "+" : "");
    FILE *fp = fopen(p, mode);
    if (!fp) return lumen_from_int(0);
    lumen_lock_acq(&lumen_l1_lock);
    size_t id = 0;
    for (size_t i = 1; i < lumen_io_cap; i++) { if (!lumen_io_files[i].active) { id = i; break; } }
    if (id == 0) {
        size_t old = lumen_io_cap, ncap = old == 0 ? 16 : old * 2;
        lumen_io_files = (LumenIoSlot *)rt_grow(lumen_io_files, ncap * sizeof(LumenIoSlot));
        memset(lumen_io_files + old, 0, (ncap - old) * sizeof(LumenIoSlot));
        lumen_io_cap = ncap; id = old == 0 ? 1 : old;
    }
    lumen_io_files[id].active = 1; lumen_io_files[id].last = IO_NOTHING; lumen_io_files[id].fp = fp;
    lumen_lock_rel(&lumen_l1_lock);
    return lumen_from_int((int64_t)id);
}
/* The file of a handle, for reading or writing if `use` says so. C does not
   allow a read directly after a write, or the reverse: data is lost and bytes
   from the buffer end up in the file. A seek to the same place in between
   makes it valid. */
static FILE *io_get_for(LumenVal hv, int use) {
    int64_t id = lumen_require_int(hv, "io: invalid file handle");
    int turn = 0;
    /* Another thread may be opening a file, which can move the table. */
    lumen_lock_acq(&lumen_l1_lock);
    FILE *fp = id > 0 && (size_t)id < lumen_io_cap && lumen_io_files[id].active ? lumen_io_files[id].fp : NULL;
    if (fp && use != IO_NOTHING) {
        turn = lumen_io_files[id].last != IO_NOTHING && lumen_io_files[id].last != use;
        lumen_io_files[id].last = use;
    }
    lumen_lock_rel(&lumen_l1_lock);
    if (!fp) lumen_die("io: invalid file handle");
    if (turn) fseek(fp, 0, SEEK_CUR);
    return fp;
}
static FILE *io_get(LumenVal hv) { return io_get_for(hv, IO_NOTHING); }

/* The next `n` bytes, or what is left of the file. `n` can be far more than
   fits in memory, so the buffer grows with what was read. */
static char *io_read_up_to(FILE *fp, int64_t n, size_t *len) {
    size_t cap = (uint64_t)n < 4096 ? (size_t)n : 4096, got = 0;
    char *buf = (char *)rt_alloc(cap + 1);
    for (;;) {
        size_t r = fread(buf + got, 1, cap - got, fp);
        got += r;
        if (got < cap || (uint64_t)got >= (uint64_t)n) break;
        cap = (uint64_t)n - cap < cap ? (size_t)n : cap * 2;
        buf = (char *)rt_grow(buf, cap + 1);
    }
    *len = got;
    return buf;
}
LumenVal lumen_io_read(LumenVal hv, LumenVal nv) {
    lumen_require_int(hv, "io: invalid file handle");
    int64_t n = lumen_require_int(nv, "io.read: count must be an int");
    FILE *fp = io_get_for(hv, IO_READING);
    if (n <= 0) return lumen_str_new("");
    size_t got = 0;
    char *buf = io_read_up_to(fp, n, &got);
    LumenVal v = lumen_str_new_len(buf, got);
    free(buf); return v;
}
LumenVal lumen_io_read_bytes(LumenVal hv, LumenVal nv) {
    lumen_require_int(hv, "io: invalid file handle");
    int64_t n = lumen_require_int(nv, "io.read_bytes: count must be an int");
    FILE *fp = io_get_for(hv, IO_READING);
    LumenVal lst = lumen_list_new(0);
    if (n <= 0) return lst;
    size_t got = 0;
    uint8_t *buf = (uint8_t *)io_read_up_to(fp, n, &got);
    for (size_t i = 0; i < got; i++) lumen_list_push(lst, lumen_from_int(buf[i]));
    free(buf); return lst;
}
LumenVal lumen_io_read_line(LumenVal hv) {
    FILE *fp = io_get_for(hv, IO_READING);
    size_t cap = 128, len = 0; char *buf = (char *)rt_alloc(cap);
    int c;
    while ((c = fgetc(fp)) != EOF) {
        if (len + 1 >= cap) { cap *= 2; buf = (char *)rt_grow(buf, cap); }
        buf[len++] = (char)c;
        if (c == '\n') break;
    }
    if (len == 0 && c == EOF) { free(buf); return lumen_nil(); }
    LumenVal v = lumen_str_new_len(buf, len); free(buf); return v;
}
LumenVal lumen_io_read_all(LumenVal hv) {
    FILE *fp = io_get_for(hv, IO_READING);
    size_t cap = 4096, len = 0; char *buf = (char *)rt_alloc(cap);
    for (;;) {
        if (len + 4096 > cap) { cap *= 2; buf = (char *)rt_grow(buf, cap); }
        size_t got = fread(buf + len, 1, 4096, fp);
        len += got;
        if (got < 4096) break;
    }
    LumenVal v = lumen_str_new_len(buf, len); free(buf); return v;
}
LumenVal lumen_io_write(LumenVal hv, LumenVal dv) {
    FILE *fp = io_get_for(hv, IO_WRITING);
    size_t n = 0; uint8_t *d = rt_extract_bytes(dv, &n, "io.write");
    size_t wr = n ? fwrite(d, 1, n, fp) : 0;
    rt_scratch_free(d);
    return lumen_from_int((int64_t)wr);
}
LumenVal lumen_io_seek(LumenVal hv, LumenVal ov, LumenVal wv) {
    lumen_require_int(hv, "io: invalid file handle");
    int64_t off = lumen_require_int(ov, "io.seek: offset must be an int");
    int w = (int)lumen_require_int(wv, "io.seek: whence must be an int");
    FILE *fp = io_get(hv);
    int whence = (w == 1) ? SEEK_CUR : (w == 2) ? SEEK_END : SEEK_SET;
    return lumen_bool(lumen_fseek(fp, off, whence) == 0);
}
LumenVal lumen_io_tell(LumenVal hv) { return lumen_from_int((int64_t)lumen_ftell(io_get(hv))); }
LumenVal lumen_io_flush(LumenVal hv) { return lumen_bool(fflush(io_get(hv)) == 0); }
/* Write everything out and wait until the disk has it. */
LumenVal lumen_io_sync(LumenVal hv) {
    FILE *fp = io_get(hv);
    if (fflush(fp) != 0) return lumen_bool(0);
#if defined(_WIN32)
    return lumen_bool(_commit(_fileno(fp)) == 0);
#elif defined(__APPLE__)
    /* `fsync` on macOS leaves the data in the drive's own cache. */
    if (fcntl(fileno(fp), F_FULLFSYNC) == 0) return lumen_bool(1);
    return lumen_bool(fsync(fileno(fp)) == 0);
#else
    return lumen_bool(fsync(fileno(fp)) == 0);
#endif
}
LumenVal lumen_io_close(LumenVal hv) {
    int64_t id = lumen_require_int(hv, "io: invalid file handle");
    lumen_lock_acq(&lumen_l1_lock);
    FILE *fp = NULL;
    if (id > 0 && (size_t)id < lumen_io_cap && lumen_io_files[id].active) {
        fp = lumen_io_files[id].fp;
        lumen_io_files[id].fp = NULL; lumen_io_files[id].active = 0;
    }
    lumen_lock_rel(&lumen_l1_lock);
    if (fp) fclose(fp);
    return lumen_nil();
}
LumenVal lumen_io_print(LumenVal v) {
    if (obj_kind(v) != OBJ_STR) lumen_die("io.print takes a string; use io.print(str(value))");
    size_t n = 0; const char *p = rt_str_ptr(v, &n);
    if (n) fwrite(p, 1, n, stdout);
    output_check(stdout);
    return lumen_nil();
}
LumenVal lumen_io_eprint(LumenVal v) {
    LumenVal s = lumen_to_str(v);
    size_t n = 0; const char *p = rt_str_ptr(s, &n);
    if (n) fwrite(p, 1, n, stderr);
    output_check(stderr);
    return lumen_nil();
}
LumenVal lumen_io_eprintln(LumenVal v) {
    lumen_io_eprint(v);
    fputc('\n', stderr);
    return lumen_nil();
}
LumenVal lumen_io_flush_stdout(void) {
    output_flush(stdout);
    return lumen_nil();
}
LumenVal lumen_io_stdin_read(LumenVal nv) {
    int64_t n = lumen_require_int(nv, "io.stdin_read: size must be an int");
    if (n <= 0) return lumen_str_new("");
    char *buf = (char *)malloc((size_t)n);
    if (!buf) lumen_die("io.stdin_read: the size is too large");
    size_t got = fread(buf, 1, (size_t)n, stdin);
    LumenVal v = lumen_str_new_len(buf, got); free(buf); return v;
}
LumenVal lumen_io_isatty(LumenVal fdv) {
    int64_t given = lumen_require_int(fdv, "io.isatty: fd must be an int");
    /* A number that no descriptor has, and would not survive as an `int`. */
    int fd = given < 0 || given > INT32_MAX ? -1 : (int)given;
#ifdef _WIN32
    /* The CRT counts NUL as a terminal, too. */
    DWORD mode;
    return lumen_bool(_isatty(fd) && GetConsoleMode((HANDLE)_get_osfhandle(fd), &mode));
#else
    return lumen_bool(isatty(fd) != 0);
#endif
}
LumenVal lumen_io_signal_trap(LumenVal sv) {
    int s = (int)lumen_require_int(sv, "io.signal_trap: signal must be an int");
    if (s <= 0 || s >= 64) return lumen_bool(0);
    lumen_sig_flags[s] = 0;
#ifdef _WIN32
    return lumen_bool(signal(s, lumen_sig_handler) != SIG_ERR);
#else
    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = lumen_sig_handler;
    sigemptyset(&sa.sa_mask);
    sa.sa_flags = SA_RESTART;
    return lumen_bool(sigaction(s, &sa, NULL) == 0);
#endif
}
LumenVal lumen_io_signal_poll(LumenVal sv) {
    int s = (int)lumen_require_int(sv, "io.signal_poll: signal must be an int");
    if (s <= 0 || s >= 64) return lumen_bool(0);
    uint32_t f = lumen_sig_flags[s];
    if (f) lumen_sig_flags[s] = 0;
    return lumen_bool(f != 0);
}

/* ---- fs.* extras (glob, symlink, readlink, stat, chmod, mkstemp, flock) -- */
static int rt_glob_match(const char *pat, const char *txt) {
    while (*pat) {
        if (*pat == '*') {
            while (*pat == '*') pat++;
            if (!*pat) return 1;
            for (; *txt; txt++) if (rt_glob_match(pat, txt)) return 1;
            return rt_glob_match(pat, txt);
        } else if (*pat == '?' && *txt) {
            pat++; txt++;
        } else if (*pat == *txt) {
            pat++; txt++;
        } else return 0;
    }
    return *txt == '\0';
}
LumenVal lumen_fs_glob(LumenVal pv) {
    const char *pat = rt_text_arg(pv);
    LumenVal out = lumen_list_new(0);
    if (!pat) return out;
    const char *slash = strrchr(pat, '/');
    const char *bslash = strrchr(pat, '\\');
    if (bslash && (!slash || bslash > slash)) slash = bslash;
    char *dir = NULL;
    const char *file_pat = pat;
    if (slash) {
        size_t dl = (size_t)(slash - pat);
        dir = (char *)rt_alloc(dl + 2);
        memcpy(dir, pat, dl ? dl : 1);
        dir[dl ? dl : 1] = '\0';
        file_pat = slash + 1;
    } else {
        dir = strdup(".");
    }
    DIR *dp = opendir(dir);
    if (dp) {
        struct dirent *ent;
        while ((ent = readdir(dp)) != NULL) {
            if (strcmp(ent->d_name, ".") == 0 || strcmp(ent->d_name, "..") == 0) continue;
            if (rt_glob_match(file_pat, ent->d_name)) {
                size_t pl = strlen(dir) + strlen(ent->d_name) + 4;
                char *full = (char *)rt_alloc(pl);
                if (strcmp(dir, ".") == 0 && !slash) snprintf(full, pl, "%s", ent->d_name);
                else snprintf(full, pl, "%s/%s", dir, ent->d_name);
                lumen_list_push(out, lumen_str_new(full));
                free(full);
            }
        }
        closedir(dp);
    }
    free(dir);
    lumen_list_sort(out);
    return out;
}
LumenVal lumen_fs_symlink(LumenVal tv, LumenVal lv) {
    const char *t = rt_text_arg(tv), *l = rt_text_arg(lv);
    if (!t || !l) return lumen_bool(0);
#ifdef _WIN32
    DWORD attr = lumen_win_file_attributes(t);
    DWORD flags = (attr != INVALID_FILE_ATTRIBUTES && (attr & FILE_ATTRIBUTE_DIRECTORY)) ? 1u : 0u;
    wchar_t *wl = lumen_wide(l), *wt = lumen_wide(t);
    int ok = wl && wt &&
             (CreateSymbolicLinkW(wl, wt, flags | 2u) != 0 || CreateSymbolicLinkW(wl, wt, flags) != 0);
    free(wl);
    free(wt);
    return lumen_bool(ok);
#else
    return lumen_bool(symlink(t, l) == 0);
#endif
}
#ifdef _WIN32
/* The target in a link, as it was written, and not where the link leads in the
   end. NULL if `path` is no link. Release with free. */
static char *win_link_target(const char *path) {
    HANDLE h = lumen_win_create_file(path, 0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                                     OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
    if (h == INVALID_HANDLE_VALUE) return NULL;
    /* REPARSE_DATA_BUFFER, which only the driver kit declares: the tag, then
       from byte 8 on the place and the size of the target in the names. */
    struct { DWORD tag; WORD size, unused, at, length, shown_at, shown_length; WCHAR rest[8192]; } data;
    DWORD got = 0;
    BOOL ok = DeviceIoControl(h, FSCTL_GET_REPARSE_POINT, NULL, 0, &data, sizeof data, &got, NULL);
    CloseHandle(h);
    if (!ok || (data.tag != IO_REPARSE_TAG_SYMLINK && data.tag != IO_REPARSE_TAG_MOUNT_POINT)) return NULL;
    /* A symbolic link has 4 bytes of flags before the names. */
    size_t start = (data.tag == IO_REPARSE_TAG_SYMLINK ? 2 : 0) + data.at / sizeof(WCHAR);
    size_t length = data.length / sizeof(WCHAR);
    if (start + length >= sizeof data.rest / sizeof(WCHAR)) return NULL;
    WCHAR *target = data.rest + start;
    target[length] = 0;
    if (wcsncmp(target, L"\\??\\", 4) == 0) {
        target += 4;
        if (wcsncmp(target, L"UNC\\", 4) == 0) *(target += 2) = L'\\';
    }
    return lumen_narrow(target, 0);
}
#endif
LumenVal lumen_fs_readlink(LumenVal pv) {
    const char *p = rt_text_arg(pv);
    if (!p) return lumen_nil();
#ifdef _WIN32
    char *target = win_link_target(p);
    return target ? rt_str_take(target) : lumen_nil();
#else
    char buf[4096]; ssize_t n = readlink(p, buf, sizeof(buf) - 1);
    if (n < 0) return lumen_nil();
    return lumen_str_new_len(buf, (size_t)n);
#endif
}
LumenVal lumen_fs_stat(LumenVal pv) {
    const char *p = rt_text_arg(pv);
    if (!p) return lumen_nil();
#ifdef _WIN32
    struct stat st;
    if (stat(p, &st) != 0) return lumen_nil();
    DWORD attr = lumen_win_file_attributes(p);
    int is_sym = (attr != INVALID_FILE_ATTRIBUTES && (attr & FILE_ATTRIBUTE_REPARSE_POINT)) != 0;
#else
    struct stat st;
    if (lstat(p, &st) != 0) return lumen_nil();
    int is_sym = S_ISLNK(st.st_mode);
#endif
    LumenVal m = lumen_map_new();
    lumen_map_set(m, lumen_str_new("size"), lumen_from_int((int64_t)st.st_size));
    lumen_map_set(m, lumen_str_new("is_file"), lumen_bool((st.st_mode & S_IFMT) == S_IFREG));
    lumen_map_set(m, lumen_str_new("is_dir"), lumen_bool((st.st_mode & S_IFMT) == S_IFDIR));
    lumen_map_set(m, lumen_str_new("is_symlink"), lumen_bool(is_sym));
    lumen_map_set(m, lumen_str_new("mtime"), lumen_from_int((int64_t)st.st_mtime));
    lumen_map_set(m, lumen_str_new("mode"), lumen_from_int((int64_t)(st.st_mode & 07777)));
    return m;
}
LumenVal lumen_fs_chmod(LumenVal pv, LumenVal mv) {
    const char *p = rt_text_arg(pv);
    int m = (int)lumen_require_int(mv, "fs.chmod: mode must be an int");
    if (!p) return lumen_bool(0);
#ifdef _WIN32
    /* On the file that a link leads to, as chmod does elsewhere. */
    HANDLE h = lumen_win_create_file(p, FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES,
                                     FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, OPEN_EXISTING,
                                     FILE_FLAG_BACKUP_SEMANTICS);
    if (h == INVALID_HANDLE_VALUE) return lumen_false();
    BY_HANDLE_FILE_INFORMATION now;
    FILE_BASIC_INFO next = {0}; /* a time of 0 stays as it is */
    BOOL ok = GetFileInformationByHandle(h, &now);
    if (ok) {
        DWORD kept = now.dwFileAttributes & ~(DWORD)(FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_NORMAL);
        next.FileAttributes = kept | ((m & 0200) ? 0 : FILE_ATTRIBUTE_READONLY);
        if (!next.FileAttributes) next.FileAttributes = FILE_ATTRIBUTE_NORMAL;
        ok = SetFileInformationByHandle(h, FileBasicInfo, &next, sizeof next);
    }
    CloseHandle(h);
    return lumen_bool(ok != 0);
#else
    return lumen_bool(chmod(p, (mode_t)m) == 0);
#endif
}
LumenVal lumen_fs_mkstemp(LumenVal prefv) {
    const char *pref = rt_text_arg(prefv);
    if (!pref) pref = "lumen_";
    int is_abs = (pref[0] == '/' || pref[0] == '\\' ||
                  (isalpha((unsigned char)pref[0]) && pref[1] == ':'));
    LumenVal td = is_abs ? lumen_nil() : lumen_fs_temp_dir();
    const char *tdir = is_abs ? NULL : rt_text_arg(td);
    for (int attempt = 0; attempt < 64; attempt++) {
        /* Random, so that no other user can guess the name. */
        uint64_t name;
        char path[1024];
        if (!rt_csprng((uint8_t *)&name, sizeof name)) break;
        int len = snprintf(path, sizeof path, "%s%s%s%016" PRIx64 ".tmp",
                           is_abs ? "" : tdir ? tdir : ".", is_abs ? "" : "/", pref, name);
        if (len < 0 || (size_t)len >= sizeof path) break;
#ifdef _WIN32
        int fd = lumen_win_open(path, _O_CREAT | _O_EXCL | _O_RDWR | _O_BINARY, _S_IREAD | _S_IWRITE);
        if (fd >= 0) { _close(fd); return lumen_str_new(path); }
#else
        int fd = open(path, O_CREAT | O_EXCL | O_RDWR, 0600);
        if (fd >= 0) { close(fd); return lumen_str_new(path); }
#endif
    }
    return lumen_nil();
}
static LumenVal fs_lock(LumenVal hv, LumenVal exv, int wait) {
    lumen_require_int(hv, "io: invalid file handle");
    int excl = lumen_truthy(exv);
    FILE *fp = io_get(hv);
#ifdef _WIN32
    HANDLE h = (HANDLE)_get_osfhandle(_fileno(fp));
    OVERLAPPED ov; memset(&ov, 0, sizeof(ov));
    DWORD flags = (excl ? LOCKFILE_EXCLUSIVE_LOCK : 0) | (wait ? 0 : LOCKFILE_FAIL_IMMEDIATELY);
    return lumen_bool(LockFileEx(h, flags, 0, MAXDWORD, MAXDWORD, &ov) != 0);
#else
    return lumen_bool(flock(fileno(fp), (excl ? LOCK_EX : LOCK_SH) | (wait ? 0 : LOCK_NB)) == 0);
#endif
}
LumenVal lumen_fs_flock(LumenVal hv, LumenVal exv) { return fs_lock(hv, exv, 1); }
LumenVal lumen_fs_try_flock(LumenVal hv, LumenVal exv) { return fs_lock(hv, exv, 0); }
LumenVal lumen_fs_funlock(LumenVal hv) {
    FILE *fp = io_get(hv);
#ifdef _WIN32
    HANDLE h = (HANDLE)_get_osfhandle(_fileno(fp));
    OVERLAPPED ov; memset(&ov, 0, sizeof(ov));
    return lumen_bool(UnlockFileEx(h, 0, MAXDWORD, MAXDWORD, &ov) != 0);
#else
    return lumen_bool(flock(fileno(fp), LOCK_UN) == 0);
#endif
}

/* ---- os.* extras (chdir, environ, homedir) ------------------------------- */
LumenVal lumen_os_chdir(LumenVal pv) {
    const char *p = rt_text_arg(pv);
    if (!p) return lumen_bool(0);
#ifdef _WIN32
    return lumen_bool(lumen_win_chdir(p) == 0);
#else
    return lumen_bool(chdir(p) == 0);
#endif
}
LumenVal lumen_os_environ(void) {
    LumenVal m = lumen_map_new();
#ifdef _WIN32
    /* The C library's _environ is in the ANSI code page. Copy the process
       environment into recorded scratch memory, so a raise releases it. */
    wchar_t *block = GetEnvironmentStringsW();
    if (!block) return m;
    size_t units = 0;
    while (block[units]) units += wcslen(block + units) + 1;
    wchar_t *copy = (wchar_t *)malloc((units + 1) * sizeof(wchar_t));
    if (copy) memcpy(copy, block, (units + 1) * sizeof(wchar_t));
    FreeEnvironmentStringsW(block);
    if (!copy) return m;
    rt_scratch_add(copy);
    for (wchar_t *e = copy; *e;) {
        wchar_t *next = e + wcslen(e) + 1;
        /* Names such as "=C:" start with the separator. */
        wchar_t *eq = wcschr(e + 1, L'=');
        if (eq) {
            *eq = 0;
            char *ks = lumen_narrow(e, 0), *vs = lumen_narrow(eq + 1, 0);
            if (ks && vs) {
                rt_scratch_add(vs);
                LumenVal k = rt_str_take(ks);
                rt_scratch_forget(vs);
                LumenVal v = rt_str_take(vs);
                lumen_map_set(m, k, v);
            } else {
                free(ks);
                free(vs);
            }
        }
        e = next;
    }
    rt_scratch_free(copy);
#else
    extern char **environ;
    char **env = environ;
    if (env) {
        for (size_t i = 0; env[i]; i++) {
            const char *eq = strchr(env[i], '=');
            if (!eq || eq == env[i]) continue;
            LumenVal k = lumen_str_new_len(env[i], (size_t)(eq - env[i]));
            LumenVal v = lumen_str_new(eq + 1);
            lumen_map_set(m, k, v);
        }
    }
#endif
    return m;
}
LumenVal lumen_os_homedir(void) {
#ifdef _WIN32
    char *h = rt_getenv_dup("USERPROFILE");
    if (!h || !h[0]) { free(h); h = rt_getenv_dup("HOME"); }
#else
    char *h = rt_getenv_dup("HOME");
#endif
    return h ? rt_str_take(h) : lumen_str_new("");
}

/* ---- proc.spawn / pipe control ------------------------------------------- */
typedef struct {
    int active;
    int done;
    int exit_code;
#ifdef _WIN32
    HANDLE proc;
    HANDLE in_w;
    HANDLE out_r;
    HANDLE err_r;
#else
    pid_t pid;
    int in_w;
    int out_r;
    int err_r;
#endif
} LumenSpawnSlot;
static LumenSpawnSlot *lumen_spawns[LUMEN_HANDLE_SLOTS];
static size_t lumen_spawns_cap = 0;

LumenVal lumen_proc_spawn(LumenVal cmdv, LumenVal argsv) {
    const char *cmd = rt_text_arg(cmdv);
    if (!cmd) return lumen_from_int(0);
    if (!lumen_is_ptr(argsv) || obj_kind(argsv) != OBJ_LIST) return lumen_from_int(0);
    LumenList *al = list_steady(argsv);
#ifdef _WIN32
    SECURITY_ATTRIBUTES sa; sa.nLength = sizeof(sa); sa.bInheritHandle = TRUE; sa.lpSecurityDescriptor = NULL;
    HANDLE in_r = NULL, in_w = NULL, out_r = NULL, out_w = NULL, err_r = NULL, err_w = NULL;
    if (!CreatePipe(&in_r, &in_w, &sa, 0)) return lumen_from_int(0);
    if (!CreatePipe(&out_r, &out_w, &sa, 0)) { CloseHandle(in_r); CloseHandle(in_w); return lumen_from_int(0); }
    if (!CreatePipe(&err_r, &err_w, &sa, 0)) { CloseHandle(in_r); CloseHandle(in_w); CloseHandle(out_r); CloseHandle(out_w); return lumen_from_int(0); }
    SetHandleInformation(in_w, HANDLE_FLAG_INHERIT, 0);
    SetHandleInformation(out_r, HANDLE_FLAG_INHERIT, 0);
    SetHandleInformation(err_r, HANDLE_FLAG_INHERIT, 0);
    size_t cn = 0;
    const char *cmd_p = rt_str_ptr(cmdv, &cn);
    size_t cap = cn + 128, len = 0;
    char *cmdline = (char *)rt_alloc(cap);
    rt_win_quote_arg(cmd_p, cn, &cmdline, &len, &cap);
    for (size_t i = 0; i < al->len; i++) {
        if (len + 2 > cap) { cap *= 2; cmdline = (char *)rt_grow(cmdline, cap); }
        cmdline[len++] = ' ';
        size_t an = 0;
        const char *ap = rt_str_ptr(al->items[i], &an);
        rt_win_quote_arg(ap, an, &cmdline, &len, &cap);
    }
    cmdline[len] = '\0';
    STARTUPINFOW si; memset(&si, 0, sizeof(si)); si.cb = sizeof(si);
    si.dwFlags = STARTF_USESTDHANDLES; si.hStdInput = in_r; si.hStdOutput = out_w; si.hStdError = err_w;
    PROCESS_INFORMATION pi; memset(&pi, 0, sizeof(pi));
    wchar_t *wide_cmd = lumen_wide(cmdline);
    BOOL ok = wide_cmd && CreateProcessW(NULL, wide_cmd, NULL, NULL, TRUE, 0, NULL, NULL, &si, &pi);
    free(wide_cmd);
    free(cmdline);
    CloseHandle(in_r); CloseHandle(out_w); CloseHandle(err_w);
    if (!ok) { CloseHandle(in_w); CloseHandle(out_r); CloseHandle(err_r); return lumen_from_int(0); }
    CloseHandle(pi.hThread);
#else
    char **argv = (char **)malloc((al->len + 2) * sizeof(char *));
    if (!argv) return lumen_from_int(0);
    argv[0] = (char *)cmd;
    for (size_t i = 0; i < al->len; i++) argv[i + 1] = (char *)rt_text_arg(al->items[i]);
    argv[al->len + 1] = NULL;
    int p_in[2], p_out[2], p_err[2];
    if (pipe(p_in) != 0) { free(argv); return lumen_from_int(0); }
    if (pipe(p_out) != 0) { close(p_in[0]); close(p_in[1]); free(argv); return lumen_from_int(0); }
    if (pipe(p_err) != 0) { close(p_in[0]); close(p_in[1]); close(p_out[0]); close(p_out[1]); free(argv); return lumen_from_int(0); }
    int start[2];
    if (rt_start_pipe(start) != 0) { close(p_in[0]); close(p_in[1]); close(p_out[0]); close(p_out[1]); close(p_err[0]); close(p_err[1]); free(argv); return lumen_from_int(0); }
    pid_t pid = fork();
    if (pid == 0) {
        dup2(p_in[0], STDIN_FILENO); dup2(p_out[1], STDOUT_FILENO); dup2(p_err[1], STDERR_FILENO);
        close(p_in[0]); close(p_in[1]); close(p_out[0]); close(p_out[1]); close(p_err[0]); close(p_err[1]);
        rt_start_program(cmd, argv, start);
    }
    free(argv);
    close(p_in[0]); close(p_out[1]); close(p_err[1]);
    if (rt_start_error(pid, start) != 0 || pid < 0) { close(p_in[1]); close(p_out[0]); close(p_err[0]); return lumen_from_int(0); }
#endif
    lumen_lock_acq(&lumen_l1_lock);
    size_t id = 0;
    for (size_t i = 1; i < lumen_spawns_cap; i++) { if (!lumen_spawns[i]->active) { id = i; break; } }
    if (id == 0) {
        size_t old = lumen_spawns_cap, ncap = old == 0 ? 16 : old * 2;
        if (ncap > LUMEN_HANDLE_SLOTS) ncap = LUMEN_HANDLE_SLOTS;
        if (old >= ncap) lumen_die_unlock(&lumen_l1_lock, "too many open handles");
        for (size_t j = old; j < ncap; j++) { lumen_spawns[j] = (LumenSpawnSlot *)calloc(1, sizeof(LumenSpawnSlot)); if (!lumen_spawns[j]) lumen_die_unlock(&lumen_l1_lock, "out of memory"); }
        lumen_spawns_cap = ncap; id = old == 0 ? 1 : old;
    }
    lumen_spawns[id]->active = 1; lumen_spawns[id]->done = 0; lumen_spawns[id]->exit_code = -1;
#ifdef _WIN32
    lumen_spawns[id]->proc = pi.hProcess; lumen_spawns[id]->in_w = in_w; lumen_spawns[id]->out_r = out_r; lumen_spawns[id]->err_r = err_r;
#else
    lumen_spawns[id]->pid = pid; lumen_spawns[id]->in_w = p_in[1]; lumen_spawns[id]->out_r = p_out[0]; lumen_spawns[id]->err_r = p_err[0];
#endif
    lumen_lock_rel(&lumen_l1_lock);
    return lumen_from_int((int64_t)id);
}
static LumenSpawnSlot *sp_get(LumenVal hv) {
    int64_t id = lumen_require_int(hv, "proc: invalid handle");
    if (id <= 0 || (size_t)id >= lumen_spawns_cap || !lumen_spawns[id]->active) lumen_die("proc: invalid handle");
    return lumen_spawns[id];
}
LumenVal lumen_proc_write_stdin(LumenVal hv, LumenVal dv) {
    lumen_require_int(hv, "proc: invalid handle");
    size_t n = 0;
    uint8_t *p = rt_extract_bytes(dv, &n, "proc.write_stdin");
    LumenSpawnSlot *s = sp_get(hv);
    int64_t written = 0;
#ifdef _WIN32
    DWORD wr = 0;
    if (n && s->in_w && WriteFile(s->in_w, p, (DWORD)n, &wr, NULL)) written = (int64_t)wr;
#else
    if (n && s->in_w >= 0) written = (int64_t)write(s->in_w, p, n);
#endif
    rt_scratch_free(p);
    return lumen_from_int(written < 0 ? 0 : written);
}
LumenVal lumen_proc_close_stdin(LumenVal hv) {
    LumenSpawnSlot *s = sp_get(hv);
#ifdef _WIN32
    if (s->in_w) { CloseHandle(s->in_w); s->in_w = NULL; }
#else
    if (s->in_w >= 0) { close(s->in_w); s->in_w = -1; }
#endif
    return lumen_nil();
}
static LumenVal sp_read_pipe(
#ifdef _WIN32
    HANDLE h,
#else
    int h,
#endif
    LumenVal nv) {
    int64_t n = lumen_require_int(nv, "proc: the size to read must be an int");
    if (n <= 0) return lumen_str_new("");
    if (n > 1 << 20) n = 1 << 20; /* a pipe never gives as much at once */
    char *buf = (char *)rt_alloc((size_t)n);
#ifdef _WIN32
    DWORD rd = 0;
    if (!h || !ReadFile(h, buf, (DWORD)n, &rd, NULL)) { free(buf); return lumen_str_new(""); }
    LumenVal v = lumen_str_new_len(buf, (size_t)rd);
#else
    if (h < 0) { free(buf); return lumen_str_new(""); }
    ssize_t rd = read(h, buf, (size_t)n);
    LumenVal v = lumen_str_new_len(buf, rd > 0 ? (size_t)rd : 0);
#endif
    free(buf); return v;
}
static void sp_check_read(LumenVal hv, LumenVal nv) {
    lumen_require_int(hv, "proc: invalid handle");
    lumen_require_int(nv, "proc: the size to read must be an int");
}
LumenVal lumen_proc_read_stdout(LumenVal hv, LumenVal nv) {
    sp_check_read(hv, nv);
    return sp_read_pipe(sp_get(hv)->out_r, nv);
}
LumenVal lumen_proc_read_stderr(LumenVal hv, LumenVal nv) {
    sp_check_read(hv, nv);
    return sp_read_pipe(sp_get(hv)->err_r, nv);
}
LumenVal lumen_proc_try_wait(LumenVal hv) {
    LumenSpawnSlot *s = sp_get(hv);
    if (s->done) return lumen_from_int(s->exit_code);
#ifdef _WIN32
    DWORD wr = WaitForSingleObject(s->proc, 0);
    if (wr == WAIT_OBJECT_0) {
        DWORD ec = 0; GetExitCodeProcess(s->proc, &ec);
        s->done = 1; s->exit_code = (int)ec;
        return lumen_from_int(s->exit_code);
    }
#else
    int st = 0;
    if (waitpid(s->pid, &st, WNOHANG) > 0) {
        s->done = 1; s->exit_code = WIFEXITED(st) ? WEXITSTATUS(st) : -1;
        return lumen_from_int(s->exit_code);
    }
#endif
    return lumen_from_int(-1);
}
LumenVal lumen_proc_wait(LumenVal hv) {
    LumenSpawnSlot *s = sp_get(hv);
    if (!s->done) {
#ifdef _WIN32
        WaitForSingleObject(s->proc, INFINITE);
        DWORD ec = 0; GetExitCodeProcess(s->proc, &ec);
        s->done = 1; s->exit_code = (int)ec;
#else
        int st = 0; waitpid(s->pid, &st, 0);
        s->done = 1; s->exit_code = WIFEXITED(st) ? WEXITSTATUS(st) : -1;
#endif
    }
#ifdef _WIN32
    if (s->in_w) CloseHandle(s->in_w);
    if (s->out_r) CloseHandle(s->out_r);
    if (s->err_r) CloseHandle(s->err_r);
    if (s->proc) CloseHandle(s->proc);
#else
    if (s->in_w >= 0) close(s->in_w);
    if (s->out_r >= 0) close(s->out_r);
    if (s->err_r >= 0) close(s->err_r);
#endif
    int ec = s->exit_code; s->active = 0;
    return lumen_from_int(ec);
}
LumenVal lumen_proc_kill(LumenVal hv) {
    LumenSpawnSlot *s = sp_get(hv);
#ifdef _WIN32
    return lumen_bool(s->proc && TerminateProcess(s->proc, 1) != 0);
#else
    return lumen_bool(kill(s->pid, SIGKILL) == 0);
#endif
}
