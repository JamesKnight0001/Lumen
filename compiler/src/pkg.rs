//! Package manager + venv + self-update CLI (`lumen install/add/remove/search/pkg/venv/update`).
//! Supports modern multi-file `lumen.toml` + `lumen.lock` packages, configurable
//! registries (defaulting to `JamesKnight0001/Lumen-packages`), global SHA-256
//! caching, and backward-compatible single-file `lumen.pkg` / `#!dep` workflows.

use crate::manifest::{
    semver_matches, DepSpec, LockPackage, Lockfile, Manifest, RegistryIndex, MANIFEST_TOML,
};
use crate::sha256;
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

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
    #[cfg(windows)]
    if let Ok(v) = std::env::var("LOCALAPPDATA") {
        if !v.trim().is_empty() {
            return PathBuf::from(v).join("Lumen").join("cache").join("pkgs");
        }
    }
    #[cfg(target_os = "linux")]
    if let Some(v) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(v).join("lumen").join("pkgs");
    }
    if let Ok(v) = std::env::var("HOME") {
        if !v.trim().is_empty() {
            return PathBuf::from(v).join(".cache").join("lumen").join("pkgs");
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

fn fetch_cached_or_remote(
    pkg_name: &str,
    url: &str,
    expected_sha: Option<&str>,
) -> Result<(Vec<u8>, String), String> {
    if let Some(pin) = expected_sha {
        let cached = cache_dir().join(pkg_name).join(format!("{pin}.blob"));
        if let Ok(bytes) = fs::read(&cached) {
            if sha256::check_with(&bytes, pin).is_ok() {
                return Ok((bytes, pin.to_string()));
            }
        }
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

// `lumen install [pkg-or-url ...]`. No args = install everything in lumen.toml or lumen.pkg.
pub fn install(args: &[String]) -> Result<(), String> {
    let root = modules_dir();
    fs::create_dir_all(&root).map_err(|e| format!("cannot create {}: {e}", root.display()))?;

    let mut seen = HashSet::new();
    let mut lock = Lockfile::load(Path::new(".")).unwrap_or_default();

    if args.is_empty() {
        if let Some(manifest) = Manifest::load(Path::new("."))? {
            if manifest.dependencies.is_empty() {
                println!("no dependencies declared in {MANIFEST_TOML}");
                return Ok(());
            }
            let reg_base = manifest.resolve_registry()?;
            for (name, spec) in &manifest.dependencies {
                install_dep_spec(name, spec, &reg_base, &root, &mut seen, &mut lock, 0)?;
            }
            lock.save(Path::new("."))?;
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
                install_one(&name, &url, pin.as_deref(), &root, &mut seen, &mut lock, 0)?;
            } else {
                install_registry_or_single(
                    s,
                    "*",
                    pin.as_deref(),
                    &reg_base,
                    &root,
                    &mut seen,
                    &mut lock,
                    0,
                )?;
            }
        }
        if Path::new(MANIFEST_TOML).is_file() {
            lock.save(Path::new("."))?;
        }
        println!("done ({} package(s) in {})", seen.len(), root.display());
        return Ok(());
    }

    let reg_base = registry()?;
    let has_toml = Path::new(MANIFEST_TOML).is_file();
    for raw in args {
        let (name_or_url, ver_req) = split_pkg_ver(raw);
        if name_or_url.contains("://") {
            let (name, url) = resolve(name_or_url)?;
            install_one(&name, &url, None, &root, &mut seen, &mut lock, 0)?;
            if has_toml {
                let mut m = Manifest::load(Path::new("."))?.unwrap_or_default();
                m.dependencies
                    .insert(name, DepSpec::Url { url, sha256: None });
                m.save(Path::new("."))?;
            } else {
                add_dep(&name, &url)?;
            }
        } else {
            validate_package_name(name_or_url)?;
            let installed_ver = install_registry_or_single(
                name_or_url,
                ver_req,
                None,
                &reg_base,
                &root,
                &mut seen,
                &mut lock,
                0,
            )?;
            if has_toml {
                let mut m = Manifest::load(Path::new("."))?.unwrap_or_default();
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
                m.save(Path::new("."))?;
            } else {
                add_dep(name_or_url, name_or_url)?;
            }
        }
    }
    if has_toml {
        lock.save(Path::new("."))?;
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
            install_one(&name, &url, pin.as_deref(), &root, &mut seen, &mut lock, 0)?;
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
            let installed_ver = install_registry_or_single(
                name_or_url,
                ver_req,
                pin.as_deref(),
                &reg_base,
                &root,
                &mut seen,
                &mut lock,
                0,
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
    let text =
        String::from_utf8(bytes).map_err(|_| "registry index.json is not UTF-8".to_string())?;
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
        return Err(format!(
            "unknown `lumen pkg` subcommand '{sub}' (expected `check`)"
        ));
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
        hashes.push((
            rel.clone(),
            sha256::to_hex(&sha256::digest(&bytes)),
            bytes.len(),
        ));
    }
    println!(
        "pkg {} v{}  OK ({} file(s))",
        m.name,
        m.version,
        hashes.len()
    );
    println!("  entry: {}", m.entry_rel(dir));
    for (rel, digest, len) in hashes {
        println!("  {rel:<24} {len:>7} B  sha256={digest}");
    }
    Ok(())
}

fn install_dep_spec(
    name: &str,
    spec: &DepSpec,
    reg_base: &str,
    root: &Path,
    seen: &mut HashSet<String>,
    lock: &mut Lockfile,
    depth: usize,
) -> Result<(), String> {
    validate_package_name(name)?;
    match spec {
        DepSpec::Path { path } => {
            if !Path::new(path).is_dir() {
                return Err(format!(
                    "path dependency '{name}' -> '{path}' does not exist"
                ));
            }
            println!("using path dep {name} -> {path}");
            seen.insert(name.to_string());
            lock.packages.insert(
                name.to_string(),
                LockPackage {
                    name: name.to_string(),
                    version: "path".into(),
                    source: format!("path:{path}"),
                    entry: Manifest::load(Path::new(path))?
                        .map(|m| m.entry_rel(Path::new(path)))
                        .unwrap_or_else(|| "src/lib.lm".into()),
                    files: Vec::new(),
                    deps: Vec::new(),
                },
            );
            Ok(())
        }
        DepSpec::Url { url, sha256 } => {
            install_one(name, url, sha256.as_deref(), root, seen, lock, depth)
        }
        DepSpec::Registry { version, sha256 } => {
            install_registry_or_single(
                name,
                version,
                sha256.as_deref(),
                reg_base,
                root,
                seen,
                lock,
                depth,
            )?;
            Ok(())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn install_registry_or_single(
    name: &str,
    ver_req: &str,
    expected_sha: Option<&str>,
    reg_base: &str,
    root: &Path,
    seen: &mut HashSet<String>,
    lock: &mut Lockfile,
    depth: usize,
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
            let pin_for_file = if rel == &entry_rel {
                expected_sha
            } else {
                None
            };
            let (bytes, digest) = fetch_cached_or_remote(name, &file_url, pin_for_file)?;
            let out_path = pkg_dest.join(&clean);
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
            }
            install_bytes(&out_path, &bytes)?;
            file_hashes.push((rel.clone(), digest));
        }

        let dep_names: Vec<String> = pkg_m.dependencies.keys().cloned().collect();
        lock.packages.insert(
            name.to_string(),
            LockPackage {
                name: name.to_string(),
                version: pkg_m.version.clone(),
                source: "registry".into(),
                entry: entry_rel,
                files: file_hashes,
                deps: dep_names,
            },
        );

        for (dn, dspec) in &pkg_m.dependencies {
            install_dep_spec(dn, dspec, reg_base, root, seen, lock, depth + 1)?;
        }
        println!("  ok {name} v{}", pkg_m.version);
        return Ok(pkg_m.version);
    }

    // Legacy single-file fallback (<reg_base>/<name>/<name>.lm)
    let legacy_url = format!("{reg_base}/{name}/{name}.lm");
    install_one(name, &legacy_url, expected_sha, root, seen, lock, depth)?;
    Ok("0.1.0".to_string())
}

// Fetch one single-file package + recurse into its embedded `#!dep` lines.
fn install_one(
    name: &str,
    url: &str,
    expected: Option<&str>,
    root: &Path,
    seen: &mut HashSet<String>,
    lock: &mut Lockfile,
    depth: usize,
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
    let (bytes, digest) = fetch_cached_or_remote(name, url, expected)?;
    let src = String::from_utf8(bytes)
        .map_err(|_| format!("package '{name}' is not valid UTF-8 Lumen source"))?;
    let dest = root.join(format!("{name}.lm"));
    install_bytes(&dest, src.as_bytes())?;

    let deps = scan_deps(&src)?;
    lock.packages.insert(
        name.to_string(),
        LockPackage {
            name: name.to_string(),
            version: "0.1.0".into(),
            source: format!("url:{url}"),
            entry: format!("{name}.lm"),
            files: vec![(format!("{name}.lm"), digest)],
            deps: deps.iter().map(|(d, _, _)| d.clone()).collect(),
        },
    );

    for (dn, ds, dpin) in deps {
        validate_package_name(&dn)?;
        let (rn, ru) = resolve(&ds)?;
        install_one(&rn, &ru, dpin.as_deref(), root, seen, lock, depth + 1)?;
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
    if s.to_ascii_lowercase().ends_with(".exe") {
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

fn validate_compiler_image(bytes: &[u8]) -> Result<(), String> {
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
    Ok(())
}

pub fn update() -> Result<(), String> {
    if cfg!(target_os = "linux") {
        return Err(
            "automatic self-update is not available on Linux yet; install a newer version from the versioned Linux archive using its install-linux.sh script".into(),
        );
    }
    let spec = std::env::var("LUMEN_UPDATE_URL").unwrap_or_default();
    if spec.trim().is_empty() {
        return Err(
            "no update source: set LUMEN_UPDATE_URL to a GitHub release repo or a\n  \
             direct lumen.exe URL, e.g.\n  \
             export LUMEN_UPDATE_URL=JamesKnight0001/Lumen\n  \
             export LUMEN_UPDATE_URL=https://example.com/lumen.exe"
                .into(),
        );
    }
    let url = update_url(&spec)?;
    println!("downloading compiler  <- {url}");
    let bytes = crate::http::fetch_limited(&url, crate::http::MAX_UPDATE_BYTES)?;
    validate_compiler_image(&bytes)?;
    let pin = std::env::var("LUMEN_UPDATE_SHA256").unwrap_or_default();
    if !pin.trim().is_empty() {
        if let Err(e) = sha256::check_with(&bytes, pin.trim()) {
            return Err(format!("staged update rejected: {e}"));
        }
        println!("sha256 ok (pinned)");
    } else {
        println!(
            "note: no integrity pin set; verify with LUMEN_UPDATE_SHA256=<hex> \
             (HTTPS alone is not integrity)"
        );
    }
    let exe = std::env::current_exe().map_err(|e| format!("cannot locate current exe: {e}"))?;
    let old = exe.with_extension("old.exe");
    let staged = stage_bytes(&exe, &bytes, "update")?;
    if std::env::var("LUMEN_UPDATE_SMOKE")
        .map(|v| v.trim() == "1")
        .unwrap_or(false)
    {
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
            vec![(
                "util".to_string(),
                "util.lm".to_string(),
                Some(hex.to_string())
            )]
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
        let mut image = vec![0u8; 0x40 + 26];
        image[0..2].copy_from_slice(b"MZ");
        image[0x3c..0x40].copy_from_slice(&(0x40u32).to_le_bytes());
        image[0x40..0x44].copy_from_slice(b"PE\0\0");
        image[0x44..0x46].copy_from_slice(&0x8664u16.to_le_bytes());
        image[0x58..0x5a].copy_from_slice(&0x20bu16.to_le_bytes());
        assert!(super::validate_compiler_image(&image).is_ok());
    }
}
