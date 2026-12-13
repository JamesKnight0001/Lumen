//! Resolves `import` statements: reads each referenced .lm file, parses it, and
//! splices its top-level fns/structs into the program. Qualified references like
//! `mymod.foo(x)` are rewritten to bare `foo(x)`. Note the limitation: all
//! imported items land in one shared global namespace, so names from different
//! modules can collide. Built-in modules (math, os, ...) are left alone here.
use crate::ast::{Expr, FStrPart, ImportDef, Item, Program, Stmt};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

fn canonical_dir(path: &Path, label: &str) -> Result<PathBuf, crate::CompileError> {
    std::fs::canonicalize(path).map_err(|e| {
        crate::CompileError::Import(format!(
            "cannot canonicalize {label} '{}': {e}",
            path.display()
        ))
    })
}

fn relative_root(base_dir: &Path, root: &Path) -> Result<PathBuf, crate::CompileError> {
    let root = canonical_dir(root, "import root")?;
    if base_dir.starts_with(&root) {
        return Ok(root);
    }

    // Installed packages may live outside the project root. Keep their
    // relative imports inside the package directory rather than rejecting all
    // valid venv/package workflows.
    for search in search_roots() {
        let Ok(search) = std::fs::canonicalize(search) else {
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
    Ok(base_dir.to_path_buf())
}

fn mod_path(
    base_dir: &Path,
    root: &Path,
    module: &str,
    level: u8,
) -> Result<(PathBuf, String), crate::CompileError> {
    let segs: Vec<&str> = module.split('.').filter(|s| !s.is_empty()).collect();
    let access = segs.last().copied().unwrap_or(module).to_string();

    // Relative import (`.mod`, `..mod`): anchor to the importing file's dir and
    // walk up (level-1) parents. No package-root fallback - relative is explicit.
    if level > 0 {
        let mut dir = canonical_dir(base_dir, "importing directory")?;
        let boundary = relative_root(&dir, root)?;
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

    // Absolute import. Try the importing file's own dir first (sibling rule, so
    // a submodule's `import sib` keeps working), then the project root (entry
    // dir), so `import folder.a` means the same thing from any file. Without the
    // root fallback a submodule's `import folder.b` would wrongly double to
    // folder/folder/b.lm.
    let candidate = |start: &Path| -> PathBuf {
        let mut p = start.to_path_buf();
        for s in &segs {
            p.push(s);
        }
        p.set_extension("lm");
        p
    };
    let sib = candidate(base_dir);
    if sib.exists() {
        return Ok((sib, access));
    }
    let from_root = candidate(root);
    if from_root.exists() {
        return Ok((from_root, access));
    }

    // Else search package dirs (installed via `lumen install`): the active venv
    // (LUMEN_VENV) then a project-local lumen_modules/. Lets installed packages
    // resolve by bare name without changing the sibling-import behavior above.
    for r in search_roots() {
        let p = candidate(&r);
        if p.exists() {
            return Ok((p, access));
        }
    }

    // Nothing matched: return the sibling path so the existing "cannot read
    // module" error points at the most expected location.
    Ok((sib, access))
}

// Package search roots, highest precedence first: active venv, then a
// project-local lumen_modules/. Mirrors pkg::modules_dir but lists all roots.
fn search_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(v) = std::env::var("LUMEN_VENV") {
        if !v.is_empty() {
            roots.push(Path::new(&v).join("lumen_modules"));
        }
    }
    roots.push(PathBuf::from("lumen_modules"));
    roots
}

pub fn collect(
    prog: &Program,
    base_dir: &Path,
    root: &Path,
    visited: &mut HashSet<String>,
    out: &mut Vec<Item>,
    aliases: &mut HashMap<String, String>,
    is_builtin: &dyn Fn(&str) -> bool,
) -> Result<(), crate::CompileError> {
    for item in prog {
        let Item::Import(imp) = item else { continue };
        let module = &imp.module;
        // Relative imports (level > 0) are always file imports, never builtins.
        if imp.level == 0 && is_builtin(module) {
            continue;
        }

        // `from . import helper` names sibling modules, not members of a
        // package initializer. Resolve each name as `.name` (LB-14). This is
        // deliberately implemented by synthesizing one normal import per name
        // so path checks, aliases, dedup, and nested imports stay identical.
        if imp.level > 0 && module.is_empty() {
            for name in &imp.names {
                let synthetic = vec![Item::Import(ImportDef {
                    module: name.clone(),
                    alias: Some(name.clone()),
                    names: Vec::new(),
                    level: imp.level,
                })];
                collect(
                    &synthetic,
                    base_dir,
                    root,
                    visited,
                    out,
                    aliases,
                    is_builtin,
                )?;
            }
            continue;
        }

        // `from pkg import sub` where there is no `pkg.lm` is package-shaped:
        // load `pkg/sub.lm` and bind it as `sub` (LB-22). If `pkg.lm` exists it
        // keeps the older "load the module, names stay flat" behavior; that
        // rule is documented in docs/imports.md.
        if !module.is_empty() && !imp.names.is_empty() {
            let (parent_path, _) = mod_path(base_dir, root, module, imp.level)?;
            if !parent_path.exists() {
                for name in &imp.names {
                    let submodule = format!("{module}.{name}");
                    let synthetic = vec![Item::Import(ImportDef {
                        module: submodule,
                        alias: Some(name.clone()),
                        names: Vec::new(),
                        level: imp.level,
                    })];
                    collect(
                        &synthetic,
                        base_dir,
                        root,
                        visited,
                        out,
                        aliases,
                        is_builtin,
                    )?;
                }
                continue;
            }
        }

        let (path, access) = mod_path(base_dir, root, module, imp.level)?;

        let access_name = imp.alias.clone().unwrap_or(access);
        aliases.insert(access_name, module.clone());

        let canonical_path = std::fs::canonicalize(&path).map_err(|e| {
            crate::CompileError::Import(format!(
                "cannot read module '{}' ({}): {}",
                module,
                path.display(),
                e
            ))
        })?;
        if imp.level > 0 {
            let canonical_base = canonical_dir(base_dir, "importing directory")?;
            let boundary = relative_root(&canonical_base, root)?;
            if !canonical_path.starts_with(&boundary) {
                return Err(crate::CompileError::Import(format!(
                    "relative import '{module}' escapes allowed root '{}'",
                    boundary.display()
                )));
            }
        }

        let key = canonical_path.to_string_lossy().to_string();
        // Dedup by resolved path so a diamond of imports loads each module once
        // and recursive/cyclic imports terminate.
        if !visited.insert(key) {
            continue;
        }
        let src = std::fs::read_to_string(&canonical_path).map_err(|e| {
            crate::CompileError::Import(format!(
                "cannot read module '{}' ({}): {}",
                module,
                canonical_path.display(),
                e
            ))
        })?;
        let sub = crate::parse_program(&src)?;

        let sub_dir = canonical_path.parent().unwrap_or(base_dir).to_path_buf();
        let mut sub_aliases = HashMap::new();
        collect(
            &sub,
            &sub_dir,
            root,
            visited,
            out,
            &mut sub_aliases,
            is_builtin,
        )?;
        let start = out.len();
        for it in &sub {
            match it {
                Item::Fn(_)
                | Item::Struct(_)
                | Item::Const { .. }
                | Item::Static { .. }
                | Item::ExternBlock(_) => out.push(it.clone()),
                Item::Import(_) | Item::Stmt(_) => {}
            }
        }
        rewrite_program(&sub_aliases, is_builtin, &mut out[start..]);
    }
    Ok(())
}

pub fn rewrite_program(
    aliases: &HashMap<String, String>,
    is_builtin: &dyn Fn(&str) -> bool,
    items: &mut [Item],
) {
    for it in items.iter_mut() {
        match it {
            Item::Fn(f) => rewrite_block(aliases, is_builtin, &mut f.body),
            Item::Struct(s) => {
                for m in &mut s.methods {
                    rewrite_block(aliases, is_builtin, &mut m.body);
                }
            }
            Item::Const { value, .. } | Item::Static { value, .. } => {
                rewrite_expr(aliases, is_builtin, value)
            }
            Item::Stmt(s) => rewrite_stmt(aliases, is_builtin, s),
            Item::Import(_) | Item::ExternBlock(_) => {}
        }
    }
}

fn rewrite_block(
    aliases: &HashMap<String, String>,
    is_builtin: &dyn Fn(&str) -> bool,
    body: &mut [Stmt],
) {
    for s in body.iter_mut() {
        rewrite_stmt(aliases, is_builtin, s);
    }
}

fn rewrite_stmt(
    aliases: &HashMap<String, String>,
    is_builtin: &dyn Fn(&str) -> bool,
    s: &mut Stmt,
) {
    match s {
        Stmt::Let { value, .. } => rewrite_expr(aliases, is_builtin, value),
        Stmt::Assign { target, value } => {
            rewrite_expr(aliases, is_builtin, target);
            rewrite_expr(aliases, is_builtin, value);
        }
        Stmt::DerefAssign { ptr, value } => {
            rewrite_expr(aliases, is_builtin, ptr);
            rewrite_expr(aliases, is_builtin, value);
        }
        Stmt::ExprStmt(e) | Stmt::Return(Some(e)) => rewrite_expr(aliases, is_builtin, e),
        Stmt::Return(None) | Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {}
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            rewrite_expr(aliases, is_builtin, cond);
            rewrite_block(aliases, is_builtin, then);
            for (c, b) in elifs.iter_mut() {
                rewrite_expr(aliases, is_builtin, c);
                rewrite_block(aliases, is_builtin, b);
            }
            if let Some(b) = els {
                rewrite_block(aliases, is_builtin, b);
            }
        }
        Stmt::While { cond, body } => {
            rewrite_expr(aliases, is_builtin, cond);
            rewrite_block(aliases, is_builtin, body);
        }
        Stmt::For { iter, body, .. } => {
            rewrite_expr(aliases, is_builtin, iter);
            rewrite_block(aliases, is_builtin, body);
        }
        Stmt::Try {
            body, catch_body, ..
        } => {
            rewrite_block(aliases, is_builtin, body);
            rewrite_block(aliases, is_builtin, catch_body);
        }
        Stmt::Unsafe(body) => rewrite_block(aliases, is_builtin, body),
        Stmt::Raise(e) => rewrite_expr(aliases, is_builtin, e),
    }
}

fn rewrite_expr(
    aliases: &HashMap<String, String>,
    is_builtin: &dyn Fn(&str) -> bool,
    e: &mut Expr,
) {
    // `alias.foo(args)` parses as a method call, but if `alias` is an imported
    // module (not a builtin) it's really a qualified function call. Rewrite it to
    // a plain Call to `foo`, since imports share one flat namespace.
    if let Expr::Method { obj, name, args } = e {
        if let Expr::Ident(m) = obj.as_ref() {
            let is_modalias = aliases.contains_key(m) && !is_builtin(m);
            if is_modalias {
                let mut new_args = std::mem::take(args);
                for a in new_args.iter_mut() {
                    rewrite_expr(aliases, is_builtin, a);
                }
                *e = Expr::Call {
                    callee: Box::new(Expr::Ident(name.clone())),
                    args: new_args,
                };
                return;
            }
        }
    }

    // Same idea for the field form `alias.foo`: if `alias` is an imported module,
    // hand back the field name so the call/field site below can drop the qualifier.
    let module_field = |obj: &Expr| -> Option<String> {
        if let Expr::Field { obj: inner, name } = obj {
            if let Expr::Ident(m) = inner.as_ref() {
                if aliases.contains_key(m) && !is_builtin(m) {
                    return Some(name.clone());
                }
            }
        }
        None
    };
    match e {
        Expr::NamedCall { callee, args } => {
            if let Some(fname) = module_field(callee) {
                **callee = Expr::Ident(fname);
            }
            rewrite_expr(aliases, is_builtin, callee);
            for (_, a) in args.iter_mut() {
                rewrite_expr(aliases, is_builtin, a);
            }
            return;
        }
        Expr::Call { callee, args } => {
            if let Some(fname) = module_field(callee) {
                **callee = Expr::Ident(fname);
            }
            rewrite_expr(aliases, is_builtin, callee);
            for a in args.iter_mut() {
                rewrite_expr(aliases, is_builtin, a);
            }
            return;
        }
        Expr::Field { .. } => {
            if let Some(fname) = module_field(e) {
                *e = Expr::Ident(fname);
                return;
            }
        }
        _ => {}
    }

    match e {
        Expr::Unary { expr, .. } | Expr::Deref(expr) => rewrite_expr(aliases, is_builtin, expr),
        Expr::Binary { lhs, rhs, .. } => {
            rewrite_expr(aliases, is_builtin, lhs);
            rewrite_expr(aliases, is_builtin, rhs);
        }
        Expr::Call { callee, args } => {
            rewrite_expr(aliases, is_builtin, callee);
            for a in args.iter_mut() {
                rewrite_expr(aliases, is_builtin, a);
            }
        }
        Expr::NamedCall { callee, args } => {
            rewrite_expr(aliases, is_builtin, callee);
            for (_, a) in args.iter_mut() {
                rewrite_expr(aliases, is_builtin, a);
            }
        }
        Expr::Method { obj, args, .. } => {
            rewrite_expr(aliases, is_builtin, obj);
            for a in args.iter_mut() {
                rewrite_expr(aliases, is_builtin, a);
            }
        }
        Expr::Field { obj, .. } => rewrite_expr(aliases, is_builtin, obj),
        Expr::Index { obj, index } => {
            rewrite_expr(aliases, is_builtin, obj);
            rewrite_expr(aliases, is_builtin, index);
        }
        Expr::Range { lo, hi } => {
            rewrite_expr(aliases, is_builtin, lo);
            rewrite_expr(aliases, is_builtin, hi);
        }
        Expr::List(xs) => {
            for x in xs.iter_mut() {
                rewrite_expr(aliases, is_builtin, x);
            }
        }
        Expr::Map(pairs) => {
            for (k, v) in pairs.iter_mut() {
                rewrite_expr(aliases, is_builtin, k);
                rewrite_expr(aliases, is_builtin, v);
            }
        }
        Expr::Lambda { body, .. } => rewrite_block(aliases, is_builtin, body),
        Expr::FStr(parts) => {
            for p in parts.iter_mut() {
                if let FStrPart::Expr(x) = p {
                    rewrite_expr(aliases, is_builtin, x);
                }
            }
        }
        _ => {}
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
        std::fs::write(
            root.join("helper.lm"),
            "fn value():\n    return 7\n",
        )
        .unwrap();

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
}
