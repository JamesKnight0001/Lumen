//! Package manager + venv + self-update CLI (`lumen install/add/remove/search/pkg/venv/update`).
//! Supports modern multi-file `lumen.toml` + `lumen.lock` packages, configurable
//! registries (defaulting to `JamesKnight0001/Lumen-packages`), global SHA-256
//! caching, and backward-compatible single-file `lumen.pkg` / `#!dep` workflows.

use crate::manifest::{
    compute_tree_sha256, semver_cmp, semver_matches, DepSpec, LockPackage, Lockfile, Manifest,
    RegistryIndex, LOCKFILE_NAME, MANIFEST_TOML,
};
use crate::sha256;
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug, Clone, Copy, Default)]
pub struct InstallOptions {
    pub locked: bool,
    pub offline: bool,
}

const MANIFEST: &str = "lumen.pkg";
const VENV_MARK: &str = "lumen-venv.cfg";
const MAX_DEPENDENCY_DEPTH: usize = 64;
const MAX_DEPENDENCY_COUNT: usize = 256;

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

// Where packages install / are resolved from. Active venv (LUMEN_VENV) wins,
// else a project-local lumen_modules/ in the cwd.
pub fn modules_dir() -> PathBuf {
    if let Ok(v) = std::env::var("LUMEN_VENV") {
        if !v.is_empty() {
            return Path::new(&v).join("lumen_modules");
        }
    }
    PathBuf::from("lumen_modules")
}

fn cache_dir() -> PathBuf {
    if let Ok(v) = std::env::var("LOCALAPPDATA") {
        if !v.trim().is_empty() {
            return PathBuf::from(v).join("Lumen").join("cache").join("pkgs");
        }
    }
    if let Ok(v) = std::env::var("XDG_CACHE_HOME") {
        if !v.trim().is_empty() {
            return PathBuf::from(v).join("lumen").join("pkgs");
        }
    }
    if let Ok(v) = std::env::var("HOME") {
        if !v.trim().is_empty() {
            return PathBuf::from(v)
                .join(".cache")
                .join("lumen")
                .join("pkgs");
        }
    }
    PathBuf::from("lumen_modules").join(".cache")
}

// Registry base for bare-name installs: LUMEN_REGISTRY > lumen.toml [registry].url > DEF_REGISTRY.
fn registry() -> Result<String, String> {
    if let Ok(Some(m)) = Manifest::load(Path::new(".")) {
        return m.resolve_registry();
    }
    Manifest::resolve_registry_default()
}

fn validate_package_name(name: &str) -> Result<(), String> {
    use std::path::Component;

    if name.is_empty() || name == "." || name == ".." {
        return Err(format!(
            "invalid package name '{name}': expected one path segment"
        ));
    }
    if name.len() > 255
        || name.chars().any(|c| {
            c.is_ascii_control()
                || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        })
    {
        return Err(format!(
            "invalid package name '{name}': expected one safe path segment"
        ));
    }
    let path = Path::new(name);
    if path.is_absolute()
        || path.components().count() != 1
        || !matches!(path.components().next(), Some(Component::Normal(_)))
        || name.ends_with('.')
        || name.ends_with(' ')
    {
        return Err(format!(
            "invalid package name '{name}': expected one safe path segment"
        ));
    }

    let device = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    if matches!(
        device.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    ) {
        return Err(format!(
            "invalid package name '{name}': reserved device name"
        ));
    }
    Ok(())
}

fn validate_rel_path(rel: &str) -> Result<PathBuf, String> {
    use std::path::Component;
    let p = Path::new(rel);
    if p.is_absolute() || rel.is_empty() {
        return Err(format!("unsafe package file path '{rel}'"));
    }
    let mut clean = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Normal(s) => clean.push(s),
            _ => return Err(format!("unsafe package file path '{rel}'")),
        }
    }
    Ok(clean)
}

fn validate_source(source: &str) -> Result<(), String> {
    if source.contains("://") {
        crate::http::validate_https_url(source)
    } else {
        validate_package_name(source)
    }
}

// A dep "source" is either a URL or a bare name resolved against the registry.
// Returns (name, url).
fn resolve(src: &str) -> Result<(String, String), String> {
    if src.is_empty() || src != src.trim() {
        return Err(format!("invalid package source '{src}'"));
    }
    if src.contains("://") {
        crate::http::validate_https_url(src)?;
        let path = src
            .split_once("://")
            .and_then(|(_, rest)| rest.split(['?', '#']).next())
            .and_then(|rest| rest.rsplit('/').next())
            .unwrap_or_default();
        let name = path.strip_suffix(".lm").unwrap_or(path).to_string();
        validate_package_name(&name)?;
        Ok((name, src.to_string()))
    } else {
        validate_package_name(src)?;
        let base = registry()?;
        let url = format!("{base}/{src}/{src}.lm");
        Ok((src.to_string(), url))
    }
}

fn split_pkg_ver(raw: &str) -> (&str, &str) {
    if !raw.contains("://") {
        if let Some((n, v)) = raw.split_once('@') {
            return (n, v);
        }
    }
    (raw, "*")
}

fn fetch_cached_or_remote_opt(
    pkg_name: &str,
    url: &str,
    expected_sha: Option<&str>,
    offline: bool,
) -> Result<(Vec<u8>, String), String> {
    if let Some(pin) = expected_sha {
        let cached = cache_dir().join(pkg_name).join(format!("{pin}.blob"));
        if let Ok(bytes) = fs::read(&cached) {
            if sha256::check_with(&bytes, pin).is_ok() {
                return Ok((bytes, pin.to_string()));
            }
        }
    }
    if offline {
        return Err(format!(
            "offline mode: package '{pkg_name}' ({url}) not available in local cache"
        ));
    }
    let bytes = crate::http::fetch_limited(url, crate::http::MAX_PACKAGE_BYTES)?;
    if let Some(pin) = expected_sha {
        sha256::check_with(&bytes, pin)
            .map_err(|e| format!("package '{pkg_name}' rejected: {e}"))?;
        println!("  sha256 ok");
    }
    let digest = sha256::to_hex(&sha256::digest(&bytes));
    let cached_dir = cache_dir().join(pkg_name);
    if fs::create_dir_all(&cached_dir).is_ok() {
        let _ = fs::write(cached_dir.join(format!("{digest}.blob")), &bytes);
    }
    Ok((bytes, digest))
}

fn collect_all_lm_rel(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|x| x.path())).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if matches!(name, "lumen_modules" | "target" | ".git") {
                continue;
            }
            collect_all_lm_rel(root, &p, out);
        } else if p.extension().and_then(|s| s.to_str()) == Some("lm") {
            if let Ok(rel) = p.strip_prefix(root) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
}

/// Verify every file listed in `LockPackage` on disk + its aggregate `tree_sha256`,
/// and reject untracked `.lm` files inside installed package directories.
pub fn verify_lockfile_tree(_cwd: &Path, modules_root: &Path, lock: &Lockfile) -> Result<(), String> {
    for (name, pkg) in &lock.packages {
        if pkg.source.starts_with("url:") && pkg.entry == format!("{name}.lm") {
            let dest = modules_root.join(&pkg.entry);
            let bytes = fs::read(&dest)
                .map_err(|e| format!("locked package '{name}' missing {}: {e}", dest.display()))?;
            if let Some((_, expected)) = pkg.files.first() {
                sha256::check_with(&bytes, expected)
                    .map_err(|e| format!("locked package '{name}' file '{}' tampered: {e}", pkg.entry))?;
            }
            continue;
        }
        let base_dir = if let Some(p) = pkg.source.strip_prefix("path:") {
            PathBuf::from(p)
        } else {
            modules_root.join(name)
        };
        if !base_dir.is_dir() {
            return Err(format!(
                "locked package '{name}' directory missing: {}",
                base_dir.display()
            ));
        }
        let mut actual_pairs = Vec::new();
        for (rel, expected_sha) in &pkg.files {
            let clean = validate_rel_path(rel)?;
            let full = base_dir.join(&clean);
            let bytes = fs::read(&full).map_err(|e| {
                format!(
                    "locked package '{name}' missing file '{}': {e}",
                    full.display()
                )
            })?;
            sha256::check_with(&bytes, expected_sha).map_err(|e| {
                format!(
                    "locked package '{name}' file '{rel}' failed SHA-256 verification: {e}"
                )
            })?;
            actual_pairs.push((rel.clone(), sha256::to_hex(&sha256::digest(&bytes))));
        }
        let expected_tree = compute_tree_sha256(&actual_pairs);
        if !pkg.tree_sha256.is_empty() && pkg.tree_sha256 != expected_tree {
            return Err(format!(
                "locked package '{name}' tree digest mismatch: expected {}, got {expected_tree}",
                pkg.tree_sha256
            ));
        }
        // Reject unexpected `.lm` files injected into installed registry/git packages.
        if !pkg.source.starts_with("path:") && !pkg.files.is_empty() {
            let mut on_disk = Vec::new();
            collect_all_lm_rel(&base_dir, &base_dir, &mut on_disk);
            let expected_set: HashSet<&str> = pkg.files.iter().map(|(r, _)| r.as_str()).collect();
            for rel in on_disk {
                if !expected_set.contains(rel.as_str()) {
                    return Err(format!(
                        "locked package '{name}' contains unexpected unverified file '{rel}'"
                    ));
                }
            }
        }
    }
    Ok(())
}

// `lumen install [pkg-or-url ...] [--locked] [--offline]`.
pub fn install(args: &[String]) -> Result<(), String> {
    let mut opts = InstallOptions::default();
    let mut positional: Vec<String> = Vec::new();
    for a in args {
        match a.as_str() {
            "--locked" => opts.locked = true,
            "--offline" => opts.offline = true,
            _ => positional.push(a.clone()),
        }
    }

    let root = modules_dir();
    fs::create_dir_all(&root).map_err(|e| format!("cannot create {}: {e}", root.display()))?;

    let mut seen = HashSet::new();
    let cwd = Path::new(".");
    let lock_exists = cwd.join(LOCKFILE_NAME).is_file();
    if opts.locked && !lock_exists {
        return Err(format!("--locked requires an existing {LOCKFILE_NAME}"));
    }
    let mut lock = Lockfile::load(cwd).unwrap_or_default();

    if positional.is_empty() {
        if let Some(manifest) = Manifest::load(cwd)? {
            if manifest.dependencies.is_empty() {
                if opts.locked && !lock.packages.is_empty() {
                    verify_lockfile_tree(cwd, &root, &lock)?;
                }
                println!("no dependencies declared in {MANIFEST_TOML}");
                return Ok(());
            }
            if opts.locked {
                for name in manifest.dependencies.keys() {
                    if !lock.packages.contains_key(name) {
                        return Err(format!(
                            "--locked: dependency '{name}' is missing from {LOCKFILE_NAME}"
                        ));
                    }
                }
                let orig_lock = lock.clone();
                if verify_lockfile_tree(cwd, &root, &orig_lock).is_ok() {
                    println!("locked install verified ({} package(s))", orig_lock.packages.len());
                    return Ok(());
                }
                // Re-populate missing cache blobs/files if needed, but always verify against the original lockfile!
                let reg_base = manifest.resolve_registry()?;
                let mut scratch_lock = orig_lock.clone();
                for (name, spec) in &manifest.dependencies {
                    if !matches!(spec, DepSpec::Path { .. }) {
                        install_dep_spec_opt(
                            name,
                            spec,
                            &reg_base,
                            &root,
                            &mut seen,
                            &mut scratch_lock,
                            0,
                            opts,
                        )?;
                    }
                }
                verify_lockfile_tree(cwd, &root, &orig_lock)?;
                println!("locked install verified ({} package(s))", orig_lock.packages.len());
                return Ok(());
            }
            let reg_base = manifest.resolve_registry()?;
            for (name, spec) in &manifest.dependencies {
                install_dep_spec_opt(
                    name,
                    spec,
                    &reg_base,
                    &root,
                    &mut seen,
                    &mut lock,
                    0,
                    opts,
                )?;
            }
            verify_lockfile_tree(cwd, &root, &lock)?;
            if !opts.locked {
                lock.save(cwd)?;
            }
            println!("done ({} package(s) in {})", seen.len(), root.display());
            return Ok(());
        }

        let deps = read_manifest()?;
        if deps.is_empty() {
            return Err(format!(
                "nothing to install: pass a package/URL, or add deps to {MANIFEST_TOML} or {MANIFEST}"
            ));
        }
        let reg_base = registry()?;
        for (_n, s, pin) in &deps {
            if s.contains("://") {
                let (name, url) = resolve(s)?;
                install_one_opt(&name, &url, pin.as_deref(), &root, &mut seen, &mut lock, 0, opts.offline)?;
            } else {
                install_registry_or_single_opt(
                    s,
                    "*",
                    pin.as_deref(),
                    &reg_base,
                    &root,
                    &mut seen,
                    &mut lock,
                    0,
                    opts,
                )?;
            }
        }
        if Path::new(MANIFEST_TOML).is_file() {
            lock.save(cwd)?;
        }
        println!("done ({} package(s) in {})", seen.len(), root.display());
        return Ok(());
    }

    let reg_base = registry()?;
    let has_toml = Path::new(MANIFEST_TOML).is_file();
    for raw in &positional {
        let (name_or_url, ver_req) = split_pkg_ver(raw);
        if name_or_url.contains("://") {
            let (name, url) = resolve(name_or_url)?;
            install_one_opt(&name, &url, None, &root, &mut seen, &mut lock, 0, opts.offline)?;
            if has_toml {
                let mut m = Manifest::load(cwd)?.unwrap_or_default();
                m.dependencies.insert(
                    name,
                    DepSpec::Url {
                        url,
                        sha256: None,
                    },
                );
                m.save(cwd)?;
            } else {
                add_dep(&name, &url)?;
            }
        } else {
            validate_package_name(name_or_url)?;
            let installed_ver = install_registry_or_single_opt(
                name_or_url,
                ver_req,
                None,
                &reg_base,
                &root,
                &mut seen,
                &mut lock,
                0,
                opts,
            )?;
            if has_toml {
                let mut m = Manifest::load(cwd)?.unwrap_or_default();
                let req = if ver_req == "*" {
                    format!("^{installed_ver}")
                } else {
                    ver_req.to_string()
                };
                m.dependencies.insert(
                    name_or_url.to_string(),
                    DepSpec::Registry {
                        version: req,
                        sha256: None,
                    },
                );
                m.save(cwd)?;
            } else {
                add_dep(name_or_url, name_or_url)?;
            }
        }
    }
    if has_toml {
        lock.save(cwd)?;
    }
    println!("done ({} package(s) in {})", seen.len(), root.display());
    Ok(())
}

/// `lumen add <pkg>[@ver]` | `lumen add <name> --path <dir>` | `lumen add <https-url> [sha256=<hex>]`
pub fn add(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("usage: lumen add <pkg>[@ver] | <name> --path <dir> | <https-url>".into());
    }
    let cwd = Path::new(".");
    let mut manifest = if let Some(m) = Manifest::load(cwd)? {
        m
    } else {
        let dir_name = std::env::current_dir()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "app".into());
        Manifest {
            name: dir_name,
            version: "0.1.0".into(),
            entry: Some("src/main.lm".into()),
            ..Manifest::default()
        }
    };

    // Parse optional `--path <dir>`
    if let Some(pos) = args.iter().position(|a| a == "--path") {
        let path_val = args
            .get(pos + 1)
            .ok_or_else(|| "lumen add: --path requires a directory argument".to_string())?;
        let name = args
            .first()
            .filter(|a| !a.starts_with('-'))
            .map(|s| s.as_str())
            .ok_or_else(|| "lumen add: package name required before --path".to_string())?;
        validate_package_name(name)?;
        let dep_dir = Path::new(path_val);
        if !dep_dir.is_dir() {
            return Err(format!(
                "path dependency '{}' does not exist or is not a directory",
                dep_dir.display()
            ));
        }
        manifest.dependencies.insert(
            name.to_string(),
            DepSpec::Path {
                path: path_val.clone(),
            },
        );
        manifest.save(cwd)?;
        println!("added path dependency '{name}' -> {path_val} in {MANIFEST_TOML}");
        return Ok(());
    }

    let root = modules_dir();
    fs::create_dir_all(&root).map_err(|e| format!("cannot create {}: {e}", root.display()))?;
    let mut seen = HashSet::new();
    let mut lock = Lockfile::load(cwd).unwrap_or_default();
    let reg_base = manifest.resolve_registry()?;

    let mut i = 0;
    while i < args.len() {
        let raw = &args[i];
        let pin = args
            .get(i + 1)
            .and_then(|t| t.strip_prefix("sha256="))
            .map(|h| -> Result<String, String> {
                let p = sha256::parse_expected(h)?;
                Ok(sha256::to_hex(&p))
            })
            .transpose()?;
        if pin.is_some() {
            i += 1;
        }

        let (name_or_url, ver_req) = split_pkg_ver(raw);
        if name_or_url.contains("://") {
            let (name, url) = resolve(name_or_url)?;
            install_one_opt(&name, &url, pin.as_deref(), &root, &mut seen, &mut lock, 0, false)?;
            manifest.dependencies.insert(
                name.clone(),
                DepSpec::Url {
                    url,
                    sha256: pin.clone(),
                },
            );
            println!("added '{name}' to {MANIFEST_TOML}");
        } else {
            validate_package_name(name_or_url)?;
            let installed_ver = install_registry_or_single_opt(
                name_or_url,
                ver_req,
                pin.as_deref(),
                &reg_base,
                &root,
                &mut seen,
                &mut lock,
                0,
                InstallOptions::default(),
            )?;
            let stored_req = if ver_req == "*" {
                format!("^{installed_ver}")
            } else {
                ver_req.to_string()
            };
            manifest.dependencies.insert(
                name_or_url.to_string(),
                DepSpec::Registry {
                    version: stored_req,
                    sha256: pin.clone(),
                },
            );
            println!("added '{name_or_url}' ({installed_ver}) to {MANIFEST_TOML}");
        }
        i += 1;
    }

    manifest.save(cwd)?;
    lock.save(cwd)?;
    Ok(())
}

/// `lumen remove <pkg...>`
pub fn remove(args: &[String]) -> Result<(), String> {
    if args.is_empty() {
        return Err("usage: lumen remove <pkg...>".into());
    }
    let cwd = Path::new(".");
    let root = modules_dir();
    let mut lock = Lockfile::load(cwd).unwrap_or_default();

    let mut manifest_opt = Manifest::load(cwd)?;
    for name in args {
        validate_package_name(name)?;
        if let Some(m) = manifest_opt.as_mut() {
            if m.dependencies.remove(name).is_none() {
                println!("note: '{name}' was not in {MANIFEST_TOML}");
            }
        }
        lock.packages.remove(name);
        let dir_target = root.join(name);
        if dir_target.is_dir() {
            fs::remove_dir_all(&dir_target)
                .map_err(|e| format!("cannot remove {}: {e}", dir_target.display()))?;
        }
        let file_target = root.join(format!("{name}.lm"));
        if file_target.is_file() {
            fs::remove_file(&file_target)
                .map_err(|e| format!("cannot remove {}: {e}", file_target.display()))?;
        }
        println!("removed '{name}'");
    }
    if let Some(m) = manifest_opt {
        m.save(cwd)?;
        lock.save(cwd)?;
    }
    Ok(())
}

/// `lumen search [query]`
pub fn search(args: &[String]) -> Result<(), String> {
    let query = args.first().map(|s| s.trim().to_ascii_lowercase());
    let base = registry()?;
    let idx_url = format!("{base}/index.json");
    let bytes = crate::http::fetch_limited(&idx_url, crate::http::MAX_PACKAGE_BYTES)?;
    let text = String::from_utf8(bytes).map_err(|_| "registry index.json is not UTF-8".to_string())?;
    let index = RegistryIndex::parse(&text)?;

    let matches: Vec<_> = index
        .packages
        .iter()
        .filter(|p| match &query {
            None => true,
            Some(q) if q.is_empty() => true,
            Some(q) => {
                p.name.to_ascii_lowercase().contains(q)
                    || p.description.to_ascii_lowercase().contains(q)
                    || p.keywords
                        .iter()
                        .any(|k| k.to_ascii_lowercase().contains(q))
            }
        })
        .collect();

    if matches.is_empty() {
        println!("no packages found matching query in {base}");
        return Ok(());
    }
    println!("{:<18} {:<10} DESCRIPTION", "NAME", "VERSION");
    println!("{:-<18} {:-<10} {:-<40}", "", "", "");
    for p in matches {
        println!("{:<18} {:<10} {}", p.name, p.version, p.description);
    }
    Ok(())
}

/// `lumen pkg check [dir]`
pub fn pkg_cmd(args: &[String]) -> Result<(), String> {
    let sub = args.first().map(String::as_str).unwrap_or("check");
    if sub != "check" {
        return Err(format!("unknown `lumen pkg` subcommand '{sub}' (expected `check`)"));
    }
    let dir = args.get(1).map(Path::new).unwrap_or_else(|| Path::new("."));
    let m = Manifest::load(dir)?
        .ok_or_else(|| format!("no {MANIFEST_TOML} found in {}", dir.display()))?;
    validate_package_name(&m.name)?;

    let entry = m.entry_path(dir);
    if !entry.is_file() {
        return Err(format!("package entry not found: {}", entry.display()));
    }
    let files = m.package_files(dir);
    if files.is_empty() {
        return Err("no .lm source files listed or found under package".into());
    }

    let mut hashes = Vec::new();
    for rel in &files {
        let clean = validate_rel_path(rel)?;
        let full = dir.join(&clean);
        let bytes = fs::read(&full)
            .map_err(|e| format!("missing declared file {}: {e}", full.display()))?;
        hashes.push((rel.clone(), sha256::to_hex(&sha256::digest(&bytes)), bytes.len()));
    }
    println!("pkg {} v{}  OK ({} file(s))", m.name, m.version, hashes.len());
    println!("  entry: {}", m.entry_rel(dir));
    for (rel, digest, len) in hashes {
        println!("  {rel:<24} {len:>7} B  sha256={digest}");
    }
    Ok(())
}

fn maybe_run_build_script(pkg_dir: &Path, pkg_m: &Manifest) -> Result<(), String> {
    let Some(script_rel) = &pkg_m.build else {
        return Ok(());
    };
    let clean = validate_rel_path(script_rel)?;
    let full = pkg_dir.join(&clean);
    if !full.is_file() {
        return Err(format!(
            "package '{}' build script not found: {}",
            pkg_m.name,
            full.display()
        ));
    }
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("lumen"));
    let out = std::process::Command::new(exe)
        .args(["run", &full.to_string_lossy()])
        .current_dir(pkg_dir)
        .output()
        .map_err(|e| format!("failed to run build script '{}': {e}", full.display()))?;
    if !out.status.success() {
        return Err(format!(
            "build script '{}' failed: {}",
            full.display(),
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(())
}

/// `lumen publish [--dry-run]`: validate package files, hashes, and write bundle manifest.
pub fn publish(args: &[String]) -> Result<(), String> {
    let dry_run = args.iter().any(|a| a == "--dry-run");
    let dir = Path::new(".");
    let m = Manifest::load(dir)?
        .ok_or_else(|| format!("no {MANIFEST_TOML} found in {}", dir.display()))?;
    validate_package_name(&m.name)?;
    let entry = m.entry_path(dir);
    if !entry.is_file() {
        return Err(format!("publish failed: entry '{}' not found", entry.display()));
    }
    let files = m.package_files(dir);
    if files.is_empty() {
        return Err("publish failed: no source files listed or found".into());
    }
    let mut hashes = Vec::new();
    let mut total_bytes = 0usize;
    for rel in &files {
        let clean = validate_rel_path(rel)?;
        let full = dir.join(&clean);
        let bytes = fs::read(&full)
            .map_err(|e| format!("publish failed: cannot read {}: {e}", full.display()))?;
        total_bytes += bytes.len();
        hashes.push((rel.clone(), sha256::to_hex(&sha256::digest(&bytes))));
    }
    let tree_sha = compute_tree_sha256(&hashes);
    println!(
        "{} {} v{} ({} file(s), {} B, tree_sha256={})",
        if dry_run { "publish (dry-run):" } else { "packaged" },
        m.name,
        m.version,
        hashes.len(),
        total_bytes,
        tree_sha
    );
    if !dry_run {
        let out_dir = dir.join("target").join("publish");
        fs::create_dir_all(&out_dir)
            .map_err(|e| format!("cannot create {}: {e}", out_dir.display()))?;
        let bundle_path = out_dir.join(format!("{}-{}.pkg.json", m.name, m.version));
        let files_json: Vec<String> = hashes
            .iter()
            .map(|(r, h)| format!("{{\"path\":\"{r}\",\"sha256\":\"{h}\"}}"))
            .collect();
        let json = format!(
            "{{\n  \"name\": \"{}\",\n  \"version\": \"{}\",\n  \"entry\": \"{}\",\n  \"tree_sha256\": \"{}\",\n  \"files\": [{}]\n}}\n",
            m.name,
            m.version,
            m.entry_rel(dir),
            tree_sha,
            files_json.join(", ")
        );
        fs::write(&bundle_path, json)
            .map_err(|e| format!("cannot write {}: {e}", bundle_path.display()))?;
        println!("  wrote {}", bundle_path.display());
    }
    Ok(())
}

/// `lumen tree`: print workspace members, features, dependencies, and locked versions.
pub fn tree(_args: &[String]) -> Result<(), String> {
    let cwd = Path::new(".");
    let m = Manifest::load(cwd)?
        .ok_or_else(|| format!("no {MANIFEST_TOML} found in {}", cwd.display()))?;
    let lock = Lockfile::load(cwd).unwrap_or_default();
    println!("{} v{}", m.name, m.version);
    if !m.workspace_members.is_empty() {
        for (idx, mem) in m.workspace_members.iter().enumerate() {
            let branch = if idx + 1 == m.workspace_members.len() && m.dependencies.is_empty() {
                "└──"
            } else {
                "├──"
            };
            println!("{branch} [workspace] {mem}");
        }
    }
    if !m.features.is_empty() {
        let keys: Vec<_> = m.features.keys().cloned().collect();
        println!("├── [features] {}", keys.join(", "));
    }
    let deps: Vec<_> = m.dependencies.iter().collect();
    for (idx, (name, spec)) in deps.iter().enumerate() {
        let last = idx + 1 == deps.len() && m.dev_dependencies.is_empty();
        let prefix = if last { "└──" } else { "├──" };
        let locked = lock.packages.get(*name);
        let ver_s = locked
            .map(|lp| format!("v{} ({})", lp.version, lp.source))
            .unwrap_or_else(|| format!("{spec:?}"));
        println!("{prefix} {name} {ver_s}");
        if let Some(lp) = locked {
            for d in &lp.deps {
                let indent = if last { "    " } else { "│   " };
                println!("{indent}└── {d}");
            }
        }
    }
    let dev: Vec<_> = m.dev_dependencies.iter().collect();
    for (idx, (name, spec)) in dev.iter().enumerate() {
        let prefix = if idx + 1 == dev.len() { "└──" } else { "├──" };
        println!("{prefix} [dev] {name} {spec:?}");
    }
    Ok(())
}

/// `lumen audit`: verify all installed files against `lumen.lock` and flag insecure sources.
pub fn audit(_args: &[String]) -> Result<(), String> {
    let cwd = Path::new(".");
    let root = modules_dir();
    let manifest = Manifest::load(cwd)?;
    let lock = Lockfile::load(cwd)?;
    if let Some(m) = &manifest {
        for (name, spec) in &m.dependencies {
            if let DepSpec::Url { url, sha256: None } = spec {
                println!("warning: dependency '{name}' uses unpinned URL '{url}' without sha256");
            }
        }
    }
    if lock.packages.is_empty() {
        if manifest.as_ref().is_some_and(|m| !m.dependencies.is_empty()) {
            return Err(format!("audit failed: dependencies exist in {MANIFEST_TOML} but {LOCKFILE_NAME} is empty or missing"));
        }
        println!("audit: 0 locked packages, nothing to verify");
        return Ok(());
    }
    verify_lockfile_tree(cwd, &root, &lock)?;
    println!("audit: OK ({} package(s) verified with SHA-256)", lock.packages.len());
    Ok(())
}

/// `lumen outdated`: check dependency requirements against locked/registry versions.
pub fn outdated(_args: &[String]) -> Result<(), String> {
    let cwd = Path::new(".");
    let m = Manifest::load(cwd)?
        .ok_or_else(|| format!("no {MANIFEST_TOML} found in {}", cwd.display()))?;
    let lock = Lockfile::load(cwd).unwrap_or_default();
    let idx_opt = m
        .resolve_registry()
        .ok()
        .and_then(|base| crate::http::fetch_limited(&format!("{base}/index.json"), crate::http::MAX_PACKAGE_BYTES).ok())
        .and_then(|b| String::from_utf8(b).ok())
        .and_then(|s| RegistryIndex::parse(&s).ok());
    let mut rows = 0usize;
    for (name, spec) in &m.dependencies {
        if let DepSpec::Registry { version: req, .. } = spec {
            let cur = lock
                .packages
                .get(name)
                .map(|p| p.version.clone())
                .unwrap_or_else(|| "uninstalled".into());
            let mut latest = cur.clone();
            if let Some(idx) = &idx_opt {
                let mut vers: Vec<String> = idx
                    .packages
                    .iter()
                    .filter(|p| &p.name == name)
                    .map(|p| p.version.clone())
                    .collect();
                vers.sort_by(|a, b| semver_cmp(a, b));
                if let Some(top) = vers.pop() {
                    latest = top;
                }
            }
            println!("{name:<20} req={req:<12} locked={cur:<12} latest={latest}");
            rows += 1;
        }
    }
    if rows == 0 {
        println!("no registry dependencies in {MANIFEST_TOML}");
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn install_dep_spec_opt(
    name: &str,
    spec: &DepSpec,
    reg_base: &str,
    root: &Path,
    seen: &mut HashSet<String>,
    lock: &mut Lockfile,
    depth: usize,
    opts: InstallOptions,
) -> Result<(), String> {
    validate_package_name(name)?;
    match spec {
        DepSpec::Path { path } => {
            let dir = Path::new(path);
            if !dir.is_dir() {
                return Err(format!(
                    "path dependency '{name}' -> '{path}' does not exist"
                ));
            }
            println!("using path dep {name} -> {path}");
            seen.insert(name.to_string());
            let pkg_m = Manifest::load(dir)?;
            if let Some(ref m) = pkg_m {
                maybe_run_build_script(dir, m)?;
            }
            let entry = pkg_m
                .as_ref()
                .map(|m| m.entry_rel(dir))
                .unwrap_or_else(|| "src/lib.lm".into());
            let files_list = pkg_m
                .as_ref()
                .map(|m| m.package_files(dir))
                .unwrap_or_default();
            let mut file_hashes = Vec::new();
            for rel in &files_list {
                if let Ok(clean) = validate_rel_path(rel) {
                    if let Ok(bytes) = fs::read(dir.join(&clean)) {
                        file_hashes.push((rel.clone(), sha256::to_hex(&sha256::digest(&bytes))));
                    }
                }
            }
            let tree_sha256 = compute_tree_sha256(&file_hashes);
            let deps: Vec<String> = pkg_m
                .as_ref()
                .map(|m| m.dependencies.keys().cloned().collect())
                .unwrap_or_default();
            lock.packages.insert(
                name.to_string(),
                LockPackage {
                    name: name.to_string(),
                    version: pkg_m.map(|m| m.version).unwrap_or_else(|| "path".into()),
                    source: format!("path:{path}"),
                    entry,
                    files: file_hashes,
                    tree_sha256,
                    deps,
                },
            );
            Ok(())
        }
        DepSpec::Git {
            git,
            rev,
            tag,
            branch,
        } => install_git_dep(
            name,
            git,
            rev.as_deref(),
            tag.as_deref(),
            branch.as_deref(),
            reg_base,
            root,
            seen,
            lock,
            depth,
            opts,
        ),
        DepSpec::Url { url, sha256 } => install_one_opt(
            name,
            url,
            sha256.as_deref(),
            root,
            seen,
            lock,
            depth,
            opts.offline,
        ),
        DepSpec::Registry { version, sha256 } => {
            install_registry_or_single_opt(
                name,
                version,
                sha256.as_deref(),
                reg_base,
                root,
                seen,
                lock,
                depth,
                opts,
            )?;
            Ok(())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn install_git_dep(
    name: &str,
    git_url: &str,
    rev: Option<&str>,
    tag: Option<&str>,
    branch: Option<&str>,
    reg_base: &str,
    root: &Path,
    seen: &mut HashSet<String>,
    lock: &mut Lockfile,
    depth: usize,
    opts: InstallOptions,
) -> Result<(), String> {
    if seen.contains(name) {
        return Ok(());
    }
    seen.insert(name.to_string());
    let clone_dir = cache_dir().join("git").join(name);
    if !clone_dir.join(".git").is_dir() {
        if opts.offline {
            return Err(format!("offline mode: git dependency '{name}' not cloned in cache"));
        }
        if let Some(parent) = clone_dir.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("cannot create git cache: {e}"))?;
        }
        let mut cmd = std::process::Command::new("git");
        cmd.arg("clone");
        if let Some(b) = branch.or(tag) {
            cmd.args(["--branch", b]);
        }
        cmd.arg(git_url).arg(&clone_dir);
        let out = cmd.output().map_err(|e| format!("git clone failed: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "git clone '{git_url}' failed: {}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }
    }
    if let Some(r) = rev.or(tag) {
        let out = std::process::Command::new("git")
            .args(["-C", &clone_dir.to_string_lossy(), "checkout", "--quiet", r])
            .output()
            .map_err(|e| format!("git checkout failed: {e}"))?;
        if !out.status.success() {
            return Err(format!("git checkout '{r}' failed"));
        }
    }
    let head_out = std::process::Command::new("git")
        .args(["-C", &clone_dir.to_string_lossy(), "rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "HEAD".into());

    let pkg_m = Manifest::load(&clone_dir)?;
    if let Some(ref m) = pkg_m {
        maybe_run_build_script(&clone_dir, m)?;
    }
    let entry_rel = pkg_m
        .as_ref()
        .map(|m| m.entry_rel(&clone_dir))
        .unwrap_or_else(|| "src/lib.lm".into());
    let mut files = pkg_m
        .as_ref()
        .map(|m| m.package_files(&clone_dir))
        .unwrap_or_default();
    if files.is_empty() && clone_dir.join(&entry_rel).is_file() {
        files.push(entry_rel.clone());
    }
    let pkg_dest = root.join(name);
    fs::create_dir_all(&pkg_dest).map_err(|e| format!("cannot create {}: {e}", pkg_dest.display()))?;
    if let Some(ref m) = pkg_m {
        install_bytes(&pkg_dest.join(MANIFEST_TOML), m.to_toml().as_bytes())?;
    }
    let mut file_hashes = Vec::new();
    for rel in &files {
        let clean = validate_rel_path(rel)?;
        let bytes = fs::read(clone_dir.join(&clean))
            .map_err(|e| format!("git package '{name}' missing '{rel}': {e}"))?;
        let out_path = pkg_dest.join(&clean);
        if let Some(p) = out_path.parent() {
            let _ = fs::create_dir_all(p);
        }
        install_bytes(&out_path, &bytes)?;
        file_hashes.push((rel.clone(), sha256::to_hex(&sha256::digest(&bytes))));
    }
    let tree_sha256 = compute_tree_sha256(&file_hashes);
    let dep_names: Vec<String> = pkg_m
        .as_ref()
        .map(|m| m.dependencies.keys().cloned().collect())
        .unwrap_or_default();
    let deps_map = pkg_m.as_ref().map(|m| m.dependencies.clone()).unwrap_or_default();
    let ver = pkg_m.map(|m| m.version).unwrap_or_else(|| "0.1.0".into());
    lock.packages.insert(
        name.to_string(),
        LockPackage {
            name: name.to_string(),
            version: ver,
            source: format!("git:{git_url}#{head_out}"),
            entry: entry_rel,
            files: file_hashes,
            tree_sha256,
            deps: dep_names,
        },
    );
    for (dn, dspec) in &deps_map {
        install_dep_spec_opt(dn, dspec, reg_base, root, seen, lock, depth + 1, opts)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn install_registry_or_single_opt(
    name: &str,
    ver_req: &str,
    expected_sha: Option<&str>,
    reg_base: &str,
    root: &Path,
    seen: &mut HashSet<String>,
    lock: &mut Lockfile,
    depth: usize,
    opts: InstallOptions,
) -> Result<String, String> {
    validate_package_name(name)?;
    if seen.contains(name) {
        return Ok(lock
            .packages
            .get(name)
            .map(|p| p.version.clone())
            .unwrap_or_else(|| "0.1.0".into()));
    }
    if depth > MAX_DEPENDENCY_DEPTH {
        return Err(format!(
            "dependency depth exceeds limit of {MAX_DEPENDENCY_DEPTH} while installing {name}"
        ));
    }
    if seen.len() >= MAX_DEPENDENCY_COUNT {
        return Err(format!(
            "dependency count exceeds limit of {MAX_DEPENDENCY_COUNT}"
        ));
    }

    if !opts.offline {
        let toml_url = format!("{reg_base}/{name}/{MANIFEST_TOML}");
        if let Ok(toml_bytes) = crate::http::fetch_limited(&toml_url, crate::http::MAX_PACKAGE_BYTES) {
            let toml_str = String::from_utf8(toml_bytes)
                .map_err(|_| format!("package '{name}' lumen.toml is not UTF-8"))?;
            let pkg_m = Manifest::parse(&toml_str)?;
            if !semver_matches(&pkg_m.version, ver_req) {
                return Err(format!(
                    "package '{name}' registry version '{}' does not match requirement '{ver_req}'",
                    pkg_m.version
                ));
            }

            seen.insert(name.to_string());
            println!("installing {name} v{}  <- {reg_base}/{name}", pkg_m.version);

            let entry_rel = pkg_m.entry_rel(Path::new("."));
            let mut files = pkg_m.files.clone();
            if files.is_empty() {
                files.push(entry_rel.clone());
            }

            let pkg_dest = root.join(name);
            fs::create_dir_all(&pkg_dest)
                .map_err(|e| format!("cannot create {}: {e}", pkg_dest.display()))?;
            install_bytes(&pkg_dest.join(MANIFEST_TOML), toml_str.as_bytes())?;

            let mut file_hashes = Vec::new();
            for rel in &files {
                let clean = validate_rel_path(rel)?;
                let file_url = format!("{reg_base}/{name}/{rel}");
                let pin_for_file = if rel == &entry_rel { expected_sha } else { None };
                let (bytes, digest) =
                    fetch_cached_or_remote_opt(name, &file_url, pin_for_file, opts.offline)?;
                let out_path = pkg_dest.join(&clean);
                if let Some(parent) = out_path.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
                }
                install_bytes(&out_path, &bytes)?;
                file_hashes.push((rel.clone(), digest));
            }

            maybe_run_build_script(&pkg_dest, &pkg_m)?;

            let tree_sha256 = compute_tree_sha256(&file_hashes);
            let dep_names: Vec<String> = pkg_m.dependencies.keys().cloned().collect();
            lock.packages.insert(
                name.to_string(),
                LockPackage {
                    name: name.to_string(),
                    version: pkg_m.version.clone(),
                    source: "registry".into(),
                    entry: entry_rel,
                    files: file_hashes,
                    tree_sha256,
                    deps: dep_names,
                },
            );

            for (dn, dspec) in &pkg_m.dependencies {
                install_dep_spec_opt(dn, dspec, reg_base, root, seen, lock, depth + 1, opts)?;
            }
            println!("  ok {name} v{}", pkg_m.version);
            return Ok(pkg_m.version);
        }
    } else if let Some(lp) = lock.packages.get(name).cloned() {
        // Offline install from locked cache
        let pkg_dest = root.join(name);
        fs::create_dir_all(&pkg_dest)
            .map_err(|e| format!("cannot create {}: {e}", pkg_dest.display()))?;
        for (rel, digest) in &lp.files {
            let clean = validate_rel_path(rel)?;
            let cached = cache_dir().join(name).join(format!("{digest}.blob"));
            let out_path = pkg_dest.join(&clean);
            if cached.is_file() {
                let bytes = fs::read(&cached).map_err(|e| format!("cannot read cache: {e}"))?;
                sha256::check_with(&bytes, digest)?;
                if let Some(p) = out_path.parent() {
                    let _ = fs::create_dir_all(p);
                }
                install_bytes(&out_path, &bytes)?;
            } else if !out_path.is_file() {
                return Err(format!(
                    "offline mode: cached blob missing for '{name}/{rel}' ({digest})"
                ));
            }
        }
        seen.insert(name.to_string());
        return Ok(lp.version);
    }

    // Legacy single-file fallback (<reg_base>/<name>/<name>.lm)
    let legacy_url = format!("{reg_base}/{name}/{name}.lm");
    install_one_opt(name, &legacy_url, expected_sha, root, seen, lock, depth, opts.offline)?;
    Ok("0.1.0".to_string())
}

// Fetch one single-file package + recurse into its embedded `#!dep` lines.
#[allow(clippy::too_many_arguments)]
fn install_one_opt(
    name: &str,
    url: &str,
    expected: Option<&str>,
    root: &Path,
    seen: &mut HashSet<String>,
    lock: &mut Lockfile,
    depth: usize,
    offline: bool,
) -> Result<(), String> {
    validate_package_name(name)?;
    if seen.contains(name) {
        return Ok(());
    }
    if depth > MAX_DEPENDENCY_DEPTH {
        return Err(format!(
            "dependency depth exceeds limit of {MAX_DEPENDENCY_DEPTH} while installing {name}"
        ));
    }
    if seen.len() >= MAX_DEPENDENCY_COUNT {
        return Err(format!(
            "dependency count exceeds limit of {MAX_DEPENDENCY_COUNT}"
        ));
    }
    seen.insert(name.to_string());
    println!("installing {name}  <- {url}");
    let (bytes, digest) = fetch_cached_or_remote_opt(name, url, expected, offline)?;
    let src = String::from_utf8(bytes)
        .map_err(|_| format!("package '{name}' is not valid UTF-8 Lumen source"))?;
    let dest = root.join(format!("{name}.lm"));
    install_bytes(&dest, src.as_bytes())?;

    let deps = scan_deps(&src)?;
    let files = vec![(format!("{name}.lm"), digest)];
    let tree_sha256 = compute_tree_sha256(&files);
    lock.packages.insert(
        name.to_string(),
        LockPackage {
            name: name.to_string(),
            version: "0.1.0".into(),
            source: format!("url:{url}"),
            entry: format!("{name}.lm"),
            files,
            tree_sha256,
            deps: deps.iter().map(|(d, _, _)| d.clone()).collect(),
        },
    );

    for (dn, ds, dpin) in deps {
        validate_package_name(&dn)?;
        let (rn, ru) = resolve(&ds)?;
        install_one_opt(&rn, &ru, dpin.as_deref(), root, seen, lock, depth + 1, offline)?;
    }
    println!("  ok {name} ({} bytes)", src.len());
    Ok(())
}

fn temp_path(dest: &Path, label: &str) -> PathBuf {
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_else(|| std::borrow::Cow::Borrowed("lumen"));
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    parent.join(format!(
        ".{name}.{label}.{}.{}.tmp",
        std::process::id(),
        seq
    ))
}

fn stage_bytes(dest: &Path, bytes: &[u8], label: &str) -> Result<PathBuf, String> {
    for _ in 0..16 {
        let tmp = temp_path(dest, label);
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("cannot create {}: {e}", tmp.display())),
        };
        if let Err(e) = file.write_all(bytes).and_then(|_| file.sync_all()) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("cannot write {}: {e}", tmp.display()));
        }
        return Ok(tmp);
    }
    Err(format!(
        "cannot create a unique temporary file beside {}",
        dest.display()
    ))
}

fn install_bytes(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = stage_bytes(dest, bytes, "package")?;
    if let Err(e) = atomic_replace(&tmp, dest) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("cannot install {}: {e}", dest.display()));
    }
    Ok(())
}

#[cfg(windows)]
fn atomic_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    }

    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
    let mut from_w: Vec<u16> = from.as_os_str().encode_wide().collect();
    let mut to_w: Vec<u16> = to.as_os_str().encode_wide().collect();
    from_w.push(0);
    to_w.push(0);
    if unsafe {
        MoveFileExW(
            from_w.as_ptr(),
            to_w.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn atomic_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::rename(from, to)
}

fn scan_deps(src: &str) -> Result<Vec<(String, String, Option<String>)>, String> {
    let mut out = Vec::new();
    for line in src.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("#!dep ") {
            let mut it = rest.split_whitespace();
            let Some(n) = it.next() else { continue };
            let s = it.next().unwrap_or(n);
            let pin = match it.next() {
                None => None,
                Some(tok) => match tok.strip_prefix("sha256=") {
                    Some(p) => {
                        let p = sha256::parse_expected(p)
                            .map_err(|e| format!("bad #!dep pin for '{n}': {e}"))?;
                        Some(sha256::to_hex(&p))
                    }
                    None => {
                        return Err(format!(
                            "bad #!dep token '{tok}' for '{n}' (expected sha256=<hex>)"
                        ));
                    }
                },
            };
            out.push((n.to_string(), s.to_string(), pin));
        }
    }
    Ok(out)
}

// ---- legacy manifest (lumen.pkg) ----

fn split_pin(value: &str) -> Result<(String, Option<String>), String> {
    let parts: Vec<&str> = value.split_whitespace().collect();
    match parts.len() {
        1 => Ok((parts[0].to_string(), None)),
        2 => {
            let pin = match parts[1].strip_prefix("sha256=") {
                Some(p) => p,
                None => {
                    return Err(format!(
                        "invalid extra token '{}' (expected sha256=<hex>)",
                        parts[1]
                    ));
                }
            };
            sha256::parse_expected(pin)?;
            Ok((parts[0].to_string(), Some(pin.to_ascii_lowercase())))
        }
        _ => Err(format!("invalid package source '{value}'")),
    }
}

fn read_manifest() -> Result<Vec<(String, String, Option<String>)>, String> {
    let text = match fs::read_to_string(MANIFEST) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot read {MANIFEST}: {e}")),
    };
    parse_manifest(&text)
}

fn parse_manifest(text: &str) -> Result<Vec<(String, String, Option<String>)>, String> {
    let mut deps = Vec::new();
    let mut in_deps = false;
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if t.starts_with('[') {
            in_deps = t == "[deps]";
            continue;
        }
        if in_deps {
            if let Some((k, v)) = t.split_once('=') {
                let name = k.trim();
                if v.trim().is_empty() {
                    return Err(format!("manifest dependency '{name}' has an empty source"));
                }
                let (source, pin) = split_pin(v.trim())
                    .map_err(|e| format!("manifest dependency '{name}': {e}"))?;
                validate_package_name(name)?;
                if source.is_empty() {
                    return Err(format!("manifest dependency '{name}' has an empty source"));
                }
                validate_source(&source)?;
                deps.push((name.to_string(), source, pin));
            }
        }
    }
    Ok(deps)
}

fn add_dep(name: &str, source: &str) -> Result<(), String> {
    validate_package_name(name)?;
    let text = match fs::read_to_string(MANIFEST) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("cannot read {MANIFEST}: {e}")),
    };
    let updated = add_dep_to_text(&text, name, source)?;
    fs::write(MANIFEST, updated).map_err(|e| format!("cannot write {MANIFEST}: {e}"))
}

fn add_dep_to_text(text: &str, name: &str, source: &str) -> Result<String, String> {
    validate_package_name(name)?;
    validate_source(source)?;
    if text.is_empty() {
        return Ok(format!(
            "# Lumen package manifest\nname = app\nversion = 0.1.0\n\n[deps]\n{name} = {source}\n"
        ));
    }
    let line = format!("{name} = {source}");
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let mut replaced = false;
    for l in lines.iter_mut() {
        if l.trim_start().starts_with(&format!("{name} "))
            || l.trim_start().starts_with(&format!("{name}="))
        {
            *l = line.clone();
            replaced = true;
            break;
        }
    }
    if !replaced {
        let pos = if let Some(pos) = lines.iter().position(|l| l.trim() == "[deps]") {
            pos
        } else {
            if lines.last().map(|l| !l.trim().is_empty()).unwrap_or(false) {
                lines.push(String::new());
            }
            lines.push("[deps]".to_string());
            lines.len() - 1
        };
        lines.insert(pos + 1, line);
    }
    Ok(lines.join("\n") + "\n")
}

// ---- venv ----

pub fn venv(dir: &str) -> Result<(), String> {
    let base = Path::new(dir);
    let mods = base.join("lumen_modules");
    fs::create_dir_all(&mods).map_err(|e| format!("cannot create {}: {e}", mods.display()))?;
    let mark = base.join(VENV_MARK);
    fs::write(&mark, format!("version = {}\n", env!("CARGO_PKG_VERSION")))
        .map_err(|e| format!("cannot write {}: {e}", mark.display()))?;
    let abs = fs::canonicalize(base).unwrap_or_else(|_| base.to_path_buf());
    let shown = abs.display().to_string().replace("\\\\?\\", "");
    println!("created Lumen venv at {shown}");
    println!("activate it for this shell:");
    println!("  export LUMEN_VENV=\"{shown}\"        # bash");
    println!("  set LUMEN_VENV={shown}               # cmd");
    println!("then `lumen install <pkg>` installs into it and `lumen run` resolves from it.");
    Ok(())
}

// ---- self update ----

fn update_url(spec: &str) -> Result<String, String> {
    let s = spec.trim().trim_end_matches('/');
    let lower_s = s.to_ascii_lowercase();
    if lower_s.ends_with(".exe")
        || (!cfg!(windows)
            && s.contains("://")
            && (lower_s.ends_with("/lumen")
                || lower_s.contains("/lumen-linux-")
                || lower_s.contains("/lumen-macos-")))
    {
        crate::http::validate_https_url(s)?;
        return Ok(s.to_string());
    }
    if s.contains("://") {
        crate::http::validate_https_url(s)?;
    }
    let lower = s.to_ascii_lowercase();
    let repo = if lower.starts_with("https://github.com/") {
        &s["https://github.com/".len()..]
    } else if lower.starts_with("github.com/") {
        &s["github.com/".len()..]
    } else {
        s
    }
    .trim_end_matches(".git");
    let parts: Vec<&str> = repo.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() != 2
        || parts
            .iter()
            .any(|part| validate_package_name(part).is_err())
    {
        return Err(format!(
            "LUMEN_UPDATE_URL must be a GitHub repo (owner/repo or \
             https://github.com/owner/repo) or a direct .exe URL; got: {spec}"
        ));
    }
    Ok(format!(
        "https://github.com/{}/{}/releases/latest/download/lumen.exe",
        parts[0], parts[1]
    ))
}

pub fn release_asset_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "lumen.exe"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "lumen-macos-aarch64"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "lumen-macos-x86_64"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "lumen-linux-aarch64"
    } else {
        "lumen-linux-x86_64"
    }
}

pub fn verify_release_sha256sums(sums_text: &str, asset_name: &str, bytes: &[u8]) -> Result<(), String> {
    let expected = sums_text.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let hex = parts.next()?;
        let fname = parts.next()?.trim_start_matches('*');
        if fname == asset_name {
            Some(hex.to_string())
        } else {
            None
        }
    });
    if let Some(pin) = expected {
        sha256::check_with(bytes, &pin)
            .map_err(|e| format!("release SHA256SUMS verification failed for {asset_name}: {e}"))?;
        println!("sha256 ok (SHA256SUMS)");
    }
    Ok(())
}

fn validate_compiler_image(bytes: &[u8]) -> Result<(), String> {
    if cfg!(target_os = "windows") {
        if bytes.len() < 0x40 || &bytes[0..2] != b"MZ" {
            return Err("downloaded update is not a PE executable".into());
        }
        let pe_offset =
            u32::from_le_bytes([bytes[0x3c], bytes[0x3d], bytes[0x3e], bytes[0x3f]]) as usize;
        if pe_offset.checked_add(26).is_none()
            || pe_offset + 26 > bytes.len()
            || &bytes[pe_offset..pe_offset + 4] != b"PE\0\0"
        {
            return Err("downloaded update has an invalid PE header".into());
        }
        let machine = u16::from_le_bytes([bytes[pe_offset + 4], bytes[pe_offset + 5]]);
        let optional_magic = u16::from_le_bytes([bytes[pe_offset + 24], bytes[pe_offset + 25]]);
        if machine != 0x8664 || optional_magic != 0x20b {
            return Err("downloaded update is not an x86-64 Windows executable".into());
        }
        return Ok(());
    }
    if bytes.len() < 4 {
        return Err("downloaded update is too short to be an executable".into());
    }
    let is_elf = &bytes[0..4] == b"\x7fELF";
    let is_macho = matches!(&bytes[0..4], b"\xcf\xfa\xed\xfe" | b"\xfe\xed\xfa\xcf" | b"\xca\xfe\xba\xbe");
    if !is_elf && !is_macho {
        return Err("downloaded update is not a valid ELF or Mach-O binary".into());
    }
    Ok(())
}

pub fn update() -> Result<(), String> {
    let spec = std::env::var("LUMEN_UPDATE_URL").unwrap_or_default();
    if spec.trim().is_empty() {
        return Err(
            "no update source: set LUMEN_UPDATE_URL to a GitHub release repo or a\n  \
             direct binary URL, e.g.\n  \
             export LUMEN_UPDATE_URL=JamesKnight0001/Lumen\n  \
             export LUMEN_UPDATE_URL=https://example.com/lumen.exe"
                .into(),
        );
    }
    let mut url = update_url(&spec)?;
    let asset_name = release_asset_name();
    if !cfg!(windows) && url.ends_with("/lumen.exe") {
        url = url.trim_end_matches("lumen.exe").to_string() + asset_name;
    }
    println!("downloading compiler  <- {url}");
    let bytes = crate::http::fetch_limited(&url, crate::http::MAX_UPDATE_BYTES)?;
    validate_compiler_image(&bytes)?;
    let pin = std::env::var("LUMEN_UPDATE_SHA256").unwrap_or_default();
    if !pin.trim().is_empty() {
        if let Err(e) = sha256::check_with(&bytes, pin.trim()) {
            return Err(format!("staged update rejected: {e}"));
        }
        println!("sha256 ok (pinned)");
    } else if let Some((base, _)) = url.rsplit_once('/') {
        let sums_url = format!("{base}/SHA256SUMS");
        if let Ok(sums_bytes) = crate::http::fetch_limited(&sums_url, 64 * 1024) {
            if let Ok(sums_str) = String::from_utf8(sums_bytes) {
                verify_release_sha256sums(&sums_str, asset_name, &bytes)?;
            }
        }
    }
    let exe = std::env::current_exe().map_err(|e| format!("cannot locate current exe: {e}"))?;
    let old = if cfg!(windows) {
        exe.with_extension("old.exe")
    } else {
        exe.with_extension("old")
    };
    let staged = stage_bytes(&exe, &bytes, "update")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&staged, fs::Permissions::from_mode(0o755));
    }
    if std::env::var("LUMEN_UPDATE_SMOKE").map(|v| v.trim() == "1").unwrap_or(false) {
        let probe = std::process::Command::new(&staged)
            .arg("--version")
            .output();
        match probe {
            Ok(out) if out.status.success() => {
                let text = String::from_utf8_lossy(&out.stdout);
                if !text.trim().starts_with("Lumen ") {
                    let _ = fs::remove_file(&staged);
                    return Err(format!(
                        "staged update did not identify itself as a Lumen compiler (output: {text:?})"
                    ));
                }
            }
            Ok(out) => {
                let _ = fs::remove_file(&staged);
                return Err(format!(
                    "staged update failed its smoke test (exit {}); keeping current compiler",
                    out.status
                ));
            }
            Err(e) => {
                let _ = fs::remove_file(&staged);
                return Err(format!(
                    "could not run staged update: {e}; keeping current compiler"
                ));
            }
        }
    } else {
        println!(
            "smoke test skipped (set LUMEN_UPDATE_SMOKE=1 to --version-check the \
             staged binary before swap; the current exe is kept as {old_name:?})",
            old_name = exe
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "lumen.exe".into())
        );
    }
    if let Err(e) = remove_if_exists(&old) {
        let _ = fs::remove_file(&staged);
        return Err(format!(
            "cannot clear previous backup {}: {e}",
            old.display()
        ));
    }
    if let Err(e) = fs::rename(&exe, &old) {
        let _ = fs::remove_file(&staged);
        return Err(format!("cannot move current exe aside: {e}"));
    }
    if let Err(e) = atomic_replace(&staged, &exe) {
        let _ = fs::remove_file(&staged);
        let restore = atomic_replace(&old, &exe)
            .or_else(|_| atomic_replace(&old, &exe))
            .or_else(|_| fs::copy(&old, &exe).map(|_| ()));
        return match restore {
            Ok(()) => Err(format!("cannot install new exe: {e}")),
            Err(restore_err) => Err(format!(
                "cannot install new exe: {e}; rollback also failed: {restore_err}"
            )),
        };
    }
    println!(
        "updated {} ({} bytes). previous binary kept at {}",
        exe.display(),
        bytes.len(),
        old.display()
    );
    Ok(())
}

fn remove_if_exists(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::update_url;

    const LATEST: &str = "https://github.com/o/r/releases/latest/download/lumen.exe";

    #[test]
    fn resolve_github() {
        for spec in [
            "o/r",
            "o/r/",
            "https://github.com/o/r",
            "https://github.com/o/r/",
            "github.com/o/r",
            "https://github.com/o/r.git",
            "  o/r  ",
        ] {
            assert_eq!(update_url(spec).unwrap(), LATEST, "spec: {spec}");
        }
    }

    #[test]
    fn resolve_direct() {
        let u = "https://example.com/builds/lumen.exe";
        assert_eq!(update_url(u).unwrap(), u);
    }

    #[test]
    fn resolve_bad() {
        for spec in [
            "",
            "   ",
            "owner",
            "a/b/c",
            "https://github.com/owner",
            "http://github.com/o/r",
            "ftp://example.com/lumen.exe",
        ] {
            assert!(update_url(spec).is_err(), "should reject: {spec:?}");
        }
    }

    #[test]
    fn resolve_rejects_unsafe_package_names() {
        for source in [
            "../evil", "..\\evil", "/evil", "C:\\evil", ".", "..", "foo/bar", "foo\\bar", "foo?bar",
        ] {
            assert!(super::resolve(source).is_err(), "should reject: {source:?}");
        }
        assert!(super::validate_package_name("safe-package").is_ok());
    }

    #[test]
    fn resolve_rejects_non_https_package_urls() {
        for source in [
            "http://example.com/pkg.lm",
            "ftp://example.com/pkg.lm",
            "example.com/pkg.lm",
        ] {
            assert!(super::resolve(source).is_err(), "should reject: {source:?}");
        }
    }

    #[test]
    fn manifest_update_handles_missing_or_malformed_deps_section() {
        let created = super::add_dep_to_text("", "rng", "https://example.com/rng.lm").unwrap();
        assert!(created.contains("[deps]\nrng = https://example.com/rng.lm"));

        let repaired = super::add_dep_to_text(
            "name = app\n[deps]not-a-section\n",
            "rng",
            "https://example.com/rng.lm",
        )
        .unwrap();
        assert!(repaired.contains("[deps]\nrng = https://example.com/rng.lm"));
        assert_eq!(
            super::parse_manifest(&repaired).unwrap(),
            vec![(
                "rng".to_string(),
                "https://example.com/rng.lm".to_string(),
                None
            )]
        );
    }

    #[test]
    fn manifest_parses_sha256_pins() {
        let hex = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(
            super::parse_manifest(&format!(
                "[deps]\nrng = https://example.com/rng.lm sha256={hex}\n"
            ))
            .unwrap(),
            vec![(
                "rng".to_string(),
                "https://example.com/rng.lm".to_string(),
                Some(hex.to_string())
            )]
        );
        let upper = hex.to_ascii_uppercase();
        assert_eq!(
            super::parse_manifest(&format!("[deps]\nrng = rng sha256={upper}\n")).unwrap(),
            vec![("rng".to_string(), "rng".to_string(), Some(hex.to_string()))]
        );
        assert!(super::parse_manifest("[deps]\nrng = rng sha256=nothex\n").is_err());
        assert!(super::parse_manifest("[deps]\nrng = https://e.com/p.lm extra\n").is_err());
    }

    #[test]
    fn scan_deps_parses_and_validates_pins() {
        let hex = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let src2 = format!("x\n#!dep util util.lm sha256={hex}\n");
        assert_eq!(
            super::scan_deps(&src2).unwrap(),
            vec![("util".to_string(), "util.lm".to_string(), Some(hex.to_string()))]
        );
        assert!(super::scan_deps("#!dep util util.lm sha256=zz\n").is_err());
        assert!(super::scan_deps("#!dep util util.lm junktoken\n").is_err());
    }

    #[test]
    fn manifest_rejects_unsafe_dependency_name() {
        assert!(super::parse_manifest("[deps]\n../escape = https://example.com/p.lm\n").is_err());
        assert!(super::parse_manifest("[deps]\nrng = http://example.com/p.lm\n").is_err());
        assert!(
            super::add_dep_to_text("[deps]\n", "../escape", "https://example.com/p.lm").is_err()
        );
    }

    #[test]
    fn compiler_update_requires_x64_pe_image() {
        assert!(super::validate_compiler_image(b"not-an-exe").is_err());

        #[cfg(windows)]
        {
            let mut image = vec![0u8; 0x40 + 26];
            image[0..2].copy_from_slice(b"MZ");
            image[0x3c..0x40].copy_from_slice(&(0x40u32).to_le_bytes());
            image[0x40..0x44].copy_from_slice(b"PE\0\0");
            image[0x44..0x46].copy_from_slice(&0x8664u16.to_le_bytes());
            image[0x58..0x5a].copy_from_slice(&0x20bu16.to_le_bytes());
            assert!(super::validate_compiler_image(&image).is_ok());
        }

        #[cfg(target_os = "linux")]
        {
            let mut image = vec![0u8; 64];
            image[0..4].copy_from_slice(b"\x7fELF");
            image[4] = 2;
            image[5] = 1;
            let machine: u16 = if cfg!(target_arch = "aarch64") { 183 } else { 62 };
            image[18..20].copy_from_slice(&machine.to_le_bytes());
            assert!(super::validate_compiler_image(&image).is_ok());

            let mut pe = vec![0u8; 0x40 + 26];
            pe[0..2].copy_from_slice(b"MZ");
            pe[0x3c..0x40].copy_from_slice(&(0x40u32).to_le_bytes());
            pe[0x40..0x44].copy_from_slice(b"PE\0\0");
            assert!(super::validate_compiler_image(&pe).is_err());
        }
    }

    #[test]
    fn lockfile_tree_verification_catches_tamper_and_sha256sums_works() {
        use std::fs;
        let dir = std::env::temp_dir().join(format!("lumen_pkg_v2_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mod_dir = dir.join("lumen_modules").join("demo");
        fs::create_dir_all(mod_dir.join("src")).unwrap();
        let code = b"pub fn hi(): return 42\n";
        fs::write(mod_dir.join("src/lib.lm"), code).unwrap();
        let h = crate::sha256::to_hex(&crate::sha256::digest(code));
        let files = vec![("src/lib.lm".to_string(), h.clone())];
        let tree = crate::manifest::compute_tree_sha256(&files);
        let mut lock = crate::manifest::Lockfile::default();
        lock.packages.insert(
            "demo".into(),
            crate::manifest::LockPackage {
                name: "demo".into(),
                version: "0.1.0".into(),
                source: "registry".into(),
                entry: "src/lib.lm".into(),
                files,
                tree_sha256: tree,
                deps: Vec::new(),
            },
        );
        let mroot = dir.join("lumen_modules");
        assert!(super::verify_lockfile_tree(&dir, &mroot, &lock).is_ok());
        // Tamper installed file -> rejected
        fs::write(mod_dir.join("src/lib.lm"), b"pub fn hi(): return 99\n").unwrap();
        assert!(super::verify_lockfile_tree(&dir, &mroot, &lock).is_err());
        let _ = fs::remove_dir_all(&dir);

        let payload = b"hello release";
        let digest = crate::sha256::to_hex(&crate::sha256::digest(payload));
        let sums = format!("{digest}  lumen.exe\n");
        assert!(super::verify_release_sha256sums(&sums, "lumen.exe", payload).is_ok());
        assert!(super::verify_release_sha256sums(&sums, "lumen.exe", b"evil").is_err());
    }
}
