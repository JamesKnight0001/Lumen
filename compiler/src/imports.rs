//! Resolves `import` statements with true scoped module namespaces, contextual
//! `pub` visibility, `lumen.toml` path-dependency & multi-file package resolution,
//! and backward-compatible support for legacy single-file scripts.
//!
//! Each imported `.lm` module gets an internal symbol prefix (`__lm_m<id>__`)
//! so independent modules/packages can both define `pub fn parse`, `fn helper`,
//! structs, constants, and statics without colliding in one global namespace.
//! `export fn` items keep their exact C ABI symbol names unmangled.

use crate::ast::{Expr, FStrPart, ImportDef, Item, Program, Stmt, Type};
use crate::file_lookup::Files;
use crate::parser::UnknownType;
use crate::hosted_target::HostedTarget;
use crate::manifest::{DepSpec, Manifest};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
struct ModuleInfo {
    prefix: String,
    defined: HashSet<String>,
    public_names: HashSet<String>,
    reexports: HashMap<String, String>,
    exported_c: HashSet<String>,
    /// C functions that the module declares.
    externs: HashSet<String>,
    has_explicit_pub: bool,
}

impl ModuleInfo {
    fn mangled(&self, name: &str) -> String {
        if self.exported_c.contains(name) {
            name.to_string()
        } else {
            format!("{}{}", self.prefix, name)
        }
    }

    fn resolve_symbol(&self, name: &str) -> Option<String> {
        if self.defined.contains(name) || self.externs.contains(name) {
            Some(self.mangled(name))
        } else {
            self.reexports.get(name).cloned()
        }
    }

    /// Whether another file may name it: `pub` says so for what Lumen defines.
    fn is_visible(&self, name: &str) -> bool {
        self.public_names.contains(name) || !self.defined.contains(name) && self.externs.contains(name)
    }
}

#[derive(Debug, Clone, Default)]
struct FileBindings {
    /// `import mod [as alias]` -> canonical key of imported module
    aliases: HashMap<String, String>,
    /// `from mod import sym` -> resolved mangled symbol name
    explicit_bare: HashMap<String, String>,
    /// Legacy bare imports from modules with no explicit `pub`: `sym` -> mangled symbol
    legacy_bare: HashMap<String, String>,
    /// Own module's defined top-level names -> mangled symbol (empty for entry file)
    self_map: HashMap<String, String>,
    /// Names this file defines at top level.
    own: HashSet<String>,
    /// Variables of its top level.
    variables: HashSet<String>,
    /// `import math as m`: `m` -> `math`, for modules built into the runtime.
    builtin_aliases: HashMap<String, String>,
    /// `from math import sqrt as root`: `root` -> (`math`, `sqrt`).
    builtin_names: HashMap<String, (String, String)>,
}

impl FileBindings {
    /// Bind what `imp` takes from a module built into the runtime.
    fn import_builtin(&mut self, imp: &ImportDef, own: &HashSet<String>) -> Result<(), crate::CompileError> {
        let module = &imp.module;
        if let Some(alias) = &imp.alias {
            self.builtin_aliases.insert(alias.clone(), module.clone());
        }
        if imp.wildcard {
            // A builtin of the language keeps its name, as `round` does.
            for name in crate::builtins::function_names(module) {
                if !own.contains(name) && !crate::builtin_names::is_builtin_fn(name) {
                    let function = (module.clone(), name.to_string());
                    self.builtin_names.entry(name.to_string()).or_insert(function);
                }
            }
        }
        for name in &imp.names {
            if module != "async" && crate::builtins::lookup(module, name).is_none() {
                return Err(crate::CompileError::Import(crate::builtins::unknown_module_fn(module, name)));
            }
            let alias = imp.name_aliases.iter().find(|(from, _)| from == name);
            let local = alias.map_or(name, |(_, to)| to);
            if !own.contains(local) {
                self.builtin_names.insert(local.clone(), (module.clone(), name.clone()));
            }
        }
        Ok(())
    }
}

struct Resolver<'a> {
    root: &'a Path,
    project: Option<(PathBuf, Manifest)>,
    is_builtin: &'a dyn Fn(&str) -> bool,
    next_id: usize,
    visited: HashSet<String>,
    modules: HashMap<String, ModuleInfo>,
    /// C functions that the modules declare, with their internal names. The
    /// first module to declare one counts.
    externs: HashMap<String, String>,
    emitted: Vec<Item>,
    target: Option<HostedTarget>,
    files: Files,
    /// The canonical path of the program, empty if it is no file.
    entry: PathBuf,
}

/// Give an import error its source line, unless it has one already or `line`
/// is 0.
fn at_line(e: crate::CompileError, line: usize) -> crate::CompileError {
    match e {
        crate::CompileError::Import(m) if line != 0 && !m.contains("(line ") => {
            crate::CompileError::Import(format!("{m} (line {line})"))
        }
        e => e,
    }
}

/// The error for using a private name of module `shown` (keyed `key`). A
/// stdlib module cannot be edited, so it lists the public API instead of
/// suggesting `pub`.
fn private_message(key: &str, shown: &str, sym: &str, verb: &str) -> String {
    let stdlib = key
        .strip_prefix(crate::stdlib_lm::VIRTUAL_DIR)
        .and_then(|rest| rest.strip_prefix('/'))
        .and_then(|rest| rest.strip_suffix(".lm"));
    if let Some(name) = stdlib {
        let api: Vec<String> = crate::stdlib_lm::exports(name)
            .into_iter()
            .map(|e| e.name)
            .collect();
        return format!(
            "'{sym}' is internal to the stdlib module '{name}'; its functions are {}",
            api.join(", ")
        );
    }
    format!("'{sym}' is private in module '{shown}'; mark it with `pub` to {verb} it")
}

fn canonical_dir(files: &Files, path: &Path, label: &str) -> Result<PathBuf, crate::CompileError> {
    files.canonicalize(path).map_err(|e| {
        crate::CompileError::Import(format!(
            "cannot canonicalize {label} '{}': {e}",
            path.display()
        ))
    })
}

fn relative_root(
    files: &Files,
    base_dir: &Path,
    root: &Path,
    project: Option<&(PathBuf, Manifest)>,
) -> Result<PathBuf, crate::CompileError> {
    let root_canon = canonical_dir(files, root, "import root")?;
    if base_dir.starts_with(&root_canon) {
        return Ok(root_canon);
    }

    if let Some((proj_dir, manifest)) = project {
        if let Ok(proj_canon) = files.canonicalize(proj_dir) {
            if base_dir.starts_with(&proj_canon) {
                return Ok(proj_canon);
            }
        }
        for spec in manifest.dependencies.values() {
            if let DepSpec::Path { path } = spec {
                let dep_dir = proj_dir.join(path);
                if let Ok(dep_canon) = files.canonicalize(&dep_dir) {
                    if base_dir.starts_with(&dep_canon) {
                        return Ok(dep_canon);
                    }
                }
            }
        }
    }

    // Installed packages may live in LUMEN_VENV or lumen_modules/. Keep relative
    // imports bounded inside that installed package directory.
    for search in search_roots(project.map(|(d, _)| d.as_path())) {
        let Ok(search) = files.canonicalize(&search) else {
            continue;
        };
        let Ok(rest) = base_dir.strip_prefix(&search) else {
            continue;
        };
        let mut components = rest.components();
        if let Some(std::path::Component::Normal(package)) = components.next() {
            return Ok(search.join(package));
        }
    }
    // A path dependency of a path dependency.
    if let Some((dir, _)) = package_of(base_dir, project) {
        return canonical_dir(files, &dir, "package directory");
    }
    Ok(base_dir.to_path_buf())
}

/// The package that has the folder `dir`, unless that is the project itself.
fn package_of(dir: &Path, project: Option<&(PathBuf, Manifest)>) -> Option<(PathBuf, Manifest)> {
    let own = Manifest::find_upwards(dir)?;
    let same = |project: &Path| std::fs::canonicalize(project).is_ok_and(|p| p == own.0);
    (!project.is_some_and(|(project, _)| same(project))).then_some(own)
}

// Package search roots, highest precedence first: active venv, project-local
// lumen_modules/, then cwd lumen_modules/.
fn search_roots(project_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(v) = std::env::var("LUMEN_VENV") {
        if !v.is_empty() {
            roots.push(Path::new(&v).join("lumen_modules"));
        }
    }
    if let Some(dir) = project_dir {
        roots.push(dir.join("lumen_modules"));
    }
    roots.push(PathBuf::from("lumen_modules"));
    roots
}

fn resolve_pkg_entry(files: &Files, pkg_dir: &Path, pkg_name: &str) -> Option<PathBuf> {
    if let Ok(Some(m)) = Manifest::load(pkg_dir) {
        let p = m.entry_path(pkg_dir);
        if files.is_file(&p) {
            return Some(p);
        }
    }
    for rel in [
        "src/lib.lm".to_string(),
        "lib.lm".to_string(),
        format!("{pkg_name}.lm"),
        "src/main.lm".to_string(),
    ] {
        let p = pkg_dir.join(rel);
        if files.is_file(&p) {
            return Some(p);
        }
    }
    None
}

fn resolve_pkg_submod(files: &Files, pkg_dir: &Path, rest: &[&str]) -> Option<PathBuf> {
    let mut from_src = pkg_dir.join("src");
    for s in rest {
        from_src.push(s);
    }
    from_src.set_extension("lm");
    if files.is_file(&from_src) {
        return Some(from_src);
    }

    let mut direct = pkg_dir.to_path_buf();
    for s in rest {
        direct.push(s);
    }
    direct.set_extension("lm");
    if files.is_file(&direct) {
        return Some(direct);
    }
    None
}

/// The file that has the import: its folder and its canonical path.
#[derive(Clone, Copy)]
struct Importer<'a> {
    dir: &'a Path,
    file: &'a Path,
}

fn mod_path(
    files: &Files,
    importer: Importer<'_>,
    root: &Path,
    project: Option<&(PathBuf, Manifest)>,
    module: &str,
    level: u8,
    target: Option<HostedTarget>,
) -> Result<(PathBuf, String), crate::CompileError> {
    let Importer { dir: base_dir, file: own } = importer;
    let segs: Vec<&str> = module.split('.').filter(|s| !s.is_empty()).collect();
    let access = segs.last().copied().unwrap_or(module).to_string();

    // A stdlib module written in Lumen sees the other stdlib modules, and not a
    // file of the program that has the name of one.
    if level == 0 && own.starts_with(crate::stdlib_lm::VIRTUAL_DIR) {
        return Ok((Path::new(crate::stdlib_lm::VIRTUAL_DIR).join(format!("{module}.lm")), access));
    }

    // The common desktop ui import resolves to the backend selected for the
    // native output target.
    if level == 0 && module == "ui" {
        if let Some(platform) = target.map(|t| if t.is_linux() { "linux" } else { "windows" }) {
            for start in [base_dir, root] {
                let path = start.join(platform).join("ui.lm");
                if files.is_file(&path) {
                    return Ok((path, access));
                }
            }
        }
    }

    // Relative import (`.mod`, `..mod`): anchor to the importing file's dir.
    if level > 0 {
        let mut dir = canonical_dir(files, base_dir, "importing directory")?;
        let boundary = relative_root(files, &dir, root, project)?;
        for _ in 1..level {
            if !dir.pop() || !dir.starts_with(&boundary) {
                return Err(crate::CompileError::Import(format!(
                    "relative import '{module}' escapes allowed root '{}'",
                    boundary.display()
                )));
            }
        }
        for s in &segs {
            dir.push(s);
        }
        dir.set_extension("lm");
        return Ok((dir, access));
    }

    let candidate = |start: &Path| -> PathBuf {
        let mut p = start.to_path_buf();
        for s in &segs {
            p.push(s);
        }
        p.set_extension("lm");
        p
    };

    // `import json` in a file json.lm means the standard module.
    let is_own = |p: &Path| files.canonicalize(p).is_ok_and(|p| p == own);

    // 1. Sibling file in importing directory
    let sib = candidate(base_dir);
    if files.is_file(&sib) && !is_own(&sib) {
        return Ok((sib, access));
    }

    // 2. Entry root directory
    let from_root = candidate(root);
    if files.is_file(&from_root) && !is_own(&from_root) {
        return Ok((from_root, access));
    }

    // 3. Owning lumen.toml project files + [dependencies] path deps
    if let Some((proj_dir, manifest)) = project {
        // Self-import from tests/ or examples/ inside the same package (`import mypkg`)
        if !segs.is_empty() && segs[0] == manifest.name {
            if segs.len() == 1 {
                let entry = manifest.entry_path(proj_dir);
                if files.is_file(&entry) {
                    return Ok((entry, access));
                }
            } else if let Some(sub) = resolve_pkg_submod(files, proj_dir, &segs[1..]) {
                return Ok((sub, access));
            }
        }
        // `src/<segs>.lm` inside the project
        let from_src = candidate(&proj_dir.join("src"));
        if files.is_file(&from_src) && !is_own(&from_src) {
            return Ok((from_src, access));
        }
        // Path dependencies declared in `lumen.toml`
        if let Some(pkg) = segs.first() {
            if let Some(DepSpec::Path { path }) = manifest.dependencies.get(*pkg) {
                let dep_dir = proj_dir.join(path);
                if segs.len() == 1 {
                    if let Some(p) = resolve_pkg_entry(files, &dep_dir, pkg) {
                        return Ok((p, access));
                    }
                } else if let Some(p) = resolve_pkg_submod(files, &dep_dir, &segs[1..]) {
                    return Ok((p, access));
                }
            }
        }
    }

    // Path dependencies of the package that has the import.
    if let (Some((dir, manifest)), Some(pkg)) = (package_of(base_dir, project), segs.first()) {
        if let Some(DepSpec::Path { path }) = manifest.dependencies.get(*pkg) {
            let dep_dir = dir.join(path);
            let found = match &segs[1..] {
                [] => resolve_pkg_entry(files, &dep_dir, pkg),
                rest => resolve_pkg_submod(files, &dep_dir, rest),
            };
            if let Some(p) = found {
                return Ok((p, access));
            }
        }
    }

    // 4. Installed packages in LUMEN_VENV / lumen_modules/
    for r in search_roots(project.map(|(d, _)| d.as_path())) {
        if let Some(pkg) = segs.first() {
            let pkg_dir = r.join(pkg);
            if pkg_dir.is_dir() {
                if segs.len() == 1 {
                    if let Some(p) = resolve_pkg_entry(files, &pkg_dir, pkg) {
                        return Ok((p, access));
                    }
                } else if let Some(p) = resolve_pkg_submod(files, &pkg_dir, &segs[1..]) {
                    return Ok((p, access));
                }
            }
        }
        let flat = candidate(&r);
        if files.is_file(&flat) {
            return Ok((flat, access));
        }
    }

    if is_own(&sib) && !crate::builtins::is_module(module) && crate::stdlib_lm::source(module).is_none() {
        return Err(crate::CompileError::Import(format!(
            "this file is the module '{module}'; it can use its own names without an import"
        )));
    }
    // Not the file itself, for a standard module.
    let missing = if is_own(&sib) { Path::new(crate::stdlib_lm::VIRTUAL_DIR).join(format!("{module}.lm")) } else { sib };
    Ok((missing, access))
}

fn analyze_module(id: usize, prog: &[Item]) -> ModuleInfo {
    let prefix = format!("__lm_m{id}__");
    let mut defined = HashSet::new();
    let mut explicitly_pub = HashSet::new();
    let mut exported_c = HashSet::new();
    let mut externs = HashSet::new();
    let mut has_explicit_pub = false;

    for it in prog {
        match it {
            Item::Fn(f) => {
                defined.insert(f.name.clone());
                if f.exported {
                    exported_c.insert(f.name.clone());
                    explicitly_pub.insert(f.name.clone());
                    has_explicit_pub = true;
                } else if f.is_pub {
                    explicitly_pub.insert(f.name.clone());
                    has_explicit_pub = true;
                }
            }
            Item::Struct(s) => {
                if !s.fields.is_empty() || !defined.contains(&s.name) {
                    defined.insert(s.name.clone());
                }
                if s.is_pub {
                    explicitly_pub.insert(s.name.clone());
                    has_explicit_pub = true;
                }
                if s.methods.iter().any(|m| m.is_pub) {
                    explicitly_pub.insert(s.name.clone());
                    has_explicit_pub = true;
                }
            }
            Item::Enum(e) => {
                defined.insert(e.name.clone());
                if e.is_pub {
                    explicitly_pub.insert(e.name.clone());
                    has_explicit_pub = true;
                }
            }
            Item::TypeAlias { name, is_pub, .. } => {
                defined.insert(name.clone());
                if *is_pub {
                    explicitly_pub.insert(name.clone());
                    has_explicit_pub = true;
                }
            }
            Item::Const { name, is_pub, .. } | Item::Static { name, is_pub, .. } => {
                defined.insert(name.clone());
                if *is_pub {
                    explicitly_pub.insert(name.clone());
                    has_explicit_pub = true;
                }
            }
            Item::Trait(t) => {
                defined.insert(t.name.clone());
                if t.is_pub {
                    explicitly_pub.insert(t.name.clone());
                    has_explicit_pub = true;
                }
            }
            Item::ExternBlock(b) => externs.extend(b.fns.iter().map(|f| f.name.clone())),
            Item::Import(_) | Item::Stmt(_) => {}
        }
    }

    let mut public_names = if has_explicit_pub {
        explicitly_pub
    } else {
        defined.clone()
    };
    for item in prog {
        if let Item::Static { name, attrs, .. } = item {
            if crate::scope::is_module_variable(attrs) {
                public_names.remove(name);
            }
        }
    }

    ModuleInfo {
        prefix,
        defined,
        public_names,
        reexports: HashMap::new(),
        exported_c,
        externs,
        has_explicit_pub,
    }
}

pub fn resolve_program(
    entry_program: &mut Program,
    base_dir: &Path,
    is_builtin: &dyn Fn(&str) -> bool,
) -> Result<(), crate::CompileError> {
    resolve_program_for_target(entry_program, base_dir, is_builtin, HostedTarget::host(), &[])
}

pub fn resolve_program_for_target(
    entry_program: &mut Program,
    base_dir: &Path,
    is_builtin: &dyn Fn(&str) -> bool,
    target: Option<HostedTarget>,
    unknown_types: &[UnknownType],
) -> Result<(), crate::CompileError> {
    let project = Manifest::find_upwards(base_dir);
    let mut resolver = Resolver {
        root: base_dir,
        project,
        is_builtin,
        next_id: 1,
        visited: HashSet::new(),
        modules: HashMap::new(),
        externs: HashMap::new(),
        emitted: Vec::new(),
        target,
        files: Files::default(),
        entry: PathBuf::from(crate::srcmap::entry_path()),
    };

    let entry_bindings = resolver.collect_for_file(entry_program, base_dir, None)?;
    resolver.check_types(&entry_bindings, unknown_types)?;
    resolver.rewrite_slice(&entry_bindings, entry_program)?;

    if !resolver.emitted.is_empty() {
        let mut combined = resolver.emitted;
        combined.append(entry_program);
        *entry_program = combined;
    }
    Ok(())
}

impl<'a> Resolver<'a> {
    fn collect_for_file(
        &mut self,
        prog: &[Item],
        base_dir: &Path,
        own_key: Option<&str>,
    ) -> Result<FileBindings, crate::CompileError> {
        let mut line = 0;
        self.collect_imports(prog, base_dir, own_key, &mut line)
            .map_err(|e| at_line(e, line))
    }

    /// `line` follows the import being processed, for errors about it.
    fn collect_imports(
        &mut self,
        prog: &[Item],
        base_dir: &Path,
        own_key: Option<&str>,
        line: &mut usize,
    ) -> Result<FileBindings, crate::CompileError> {
        let own = own_key.map_or_else(|| self.entry.clone(), PathBuf::from);
        let importer = Importer { dir: base_dir, file: &own };
        let mut bindings = FileBindings::default();
        if let Some(k) = own_key {
            if let Some(info) = self.modules.get(k) {
                for sym in info.defined.iter().chain(&info.externs) {
                    bindings.self_map.insert(sym.clone(), info.mangled(sym));
                }
            }
        }

        let mut own_defs = HashSet::new();
        for it in prog {
            match it {
                Item::Fn(f) => {
                    own_defs.insert(f.name.clone());
                }
                Item::Struct(s) => {
                    own_defs.insert(s.name.clone());
                }
                Item::Enum(e) => {
                    own_defs.insert(e.name.clone());
                }
                Item::TypeAlias { name, .. } => {
                    own_defs.insert(name.clone());
                }
                Item::Const { name, .. } | Item::Static { name, .. } => {
                    own_defs.insert(name.clone());
                }
                Item::Trait(t) => {
                    own_defs.insert(t.name.clone());
                }
                Item::ExternBlock(b) => own_defs.extend(b.fns.iter().map(|f| f.name.clone())),
                Item::Stmt(s) => crate::types::binders_stmts(std::slice::from_ref(s), &mut bindings.variables),
                _ => {}
            }
        }

        for item in prog {
            let Item::Import(imp) = item else { continue };
            *line = imp.line;
            let module = &imp.module;
            if imp.level == 0
                && (self.is_builtin)(module)
                && !matches!(
                    mod_path(&self.files, importer, self.root, self.project.as_ref(), module, 0, self.target),
                    Ok((ref p, _)) if self.files.is_file(p)
                )
            {
                bindings.import_builtin(imp, &own_defs)?;
                continue;
            }

            // `from . import helper` -> sibling modules `.helper`
            if imp.level > 0 && module.is_empty() {
                for name in &imp.names {
                    let synthetic = vec![Item::Import(ImportDef {
                        module: name.clone(),
                        alias: Some(name.clone()),
                        names: Vec::new(),
                        name_aliases: Vec::new(),
                        wildcard: false,
                        level: imp.level,
                        is_pub: imp.is_pub,
                        line: imp.line,
                    })];
                    let sub_b = self.collect_for_file(&synthetic, base_dir, own_key)?;
                    bindings.aliases.extend(sub_b.aliases);
                    bindings.legacy_bare.extend(sub_b.legacy_bare);
                }
                continue;
            }

            // `from pkg import sub` when `pkg.lm` does not exist -> package dir submodules `pkg/sub.lm`
            if !module.is_empty() && !imp.names.is_empty() {
                let (parent_path, _) = mod_path(
                    &self.files,
                    importer,
                    self.root,
                    self.project.as_ref(),
                    module,
                    imp.level,
                    self.target,
                )?;
                let embedded_parent = imp.level == 0 && crate::stdlib_lm::source(module).is_some();
                if !self.files.is_file(&parent_path) && !embedded_parent {
                    for name in &imp.names {
                        let submodule = format!("{module}.{name}");
                        let synthetic = vec![Item::Import(ImportDef {
                            module: submodule,
                            alias: Some(name.clone()),
                            names: Vec::new(),
                            name_aliases: Vec::new(),
                            wildcard: false,
                            level: imp.level,
                            is_pub: imp.is_pub,
                            line: imp.line,
                        })];
                        let sub_b = self.collect_for_file(&synthetic, base_dir, own_key)?;
                        bindings.aliases.extend(sub_b.aliases);
                        bindings.legacy_bare.extend(sub_b.legacy_bare);
                    }
                    continue;
                }
            }

            let (path, access) = mod_path(
                &self.files,
                importer,
                self.root,
                self.project.as_ref(),
                module,
                imp.level,
                self.target,
            )?;
            let module_name = access.clone();
            let access_name = imp.alias.clone().unwrap_or(access);

            // A stdlib module written in Lumen, when no file of that name is
            // on the search path (LIB-01).
            let embedded = if imp.level == 0 && !self.files.is_file(&path) {
                crate::stdlib_lm::source(module)
            } else {
                None
            };
            let canonical_path = if embedded.is_some() {
                PathBuf::from(format!("{}/{module}.lm", crate::stdlib_lm::VIRTUAL_DIR))
            } else {
                self.files.canonicalize(&path).map_err(|e| {
                    let shown = path.display().to_string();
                    let shown = shown.trim_start_matches(r"\\?\");
                    crate::CompileError::Import(if e.kind() == std::io::ErrorKind::NotFound && imp.level == 0 {
                        match crate::other_languages::module(module) {
                            Some(own) => format!("module '{module}' not found; Lumen has `{own}` for this"),
                            None => format!(
                                "module '{module}' not found: there is no {shown}, and lumen.toml has no such \
                                 dependency (`lumen add {module}` adds a package)"
                            ),
                        }
                    } else {
                        format!("cannot read module '{module}' ({shown}): {e}")
                    })
                })?
            };
            if imp.level > 0 {
                let canonical_base = canonical_dir(&self.files, base_dir, "importing directory")?;
                let boundary = relative_root(&self.files, &canonical_base, self.root, self.project.as_ref())?;
                if !canonical_path.starts_with(&boundary) {
                    return Err(crate::CompileError::Import(format!(
                        "relative import '{module}' escapes allowed root '{}'",
                        boundary.display()
                    )));
                }
            }

            let key = canonical_path.to_string_lossy().to_string();
            if self.visited.insert(key.clone()) {
                let src = match embedded {
                    Some(text) => text.to_string(),
                    None => crate::file_lookup::read_source(&canonical_path).map_err(|e| {
                        crate::CompileError::Import(format!(
                            "cannot read module '{}' ({}): {}",
                            module,
                            canonical_path.display().to_string().trim_start_matches(r"\\?\"),
                            e
                        ))
                    })?,
                };
                let file_id = crate::srcmap::register(&canonical_path.to_string_lossy());
                let parsed = crate::parse::parse(&src, crate::srcmap::line_base(file_id), false)?;
                let mut sub = parsed.program;
                let dir = canonical_path.parent().unwrap_or(Path::new("."));
                crate::embed::embed_files(&mut sub, dir).map_err(crate::CompileError::Import)?;
                let options = crate::shadow::Options {
                    entry: false,
                    hosted: self.target.is_some(),
                };
                if self.target.is_some() && module != crate::prelude::MODULE {
                    crate::prelude::add_import(&mut sub, &HashSet::new());
                }
                crate::shadow::separate_names(&mut sub, &options);
                if self.target.is_some() {
                    crate::scope::module_variables(&mut sub)?;
                }
                let id = self.next_id;
                self.next_id += 1;
                crate::srcmap::set_module_name(id, &module_name);
                let info = analyze_module(id, &sub);
                for name in &info.externs {
                    self.externs.entry(name.clone()).or_insert_with(|| info.mangled(name));
                }
                self.modules.insert(key.clone(), info);

                // An embedded module has no directory of its own; its imports
                // resolve like the importer's (stdlib modules import only
                // native and other stdlib modules).
                let sub_dir = if embedded.is_some() {
                    base_dir.to_path_buf()
                } else {
                    canonical_path.parent().unwrap_or(base_dir).to_path_buf()
                };
                let sub_bindings = self.collect_for_file(&sub, &sub_dir, Some(&key))?;

                let mut sub_items = sub;
                sub_items.retain(|it| !matches!(it, Item::Import(_) | Item::Stmt(_)));
                self.check_types(&sub_bindings, &parsed.unknown_types)?;
                self.rewrite_slice(&sub_bindings, &mut sub_items)?;
                self.emitted.extend(sub_items);
            }

            // Record alias & selective / legacy bindings for THIS importing file
            if let Some(target) = self.modules.get(&key).cloned() {
                bindings.aliases.insert(access_name.clone(), key.clone());
                if imp.wildcard {
                    for sym in &target.public_names {
                        if !own_defs.contains(sym) {
                            if let Some(mangled) = target.resolve_symbol(sym) {
                                bindings.explicit_bare.insert(sym.clone(), mangled.clone());
                                if imp.is_pub {
                                    if let Some(k) = own_key {
                                        if let Some(own) = self.modules.get_mut(k) {
                                            own.reexports.insert(sym.clone(), mangled);
                                            own.public_names.insert(sym.clone());
                                            own.has_explicit_pub = true;
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else if !imp.names.is_empty() {
                    for sym in &imp.names {
                        if let Some(mangled) = target.resolve_symbol(sym) {
                            if !target.is_visible(sym) {
                                return Err(crate::CompileError::Import(private_message(
                                    &key, module, sym, "import",
                                )));
                            }
                            let bind_name = imp
                                .name_aliases
                                .iter()
                                .find(|(orig, _)| orig == sym)
                                .map(|(_, alias)| alias.clone())
                                .unwrap_or_else(|| sym.clone());
                            bindings
                                .explicit_bare
                                .insert(bind_name.clone(), mangled.clone());
                            if imp.is_pub {
                                if let Some(k) = own_key {
                                    if let Some(own) = self.modules.get_mut(k) {
                                        own.reexports.insert(bind_name.clone(), mangled);
                                        own.public_names.insert(bind_name);
                                        own.has_explicit_pub = true;
                                    }
                                }
                            }
                        }
                    }
                } else {
                    if imp.is_pub {
                        if let Some(k) = own_key {
                            if let Some(own) = self.modules.get_mut(k) {
                                for pub_sym in &target.public_names {
                                    if let Some(mangled) = target.resolve_symbol(pub_sym) {
                                        own.reexports.insert(pub_sym.clone(), mangled);
                                        own.public_names.insert(pub_sym.clone());
                                    }
                                }
                                own.has_explicit_pub = true;
                            }
                        }
                    }
                    if imp.alias.is_none() && !target.has_explicit_pub {
                        // Legacy unlabeled bare import compatibility (modules without explicit `pub`)
                        for pub_sym in &target.public_names {
                            // A plain `import` replaces no builtin function.
                            if !own_defs.contains(pub_sym)
                                && !crate::builtin_names::is_builtin_fn(pub_sym)
                                && !bindings.explicit_bare.contains_key(pub_sym)
                            {
                                if let Some(mangled) = target.resolve_symbol(pub_sym) {
                                    bindings.legacy_bare.insert(pub_sym.clone(), mangled);
                                }
                            }
                        }
                    }
                }
            }
        }

        bindings.own = own_defs;
        Ok(bindings)
    }

    /// The first of the types that no import of the file has is an error.
    fn check_types(&self, bindings: &FileBindings, unknown: &[UnknownType]) -> Result<(), crate::CompileError> {
        for ty in unknown {
            let Some((alias, name)) = ty.name.split_once('.') else {
                match self.resolve_bare(bindings, &ty.name) {
                    Some(_) => continue,
                    None => return Err(crate::CompileError::Parse(ty.error(&ty.hint))),
                }
            };
            let module = bindings.aliases.get(alias).and_then(|key| self.modules.get(key));
            let hint = match module {
                Some(m) if m.public_names.contains(name) => continue,
                Some(m) if m.resolve_symbol(name).is_some() => {
                    format!("; module '{alias}' has a private '{name}': write `pub` before it there")
                }
                // A name that the module itself imports.
                Some(_) if self.resolve_bare(bindings, name).is_some() => continue,
                Some(m) => crate::interp::closest_name(name, m.public_names.iter().map(String::as_str))
                    .map_or(String::new(), |c| format!("; did you mean '{alias}.{c}'?")),
                None => String::new(),
            };
            return Err(crate::CompileError::Parse(ty.error(&hint)));
        }
        Ok(())
    }

    fn resolve_bare(&self, bindings: &FileBindings, name: &str) -> Option<String> {
        if let Some((alias, sym)) = name.split_once('.') {
            if let Ok(Some(m)) = self.resolve_qualified(bindings, alias, sym) {
                return Some(m);
            }
        }
        if let Some(m) = bindings.self_map.get(name) {
            return Some(m.clone());
        }
        if let Some(m) = bindings.explicit_bare.get(name) {
            return Some(m.clone());
        }
        bindings.legacy_bare.get(name).cloned()
    }

    /// Every file of a program sees the C functions that a module declares,
    /// unless the name has another meaning there.
    fn resolve_extern(&self, bindings: &FileBindings, name: &str) -> Option<String> {
        let is_known = bindings.own.contains(name)
            || bindings.variables.contains(name)
            || crate::builtin_names::is_builtin_fn(name);
        self.externs.get(name).filter(|_| !is_known).cloned()
    }

    fn resolve_qualified(
        &self,
        bindings: &FileBindings,
        alias: &str,
        sym: &str,
    ) -> Result<Option<String>, crate::CompileError> {
        let Some(target_key) = bindings.aliases.get(alias) else {
            return Ok(None);
        };
        let Some(target) = self.modules.get(target_key) else {
            return Ok(None);
        };
        if let Some(mangled) = target.resolve_symbol(sym) {
            if !target.is_visible(sym) {
                return Err(crate::CompileError::Import(private_message(
                    target_key, alias, sym, "access",
                )));
            }
            Ok(Some(mangled))
        } else {
            // Undefined symbol or legacy sub-reexport: keep legacy bare name
            Ok(Some(self.externs.get(sym).cloned().unwrap_or_else(|| sym.to_string())))
        }
    }

    /// Report `alias.sym(...)` when neither that module nor the bare name that
    /// `resolve_qualified` falls back to can supply the function.
    /// The end of an error about the module `alias`, if it is a file of the
    /// program that has the name of a standard module.
    fn hides_standard_module(&self, bindings: &FileBindings, alias: &str) -> String {
        let file = bindings.aliases.get(alias).map(PathBuf::from).unwrap_or_default();
        let name = file.file_stem().and_then(|n| n.to_str()).unwrap_or_default();
        if file.starts_with(crate::stdlib_lm::VIRTUAL_DIR)
            || !(crate::builtins::is_module(name) || crate::stdlib_lm::source(name).is_some())
        {
            return String::new();
        }
        format!(
            "; this '{name}' is the file {}, which hides the standard module: rename the file to use both",
            crate::srcmap::display_path(&file.to_string_lossy())
        )
    }

    fn check_defined(
        &self,
        bindings: &FileBindings,
        alias: &str,
        sym: &str,
    ) -> Result<(), crate::CompileError> {
        let Some(target) = bindings
            .aliases
            .get(alias)
            .and_then(|key| self.modules.get(key))
        else {
            return Ok(());
        };
        if target.resolve_symbol(sym).is_some()
            || bindings.own.contains(sym)
            || bindings.explicit_bare.contains_key(sym)
            || crate::builtin_names::is_builtin_fn(sym)
            || self.externs.contains_key(sym)
        {
            return Ok(());
        }
        let known = target.public_names.iter().map(String::as_str);
        // The file of a program can have the name of a standard module.
        let is_standard = bindings.aliases.get(alias).is_some_and(|k| k.starts_with(crate::stdlib_lm::VIRTUAL_DIR));
        let module = if is_standard { alias } else { "" };
        let hint = crate::builtins::function_hint(module, sym, known);
        Err(crate::CompileError::Import(format!(
            "module '{alias}' has no function '{sym}'{hint}{}",
            self.hides_standard_module(bindings, alias)
        )))
    }

    fn rewrite_type(&self, bindings: &FileBindings, ty: &mut Type) {
        match ty {
            Type::Named(n) => {
                if let Some(m) = self.resolve_bare(bindings, n) {
                    *n = m;
                }
            }
            Type::Generic(n, args) => {
                if let Some(m) = self.resolve_bare(bindings, n) {
                    *n = m;
                }
                for a in args {
                    self.rewrite_type(bindings, a);
                }
            }
            Type::Ptr(inner)
            | Type::Array(inner, _)
            | Type::Slice(inner)
            | Type::Optional(inner) => {
                self.rewrite_type(bindings, inner);
            }
            Type::Tuple(elems) => {
                for el in elems {
                    self.rewrite_type(bindings, el);
                }
            }
            Type::FnPtr { params, ret, .. } => {
                for p in params {
                    self.rewrite_type(bindings, p);
                }
                self.rewrite_type(bindings, ret);
            }
            Type::Dynamic | Type::Nil | Type::Unknown => {}
        }
    }

    fn rewrite_slice(
        &self,
        bindings: &FileBindings,
        items: &mut [Item],
    ) -> Result<(), crate::CompileError> {
        let mut line = 0;
        for it in items.iter_mut() {
            match it {
                Item::Fn(f) => {
                    if let Some(m) = bindings.self_map.get(&f.name) {
                        f.name = m.clone();
                    }
                    for tp in f.type_params.iter_mut() {
                        for b in tp.bounds.iter_mut() {
                            if let Some(m) = self.resolve_bare(bindings, b) {
                                *b = m;
                            }
                        }
                    }
                    let mut scopes: Vec<HashSet<String>> = vec![HashSet::new()];
                    for p in f.params.iter_mut() {
                        self.rewrite_type(bindings, &mut p.ty);
                        if let Some(def) = &mut p.default {
                            self.rewrite_expr(bindings, &mut scopes, def)?;
                        }
                        scopes[0].insert(p.name.clone());
                    }
                    self.rewrite_type(bindings, &mut f.ret);
                    self.rewrite_block(bindings, &mut scopes, &mut f.body)?;
                }
                Item::Struct(s) => {
                    if let Some(m) = self.resolve_bare(bindings, &s.name) {
                        s.name = m;
                    }
                    if let Some(tn) = &mut s.trait_name {
                        if let Some(m) = self.resolve_bare(bindings, tn) {
                            *tn = m;
                        }
                    }
                    for tp in s.type_params.iter_mut() {
                        for b in tp.bounds.iter_mut() {
                            if let Some(m) = self.resolve_bare(bindings, b) {
                                *b = m;
                            }
                        }
                    }
                    for ta in s.target_type_args.iter_mut() {
                        self.rewrite_type(bindings, ta);
                    }
                    for field in s.fields.iter_mut() {
                        self.rewrite_type(bindings, &mut field.ty);
                        if let Some(default) = &mut field.default {
                            self.rewrite_expr(bindings, &mut vec![HashSet::new()], default)?;
                        }
                    }
                    for m in s.methods.iter_mut() {
                        let mut scopes: Vec<HashSet<String>> = vec![HashSet::new()];
                        for p in m.params.iter_mut() {
                            self.rewrite_type(bindings, &mut p.ty);
                            if let Some(def) = &mut p.default {
                                self.rewrite_expr(bindings, &mut scopes, def)?;
                            }
                            scopes[0].insert(p.name.clone());
                        }
                        self.rewrite_type(bindings, &mut m.ret);
                        self.rewrite_block(bindings, &mut scopes, &mut m.body)?;
                    }
                }
                Item::Const {
                    name, ty, value, ..
                }
                | Item::Static {
                    name, ty, value, ..
                } => {
                    if let Some(m) = bindings.self_map.get(name) {
                        *name = m.clone();
                    }
                    self.rewrite_type(bindings, ty);
                    let mut scopes = Vec::new();
                    self.rewrite_expr(bindings, &mut scopes, value)?;
                }
                Item::Stmt(s) => {
                    if let Stmt::SrcLine(n) = s {
                        line = *n as usize;
                    }
                    let mut scopes = Vec::new();
                    self.rewrite_stmt(bindings, &mut scopes, s)
                        .map_err(|e| at_line(e, line))?;
                }
                Item::Enum(e) => {
                    if let Some(m) = bindings.self_map.get(&e.name) {
                        e.name = m.clone();
                    }
                    for tp in e.type_params.iter_mut() {
                        for b in tp.bounds.iter_mut() {
                            if let Some(m) = self.resolve_bare(bindings, b) {
                                *b = m;
                            }
                        }
                    }
                    for v in e.variants.iter_mut() {
                        for field in v.fields.iter_mut() {
                            self.rewrite_type(bindings, &mut field.ty);
                        }
                    }
                }
                Item::TypeAlias {
                    name,
                    type_params,
                    ty,
                    ..
                } => {
                    if let Some(m) = bindings.self_map.get(name) {
                        *name = m.clone();
                    }
                    for tp in type_params.iter_mut() {
                        for b in tp.bounds.iter_mut() {
                            if let Some(m) = self.resolve_bare(bindings, b) {
                                *b = m;
                            }
                        }
                    }
                    self.rewrite_type(bindings, ty);
                }
                Item::Trait(t) => {
                    if let Some(m) = bindings.self_map.get(&t.name) {
                        t.name = m.clone();
                    }
                    for tp in t.type_params.iter_mut() {
                        for b in tp.bounds.iter_mut() {
                            if let Some(m) = self.resolve_bare(bindings, b) {
                                *b = m;
                            }
                        }
                    }
                    for m in t.methods.iter_mut() {
                        let mut scopes: Vec<HashSet<String>> = vec![HashSet::new()];
                        for p in m.params.iter_mut() {
                            self.rewrite_type(bindings, &mut p.ty);
                            if let Some(def) = &mut p.default {
                                self.rewrite_expr(bindings, &mut scopes, def)?;
                            }
                            scopes[0].insert(p.name.clone());
                        }
                        self.rewrite_type(bindings, &mut m.ret);
                        if let Some(body) = &mut m.default_body {
                            self.rewrite_block(bindings, &mut scopes, body)?;
                        }
                    }
                }
                Item::ExternBlock(b) => {
                    for f in &mut b.fns {
                        if let Some(m) = bindings.self_map.get(&f.local) {
                            f.local = m.clone();
                        }
                        f.params.iter_mut().for_each(|p| self.rewrite_type(bindings, &mut p.ty));
                        self.rewrite_type(bindings, &mut f.ret);
                    }
                }
                Item::Import(_) => {}
            }
        }
        Ok(())
    }

    fn is_shadowed(scopes: &[HashSet<String>], name: &str) -> bool {
        scopes.iter().any(|s| s.contains(name))
    }

    fn rewrite_block(
        &self,
        bindings: &FileBindings,
        scopes: &mut Vec<HashSet<String>>,
        body: &mut [Stmt],
    ) -> Result<(), crate::CompileError> {
        scopes.push(HashSet::new());
        let mut line = 0;
        for s in body.iter_mut() {
            if let Stmt::SrcLine(n) = s {
                line = *n as usize;
            }
            self.rewrite_stmt(bindings, scopes, s)
                .map_err(|e| at_line(e, line))?;
        }
        scopes.pop();
        Ok(())
    }

    fn rewrite_stmt(
        &self,
        bindings: &FileBindings,
        scopes: &mut Vec<HashSet<String>>,
        s: &mut Stmt,
    ) -> Result<(), crate::CompileError> {
        match s {
            Stmt::Let {
                name, ty, value, ..
            } => {
                self.rewrite_type(bindings, ty);
                self.rewrite_expr(bindings, scopes, value)?;
                if let Some(top) = scopes.last_mut() {
                    top.insert(name.clone());
                }
            }
            Stmt::Assign { target, value } => {
                self.rewrite_expr(bindings, scopes, target)?;
                self.rewrite_expr(bindings, scopes, value)?;
            }
            Stmt::DerefAssign { ptr, value } => {
                self.rewrite_expr(bindings, scopes, ptr)?;
                self.rewrite_expr(bindings, scopes, value)?;
            }
            Stmt::ExprStmt(e) | Stmt::Return(Some(e)) | Stmt::Raise(e) | Stmt::Yield(Some(e)) => {
                self.rewrite_expr(bindings, scopes, e)?;
            }
            Stmt::Return(None)
            | Stmt::Yield(None)
            | Stmt::Break
            | Stmt::Continue
            | Stmt::SrcLine(_) => {}
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                self.rewrite_expr(bindings, scopes, cond)?;
                self.rewrite_block(bindings, scopes, then)?;
                for (c, b) in elifs.iter_mut() {
                    self.rewrite_expr(bindings, scopes, c)?;
                    self.rewrite_block(bindings, scopes, b)?;
                }
                if let Some(b) = els {
                    self.rewrite_block(bindings, scopes, b)?;
                }
            }
            Stmt::While { cond, body } => {
                self.rewrite_expr(bindings, scopes, cond)?;
                self.rewrite_block(bindings, scopes, body)?;
            }
            Stmt::For { var, iter, body } => {
                self.rewrite_expr(bindings, scopes, iter)?;
                let mut loop_scope = HashSet::new();
                loop_scope.insert(var.clone());
                scopes.push(loop_scope);
                for st in body.iter_mut() {
                    self.rewrite_stmt(bindings, scopes, st)?;
                }
                scopes.pop();
            }
            Stmt::Try {
                body,
                catch_var,
                catch_body,
            } => {
                self.rewrite_block(bindings, scopes, body)?;
                let mut catch_scope = HashSet::new();
                catch_scope.insert(catch_var.clone());
                scopes.push(catch_scope);
                for st in catch_body.iter_mut() {
                    self.rewrite_stmt(bindings, scopes, st)?;
                }
                scopes.pop();
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                self.rewrite_block(bindings, scopes, body)?
            }
        }
        Ok(())
    }

    fn module_field_lookup(
        &self,
        bindings: &FileBindings,
        scopes: &[HashSet<String>],
        obj: &Expr,
    ) -> Result<Option<String>, crate::CompileError> {
        if let Expr::Field { obj: inner, name } = obj {
            if let Expr::Ident(m) = inner.as_ref() {
                if !Self::is_shadowed(scopes, m) {
                    return self.resolve_qualified(bindings, m, name);
                }
            }
        }
        Ok(None)
    }

    /// Write a name from a builtin module the way the engines know it:
    /// `m.sqrt` and `sqrt` become `math.sqrt`.
    fn rewrite_builtin(bindings: &FileBindings, scopes: &[HashSet<String>], e: &mut Expr) {
        match e {
            Expr::Method { obj, .. } | Expr::Field { obj, .. } => {
                if let Expr::Ident(m) = &mut **obj {
                    if let Some(module) = bindings.builtin_aliases.get(m) {
                        if !Self::is_shadowed(scopes, m) {
                            *m = module.clone();
                        }
                    }
                }
            }
            Expr::Ident(n) if !Self::is_shadowed(scopes, n) => {
                if let Some((module, name)) = bindings.builtin_names.get(n) {
                    *e = Expr::Field {
                        obj: Box::new(Expr::Ident(module.clone())),
                        name: name.clone(),
                    };
                }
            }
            Expr::Call { callee, args } => {
                let Expr::Ident(n) = &**callee else { return };
                if let Some((module, name)) = bindings.builtin_names.get(n) {
                    if !Self::is_shadowed(scopes, n) {
                        *e = Expr::Method {
                            obj: Box::new(Expr::Ident(module.clone())),
                            name: name.clone(),
                            args: std::mem::take(args),
                        };
                    }
                }
            }
            _ => {}
        }
    }

    fn rewrite_expr(
        &self,
        bindings: &FileBindings,
        scopes: &mut Vec<HashSet<String>>,
        e: &mut Expr,
    ) -> Result<(), crate::CompileError> {
        Self::rewrite_builtin(bindings, scopes, e);

        // `alias.sym(args)` -> qualified call into imported module
        if let Expr::Method { obj, name, args } = e {
            if let Expr::Ident(m) = obj.as_ref() {
                if !Self::is_shadowed(scopes, m) {
                    if let Some(target_sym) = self.resolve_qualified(bindings, m, name)? {
                        self.check_defined(bindings, m, name)?;
                        let mut new_args = std::mem::take(args);
                        for a in new_args.iter_mut() {
                            self.rewrite_expr(bindings, scopes, a)?;
                        }
                        *e = Expr::Call {
                            callee: Box::new(Expr::Ident(target_sym)),
                            args: new_args,
                        };
                        return Ok(());
                    }
                }
            }
        }

        match e {
            Expr::NamedCall { callee, args } => {
                if let Some(fname) = self.module_field_lookup(bindings, scopes, callee)? {
                    **callee = Expr::Ident(fname);
                } else {
                    self.rewrite_expr(bindings, scopes, callee)?;
                }
                for (_, a) in args.iter_mut() {
                    self.rewrite_expr(bindings, scopes, a)?;
                }
                return Ok(());
            }
            Expr::Call { callee, args } => {
                if let Some(fname) = self.module_field_lookup(bindings, scopes, callee)? {
                    **callee = Expr::Ident(fname);
                } else {
                    self.rewrite_expr(bindings, scopes, callee)?;
                }
                for a in args.iter_mut() {
                    self.rewrite_expr(bindings, scopes, a)?;
                }
                return Ok(());
            }
            Expr::Field { .. } => {
                if let Some(fname) = self.module_field_lookup(bindings, scopes, e)? {
                    *e = Expr::Ident(fname);
                    return Ok(());
                }
            }
            _ => {}
        }

        match e {
            Expr::Ident(name) => {
                if !Self::is_shadowed(scopes, name) {
                    let found = self.resolve_bare(bindings, name);
                    if let Some(m) = found.or_else(|| self.resolve_extern(bindings, name)) {
                        *name = m;
                    }
                }
            }
            Expr::Unary { expr, .. }
            | Expr::Deref(expr)
            | Expr::AddrOf(expr)
            | Expr::Await(expr) => {
                self.rewrite_expr(bindings, scopes, expr)?;
            }
            Expr::Cast { expr, ty } => {
                self.rewrite_expr(bindings, scopes, expr)?;
                self.rewrite_type(bindings, ty);
            }
            Expr::SizeOf(ty) | Expr::AlignOf(ty) => self.rewrite_type(bindings, ty),
            Expr::OffsetOf { ty, .. } => {
                if let Some(m) = self.resolve_bare(bindings, ty) {
                    *ty = m;
                }
            }
            Expr::InlineAsm { inputs, .. } => {
                for a in inputs.iter_mut() {
                    self.rewrite_expr(bindings, scopes, a)?;
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                self.rewrite_expr(bindings, scopes, lhs)?;
                self.rewrite_expr(bindings, scopes, rhs)?;
            }
            Expr::Method { obj, args, .. } => {
                self.rewrite_expr(bindings, scopes, obj)?;
                for a in args.iter_mut() {
                    self.rewrite_expr(bindings, scopes, a)?;
                }
            }
            Expr::Field { obj, .. } => self.rewrite_expr(bindings, scopes, obj)?,
            Expr::Index { obj, index } => {
                self.rewrite_expr(bindings, scopes, obj)?;
                self.rewrite_expr(bindings, scopes, index)?;
            }
            Expr::Range { lo, hi } => {
                self.rewrite_expr(bindings, scopes, lo)?;
                self.rewrite_expr(bindings, scopes, hi)?;
            }
            Expr::IfElse { cond, then, els } => {
                self.rewrite_expr(bindings, scopes, cond)?;
                self.rewrite_expr(bindings, scopes, then)?;
                self.rewrite_expr(bindings, scopes, els)?;
            }
            Expr::ListComp {
                elem,
                var,
                iter,
                cond,
            } => {
                self.rewrite_expr(bindings, scopes, iter)?;
                let mut lscope = HashSet::new();
                lscope.insert(var.clone());
                scopes.push(lscope);
                self.rewrite_expr(bindings, scopes, elem)?;
                if let Some(c) = cond {
                    self.rewrite_expr(bindings, scopes, c)?;
                }
                scopes.pop();
            }
            Expr::Slice { obj, lo, hi } => {
                self.rewrite_expr(bindings, scopes, obj)?;
                if let Some(l) = lo {
                    self.rewrite_expr(bindings, scopes, l)?;
                }
                if let Some(h) = hi {
                    self.rewrite_expr(bindings, scopes, h)?;
                }
            }
            Expr::List(xs) => {
                for x in xs.iter_mut() {
                    self.rewrite_expr(bindings, scopes, x)?;
                }
            }
            Expr::Map(pairs) => {
                for (k, v) in pairs.iter_mut() {
                    self.rewrite_expr(bindings, scopes, k)?;
                    self.rewrite_expr(bindings, scopes, v)?;
                }
            }
            Expr::Lambda { params, body } => {
                let pscope: HashSet<String> = params.iter().cloned().collect();
                scopes.push(pscope);
                self.rewrite_block(bindings, scopes, body)?;
                scopes.pop();
            }
            Expr::Closure { captures, .. } => {
                for c in captures.iter_mut() {
                    self.rewrite_expr(bindings, scopes, c)?;
                }
            }
            Expr::FStr(parts) => {
                for p in parts.iter_mut() {
                    if let FStrPart::Expr(x) = p {
                        self.rewrite_expr(bindings, scopes, x)?;
                    }
                }
            }
            Expr::Int(_)
            | Expr::Float(_)
            | Expr::Str(_)
            | Expr::ByteStr(_)
            | Expr::Utf16Str(_)
            | Expr::Bool(_)
            | Expr::Nil
            | Expr::Zeroed
            | Expr::SelfExpr
            | Expr::Call { .. }
            | Expr::NamedCall { .. } => {}
            Expr::TypeApp { callee, type_args } => {
                self.rewrite_expr(bindings, scopes, callee)?;
                for ta in type_args.iter_mut() {
                    self.rewrite_type(bindings, ta);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    fn temp_root(label: &str) -> PathBuf {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("lumen-import-{label}-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn relative_import_cannot_escape_project_root() {
        let root = temp_root("escape");
        let result = crate::compile("import ..outside\nfn main():\n    print(1)\n", &root, false);
        let _ = std::fs::remove_dir_all(&root);

        let message = match result {
            Err(crate::CompileError::Import(message)) => message,
            other => panic!("expected relative traversal to fail: {other:?}"),
        };
        assert!(message.contains("escapes allowed root"));
    }

    #[test]
    fn from_package_import_loads_submodule() {
        let root = temp_root("pkgsub");
        std::fs::create_dir_all(root.join("pkg")).unwrap();
        std::fs::write(
            root.join("pkg").join("sub.lm"),
            "fn value():\n    return 9\n",
        )
        .unwrap();

        let result = crate::compile(
            "from pkg import sub\nfn main():\n    print(sub.value())\n",
            &root,
            false,
        );
        let _ = std::fs::remove_dir_all(&root);
        assert!(result.is_ok(), "`from pkg import sub` failed: {result:?}");
    }

    #[test]
    fn from_dot_import_loads_sibling_module() {
        let root = temp_root("fromdot");
        std::fs::write(root.join("helper.lm"), "fn value():\n    return 7\n").unwrap();

        let result = crate::compile(
            "from . import helper\nfn main():\n    print(helper.value())\n",
            &root,
            false,
        );
        let _ = std::fs::remove_dir_all(&root);
        assert!(result.is_ok(), "`from . import helper` failed: {result:?}");
    }

    #[test]
    fn valid_relative_import_stays_inside_root() {
        let root = temp_root("relative");
        let sub = root.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(root.join("common.lm"), "fn common():\n    return 1\n").unwrap();
        std::fs::write(
            sub.join("mod.lm"),
            "import ..common\nfn value():\n    return common()\n",
        )
        .unwrap();

        let result = crate::compile(
            "import sub.mod\nfn main():\n    print(value())\n",
            &root,
            false,
        );
        let _ = std::fs::remove_dir_all(&root);
        assert!(result.is_ok(), "valid relative import failed: {result:?}");
    }

    #[test]
    fn scoped_modules_prevent_collisions_and_enforce_pub() {
        let root = temp_root("scoped");
        std::fs::write(
            root.join("csv.lm"),
            "fn helper(s):\n    return s + \":csv\"\npub fn parse(s):\n    return helper(s)\n",
        )
        .unwrap();
        std::fs::write(
            root.join("url.lm"),
            "fn helper(s):\n    return s + \":url\"\npub fn parse(s):\n    return helper(s)\n",
        )
        .unwrap();

        let prog = crate::compile(
            "import csv\nimport url\nfn main():\n    print(csv.parse(\"a\") + \"|\" + url.parse(\"b\"))\n",
            &root,
            false,
        )
        .unwrap();

        let mut interp = crate::interp::Interp::new();
        interp.run(&prog).unwrap();

        // Accessing private `helper` must error cleanly
        let priv_err = crate::compile(
            "import csv\nfn main():\n    print(csv.helper(\"x\"))\n",
            &root,
            false,
        );
        let _ = std::fs::remove_dir_all(&root);
        assert!(
            matches!(priv_err, Err(crate::CompileError::Import(ref m)) if m.contains("private")),
            "expected privacy error, got {priv_err:?}"
        );
    }

    #[test]
    fn resolves_lumen_toml_path_dependencies_and_submodules() {
        let root = temp_root("toml_deps");
        let dep = root.join("deps").join("mylib");
        std::fs::create_dir_all(dep.join("src")).unwrap();
        std::fs::write(
            dep.join("lumen.toml"),
            "[package]\nname = \"mylib\"\nversion = \"0.1.0\"\nentry = \"src/lib.lm\"\n",
        )
        .unwrap();
        std::fs::write(
            dep.join("src").join("util.lm"),
            "pub fn tag():\n    return 42\n",
        )
        .unwrap();
        std::fs::write(
            dep.join("src").join("lib.lm"),
            "from . import util\npub fn answer():\n    return util.tag()\n",
        )
        .unwrap();

        let app = root.join("app");
        std::fs::create_dir_all(app.join("src")).unwrap();
        std::fs::write(
            app.join("lumen.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.lm\"\n\n[dependencies]\nmylib = { path = \"../deps/mylib\" }\n",
        )
        .unwrap();

        let prog = crate::compile(
            "import mylib\nfn main():\n    return mylib.answer()\n",
            &app.join("src"),
            false,
        )
        .unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert!(prog
            .iter()
            .any(|it| matches!(it, crate::ast::Item::Fn(f) if f.name == "main")));
    }

    #[test]
    fn pub_import_reexports_selective_and_module_symbols() {
        let root = temp_root("pub_reexport");
        std::fs::write(
            root.join("inner.lm"),
            "pub fn alpha():\n    return 11\npub fn beta():\n    return 22\nfn hidden():\n    return 99\n",
        )
        .unwrap();
        std::fs::write(
            root.join("facade.lm"),
            "pub from .inner import alpha\npub import .inner\n",
        )
        .unwrap();

        let prog = crate::compile(
            "from .facade import alpha, beta\nfn main():\n    return alpha() + beta()\n",
            &root,
            false,
        )
        .expect("re-exported symbols should resolve");
        let _ = std::fs::remove_dir_all(&root);
        assert!(prog
            .iter()
            .any(|it| matches!(it, crate::ast::Item::Fn(f) if f.name == "main")));
    }
}

/// The error for a name that nothing defines when the program reaches it.
/// `kind` is `variable` or `function`.
pub fn undefined(kind: &str, name: &str) -> String {
    match source_name(name) {
        "slice" => "slice() works in @nogc and freestanding functions of native programs only; \
            build with `lumen build --backend llvm`"
            .into(),
        name => format!("undefined {kind}: {name}"),
    }
}

/// The name the source gives a function or a type: `name` without its internal
/// module prefix and without the types of an instance of a generic one.
/// `lumen_source_name` in the C runtime does the same.
pub fn source_name(name: &str) -> &str {
    let name = match name.strip_prefix("__lm_m") {
        Some(after) => after
            .trim_start_matches(|c: char| c.is_ascii_digit())
            .strip_prefix("__")
            .unwrap_or(name),
        None => name,
    };
    generic_name(name)
}

/// The name without the types of an instance: `Pair` for `Pair[int, str]`.
pub(crate) fn generic_name(name: &str) -> &str {
    name.split_once(INSTANCE).map_or(name, |(generic, _)| generic)
}

/// Stands between a generic name and the types of an instance, with the number
/// of types: `Pair[int, str]` is `Pair__lm_g2__int__str`.
pub(crate) const INSTANCE: &str = "__lm_g";

pub(crate) fn instance_name(generic: &str, types: &[String]) -> String {
    format!("{generic}{INSTANCE}{}__{}", types.len(), types.join("__"))
}

/// The number of types and the text after them, if `text` starts with the mark
/// of an instance.
fn instance_mark(text: &str) -> Option<(usize, &str)> {
    let after = text.strip_prefix(INSTANCE)?;
    let digits = after.bytes().take_while(u8::is_ascii_digit).count();
    Some((after[..digits].parse().ok()?, after[digits..].strip_prefix("__")?))
}

/// Writes `count` types of an instance as the source has them, and returns
/// what follows them.
fn write_types<'a>(mut rest: &'a str, count: usize, out: &mut String) -> &'a str {
    out.push('[');
    for i in 0..count {
        if i > 0 {
            out.push_str(", ");
            rest = rest.strip_prefix("__").unwrap_or(rest);
        }
        let word = rest.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count();
        let end = rest[1.min(word)..word].find("__").map_or(word, |at| at + 1);
        out.push_str(&rest[..end]);
        rest = &rest[end..];
        if let Some((inner, after)) = instance_mark(rest) {
            rest = write_types(after, inner, out);
        }
    }
    out.push(']');
    rest
}

/// `msg` with every internal module prefix (`__lm_m<id>__`) removed, so a
/// diagnostic names `bad` rather than `__lm_m2__bad`, and with instances of
/// generic names as the source has them: `Pair[int, str]`.
pub fn demangle_message(msg: &str) -> String {
    let msg = without_module_prefixes(msg);
    let mut out = String::with_capacity(msg.len());
    let mut rest = &msg[..];
    while let Some(at) = rest.find(INSTANCE) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        match instance_mark(rest) {
            Some((count, after)) => rest = write_types(after, count, &mut out),
            None => {
                out.push_str(INSTANCE);
                rest = &rest[INSTANCE.len()..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn without_module_prefixes(msg: &str) -> String {
    let mut out = String::with_capacity(msg.len());
    let mut rest = msg;
    while let Some(i) = rest.find("__lm_m") {
        let after = &rest[i + 6..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && after[digits..].starts_with("__") {
            out.push_str(&rest[..i]);
            rest = &after[digits + 2..];
        } else {
            out.push_str(&rest[..i + 6]);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod demangle_tests {
    #[test]
    fn module_prefixes_are_removed_from_messages() {
        assert_eq!(
            super::demangle_message("type error in 's' in __lm_m2__bad: x __lm_m10__T"),
            "type error in 's' in bad: x T"
        );
        assert_eq!(
            super::demangle_message("__lm_mx__ __lm_m3_y"),
            "__lm_mx__ __lm_m3_y"
        );
    }

    #[test]
    fn instances_of_generic_names_read_as_in_the_source() {
        let inner = super::instance_name("Box", &["int".into()]);
        let name = super::instance_name("__lm_m2__Pair", &[inner, "str".into()]);
        assert_eq!(super::source_name(&name), "Pair");
        assert_eq!(super::demangle_message(&format!("'{name}' has no x")), "'Pair[Box[int], str]' has no x");
        assert_eq!(super::demangle_message("a__lm_g b"), "a__lm_g b");
    }
}
