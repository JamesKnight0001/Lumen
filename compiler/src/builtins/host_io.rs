//! Streams, signals and child processes for the interpreter and VM.
use super::*;

pub(super) fn l1_io_table() -> &'static std::sync::Mutex<Vec<Option<std::fs::File>>> {
    static T: std::sync::OnceLock<std::sync::Mutex<Vec<Option<std::fs::File>>>> =
        std::sync::OnceLock::new();
    T.get_or_init(|| std::sync::Mutex::new(vec![None]))
}
pub(super) fn l1_io_open(path: &str, mode: &str) -> i64 {
    let mut oo = std::fs::OpenOptions::new();
    let m = mode.replace('b', "");
    match m.as_str() {
        "r" => {
            oo.read(true);
        }
        "r+" => {
            oo.read(true).write(true);
        }
        "w" => {
            oo.write(true).create(true).truncate(true);
        }
        "w+" => {
            oo.read(true).write(true).create(true).truncate(true);
        }
        "a" => {
            oo.append(true).create(true);
            #[cfg(windows)]
            {
                // Appending alone does not allow LockFileEx; the right to read
                // does. The rights are those of `append` with FILE_READ_DATA.
                use std::os::windows::fs::OpenOptionsExt;
                oo.access_mode(0x0012_0114 | 0x1);
            }
        }
        "a+" => {
            oo.read(true).append(true).create(true);
        }
        _ => {
            oo.read(true);
        }
    }
    let Ok(mut f) = oo.open(path) else {
        return 0;
    };
    if m == "a" {
        // Nothing to read from here, as in a native program.
        let _ = std::io::Seek::seek(&mut f, std::io::SeekFrom::End(0));
    }
    let mut t = l1_io_table().lock().unwrap();
    for (i, s) in t.iter_mut().enumerate().skip(1) {
        if s.is_none() {
            *s = Some(f);
            return i as i64;
        }
    }
    t.push(Some(f));
    (t.len() - 1) as i64
}
/// The handle of an open file: an int, as `io.open` returns it.
pub(super) fn io_id(v: &Value) -> Result<i64, String> {
    match v {
        Value::Int(n) => Ok(*n),
        _ => Err("io: invalid file handle".into()),
    }
}
/// The id of an open file, for functions that then check other arguments.
pub(super) fn io_open_id(v: &Value) -> Result<i64, String> {
    let id = io_id(v)?;
    l1_io_op(id, |_| id)
}
/// The modes of `io.open`: `r`, `w` or `a`, then `+` and `b` or `t`. Every
/// mode opens the file as bytes, so `b` and `t` change nothing.
pub(super) fn io_mode(v: &Value) -> Result<String, String> {
    if let Value::Str(s) = v {
        let text = s.text();
        let mode = match text.as_bytes() {
            [first @ (b'r' | b'w' | b'a'), rest @ ..] => match rest {
                b"" | b"b" | b"t" => Some((*first, false)),
                b"+" | b"+b" | b"b+" | b"+t" | b"t+" => Some((*first, true)),
                _ => None,
            },
            _ => None,
        };
        if let Some((first, plus)) = mode {
            return Ok(format!("{}{}", first as char, if plus { "+" } else { "" }));
        }
    }
    Err("io.open: mode must be r, w or a, with an optional + and b".into())
}
pub(super) fn l1_io_op<R>(id: i64, f: impl FnOnce(&mut std::fs::File) -> R) -> Result<R, String> {
    let mut t = l1_io_table().lock().unwrap();
    let fp = t
        .get_mut(id.max(0) as usize)
        .and_then(|s| s.as_mut())
        .ok_or("io: invalid file handle")?;
    Ok(f(fp))
}
/// The next `n` bytes, or what is left of the file. `n` can be far more than
/// fits in memory, so the buffer grows with what was read.
fn read_up_to(fp: &mut std::fs::File, n: i64) -> Vec<u8> {
    use std::io::Read;
    let mut buf = Vec::new();
    let _ = fp.take(n.max(0) as u64).read_to_end(&mut buf);
    buf
}
pub(super) fn l1_io_read(id: i64, n: i64) -> Result<Value, String> {
    l1_io_op(id, |fp| str_val(read_up_to(fp, n)))
}
pub(super) fn l1_io_read_bytes(id: i64, n: i64) -> Result<Value, String> {
    l1_io_op(id, |fp| {
        let got = read_up_to(fp, n);
        list_val(got.into_iter().map(|b| Value::Int(b as i64)).collect())
    })
}
pub(super) fn l1_io_read_line(id: i64) -> Result<Value, String> {
    use std::io::Read;
    l1_io_op(id, |fp| {
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        while fp.read(&mut byte).unwrap_or(0) == 1 {
            buf.push(byte[0]);
            if byte[0] == b'\n' {
                break;
            }
        }
        if buf.is_empty() {
            Value::Nil
        } else {
            str_val(&buf)
        }
    })
}
pub(super) fn l1_io_read_all(id: i64) -> Result<Value, String> {
    use std::io::Read;
    l1_io_op(id, |fp| {
        let mut buf = Vec::new();
        let _ = fp.read_to_end(&mut buf);
        str_val(&buf)
    })
}
pub(super) fn l1_io_write(id: i64, b: &[u8]) -> Result<Value, String> {
    use std::io::Write;
    l1_io_op(id, |fp| Value::Int(if fp.write_all(b).is_ok() { b.len() as i64 } else { 0 }))
}
pub(super) fn l1_io_seek(id: i64, off: i64, whence: i64) -> Result<Value, String> {
    use std::io::{Seek, SeekFrom};
    // A place before the start is no place, as in a native program.
    if !matches!(whence, 1 | 2) && off < 0 {
        return l1_io_op(id, |_| Value::Bool(false));
    }
    let pos = match whence {
        1 => SeekFrom::Current(off),
        2 => SeekFrom::End(off),
        _ => SeekFrom::Start(off as u64),
    };
    l1_io_op(id, |fp| Value::Bool(fp.seek(pos).is_ok()))
}
pub(super) fn l1_io_tell(id: i64) -> Result<Value, String> {
    use std::io::Seek;
    l1_io_op(
        id,
        |fp| Value::Int(fp.stream_position().unwrap_or(0) as i64),
    )
}
pub(super) fn l1_io_flush(id: i64) -> Result<Value, String> {
    use std::io::Write;
    l1_io_op(id, |fp| Value::Bool(fp.flush().is_ok()))
}
/// Wait until the disk has everything written to `id`.
pub(super) fn l1_io_sync(id: i64) -> Result<Value, String> {
    l1_io_op(id, |fp| Value::Bool(fp.sync_all().is_ok()))
}
/// Make the names in directory `path` survive a power failure. Windows has no
/// call for it, so there this only checks that the directory exists.
pub(super) fn fs_sync_dir(path: &str) -> bool {
    if cfg!(windows) {
        return std::path::Path::new(path).is_dir();
    }
    std::path::Path::new(path).is_dir() && std::fs::File::open(path).is_ok_and(|d| d.sync_all().is_ok())
}
pub(super) fn l1_io_close(id: i64) {
    let mut t = l1_io_table().lock().unwrap();
    if let Some(s) = t.get_mut(id.max(0) as usize) {
        *s = None;
    }
}
/// What `fs.flock`, `fs.try_flock` and `fs.funlock` do to a whole file.
#[derive(Clone, Copy)]
pub(super) enum FileLock {
    Take { exclusive: bool, wait: bool },
    Release,
}

pub(super) fn l1_io_flock(id: i64, action: FileLock) -> Result<Value, String> {
    // A copy of the handle, so that a wait does not stop other file calls.
    let fp = match l1_io_table().lock().unwrap().get(id.max(0) as usize) {
        Some(Some(fp)) => match fp.try_clone() {
            Ok(fp) => fp,
            Err(_) => return Ok(Value::Bool(false)),
        },
        _ => return Err("io: invalid file handle".into()),
    };
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        extern "C" {
            fn flock(fd: std::ffi::c_int, op: std::ffi::c_int) -> std::ffi::c_int;
        }
        let op = match action {
            FileLock::Take { exclusive, wait } => {
                (if exclusive { 2 /* LOCK_EX */ } else { 1 /* LOCK_SH */ })
                    | (if wait { 0 } else { 4 /* LOCK_NB */ })
            }
            FileLock::Release => 8, /* LOCK_UN */
        };
        Ok(Value::Bool(unsafe { flock(fp.as_raw_fd(), op) == 0 }))
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        #[repr(C)]
        #[derive(Default)]
        struct Overlapped {
            internal: [usize; 2],
            offset: [u32; 2],
            event: usize,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn LockFileEx(file: *mut std::ffi::c_void, flags: u32, reserved: u32, low: u32, high: u32, at: *mut Overlapped) -> i32;
            fn UnlockFileEx(file: *mut std::ffi::c_void, reserved: u32, low: u32, high: u32, at: *mut Overlapped) -> i32;
        }
        let file = fp.as_raw_handle();
        let mut at = Overlapped::default();
        // The same range as lumen_fs_flock in io.c, so both see each other.
        let done = match action {
            FileLock::Take { exclusive, wait } => {
                let flags = (if exclusive { 2 } else { 0 }) | (if wait { 0 } else { 1 });
                unsafe { LockFileEx(file, flags, 0, u32::MAX, u32::MAX, &mut at) }
            }
            FileLock::Release => unsafe { UnlockFileEx(file, 0, u32::MAX, u32::MAX, &mut at) },
        };
        Ok(Value::Bool(done != 0))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (fp, action);
        Ok(Value::Bool(false))
    }
}

pub(super) fn l1_sig_flags() -> &'static [std::sync::atomic::AtomicBool; 64] {
    static FLAGS: [std::sync::atomic::AtomicBool; 64] =
        [const { std::sync::atomic::AtomicBool::new(false) }; 64];
    &FLAGS
}
extern "C" fn l1_c_sig_handler(sig: std::ffi::c_int) {
    if (0..64).contains(&sig) {
        l1_sig_flags()[sig as usize].store(true, std::sync::atomic::Ordering::SeqCst);
    }
}
extern "C" {
    fn signal(sig: std::ffi::c_int, handler: usize) -> usize;
}
pub(super) fn l1_sig_trap(sig: i64) -> bool {
    if !(1..64).contains(&sig) {
        return false;
    }
    l1_sig_flags()[sig as usize].store(false, std::sync::atomic::Ordering::SeqCst);
    unsafe {
        signal(
            sig as std::ffi::c_int,
            l1_c_sig_handler as *const () as usize,
        ) != usize::MAX
    }
}
pub(super) fn l1_sig_poll(sig: i64) -> bool {
    if !(1..64).contains(&sig) {
        return false;
    }
    l1_sig_flags()[sig as usize].swap(false, std::sync::atomic::Ordering::SeqCst)
}

pub(super) fn l1_glob_match(p: &[u8], t: &[u8]) -> bool {
    if p.is_empty() {
        return t.is_empty();
    }
    if p[0] == b'*' {
        let mut i = 0;
        while i < p.len() && p[i] == b'*' {
            i += 1;
        }
        let rest = &p[i..];
        if rest.is_empty() {
            return true;
        }
        for j in 0..=t.len() {
            if l1_glob_match(rest, &t[j..]) {
                return true;
            }
        }
        return false;
    }
    if p[0] == b'?' && !t.is_empty() {
        return l1_glob_match(&p[1..], &t[1..]);
    }
    !t.is_empty() && p[0] == t[0] && l1_glob_match(&p[1..], &t[1..])
}
pub(super) fn l1_fs_glob(pat: &str) -> Value {
    let p = std::path::Path::new(pat);
    let dir = p
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let fpat = p.file_name().and_then(|s| s.to_str()).unwrap_or(pat);
    let has_dir = p.parent().is_some_and(|d| !d.as_os_str().is_empty());
    let mut res = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().into_owned();
            if l1_glob_match(fpat.as_bytes(), name.as_bytes()) {
                let s = if has_dir {
                    format!("{}/{}", dir.to_string_lossy(), name)
                } else {
                    name
                };
                res.push(s);
            }
        }
    }
    res.sort();
    list_val(res.into_iter().map(str_val).collect())
}
pub(super) fn l1_fs_symlink(target: &str, link: &str) -> bool {
    #[cfg(windows)]
    {
        if std::path::Path::new(target).is_dir() {
            std::os::windows::fs::symlink_dir(target, link).is_ok()
        } else {
            std::os::windows::fs::symlink_file(target, link).is_ok()
        }
    }
    #[cfg(not(windows))]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
}
pub(super) fn l1_fs_stat(path: &str) -> Value {
    let Ok(md) = std::fs::symlink_metadata(path) else {
        return Value::Nil;
    };
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        (md.permissions().mode() & 0o7777) as i64
    };
    // The bits that `stat` of the Windows C library reports to native programs.
    #[cfg(not(unix))]
    let mode = {
        let runs = md.is_dir()
            || std::path::Path::new(path).extension().is_some_and(|e| {
                ["exe", "bat", "cmd", "com"]
                    .iter()
                    .any(|x| e.eq_ignore_ascii_case(x))
            });
        let base = if md.permissions().readonly() {
            0o444
        } else {
            0o666
        };
        base | if runs { 0o111 } else { 0 }
    };
    Value::Map(crate::interp::lumen_map(vec![
        (str_val("size"), Value::Int(md.len() as i64)),
        (str_val("is_file"), Value::Bool(md.is_file())),
        (str_val("is_dir"), Value::Bool(md.is_dir())),
        (
            str_val("is_symlink"),
            Value::Bool(md.file_type().is_symlink()),
        ),
        (str_val("mtime"), Value::Int(mtime)),
        (str_val("mode"), Value::Int(mode)),
    ]))
}
pub(super) fn l1_fs_chmod(path: &str, mode: i64) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode as u32)).is_ok()
    }
    #[cfg(not(unix))]
    {
        let Ok(md) = std::fs::metadata(path) else {
            return false;
        };
        let mut p = md.permissions();
        p.set_readonly((mode & 0o200) == 0);
        std::fs::set_permissions(path, p).is_ok()
    }
}
/// A new empty file with a random name, which only this user can open.
pub(super) fn l1_fs_mkstemp(prefix: &str) -> Value {
    let td = std::env::temp_dir();
    let mut options = std::fs::OpenOptions::new();
    options.create_new(true).read(true).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    for _ in 0..64 {
        let Ok(name) = crate::private_dir::random_name() else { break };
        let p = td.join(format!("{prefix}{name}.tmp"));
        if options.open(&p).is_ok() {
            return str_val(path_normalize_str(&p.to_string_lossy()));
        }
    }
    Value::Nil
}

pub(super) struct L1Spawn {
    child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
    stdout: Option<std::process::ChildStdout>,
    stderr: Option<std::process::ChildStderr>,
}
pub(super) fn l1_proc_table() -> &'static std::sync::Mutex<Vec<Option<L1Spawn>>> {
    static T: std::sync::OnceLock<std::sync::Mutex<Vec<Option<L1Spawn>>>> =
        std::sync::OnceLock::new();
    T.get_or_init(|| std::sync::Mutex::new(vec![None]))
}
pub(super) fn l1_proc_spawn(cmd: &str, args_v: &Value) -> Result<Value, String> {
    let Value::List(al) = args_v else {
        return Err("proc.spawn: args must be list".into());
    };
    let args: Vec<String> = al.borrow().iter().map(as_str).collect();
    let mut c = match std::process::Command::new(cmd)
        .args(&args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return Ok(Value::Int(0)),
    };
    let entry = L1Spawn {
        stdin: c.stdin.take(),
        stdout: c.stdout.take(),
        stderr: c.stderr.take(),
        child: c,
    };
    let mut t = l1_proc_table().lock().unwrap();
    for (i, s) in t.iter_mut().enumerate().skip(1) {
        if s.is_none() {
            *s = Some(entry);
            return Ok(Value::Int(i as i64));
        }
    }
    t.push(Some(entry));
    Ok(Value::Int((t.len() - 1) as i64))
}
pub(super) fn l1_proc_write_stdin(id: i64, data: &Value) -> Result<Value, String> {
    use std::io::Write;
    let mut t = l1_proc_table().lock().unwrap();
    let s = t
        .get_mut(id.max(0) as usize)
        .and_then(|x| x.as_mut())
        .ok_or("proc: invalid spawn handle")?;
    let b = val_bytes(data, "proc.write_stdin")?;
    let n = s
        .stdin
        .as_mut()
        .and_then(|st| st.write(&b).ok())
        .unwrap_or(0);
    Ok(Value::Int(n as i64))
}
pub(super) fn l1_proc_close_stdin(id: i64) -> Result<(), String> {
    let mut t = l1_proc_table().lock().unwrap();
    let s = t
        .get_mut(id.max(0) as usize)
        .and_then(|x| x.as_mut())
        .ok_or("proc: invalid spawn handle")?;
    s.stdin = None;
    Ok(())
}
pub(super) fn l1_proc_read(id: i64, n: i64, is_err: bool) -> Result<Value, String> {
    use std::io::Read;
    let mut t = l1_proc_table().lock().unwrap();
    let s = t
        .get_mut(id.max(0) as usize)
        .and_then(|x| x.as_mut())
        .ok_or("proc: invalid spawn handle")?;
    // A pipe never gives as much as this at once.
    let mut buf = vec![0u8; n.clamp(0, 1 << 20) as usize];
    let got = if is_err {
        s.stderr
            .as_mut()
            .and_then(|p| p.read(&mut buf).ok())
            .unwrap_or(0)
    } else {
        s.stdout
            .as_mut()
            .and_then(|p| p.read(&mut buf).ok())
            .unwrap_or(0)
    };
    Ok(str_val(&buf[..got]))
}
pub(super) fn l1_proc_try_wait(id: i64) -> Result<Value, String> {
    let mut t = l1_proc_table().lock().unwrap();
    let s = t
        .get_mut(id.max(0) as usize)
        .and_then(|x| x.as_mut())
        .ok_or("proc: invalid spawn handle")?;
    match s.child.try_wait() {
        Ok(Some(st)) => Ok(Value::Int(st.code().unwrap_or(-1) as i64)),
        _ => Ok(Value::Int(-1)),
    }
}
pub(super) fn l1_proc_wait(id: i64) -> Result<Value, String> {
    let mut s = {
        let mut t = l1_proc_table().lock().unwrap();
        t.get_mut(id.max(0) as usize)
            .and_then(|x| x.take())
            .ok_or("proc: invalid spawn handle")?
    };
    let code = s.child.wait().ok().and_then(|st| st.code()).unwrap_or(-1) as i64;
    Ok(Value::Int(code))
}
pub(super) fn l1_proc_kill(id: i64) -> Result<Value, String> {
    let mut t = l1_proc_table().lock().unwrap();
    let s = t
        .get_mut(id.max(0) as usize)
        .and_then(|x| x.as_mut())
        .ok_or("proc: invalid spawn handle")?;
    Ok(Value::Bool(s.child.kill().is_ok()))
}
