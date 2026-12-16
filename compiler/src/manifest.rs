//! Project & package manifest (`lumen.toml`), lockfile (`lumen.lock`),
//! registry index (`index.json`), and SemVer matching — zero external crates.

use crate::sha256;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const DEF_REGISTRY: &str = "https://raw.githubusercontent.com/JamesKnight0001/Lumen-packages/main";
pub const MANIFEST_TOML: &str = "lumen.toml";
pub const LOCKFILE_NAME: &str = "lumen.lock";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DepSpec {
    Registry {
        version: String,
        sha256: Option<String>,
    },
    Path {
        path: String,
    },
    Url {
        url: String,
        sha256: Option<String>,
    },
    Git {
        git: String,
        rev: Option<String>,
        tag: Option<String>,
        branch: Option<String>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NativeConfig {
    pub link_libs: Vec<String>,
    pub lib_dirs: Vec<String>,
    pub c_sources: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub description: String,
    pub license: String,
    pub entry: Option<String>,
    pub build: Option<String>,
    pub repository: String,
    pub keywords: Vec<String>,
    pub files: Vec<String>,
    pub registry_url: Option<String>,
    pub dependencies: BTreeMap<String, DepSpec>,
    pub dev_dependencies: BTreeMap<String, DepSpec>,
    pub features: BTreeMap<String, Vec<String>>,
    pub workspace_members: Vec<String>,
    pub native: NativeConfig,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LockPackage {
    pub name: String,
    pub version: String,
    pub source: String,
    pub entry: String,
    pub files: Vec<(String, String)>,
    pub tree_sha256: String,
    pub deps: Vec<String>,
}

pub fn compute_tree_sha256(files: &[(String, String)]) -> String {
    if files.is_empty() {
        return String::new();
    }
    let mut sorted = files.to_vec();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let mut buf = String::new();
    for (p, h) in &sorted {
        buf.push_str(p);
        buf.push(':');
        buf.push_str(h);
        buf.push('\n');
    }
    sha256::to_hex(&sha256::digest(buf.as_bytes()))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lockfile {
    pub packages: BTreeMap<String, LockPackage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryPackage {
    pub name: String,
    pub version: String,
    pub description: String,
    pub entry: String,
    pub files: Vec<String>,
    pub sha256: String,
    pub keywords: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RegistryIndex {
    pub packages: Vec<RegistryPackage>,
}

impl Manifest {
    pub fn load(dir: &Path) -> Result<Option<Manifest>, String> {
        let p = dir.join(MANIFEST_TOML);
        let text = match fs::read_to_string(&p) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("cannot read {}: {e}", p.display())),
        };
        Self::parse(&text)
            .map(Some)
            .map_err(|e| format!("{}: {e}", p.display()))
    }

    pub fn find_upwards(start: &Path) -> Option<(PathBuf, Manifest)> {
        let mut cur = fs::canonicalize(start).unwrap_or_else(|_| start.to_path_buf());
        if cur.is_file() {
            cur = cur.parent()?.to_path_buf();
        }
        for _ in 0..24 {
            if cur.join(MANIFEST_TOML).is_file() {
                if let Ok(Some(m)) = Self::load(&cur) {
                    return Some((cur, m));
                }
                return None;
            }
            if !cur.pop() {
                break;
            }
        }
        None
    }

    pub fn resolve_registry(&self) -> Result<String, String> {
        let raw = if let Ok(v) = std::env::var("LUMEN_REGISTRY") {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                trimmed.to_string()
            } else if let Some(u) = &self.registry_url {
                u.trim().to_string()
            } else {
                DEF_REGISTRY.to_string()
            }
        } else if let Some(u) = &self.registry_url {
            let trimmed = u.trim();
            if !trimmed.is_empty() {
                trimmed.to_string()
            } else {
                DEF_REGISTRY.to_string()
            }
        } else {
            DEF_REGISTRY.to_string()
        };
        let clean = raw.trim_end_matches('/').to_string();
        crate::http::validate_https_url(&clean)?;
        Ok(clean)
    }

    pub fn resolve_registry_default() -> Result<String, String> {
        Self::default().resolve_registry()
    }

    pub fn entry_rel(&self, dir: &Path) -> String {
        if let Some(e) = &self.entry {
            if !e.trim().is_empty() {
                return e.replace('\\', "/");
            }
        }
        for cand in ["src/lib.lm", "src/main.lm", "lib.lm", "main.lm"] {
            if dir.join(cand).is_file() {
                return cand.to_string();
            }
        }
        "main.lm".to_string()
    }

    pub fn entry_path(&self, dir: &Path) -> PathBuf {
        let rel = self.entry_rel(dir);
        let mut out = dir.to_path_buf();
        for seg in rel.split(['/', '\\']).filter(|s| !s.is_empty()) {
            out.push(seg);
        }
        out
    }

    pub fn package_files(&self, dir: &Path) -> Vec<String> {
        if !self.files.is_empty() {
            return self.files.clone();
        }
        let mut collected = Vec::new();
        let src_dir = dir.join("src");
        if src_dir.is_dir() {
            collect_lm_files(dir, &src_dir, &mut collected);
        } else {
            let entry = self.entry_rel(dir);
            if dir.join(&entry).is_file() {
                collected.push(entry);
            }
        }
        collected.sort();
        collected.dedup();
        collected
    }

    pub fn save(&self, dir: &Path) -> Result<(), String> {
        let p = dir.join(MANIFEST_TOML);
        fs::write(&p, self.to_toml()).map_err(|e| format!("cannot write {}: {e}", p.display()))
    }

    pub fn to_toml(&self) -> String {
        let mut out = String::new();
        out.push_str("[package]\n");
        out.push_str(&format!("name = {}\n", toml_quote(&self.name)));
        out.push_str(&format!(
            "version = {}\n",
            toml_quote(if self.version.is_empty() {
                "0.1.0"
            } else {
                &self.version
            })
        ));
        if !self.description.is_empty() {
            out.push_str(&format!("description = {}\n", toml_quote(&self.description)));
        }
        if !self.license.is_empty() {
            out.push_str(&format!("license = {}\n", toml_quote(&self.license)));
        }
        if let Some(e) = &self.entry {
            out.push_str(&format!("entry = {}\n", toml_quote(e)));
        }
        if let Some(b) = &self.build {
            out.push_str(&format!("build = {}\n", toml_quote(b)));
        }
        if !self.repository.is_empty() {
            out.push_str(&format!("repository = {}\n", toml_quote(&self.repository)));
        }
        if !self.keywords.is_empty() {
            let items: Vec<String> = self.keywords.iter().map(|s| toml_quote(s)).collect();
            out.push_str(&format!("keywords = [{}]\n", items.join(", ")));
        }
        if !self.files.is_empty() {
            let items: Vec<String> = self.files.iter().map(|s| toml_quote(s)).collect();
            out.push_str(&format!("files = [{}]\n", items.join(", ")));
        }

        if let Some(reg) = &self.registry_url {
            if !reg.trim().is_empty() {
                out.push_str(&format!("\n[registry]\nurl = {}\n", toml_quote(reg.trim())));
            }
        }

        let write_deps = |out: &mut String, deps: &BTreeMap<String, DepSpec>| {
            for (name, spec) in deps {
                match spec {
                    DepSpec::Registry { version, sha256: None } => {
                        out.push_str(&format!("{name} = {}\n", toml_quote(version)));
                    }
                    DepSpec::Registry { version, sha256: Some(pin) } => {
                        out.push_str(&format!(
                            "{name} = {{ version = {}, sha256 = {} }}\n",
                            toml_quote(version),
                            toml_quote(pin)
                        ));
                    }
                    DepSpec::Path { path } => {
                        out.push_str(&format!("{name} = {{ path = {} }}\n", toml_quote(path)));
                    }
                    DepSpec::Url { url, sha256: None } => {
                        out.push_str(&format!("{name} = {{ url = {} }}\n", toml_quote(url)));
                    }
                    DepSpec::Url { url, sha256: Some(pin) } => {
                        out.push_str(&format!(
                            "{name} = {{ url = {}, sha256 = {} }}\n",
                            toml_quote(url),
                            toml_quote(pin)
                        ));
                    }
                    DepSpec::Git { git, rev, tag, branch } => {
                        let mut parts = vec![format!("git = {}", toml_quote(git))];
                        if let Some(r) = rev {
                            parts.push(format!("rev = {}", toml_quote(r)));
                        }
                        if let Some(t) = tag {
                            parts.push(format!("tag = {}", toml_quote(t)));
                        }
                        if let Some(b) = branch {
                            parts.push(format!("branch = {}", toml_quote(b)));
                        }
                        out.push_str(&format!("{name} = {{ {} }}\n", parts.join(", ")));
                    }
                }
            }
        };

        out.push_str("\n[dependencies]\n");
        write_deps(&mut out, &self.dependencies);
        if !self.dev_dependencies.is_empty() {
            out.push_str("\n[dev-dependencies]\n");
            write_deps(&mut out, &self.dev_dependencies);
        }
        if !self.features.is_empty() {
            out.push_str("\n[features]\n");
            for (feat, items) in &self.features {
                let s: Vec<String> = items.iter().map(|v| toml_quote(v)).collect();
                out.push_str(&format!("{feat} = [{}]\n", s.join(", ")));
            }
        }
        if !self.workspace_members.is_empty() {
            out.push_str("\n[workspace]\n");
            let s: Vec<String> = self.workspace_members.iter().map(|v| toml_quote(v)).collect();
            out.push_str(&format!("members = [{}]\n", s.join(", ")));
        }
        if !self.native.link_libs.is_empty()
            || !self.native.lib_dirs.is_empty()
            || !self.native.c_sources.is_empty()
        {
            out.push_str("\n[native]\n");
            if !self.native.link_libs.is_empty() {
                let s: Vec<String> = self.native.link_libs.iter().map(|v| toml_quote(v)).collect();
                out.push_str(&format!("link_libs = [{}]\n", s.join(", ")));
            }
            if !self.native.lib_dirs.is_empty() {
                let s: Vec<String> = self.native.lib_dirs.iter().map(|v| toml_quote(v)).collect();
                out.push_str(&format!("lib_dirs = [{}]\n", s.join(", ")));
            }
            if !self.native.c_sources.is_empty() {
                let s: Vec<String> = self.native.c_sources.iter().map(|v| toml_quote(v)).collect();
                out.push_str(&format!("c_sources = [{}]\n", s.join(", ")));
            }
        }
        out
    }

    pub fn parse(text: &str) -> Result<Manifest, String> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut m = Manifest {
            version: "0.1.0".to_string(),
            ..Manifest::default()
        };
        let mut section = String::new();
        for (lineno, line) in logical_toml_lines(text)? {
            if line.starts_with('[') && line.ends_with(']') {
                section = line[1..line.len() - 1].trim().to_string();
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                return Err(format!("line {lineno}: expected key = value"));
            };
            let key = k.trim();
            let val = v.trim();
            match section.as_str() {
                "package" | "" => match key {
                    "name" => m.name = unquote_toml(val)?,
                    "version" => m.version = unquote_toml(val)?,
                    "description" => m.description = unquote_toml(val)?,
                    "license" => m.license = unquote_toml(val)?,
                    "entry" => m.entry = Some(unquote_toml(val)?),
                    "build" => m.build = Some(unquote_toml(val)?),
                    "repository" => m.repository = unquote_toml(val)?,
                    "keywords" => m.keywords = parse_toml_string_array(val)?,
                    "files" => m.files = parse_toml_string_array(val)?,
                    _ => {}
                },
                "registry" => {
                    if key == "url" {
                        let u = unquote_toml(val)?;
                        if !u.is_empty() {
                            crate::http::validate_https_url(&u)?;
                            m.registry_url = Some(u);
                        }
                    }
                }
                "dependencies" | "deps" => {
                    let spec = parse_dep_spec(val)
                        .map_err(|e| format!("dependency '{key}': {e}"))?;
                    m.dependencies.insert(key.to_string(), spec);
                }
                "dev-dependencies" | "dev_dependencies" => {
                    let spec = parse_dep_spec(val)
                        .map_err(|e| format!("dev-dependency '{key}': {e}"))?;
                    m.dev_dependencies.insert(key.to_string(), spec);
                }
                "features" => {
                    let feats = parse_toml_string_array(val)?;
                    m.features.insert(key.to_string(), feats);
                }
                "workspace" => {
                    if key == "members" {
                        m.workspace_members = parse_toml_string_array(val)?;
                    }
                }
                "native" => match key {
                    "link_libs" => m.native.link_libs = parse_toml_string_array(val)?,
                    "lib_dirs" => m.native.lib_dirs = parse_toml_string_array(val)?,
                    "c_sources" => m.native.c_sources = parse_toml_string_array(val)?,
                    _ => {}
                },
                _ => {}
            }
        }
        if m.name.is_empty() {
            m.name = "app".to_string();
        }
        Ok(m)
    }
}

impl Lockfile {
    pub fn load(dir: &Path) -> Result<Lockfile, String> {
        let p = dir.join(LOCKFILE_NAME);
        let text = match fs::read_to_string(&p) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Lockfile::default()),
            Err(e) => return Err(format!("cannot read {}: {e}", p.display())),
        };
        Self::parse(&text)
    }

    pub fn save(&self, dir: &Path) -> Result<(), String> {
        let p = dir.join(LOCKFILE_NAME);
        fs::write(&p, self.to_toml()).map_err(|e| format!("cannot write {}: {e}", p.display()))
    }

    pub fn to_toml(&self) -> String {
        let mut out = String::from("# Auto-generated by Lumen package manager. Do not edit by hand.\n");
        for pkg in self.packages.values() {
            out.push_str("\n[[package]]\n");
            out.push_str(&format!("name = {}\n", toml_quote(&pkg.name)));
            out.push_str(&format!("version = {}\n", toml_quote(&pkg.version)));
            out.push_str(&format!("source = {}\n", toml_quote(&pkg.source)));
            out.push_str(&format!("entry = {}\n", toml_quote(&pkg.entry)));
            let files: Vec<String> = pkg
                .files
                .iter()
                .map(|(rel, hash)| toml_quote(&format!("{rel}={hash}")))
                .collect();
            out.push_str(&format!("files = [{}]\n", files.join(", ")));
            if !pkg.tree_sha256.is_empty() {
                out.push_str(&format!("tree_sha256 = {}\n", toml_quote(&pkg.tree_sha256)));
            }
            let deps: Vec<String> = pkg.deps.iter().map(|d| toml_quote(d)).collect();
            out.push_str(&format!("deps = [{}]\n", deps.join(", ")));
        }
        out
    }

    pub fn parse(text: &str) -> Result<Lockfile, String> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut lock = Lockfile::default();
        let mut cur: Option<LockPackage> = None;
        for (_lineno, line) in logical_toml_lines(text)? {
            if line == "[[package]]" {
                if let Some(pkg) = cur.take() {
                    if !pkg.name.is_empty() {
                        lock.packages.insert(pkg.name.clone(), pkg);
                    }
                }
                cur = Some(LockPackage::default());
                continue;
            }
            if let (Some(pkg), Some((k, v))) = (cur.as_mut(), line.split_once('=')) {
                let key = k.trim();
                let val = v.trim();
                match key {
                    "name" => pkg.name = unquote_toml(val)?,
                    "version" => pkg.version = unquote_toml(val)?,
                    "source" => pkg.source = unquote_toml(val)?,
                    "entry" => pkg.entry = unquote_toml(val)?,
                    "tree_sha256" => pkg.tree_sha256 = unquote_toml(val)?,
                    "files" => {
                        for item in parse_toml_string_array(val)? {
                            if let Some((rel, hash)) = item.split_once('=') {
                                pkg.files.push((rel.to_string(), hash.to_string()));
                            }
                        }
                    }
                    "deps" => pkg.deps = parse_toml_string_array(val)?,
                    _ => {}
                }
            }
        }
        if let Some(pkg) = cur.take() {
            if !pkg.name.is_empty() {
                lock.packages.insert(pkg.name.clone(), pkg);
            }
        }
        Ok(lock)
    }
}

fn collect_lm_files(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|x| x.path())).collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_lm_files(root, &path, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some("lm") {
            if let Ok(rel) = path.strip_prefix(root) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
}

fn strip_toml_comment(raw: &str) -> &str {
    let mut in_str = false;
    let mut esc = false;
    for (i, ch) in raw.char_indices() {
        if esc {
            esc = false;
            continue;
        }
        if in_str {
            if ch == '\\' {
                esc = true;
            } else if ch == '"' {
                in_str = false;
            }
        } else if ch == '"' {
            in_str = true;
        } else if ch == '#' {
            return &raw[..i];
        }
    }
    raw
}

fn toml_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn unquote_toml(v: &str) -> Result<String, String> {
    let v = v.trim();
    if let Some(inner) = v.strip_prefix("\"\"\"").and_then(|s| s.strip_suffix("\"\"\"")) {
        let trimmed = inner.strip_prefix('\n').unwrap_or(inner);
        return Ok(trimmed.to_string());
    }
    if let Some(inner) = v.strip_prefix("'''").and_then(|s| s.strip_suffix("'''")) {
        let trimmed = inner.strip_prefix('\n').unwrap_or(inner);
        return Ok(trimmed.to_string());
    }
    if let Some(inner) = v.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('\\') => out.push('\\'),
                    Some('"') => out.push('"'),
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(c);
            }
        }
        Ok(out)
    } else if let Some(inner) = v.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        Ok(inner.to_string())
    } else {
        Ok(v.to_string())
    }
}

fn split_top_level(s: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut in_str = false;
    let mut esc = false;
    let mut depth = 0usize;
    for (i, ch) in s.char_indices() {
        if esc {
            esc = false;
            continue;
        }
        if in_str {
            if ch == '\\' {
                esc = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '[' | '{' => depth += 1,
            ']' | '}' => depth = depth.saturating_sub(1),
            c if c == sep && depth == 0 => {
                out.push(s[start..i].trim().to_string());
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        out.push(tail.to_string());
    }
    out
}

fn logical_toml_lines(text: &str) -> Result<Vec<(usize, String)>, String> {
    let mut out = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0usize;
    while i < lines.len() {
        let raw_line = lines[i];
        let stripped = strip_toml_comment(raw_line).trim();
        if stripped.is_empty() {
            i += 1;
            continue;
        }
        let start_lineno = i + 1;
        let mut buf = stripped.to_string();
        if let Some(pos) = buf.find("\"\"\"") {
            let after_open = &buf[pos + 3..];
            if !after_open.contains("\"\"\"") {
                let mut acc = raw_line.to_string();
                let mut closed = false;
                while i + 1 < lines.len() {
                    i += 1;
                    acc.push('\n');
                    acc.push_str(lines[i]);
                    if lines[i].contains("\"\"\"") {
                        closed = true;
                        break;
                    }
                }
                if !closed {
                    return Err(format!("line {start_lineno}: unterminated multiline string"));
                }
                out.push((start_lineno, acc.trim().to_string()));
                i += 1;
                continue;
            }
        }
        let bracket_balance = |s: &str| -> i32 {
            let mut bal = 0i32;
            let mut in_s = false;
            let mut esc = false;
            for ch in s.chars() {
                if esc {
                    esc = false;
                    continue;
                }
                if in_s {
                    if ch == '\\' {
                        esc = true;
                    } else if ch == '"' {
                        in_s = false;
                    }
                    continue;
                }
                match ch {
                    '"' => in_s = true,
                    '[' | '{' => bal += 1,
                    ']' | '}' => bal -= 1,
                    _ => {}
                }
            }
            bal
        };
        while bracket_balance(&buf) > 0 && i + 1 < lines.len() {
            i += 1;
            let next_clean = strip_toml_comment(lines[i]).trim();
            if !next_clean.is_empty() {
                buf.push(' ');
                buf.push_str(next_clean);
            }
        }
        out.push((start_lineno, buf));
        i += 1;
    }
    Ok(out)
}

fn parse_toml_string_array(v: &str) -> Result<Vec<String>, String> {
    let inner = v
        .trim()
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .ok_or_else(|| format!("expected array [...], found '{v}'"))?;
    let mut out = Vec::new();
    for item in split_top_level(inner, ',') {
        if !item.is_empty() {
            out.push(unquote_toml(&item)?);
        }
    }
    Ok(out)
}

fn parse_dep_spec(val: &str) -> Result<DepSpec, String> {
    let val = val.trim();
    if val.starts_with('{') && val.ends_with('}') {
        let inner = &val[1..val.len() - 1];
        let mut version: Option<String> = None;
        let mut path: Option<String> = None;
        let mut url: Option<String> = None;
        let mut git: Option<String> = None;
        let mut rev: Option<String> = None;
        let mut tag: Option<String> = None;
        let mut branch: Option<String> = None;
        let mut pin: Option<String> = None;
        for part in split_top_level(inner, ',') {
            let Some((k, v)) = part.split_once('=') else {
                return Err(format!("expected key = value inside inline table '{part}'"));
            };
            let k = k.trim();
            let s = unquote_toml(v.trim())?;
            match k {
                "version" => version = Some(s),
                "path" => path = Some(s),
                "url" => {
                    crate::http::validate_https_url(&s)?;
                    url = Some(s);
                }
                "git" => {
                    crate::http::validate_https_url(&s)?;
                    git = Some(s);
                }
                "rev" => rev = Some(s),
                "tag" => tag = Some(s),
                "branch" => branch = Some(s),
                "sha256" => {
                    let parsed = sha256::parse_expected(&s)?;
                    pin = Some(sha256::to_hex(&parsed));
                }
                other => return Err(format!("unknown dependency key '{other}'")),
            }
        }
        if let Some(p) = path {
            if p.trim().is_empty() {
                return Err("empty dependency path".into());
            }
            return Ok(DepSpec::Path { path: p });
        }
        if let Some(g) = git {
            return Ok(DepSpec::Git {
                git: g,
                rev,
                tag,
                branch,
            });
        }
        if let Some(u) = url {
            return Ok(DepSpec::Url { url: u, sha256: pin });
        }
        return Ok(DepSpec::Registry {
            version: version.unwrap_or_else(|| "*".to_string()),
            sha256: pin,
        });
    }
    let s = unquote_toml(val)?;
    if s.starts_with("https://") {
        crate::http::validate_https_url(&s)?;
        Ok(DepSpec::Url {
            url: s,
            sha256: None,
        })
    } else {
        Ok(DepSpec::Registry {
            version: if s.is_empty() { "*".to_string() } else { s },
            sha256: None,
        })
    }
}

// ---- Registry index.json (zero-dep parser) ----

#[derive(Debug, Clone)]
enum JsonVal {
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(Vec<(String, JsonVal)>),
    Other,
}

impl RegistryIndex {
    pub fn parse(text: &str) -> Result<RegistryIndex, String> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut p = JsonParser {
            bytes: text.as_bytes(),
            pos: 0,
        };
        let root = p.parse_val()?;
        let arr = match root {
            JsonVal::Arr(xs) => xs,
            JsonVal::Obj(entries) => entries
                .into_iter()
                .find(|(k, _)| k == "packages")
                .and_then(|(_, v)| match v {
                    JsonVal::Arr(xs) => Some(xs),
                    _ => None,
                })
                .ok_or_else(|| "index.json missing 'packages' array".to_string())?,
            _ => return Err("index.json root must be an object or array".into()),
        };

        let mut packages = Vec::new();
        for item in arr {
            let JsonVal::Obj(fields) = item else {
                continue;
            };
            let get_str = |key: &str| -> String {
                fields
                    .iter()
                    .find(|(k, _)| k == key)
                    .and_then(|(_, v)| match v {
                        JsonVal::Str(s) => Some(s.clone()),
                        _ => None,
                    })
                    .unwrap_or_default()
            };
            let get_str_arr = |key: &str| -> Vec<String> {
                fields
                    .iter()
                    .find(|(k, _)| k == key)
                    .and_then(|(_, v)| match v {
                        JsonVal::Arr(xs) => Some(
                            xs.iter()
                                .filter_map(|x| match x {
                                    JsonVal::Str(s) => Some(s.clone()),
                                    _ => None,
                                })
                                .collect(),
                        ),
                        _ => None,
                    })
                    .unwrap_or_default()
            };
            let name = get_str("name");
            if name.is_empty() {
                continue;
            }
            let entry = {
                let e = get_str("entry");
                if e.is_empty() {
                    "src/lib.lm".to_string()
                } else {
                    e
                }
            };
            packages.push(RegistryPackage {
                name,
                version: get_str("version"),
                description: get_str("description"),
                entry,
                files: get_str_arr("files"),
                sha256: get_str("sha256"),
                keywords: get_str_arr("keywords"),
            });
        }
        Ok(RegistryIndex { packages })
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn parse_val(&mut self) -> Result<JsonVal, String> {
        match self.peek() {
            Some(b'"') => self.parse_str().map(JsonVal::Str),
            Some(b'{') => self.parse_obj(),
            Some(b'[') => self.parse_arr(),
            Some(_) => {
                while self.pos < self.bytes.len()
                    && !matches!(self.bytes[self.pos], b',' | b'}' | b']')
                    && !self.bytes[self.pos].is_ascii_whitespace()
                {
                    self.pos += 1;
                }
                Ok(JsonVal::Other)
            }
            None => Err("unexpected EOF in JSON".into()),
        }
    }

    fn parse_str(&mut self) -> Result<String, String> {
        self.skip_ws();
        if self.bytes.get(self.pos) != Some(&b'"') {
            return Err("expected '\"'".into());
        }
        self.pos += 1;
        let mut raw = Vec::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            if b == b'"' {
                return String::from_utf8(raw).map_err(|_| "invalid UTF-8 in JSON string".into());
            }
            if b == b'\\' && self.pos < self.bytes.len() {
                let esc = self.bytes[self.pos];
                self.pos += 1;
                match esc {
                    b'"' => raw.push(b'"'),
                    b'\\' => raw.push(b'\\'),
                    b'/' => raw.push(b'/'),
                    b'n' => raw.push(b'\n'),
                    b'r' => raw.push(b'\r'),
                    b't' => raw.push(b'\t'),
                    other => raw.push(other),
                }
            } else {
                raw.push(b);
            }
        }
        Err("unterminated JSON string".into())
    }

    fn parse_arr(&mut self) -> Result<JsonVal, String> {
        self.pos += 1; // '['
        let mut out = Vec::new();
        loop {
            if self.peek() == Some(b']') {
                self.pos += 1;
                return Ok(JsonVal::Arr(out));
            }
            out.push(self.parse_val()?);
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonVal::Arr(out));
                }
                other => return Err(format!("expected ',' or ']', found {other:?}")),
            }
        }
    }

    fn parse_obj(&mut self) -> Result<JsonVal, String> {
        self.pos += 1; // '{'
        let mut out = Vec::new();
        loop {
            if self.peek() == Some(b'}') {
                self.pos += 1;
                return Ok(JsonVal::Obj(out));
            }
            let k = self.parse_str()?;
            if self.peek() != Some(b':') {
                return Err("expected ':' after object key".into());
            }
            self.pos += 1;
            let v = self.parse_val()?;
            out.push((k, v));
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonVal::Obj(out));
                }
                other => return Err(format!("expected ',' or '}}', found {other:?}")),
            }
        }
    }
}

// ---- SemVer matching ----

fn parse_ver(s: &str) -> Option<(u64, u64, u64)> {
    let core = s.trim().trim_start_matches('v').split('-').next()?;
    let parts: Vec<&str> = core.split('.').collect();
    let maj = parts.first()?.parse::<u64>().ok()?;
    let min = parts.get(1).and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
    let pat = parts.get(2).and_then(|x| x.parse::<u64>().ok()).unwrap_or(0);
    Some((maj, min, pat))
}

pub fn semver_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let pa = parse_ver(a).unwrap_or((0, 0, 0));
    let pb = parse_ver(b).unwrap_or((0, 0, 0));
    pa.cmp(&pb)
}

fn match_single_clause(ver: (u64, u64, u64), clause: &str) -> bool {
    let r = clause.trim();
    if r.is_empty() || r == "*" || r.eq_ignore_ascii_case("latest") || r == "x" {
        return true;
    }
    let (vmaj, vmin, vpat) = ver;
    if let Some(rest) = r.strip_prefix('^') {
        let Some((rmaj, rmin, rpat)) = parse_ver(rest) else {
            return false;
        };
        if rmaj > 0 {
            vmaj == rmaj && (vmin, vpat) >= (rmin, rpat)
        } else if rmin > 0 {
            vmaj == 0 && vmin == rmin && vpat >= rpat
        } else {
            vmaj == 0 && vmin == 0 && vpat == rpat
        }
    } else if let Some(rest) = r.strip_prefix('~') {
        let Some((rmaj, rmin, rpat)) = parse_ver(rest) else {
            return false;
        };
        vmaj == rmaj && vmin == rmin && vpat >= rpat
    } else if let Some(rest) = r.strip_prefix(">=") {
        parse_ver(rest).is_some_and(|rv| ver >= rv)
    } else if let Some(rest) = r.strip_prefix("<=") {
        parse_ver(rest).is_some_and(|rv| ver <= rv)
    } else if let Some(rest) = r.strip_prefix('>') {
        parse_ver(rest).is_some_and(|rv| ver > rv)
    } else if let Some(rest) = r.strip_prefix('<') {
        parse_ver(rest).is_some_and(|rv| ver < rv)
    } else if let Some(rest) = r.strip_prefix('=') {
        parse_ver(rest) == Some(ver)
    } else if r.contains(".*") || r.contains(".x") || r.contains(".X") {
        let parts: Vec<&str> = r.split('.').collect();
        if let Some(Ok(maj)) = parts.first().map(|s| s.parse::<u64>()) {
            if vmaj != maj {
                return false;
            }
            if let Some(min_s) = parts.get(1) {
                if !matches!(*min_s, "*" | "x" | "X") {
                    if let Ok(min) = min_s.parse::<u64>() {
                        return vmin == min;
                    }
                    return false;
                }
            }
            true
        } else {
            false
        }
    } else {
        parse_ver(r) == Some(ver)
    }
}

pub fn semver_matches(version: &str, req: &str) -> bool {
    let r = req.trim();
    if r.is_empty() || r == "*" || r.eq_ignore_ascii_case("latest") {
        return true;
    }
    let Some(ver) = parse_ver(version) else {
        return false;
    };
    r.split(',').all(|c| match_single_clause(ver, c))
}

/// Deterministic multi-constraint version resolver: given `(package, req)`
/// requirements and available candidate versions per package, picks the highest
/// SemVer matching ALL constraints for each package, or explains the conflict.
pub fn resolve_versions(
    reqs: &[(String, String)],
    available: &BTreeMap<String, Vec<String>>,
) -> Result<BTreeMap<String, String>, String> {
    let mut grouped: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (pkg, req) in reqs {
        grouped.entry(pkg.as_str()).or_default().push(req.as_str());
    }
    let mut resolved = BTreeMap::new();
    for (pkg, constraints) in grouped {
        let candidates = available
            .get(pkg)
            .ok_or_else(|| format!("package '{pkg}' not found in registry index"))?;
        let mut valid: Vec<String> = candidates
            .iter()
            .filter(|v| constraints.iter().all(|c| semver_matches(v, c)))
            .cloned()
            .collect();
        valid.sort_by(|a, b| semver_cmp(a, b));
        match valid.pop() {
            Some(best) => {
                resolved.insert(pkg.to_string(), best);
            }
            None => {
                return Err(format!(
                    "version conflict for '{pkg}': requirements [{}] have no mutually compatible version among [{}]",
                    constraints.join(", "),
                    candidates.join(", ")
                ));
            }
        }
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_toml_roundtrip() {
        let src = r#"
[package]
name = "demo"
version = "0.1.0"
description = "Demo library"
license = "MIT"
entry = "src/lib.lm"
keywords = ["http", "web"]
files = ["src/lib.lm", "src/helper.lm"]

[registry]
url = "https://raw.githubusercontent.com/JamesKnight0001/Lumen-packages/main"

[dependencies]
strutil = "^0.1.0"
localpkg = { path = "../localpkg" }
pinned = { url = "https://example.com/a.lm", sha256 = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855" }
"#;
        let m = Manifest::parse(src).unwrap();
        assert_eq!(m.name, "demo");
        assert_eq!(m.keywords, vec!["http", "web"]);
        assert_eq!(m.files, vec!["src/lib.lm", "src/helper.lm"]);
        assert_eq!(
            m.dependencies.get("localpkg"),
            Some(&DepSpec::Path {
                path: "../localpkg".into()
            })
        );
        let serialized = m.to_toml();
        let reparsed = Manifest::parse(&serialized).unwrap();
        assert_eq!(m, reparsed);
    }

    #[test]
    fn lockfile_roundtrip() {
        let mut lock = Lockfile::default();
        let files = vec![("src/lib.lm".into(), "abc123".into())];
        let tree_sha256 = compute_tree_sha256(&files);
        lock.packages.insert(
            "strutil".into(),
            LockPackage {
                name: "strutil".into(),
                version: "0.1.0".into(),
                source: "registry".into(),
                entry: "src/lib.lm".into(),
                files,
                tree_sha256,
                deps: vec!["core".into()],
            },
        );
        let txt = lock.to_toml();
        let back = Lockfile::parse(&txt).unwrap();
        assert_eq!(lock, back);
    }

    #[test]
    fn registry_index_parse_and_semver() {
        let json = r#"{
  "packages": [
    {
      "name": "url",
      "version": "0.1.2",
      "description": "URL parser",
      "entry": "src/lib.lm",
      "files": ["src/lib.lm"],
      "sha256": "deadbeef",
      "keywords": ["net", "web"]
    }
  ]
}"#;
        let idx = RegistryIndex::parse(json).unwrap();
        assert_eq!(idx.packages.len(), 1);
        assert_eq!(idx.packages[0].name, "url");
        assert!(semver_matches("0.1.2", "^0.1.0"));
        assert!(!semver_matches("0.2.0", "^0.1.0"));
        assert!(semver_matches("1.4.0", "^1.2.0"));
        assert!(semver_matches("0.1.5", "~0.1.2"));
        assert!(semver_matches("0.2.0", ">=0.1.0"));
    }

    #[test]
    fn registry_precedence() {
        let mut m = Manifest::default();
        if std::env::var("LUMEN_REGISTRY").is_err() {
            assert_eq!(m.resolve_registry().unwrap(), DEF_REGISTRY);
            m.registry_url = Some("https://example.com/reg/".into());
            assert_eq!(m.resolve_registry().unwrap(), "https://example.com/reg");
        }
    }

    #[test]
    fn manifest_v2_multiline_workspace_features_and_semver_solver() {
        let src = r#"
[package]
name = "ws_app"
version = "0.2.0"
description = """
Multiline description line 1
Line 2
"""
build = "build.lm"
files = [
  "src/main.lm",
  "src/util.lm"
]

[workspace]
members = ["crates/core", "crates/cli"]

[dependencies]
http = { git = "https://github.com/JamesKnight0001/lumen-http", tag = "v1.0.0" }

[dev-dependencies]
mock = ">=0.1.0, <0.3.0"

[features]
default = ["json"]
json = []
"#;
        let m = Manifest::parse(src).unwrap();
        assert_eq!(m.build.as_deref(), Some("build.lm"));
        assert!(m.description.contains("Line 2"));
        assert_eq!(m.files, vec!["src/main.lm", "src/util.lm"]);
        assert_eq!(m.workspace_members, vec!["crates/core", "crates/cli"]);
        assert!(matches!(m.dependencies.get("http"), Some(DepSpec::Git { tag: Some(t), .. }) if t == "v1.0.0"));
        assert!(m.dev_dependencies.contains_key("mock"));
        assert_eq!(m.features.get("default"), Some(&vec!["json".to_string()]));
        let reparsed = Manifest::parse(&m.to_toml()).unwrap();
        assert_eq!(reparsed.workspace_members, m.workspace_members);
        assert_eq!(reparsed.features, m.features);
        assert_eq!(reparsed.dependencies, m.dependencies);

        assert!(semver_matches("1.5.2", ">=1.2.0, <2.0.0"));
        assert!(!semver_matches("2.0.0", ">=1.2.0, <2.0.0"));
        assert!(semver_matches("1.4.9", "1.*"));
        assert!(!semver_matches("2.0.0", "1.*"));

        let mut avail = BTreeMap::new();
        avail.insert("foo".into(), vec!["1.0.0".into(), "1.3.0".into(), "2.0.0".into()]);
        let ok = resolve_versions(&[("foo".into(), ">=1.0.0".into()), ("foo".into(), "<2.0.0".into())], &avail).unwrap();
        assert_eq!(ok.get("foo").map(String::as_str), Some("1.3.0"));
        let err = resolve_versions(&[("foo".into(), "^1.0.0".into()), ("foo".into(), "^2.0.0".into())], &avail).unwrap_err();
        assert!(err.contains("version conflict for 'foo'"));
    }
}
