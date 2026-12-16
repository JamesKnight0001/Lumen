//! Finds the LLVM toolchain (clang, lld) that `lumen build --backend llvm`
//! shells out to. Mirrors toolchain.rs (gcc discovery): env override, PATH,
//! then a scan of known install roots.

use crate::toolchain::Tool;
use std::path::{Path, PathBuf};

const MIN_CLANG_VERSION: u32 = 15;

#[cfg(windows)]
const EXE: &str = ".exe";
#[cfg(not(windows))]
const EXE: &str = "";

// Standard LLVM/MSYS2 install roots to scan, in priority order.
pub fn bins() -> Vec<PathBuf> {
    if cfg!(target_os = "linux") {
        // Debian/Ubuntu install versioned tools here without creating an
        // unversioned clang or ld.lld command on PATH.
        return ["/usr/lib", "/usr/local/lib"]
            .iter()
            .flat_map(|root| versioned_paths(Path::new(root), "llvm"))
            .map(|(_, root)| root.join("bin"))
            .filter(|bin| bin.is_dir())
            .collect();
    }
    let mut v = Vec::new();
    let mut push = |p: &str| v.push(PathBuf::from(p));

    // The Lumen-tuned LLVM fork (built from github.com/JamesKnight0001/lumen-llvm:
    // adds the gc "lumen" strategy + the lumen triple vendor). Preferred when
    // present, so Lumen-aware features are available.
    push("C:/llvm-build/bin");
    // MSYS2 mingw clang (x86_64-pc-windows-gnu, matches Lumen's gcc target).
    push("C:/msys64/mingw64/bin");
    push("C:/msys64/ucrt64/bin");
    push("C:/msys64/clang64/bin");
    // Official LLVM Windows installer.
    push("C:/Program Files/LLVM/bin");
    push("C:/Program Files (x86)/LLVM/bin");

    if let Ok(home) = std::env::var("USERPROFILE") {
        for rel in [
            // Lumen ships its own LLVM fork bundle here (installer drops it).
            "AppData/Local/Lumen/llvm/bin",
            "scoop/apps/llvm/current/bin",
            "scoop/shims",
        ] {
            v.push(PathBuf::from(format!("{home}/{rel}")));
        }
    }
    v
}

fn in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let p = dir.join(format!("{name}{EXE}"));
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Newest supported version first, without a fixed maximum LLVM version.
fn versioned_paths(dir: &Path, name: &str) -> Vec<(u32, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let prefix = format!("{name}-");
    let mut paths: Vec<_> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name();
            let version = name.to_str()?.strip_prefix(&prefix)?.parse::<u32>().ok()?;
            (version >= MIN_CLANG_VERSION).then(|| (version, entry.path()))
        })
        .collect();
    paths.sort_by(|a, b| b.0.cmp(&a.0));
    paths
}

fn candidates(name: &str, overrides: &[&str]) -> Vec<Tool> {
    let mut tools = Vec::new();
    let mut push = |program: PathBuf, source| {
        if program.is_file() && !tools.iter().any(|t: &Tool| t.program == program) {
            tools.push(Tool {
                bin_dir: program.parent().map(PathBuf::from),
                program,
                source,
            });
        }
    };
    for var in overrides {
        if let Ok(value) = std::env::var(var) {
            push(PathBuf::from(value.trim()), "override env");
        }
    }
    if let Some(program) = in_path(name) {
        push(program, "PATH");
    }
    if cfg!(target_os = "linux") {
        if let Some(path) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path) {
                for (_, program) in versioned_paths(&dir, name) {
                    push(program, "PATH");
                }
            }
        }
    }
    for dir in bins() {
        push(dir.join(format!("{name}{EXE}")), "auto-detected");
    }
    tools
}

/// Locate an LLVM tool by name (e.g. "clang", "ld.lld"): env override, then
/// PATH, then a scan of the known install roots.
pub fn find(name: &str, env: Option<&str>) -> Option<Tool> {
    candidates(name, &env.into_iter().collect::<Vec<_>>())
        .into_iter()
        .next()
}

/// Locate clang, honoring `LUMEN_CLANG` then `CLANG`. clang drives the whole
/// chain: .ll -> .o (via its built-in llc) and the C runtime -> .o, then links.
pub fn find_clang() -> Option<Tool> {
    candidates("clang", &["LUMEN_CLANG", "CLANG"])
        .into_iter()
        .find(clang_supports_hosted_ir)
}

fn clang_version_major(version: &str) -> Option<u32> {
    version
        .split_once("clang version ")?
        .1
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

fn clang_supports_hosted_ir(tool: &Tool) -> bool {
    if !cfg!(target_os = "linux") {
        return true;
    }
    let Ok(output) = std::process::Command::new(&tool.program)
        .arg("--version")
        .output()
    else {
        return false;
    };
    output.status.success()
        && clang_version_major(&String::from_utf8_lossy(&output.stdout))
            .is_some_and(|major| major >= MIN_CLANG_VERSION)
}

fn clang_supports_target(clang: &std::path::Path, keyword: &str) -> bool {
    let Ok(out) = std::process::Command::new(clang)
        .arg("--print-targets")
        .output()
    else {
        return false;
    };
    out.status.success() && String::from_utf8_lossy(&out.stdout).contains(keyword)
}

/// Locate a clang binary whose registered targets include `keyword`
/// (e.g. `"aarch64"` or `"nvptx64"`), checking overrides, `PATH`, and known roots.
pub fn find_clang_for_target(keyword: &str) -> Option<Tool> {
    candidates("clang", &["LUMEN_CLANG", "CLANG"])
        .into_iter()
        .find(|t| clang_supports_hosted_ir(t) && clang_supports_target(&t.program, keyword))
}

/// Locate the LLVM linker. Prefer `ld.lld` (GNU-style, matches the gnu target);
/// fall back to `lld`. Honors `LUMEN_LLD`.
pub fn find_lld() -> Option<Tool> {
    find("ld.lld", Some("LUMEN_LLD")).or_else(|| find("lld", Some("LUMEN_LLD")))
}

/// Copy-pasteable hint shown when no LLVM toolchain is found.
pub fn install_hint() -> &'static str {
    if cfg!(windows) {
        "no LLVM toolchain found. `lumen build --backend llvm` links with clang + lld.\n\
         Install it, then Lumen picks it up automatically:\n\
         \x20 - MSYS2:  pacman -S mingw-w64-x86_64-clang mingw-w64-x86_64-lld\n\
         \x20 - winget: winget install -e --id LLVM.LLVM\n\
         \x20 - scoop:  scoop install llvm\n\
         Or point Lumen straight at clang:  set LUMEN_CLANG=C:\\path\\to\\clang.exe"
    } else {
        "no compatible LLVM toolchain found. Linux hosted output requires Clang 15 or newer and LLD.\n\
         Ubuntu 22.04: sudo apt-get install clang-15 lld-15\n\
         Fedora: sudo dnf install clang lld\n\
         Override discovery with LUMEN_CLANG=/path/to/clang and LUMEN_LLD=/path/to/ld.lld"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hint_nonempty() {
        assert!(!install_hint().is_empty());
    }

    #[test]
    fn missing_override() {
        std::env::remove_var("LUMEN_UNSET_CLANG");
        // Must not panic; result is host-dependent.
        let _ = find("clang", Some("LUMEN_UNSET_CLANG"));
    }

    #[test]
    fn parses_clang_versions_from_distribution_banners() {
        for banner in [
            "Ubuntu clang version 15.0.7",
            "Debian clang version 15.0.6",
            "clang version 22.1.0 (https://example.invalid)",
        ] {
            assert!(clang_version_major(banner).is_some_and(|major| major >= MIN_CLANG_VERSION));
        }
        assert_eq!(clang_version_major("Ubuntu clang version 14.0.0"), Some(14));
        assert_eq!(clang_version_major("gcc (GCC) 16.0.0"), None);
    }

    #[test]
    fn versioned_tools_include_supported_future_versions_without_unrelated_names() {
        let dir = std::env::temp_dir().join(format!("lumen_llvm_discovery_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in [
            "clang-14",
            "clang-15",
            "clang-40",
            "clang-cpp",
            "clang-20.backup",
        ] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        let versions: Vec<_> = versioned_paths(&dir, "clang")
            .into_iter()
            .map(|(version, _)| version)
            .collect();
        assert_eq!(versions, vec![40, 15]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
