//! The compiled runtime kept between builds.

use super::*;

/// A folder that belongs to the user. Without one there is no cache: anyone could
/// put an object into a folder of the shared temporary folder.
pub(super) fn rt_cache_dir() -> Result<std::path::PathBuf, String> {
    if let Ok(v) = std::env::var("LOCALAPPDATA") {
        if !v.trim().is_empty() {
            return Ok(std::path::PathBuf::from(v).join("Lumen").join("cache").join("rt"));
        }
    }
    if let Ok(v) = std::env::var("XDG_CACHE_HOME") {
        if !v.trim().is_empty() {
            return Ok(std::path::PathBuf::from(v).join("lumen").join("cache").join("rt"));
        }
    }
    if let Ok(v) = std::env::var("HOME") {
        if !v.trim().is_empty() {
            return Ok(std::path::PathBuf::from(v)
                .join(".cache")
                .join("lumen")
                .join("cache")
                .join("rt"));
        }
    }
    Err("the user has no folder for a cache".into())
}

// Publish a freshly built cache file without ever replacing an existing one.
// Concurrent builds each compile their own copy; a GCC LTO object carries a
// per-compile ID, so replacing a file another link has already opened makes
// that link fail ("resolution sub id ... not in object file"). A hard link
// creates the target only if it is absent; the first writer wins and later
// copies are discarded. Falls back to an exclusive-create copy where hard
// links are unavailable.
pub(super) fn publish_cache_file(tmp: &Path, target: &Path) -> bool {
    if !target.is_file() && std::fs::hard_link(tmp, target).is_err() && !target.is_file() {
        if let Ok(mut out) = std::fs::OpenOptions::new().write(true).create_new(true).open(target) {
            let ok = std::fs::File::open(tmp)
                .and_then(|mut inp| std::io::copy(&mut inp, &mut out))
                .is_ok();
            drop(out);
            if !ok {
                let _ = std::fs::remove_file(target);
            }
        }
    }
    let _ = std::fs::remove_file(tmp);
    target.is_file()
}

// Compile the embedded runtime with gcc into the shared runtime cache and
// return the object path. The key covers the runtime source, the gcc version
// line, and every flag that changes the object.
pub(super) fn cached_gcc_runtime(
    cc: &lumenc::toolchain::Tool,
    opt: &str,
    debug: bool,
    native: bool,
) -> Result<std::path::PathBuf, String> {
    if std::env::var("LUMEN_NO_RT_CACHE").as_deref() == Ok("1") {
        return Err("cache disabled".into());
    }
    let ver = tool_version(&cc.program);
    let mut key_buf = Vec::with_capacity(LUMEN_RUNTIME.len() + 256);
    key_buf.extend_from_slice(LUMEN_RUNTIME.as_bytes());
    key_buf.extend_from_slice(b"|gcc=");
    key_buf.extend_from_slice(ver.as_bytes());
    key_buf.extend_from_slice(b"|opt=");
    key_buf.extend_from_slice(opt.as_bytes());
    key_buf.extend_from_slice(if debug { b"|g=1" } else { b"|g=0" });
    key_buf.extend_from_slice(if native { b"|native=1" } else { b"|native=0" });
    let hex = lumenc::sha256::to_hex(&lumenc::sha256::digest(&key_buf));
    let dir = rt_cache_dir()?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create rt cache dir: {e}"))?;
    let target = dir.join(format!("lumen_rt_gcc-{}.o", &hex[..16]));
    if target.is_file() {
        return Ok(target);
    }

    let pid = std::process::id();
    let tmp_c = dir.join(format!(".rtg_{pid}_{}.c", &hex[..8]));
    let tmp_out = dir.join(format!(".rtg_{pid}_{}.o", &hex[..8]));
    std::fs::write(&tmp_c, LUMEN_RUNTIME).map_err(|e| format!("cannot write tmp rt: {e}"))?;
    let mut cmd = Command::new(&cc.program);
    prepend_path(&mut cmd, cc.bin_dir.as_deref());
    for f in opt.split_whitespace() {
        cmd.arg(f);
    }
    if debug {
        cmd.arg("-g");
    }
    if native {
        cmd.arg("-march=native");
    }
    cmd.args(["-ffunction-sections", "-fdata-sections", "-c", "-o"]);
    cmd.arg(&tmp_out);
    cmd.arg(&tmp_c);
    let status = cmd.status();
    let _ = std::fs::remove_file(&tmp_c);
    match status {
        Ok(s) if s.success() && tmp_out.is_file() => {
            if publish_cache_file(&tmp_out, &target) {
                Ok(target)
            } else {
                Err("cached gcc runtime missing after build".into())
            }
        }
        _ => {
            let _ = std::fs::remove_file(&tmp_out);
            Err("failed to compile cached gcc runtime".into())
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn cached_runtime_artifact(
    clang: &lumenc::toolchain::Tool,
    target: &str,
    opt: &str,
    march_flag: Option<&str>,
    fast_math: bool,
    want_lto: bool,
    pgo_gen: Option<&str>,
    pic: bool,
) -> Result<std::path::PathBuf, String> {
    if std::env::var("LUMEN_NO_RT_CACHE").as_deref() == Ok("1") {
        return Err("cache disabled".into());
    }
    let llvm_tgt = lumenc::llvmgen::llvm_triple(target);
    let ver = tool_version(&clang.program);
    let mut key_buf = Vec::with_capacity(LUMEN_RUNTIME.len() + 256);
    key_buf.extend_from_slice(LUMEN_RUNTIME.as_bytes());
    key_buf.extend_from_slice(b"|target=");
    key_buf.extend_from_slice(llvm_tgt.as_bytes());
    key_buf.extend_from_slice(b"|clang=");
    key_buf.extend_from_slice(ver.as_bytes());
    key_buf.extend_from_slice(b"|opt=");
    key_buf.extend_from_slice(opt.as_bytes());
    key_buf.extend_from_slice(b"|march=");
    key_buf.extend_from_slice(march_flag.unwrap_or("").as_bytes());
    key_buf.extend_from_slice(if fast_math { b"|fm=1" } else { b"|fm=0" });
    key_buf.extend_from_slice(if want_lto { b"|lto=1" } else { b"|lto=0" });
    key_buf.extend_from_slice(b"|pgo=");
    key_buf.extend_from_slice(pgo_gen.unwrap_or("").as_bytes());
    key_buf.extend_from_slice(if pic { b"|pic=1" } else { b"|pic=0" });
    key_buf.extend_from_slice(b"|sections=1");

    let hex = lumenc::sha256::to_hex(&lumenc::sha256::digest(&key_buf));
    let dir = rt_cache_dir()?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create rt cache dir: {e}"))?;
    let ext = if want_lto { "bc" } else { "o" };
    let target = dir.join(format!("lumen_rt-{}.{ext}", &hex[..16]));
    if target.is_file() {
        return Ok(target);
    }

    let pid = std::process::id();
    let tmp_c = dir.join(format!(".rt_{pid}_{}.c", &hex[..8]));
    let tmp_out = dir.join(format!(".rt_{pid}_{}.{ext}", &hex[..8]));
    std::fs::write(&tmp_c, LUMEN_RUNTIME).map_err(|e| format!("cannot write tmp rt: {e}"))?;

    let mut cmd = Command::new(&clang.program);
    prepend_path(&mut cmd, clang.bin_dir.as_deref());
    cmd.arg(format!("--target={llvm_tgt}"));
    for f in opt.split_whitespace() {
        cmd.arg(f);
    }
    // One section per function and datum, so the final link can drop the
    // parts of the runtime a program never calls (TOOL-02).
    cmd.args(["-ffunction-sections", "-fdata-sections"]);
    if pic {
        cmd.arg("-fPIC");
    }
    if let Some(m) = march_flag {
        cmd.arg(m);
    }
    if fast_math {
        cmd.arg("-ffast-math");
    }
    if want_lto {
        cmd.args(["-emit-llvm", "-flto=thin"]);
    }
    if let Some(pgo) = pgo_gen {
        if pgo.is_empty() {
            cmd.arg("-fprofile-instr-generate");
        } else {
            cmd.arg(format!("-fprofile-instr-generate={pgo}"));
        }
    }
    cmd.args(["-c", "-o"]);
    cmd.arg(&tmp_out);
    cmd.arg(&tmp_c);
    let status = cmd.status();
    let _ = std::fs::remove_file(&tmp_c);
    match status {
        Ok(s) if s.success() && tmp_out.is_file() => {
            if publish_cache_file(&tmp_out, &target) {
                Ok(target)
            } else {
                Err("cached runtime artifact missing after build".into())
            }
        }
        _ => {
            let _ = std::fs::remove_file(&tmp_out);
            Err("failed to compile cached runtime".into())
        }
    }
}
