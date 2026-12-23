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
        }
        "a+" => {
            oo.read(true).append(true).create(true);
        }
        _ => {
            oo.read(true);
        }
    }
    let Ok(f) = oo.open(path) else {
        return 0;
    };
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
pub(super) fn l1_io_op<R>(id: i64, f: impl FnOnce(&mut std::fs::File) -> R) -> Result<R, String> {
    let mut t = l1_io_table().lock().unwrap();
    let fp = t
        .get_mut(id.max(0) as usize)
        .and_then(|s| s.as_mut())
        .ok_or("io: invalid handle")?;
    Ok(f(fp))
}
pub(super) fn l1_io_read(id: i64, n: i64) -> Result<Value, String> {
    use std::io::Read;
    if n <= 0 {
        return Ok(str_val(String::new()));
    }
    l1_io_op(id, |fp| {
        let mut buf = vec![0u8; n as usize];
        let got = fp.read(&mut buf).unwrap_or(0);
        str_val(String::from_utf8_lossy(&buf[..got]).into_owned())
    })
}
pub(super) fn l1_io_read_bytes(id: i64, n: i64) -> Result<Value, String> {
    use std::io::Read;
    if n <= 0 {
        return Ok(list_val(Vec::new()));
    }
    l1_io_op(id, |fp| {
        let mut buf = vec![0u8; n as usize];
        let got = fp.read(&mut buf).unwrap_or(0);
        list_val(buf[..got].iter().map(|&b| Value::Int(b as i64)).collect())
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
            str_val(String::from_utf8_lossy(&buf).into_owned())
        }
    })
}
pub(super) fn l1_io_read_all(id: i64) -> Result<Value, String> {
    use std::io::Read;
    l1_io_op(id, |fp| {
        let mut buf = Vec::new();
        let _ = fp.read_to_end(&mut buf);
        str_val(String::from_utf8_lossy(&buf).into_owned())
    })
}
pub(super) fn l1_io_write(id: i64, b: &[u8]) -> Result<Value, String> {
    use std::io::Write;
    l1_io_op(id, |fp| Value::Int(if fp.write_all(b).is_ok() { b.len() as i64 } else { 0 }))
}
pub(super) fn l1_io_seek(id: i64, off: i64, whence: i64) -> Result<Value, String> {
    use std::io::{Seek, SeekFrom};
    let pos = match whence {
        1 => SeekFrom::Current(off),
        2 => SeekFrom::End(off),
        _ => SeekFrom::Start(off.max(0) as u64),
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
pub(super) fn l1_io_flock(id: i64, lock: bool) -> bool {
    let t = l1_io_table().lock().unwrap();
    let Some(Some(fp)) = t.get(id.max(0) as usize) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        extern "C" {
            fn flock(fd: std::ffi::c_int, op: std::ffi::c_int) -> std::ffi::c_int;
        }
        let op = if lock {
            2 /* LOCK_EX */
        } else {
            8 /* LOCK_UN */
        };
        unsafe { flock(fp.as_raw_fd(), op) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = (fp, lock);
        true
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
    #[cfg(not(unix))]
    let mode = if md.permissions().readonly() {
        0o444
    } else {
        0o644
    };
    Value::Map(crate::interp::lumen_map(vec![
        (str_val("size".into()), Value::Int(md.len() as i64)),
        (str_val("is_file".into()), Value::Bool(md.is_file())),
        (str_val("is_dir".into()), Value::Bool(md.is_dir())),
        (
            str_val("is_symlink".into()),
            Value::Bool(md.file_type().is_symlink()),
        ),
        (str_val("mtime".into()), Value::Int(mtime)),
        (str_val("mode".into()), Value::Int(mode)),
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
pub(super) fn l1_fs_mkstemp(prefix: &str) -> Value {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let td = std::env::temp_dir();
    let pid = std::process::id();
    for _ in 0..64 {
        let s = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let p = td.join(format!("{prefix}{s}_{pid}.tmp"));
        if std::fs::OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&p)
            .is_ok()
        {
            return str_val(p.to_string_lossy().into_owned());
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
pub(super) fn l1_proc_write_stdin(id: i64, b: &[u8]) -> Result<Value, String> {
    use std::io::Write;
    let mut t = l1_proc_table().lock().unwrap();
    let s = t
        .get_mut(id.max(0) as usize)
        .and_then(|x| x.as_mut())
        .ok_or("proc: invalid handle")?;
    let n = s
        .stdin
        .as_mut()
        .and_then(|st| st.write(b).ok())
        .unwrap_or(0);
    Ok(Value::Int(n as i64))
}
pub(super) fn l1_proc_close_stdin(id: i64) -> Result<(), String> {
    let mut t = l1_proc_table().lock().unwrap();
    let s = t
        .get_mut(id.max(0) as usize)
        .and_then(|x| x.as_mut())
        .ok_or("proc: invalid handle")?;
    s.stdin = None;
    Ok(())
}
pub(super) fn l1_proc_read(id: i64, n: i64, is_err: bool) -> Result<Value, String> {
    use std::io::Read;
    if n <= 0 {
        return Ok(str_val(String::new()));
    }
    let mut t = l1_proc_table().lock().unwrap();
    let s = t
        .get_mut(id.max(0) as usize)
        .and_then(|x| x.as_mut())
        .ok_or("proc: invalid handle")?;
    let mut buf = vec![0u8; n as usize];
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
    Ok(str_val(String::from_utf8_lossy(&buf[..got]).into_owned()))
}
pub(super) fn l1_proc_try_wait(id: i64) -> Result<Value, String> {
    let mut t = l1_proc_table().lock().unwrap();
    let s = t
        .get_mut(id.max(0) as usize)
        .and_then(|x| x.as_mut())
        .ok_or("proc: invalid handle")?;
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
            .ok_or("proc: invalid handle")?
    };
    let code = s.child.wait().ok().and_then(|st| st.code()).unwrap_or(-1) as i64;
    Ok(Value::Int(code))
}
pub(super) fn l1_proc_kill(id: i64) -> Result<Value, String> {
    let mut t = l1_proc_table().lock().unwrap();
    let s = t
        .get_mut(id.max(0) as usize)
        .and_then(|x| x.as_mut())
        .ok_or("proc: invalid handle")?;
    Ok(Value::Bool(s.child.kill().is_ok()))
}
