//! Standard-library modules written in Lumen (LIB-01).
//!
//! Each module is compiled into the binary. A top-level `import <name>`
//! with no `<name>.lm` on the search path loads the embedded source, so a
//! project's own file of the same name still wins, as it does over native
//! modules. Compile-time diagnostics name the module `<stdlib>/<name>.lm`.
//! An error at run time names the line of the program that called it.

use crate::ast::*;
use crate::builtin_names::{children, parts, Part};

/// Directory shown for embedded modules in diagnostics and traces.
pub const VIRTUAL_DIR: &str = "<stdlib>";

static MODULES: &[(&str, &str)] = &[
    ("core", include_str!("../stdlib/core.lm")),
    ("csv", include_str!("../stdlib/csv.lm")),
    ("toml", include_str!("../stdlib/toml.lm")),
    (crate::prelude::MODULE, include_str!("../stdlib/prelude.lm")),
];

/// The embedded source of module `name`, if the stdlib has one.
pub fn source(name: &str) -> Option<&'static str> {
    MODULES.iter().find(|(n, _)| *n == name).map(|(_, s)| *s)
}

/// Take the lines out of the embedded modules. The engines report an error at
/// the last line that ran and go back to the line of a call after it, so an
/// error in a function without lines is at the line that called it.
pub(crate) fn hide_lines(prog: &mut Program) {
    for item in prog.iter_mut() {
        match item {
            Item::Fn(f) => hide_in_block(&mut f.body),
            Item::Struct(s) => s.methods.iter_mut().for_each(|m| hide_in_block(&mut m.body)),
            _ => {}
        }
    }
}

fn hide_in_block(block: &mut Vec<Stmt>) {
    block.retain(|s| !matches!(s, Stmt::SrcLine(n) if is_embedded(*n)));
    for s in block {
        for part in parts(s) {
            match part {
                Part::Block(b) => hide_in_block(b),
                Part::Expr(e) => hide_in_expr(e),
            }
        }
    }
}

fn hide_in_expr(e: &mut Expr) {
    if let Expr::Lambda { body, .. } = e {
        hide_in_block(body);
    }
    children(e, &mut hide_in_expr);
}

/// Whether the encoded `line` is of an embedded module.
fn is_embedded(line: u32) -> bool {
    let (file, _) = crate::srcmap::decode(line as usize);
    file.is_some_and(|f| f.starts_with(VIRTUAL_DIR))
}

/// Names of every embedded module that a program can import.
pub fn names() -> impl Iterator<Item = &'static str> {
    MODULES.iter().map(|(n, _)| *n).filter(|n| *n != crate::prelude::MODULE)
}

/// Names of the `pub` structs of module `name`, such as `core.Text`.
pub fn exported_types(name: &str) -> Vec<String> {
    let Some(Ok(prog)) = source(name).map(crate::parse_program) else {
        return Vec::new();
    };
    prog.into_iter()
        .filter_map(|item| match item {
            crate::ast::Item::Struct(s) if s.is_pub => Some(s.name),
            _ => None,
        })
        .collect()
}

/// A `pub` function of an embedded module, as editor tooling shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    pub name: String,
    /// The parameter list as written, such as `text, delimiter = ","`.
    pub params: String,
    /// Number of parameters, and how many have no default.
    pub arity: usize,
    pub required: usize,
    /// The `#` comment lines directly above the function, joined.
    pub doc: String,
}

/// The `pub` functions of module `name`, in source order. Empty when the
/// stdlib has no such module.
pub fn exports(name: &str) -> Vec<Export> {
    let Some(src) = source(name) else {
        return Vec::new();
    };
    let Ok(prog) = crate::parse_program(src) else {
        return Vec::new();
    };
    let lines: Vec<&str> = src.lines().collect();
    prog.iter()
        .filter_map(|item| match item {
            crate::ast::Item::Fn(f) if f.is_pub => Some(f),
            _ => None,
        })
        .map(|f| {
            let head = format!("pub fn {}(", f.name);
            let at = lines.iter().position(|l| l.starts_with(&head));
            let params = at
                .and_then(|i| {
                    let rest = &lines[i][head.len()..];
                    rest.rfind(')').map(|end| rest[..end].to_string())
                })
                .unwrap_or_default();
            let mut doc = Vec::new();
            if let Some(i) = at {
                let mut j = i;
                while j > 0 && lines[j - 1].trim_start().starts_with('#') {
                    j -= 1;
                    doc.push(lines[j].trim_start().trim_start_matches('#').trim());
                }
            }
            doc.reverse();
            Export {
                name: f.name.clone(),
                params,
                arity: f.params.len(),
                required: f.params.iter().filter(|p| p.default.is_none()).count(),
                doc: doc.join(" "),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn csv_exports_only_its_public_api_with_signatures_and_docs() {
        let ex = super::exports("csv");
        let names: Vec<&str> = ex.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["parse", "parse_records", "stringify", "stringify_records"]);
        assert_eq!(ex[0].params, "text, delimiter = \",\"");
        assert_eq!((ex[0].arity, ex[0].required), (2, 1));
        assert_eq!((ex[3].arity, ex[3].required), (3, 2));
        assert!(ex.iter().all(|e| !e.doc.is_empty()), "{ex:?}");
        assert!(super::exports("nope").is_empty());
    }

    #[test]
    fn every_embedded_module_parses() {
        for name in super::names() {
            let src = super::source(name).expect("listed module has a source");
            crate::parse_program(src).unwrap_or_else(|e| panic!("stdlib {name}.lm: {e:?}"));
            assert!(
                !super::exports(name).is_empty(),
                "stdlib {name}.lm has no pub functions; mark its API pub"
            );
        }
    }
}
