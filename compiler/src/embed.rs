//! Files packed into the program: `fs.embed_text("a.txt")` and
//! `fs.embed_bytes("logo.png")`.
//!
//! Both read the file while compiling, so the finished program does not need
//! it. This pass runs on each file before imports are resolved, because a path
//! starts at the folder of the file that names it. A text becomes a string
//! literal. Bytes stay a call whose argument is the content in base64, which
//! the call decodes, so no engine needs a new kind of constant.

use crate::ast::*;
use crate::builtin_names::{children, parts, Part};
use std::path::Path;

/// Replace every embedded file of `prog`, whose source file is in `dir`.
pub(crate) fn embed_files(prog: &mut Program, dir: &Path) -> Result<(), String> {
    let mut pass = Pass { dir, line: 0, error: None };
    for item in prog.iter_mut() {
        match item {
            Item::Fn(f) => pass.function(f),
            Item::Struct(s) => {
                s.fields.iter_mut().filter_map(|f| f.default.as_mut()).for_each(|d| pass.expr(d));
                s.methods.iter_mut().for_each(|m| pass.function(m));
            }
            Item::Const { value, .. } | Item::Static { value, .. } => pass.expr(value),
            Item::Stmt(s) => pass.stmt(s),
            _ => {}
        }
    }
    pass.error.map_or(Ok(()), Err)
}

struct Pass<'a> {
    dir: &'a Path,
    line: u32,
    /// The first error.
    error: Option<String>,
}

impl Pass<'_> {
    fn function(&mut self, f: &mut FnDef) {
        for p in &mut f.params {
            if let Some(d) = &mut p.default {
                self.expr(d);
            }
        }
        self.block(&mut f.body);
    }

    fn block(&mut self, block: &mut [Stmt]) {
        block.iter_mut().for_each(|s| self.stmt(s));
    }

    fn stmt(&mut self, s: &mut Stmt) {
        if let Stmt::SrcLine(line) = s {
            self.line = *line;
        }
        for part in parts(s) {
            match part {
                Part::Expr(e) => self.expr(e),
                Part::Block(b) => self.block(b),
            }
        }
    }

    fn expr(&mut self, e: &mut Expr) {
        if let Expr::Lambda { body, .. } = e {
            self.block(body);
        }
        children(e, &mut |c| self.expr(c));
        let Expr::Method { obj, name, args } = e else {
            return;
        };
        let text = name == "embed_text";
        if !matches!(&**obj, Expr::Ident(m) if m == "fs") || !(text || name == "embed_bytes") {
            return;
        }
        match self.content(name, args) {
            Ok(content) if text => match String::from_utf8(content) {
                Ok(s) => *e = Expr::Str(std::sync::Arc::new(s.into())),
                Err(_) => self.fail("the file is not UTF-8 text; use fs.embed_bytes for it".to_string()),
            },
            Ok(content) => args[0] = Expr::Str(std::sync::Arc::new(crate::builtins::b64_encode_bytes(&content).into())),
            Err(message) => self.fail(message),
        }
    }

    fn content(&self, function: &str, args: &[Expr]) -> Result<Vec<u8>, String> {
        let [Expr::Str(path)] = args else {
            return Err(format!(
                "fs.{function} reads its file while compiling, so it takes one string literal, \
                 as in fs.{function}(\"data.txt\"); use fs.read_text or fs.read_bytes for a path \
                 known at run time"
            ));
        };
        let file = self.dir.join(&*path.text());
        std::fs::read(&file).map_err(|e| {
            let dir = self.dir.to_string_lossy();
            let dir = dir.trim_start_matches(r"\\?\");
            let dir = if dir.is_empty() { "." } else { dir };
            format!("fs.{function} cannot read '{path}' ({e}); the path starts at the folder of this source file, {dir}")
        })
    }

    fn fail(&mut self, message: String) {
        if self.error.is_none() {
            self.error = Some(match self.line {
                0 => message,
                line => format!("line {line}: {message}"),
            });
        }
    }
}
