//! Statics. Each one is a word in the data section that holds a Lumen value.
//!
//! The rest of the generator keeps every name in a stack slot, so `lower`
//! writes each use of a static as a method of `#static` first: `#static.N()`
//! reads it and `#static.N(v)` sets it.
use super::*;
use crate::builtin_names::{children, parts, Part};
use std::collections::HashSet;

const OBJECT: &str = "#static";
/// In place of the name: register all statics with the collector.
const ROOTS: &str = "#roots";

fn call(name: &str, args: Vec<Expr>) -> Expr {
    Expr::Method { obj: Box::new(Expr::Ident(OBJECT.into())), name: name.into(), args }
}

/// `prog` without statics, or `None` if it has none. `names` gets their names.
pub(super) fn lower(prog: &Program, names: &mut Vec<String>) -> Result<Option<Program>, String> {
    let mut types = HashMap::new();
    for item in prog {
        let Item::Static { name, ty, attrs, .. } = item else { continue };
        let is_c = matches!(ty, Type::Ptr(_) | Type::Array(..) | Type::FnPtr { .. });
        if is_c || attrs.iter().any(|a| ["extern", "section", "no_mangle", "export", "align"].contains(&a.name.as_str())) {
            return Err(format!(
                "static '{}' lives in C memory, which requires the LLVM backend",
                crate::imports::source_name(name)
            ));
        }
        names.push(name.clone());
        types.insert(name.clone(), crate::interp::static_narrow_type(ty));
    }
    if names.is_empty() {
        return Ok(None);
    }
    let mut lower = Lower { types, shadowed: HashSet::new() };
    let mut first = vec![Item::Stmt(Stmt::ExprStmt(call(ROOTS, Vec::new())))];
    let mut rest = Vec::with_capacity(prog.len());
    for item in prog {
        let mut item = item.clone();
        match &mut item {
            Item::Static { name, value, .. } => {
                lower.expr(value);
                let value = std::mem::replace(value, Expr::Nil);
                first.push(Item::Stmt(Stmt::ExprStmt(lower.set(name, value))));
                continue;
            }
            Item::Fn(f) => lower.function(f),
            Item::Struct(s) => s.methods.iter_mut().for_each(|m| lower.function(m)),
            Item::Stmt(s) => lower.block(std::slice::from_mut(s)),
            _ => {}
        }
        rest.push(item);
    }
    first.append(&mut rest);
    Ok(Some(first))
}

struct Lower {
    /// The machine type that a store wraps to, by name.
    types: HashMap<String, Option<&'static str>>,
    /// Statics whose name the current function binds itself.
    shadowed: HashSet<String>,
}

impl Lower {
    fn is_static(&self, name: &str) -> bool {
        self.types.contains_key(name) && !self.shadowed.contains(name)
    }

    fn set(&self, name: &str, value: Expr) -> Expr {
        let value = match self.types[name] {
            Some(ty) => Expr::Cast { expr: Box::new(value), ty: Type::Named(ty.into()) },
            None => value,
        };
        call(name, vec![value])
    }

    fn function(&mut self, f: &mut FnDef) {
        self.shadowed = f.params.iter().map(|p| p.name.clone()).collect();
        self.find_shadowed(&mut f.body);
        self.block(&mut f.body);
        self.shadowed.clear();
    }

    fn find_shadowed(&mut self, block: &mut [Stmt]) {
        for s in block {
            if let Stmt::Let { name, .. } | Stmt::For { var: name, .. } | Stmt::Try { catch_var: name, .. } = s {
                self.shadowed.insert(name.clone());
            }
            for part in parts(s) {
                if let Part::Block(b) = part {
                    self.find_shadowed(b);
                }
            }
        }
    }

    fn block(&mut self, block: &mut [Stmt]) {
        for s in block {
            if let Stmt::Assign { target: Expr::Ident(name), value } = s {
                self.expr(value);
                if self.is_static(name) {
                    let value = std::mem::replace(value, Expr::Nil);
                    *s = Stmt::ExprStmt(self.set(name, value));
                }
                continue;
            }
            for part in parts(s) {
                match part {
                    Part::Expr(e) => self.expr(e),
                    Part::Block(b) => self.block(b),
                }
            }
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        match e {
            Expr::Ident(name) if self.is_static(name) => *e = call(name, Vec::new()),
            Expr::ListComp { var, .. } if self.is_static(var) => {
                let var = var.clone();
                self.shadowed.insert(var.clone());
                children(e, &mut |c| self.expr(c));
                self.shadowed.remove(&var);
            }
            _ => children(e, &mut |c| self.expr(c)),
        }
    }
}

impl Codegen {
    /// Generate a use of a static that `lower` wrote. False for another method.
    pub(super) fn gen_static(
        &mut self,
        obj: &Expr,
        name: &str,
        args: &[Expr],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<bool, String> {
        if !matches!(obj, Expr::Ident(o) if o == OBJECT) {
            return Ok(false);
        }
        if name == ROOTS {
            for name in &self.statics {
                let _ = writeln!(out, "    lea rcx, [rip + lm_static_{name}]\n    call lumen_gc_add_global_root");
            }
            return Ok(true);
        }
        match args {
            [value] => {
                self.gen_expr(value, ctx, out)?;
                let _ = writeln!(
                    out,
                    "    mov rdx, rax\n    lea rcx, [rip + lm_static_{name}]\n    call lumen_static_set"
                );
            }
            _ => {
                let _ = writeln!(out, "    mov rax, [rip + lm_static_{name}]");
            }
        }
        Ok(true)
    }

    /// The words of the statics, nil until they are set.
    pub(super) fn static_words(&self) -> String {
        let word = |n: &String| format!("    .p2align 3\nlm_static_{n}: .quad 0x7FFB000000000000\n");
        self.statics.iter().map(word).collect()
    }
}
