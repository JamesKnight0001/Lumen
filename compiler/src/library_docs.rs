//! The library reference, `docs/syntax/library.md`, as data (DOC-04).
//!
//! The page is the one source of the text: `lumen doc json.pretty` prints a row
//! of it, and the language server shows the same row. The tests below fail when
//! a function has no row, a row has no function, or their parameters differ.

/// The row of one function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LibraryEntry {
    pub module: &'static str,
    pub name: &'static str,
    /// The call with its parameter names, such as `json.pretty(value, indent)`.
    pub signature: &'static str,
    /// What the function does, returns and how it fails, in Markdown.
    pub text: &'static str,
    /// `` `expression` -> `result` ``, or empty.
    pub example: &'static str,
}

const PAGE: &str = include_str!("../../docs/syntax/library.md");

fn row(line: &'static str) -> Option<LibraryEntry> {
    let body = line.trim_end().strip_prefix("| `")?.strip_suffix('|')?;
    let (signature, rest) = body.split_once("` | ")?;
    let (text, example) = rest.rsplit_once('|')?;
    let (module, call) = signature.split_once('.')?;
    let (name, _) = call.split_once('(')?;
    Some(LibraryEntry {
        module,
        name,
        signature,
        text: text.trim(),
        example: example.trim(),
    })
}

/// Every row of the page, in its order.
pub fn entries() -> &'static [LibraryEntry] {
    static ENTRIES: std::sync::OnceLock<Vec<LibraryEntry>> = std::sync::OnceLock::new();
    ENTRIES.get_or_init(|| PAGE.lines().filter_map(row).collect())
}

/// The row of `module.name`.
pub fn entry(module: &str, name: &str) -> Option<&'static LibraryEntry> {
    entries()
        .iter()
        .find(|e| e.module == module && e.name == name)
}

/// A text of the page without its link targets, for a terminal.
fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let link = rest[open + 1..].split_once("](").and_then(|(label, tail)| {
            let (_, after) = tail.split_once(')')?;
            (!label.contains(['[', ']'])).then_some((label, after))
        });
        match link {
            Some((label, after)) => {
                out.push_str(&rest[..open]);
                out.push_str(label);
                rest = after;
            }
            None => {
                out.push_str(&rest[..=open]);
                rest = &rest[open + 1..];
            }
        }
    }
    out + rest
}

fn shown(e: &LibraryEntry) -> String {
    let mut out = format!("{}\n    {}\n", e.signature, plain(e.text));
    if !e.example.is_empty() {
        out.push_str(&format!("    Example: {}\n", e.example));
    }
    out
}

/// What `lumen doc <query>` prints, for `module` or `module.name`.
pub fn lookup(query: &str) -> Result<String, String> {
    let (module, name) = match query.split_once('.') {
        Some((module, name)) => (module, Some(name)),
        None => (query, None),
    };
    let rows: Vec<&LibraryEntry> = entries().iter().filter(|e| e.module == module).collect();
    if rows.is_empty() {
        let modules = entries().iter().map(|e| e.module);
        let hint = match crate::interp::closest_name(module, modules) {
            Some(m) => format!("did you mean `{m}`?"),
            None => "give a module such as `json`, or the path of a .lm file".into(),
        };
        return Err(format!(
            "`{query}` is not a file, and the library has no module `{module}`; {hint}"
        ));
    }
    let Some(name) = name else {
        return Ok(rows.iter().map(|e| shown(e)).collect::<Vec<_>>().join("\n"));
    };
    match rows.iter().find(|e| e.name == name) {
        Some(e) => Ok(shown(e)),
        None => {
            let names = rows.iter().map(|e| e.name);
            let hint = match crate::interp::closest_name(name, names) {
                Some(n) => format!("did you mean `{module}.{n}`?"),
                None => format!("`lumen doc {module}` lists them"),
            };
            Err(format!("`{module}` has no function `{name}`; {hint}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtins::{accepts_arity, MODULE_FUNCS};
    use std::collections::{BTreeMap, BTreeSet};

    /// The modules that are written in Lumen and documented on the page.
    const LUMEN_MODULES: &[&str] = &["csv", "toml"];

    /// The number of parameters between the outer parentheses. A comma in a
    /// default such as `","` does not count, and neither does a `...` at the
    /// end, which stands for more values like the last one.
    fn parameters(signature: &str) -> usize {
        let start = signature.find('(').expect("a signature has `(`") + 1;
        let inside = &signature[start..signature.rfind(')').expect("and `)`")];
        let inside = inside.strip_suffix(", ...").unwrap_or(inside);
        let mut quoted = false;
        let commas = inside
            .chars()
            .filter(|&c| {
                quoted ^= c == '"';
                c == ',' && !quoted
            })
            .count();
        if inside.trim().is_empty() {
            0
        } else {
            commas + 1
        }
    }

    /// `module.name` and the number of parameters of each `pub fn` in a module
    /// written in Lumen.
    fn lumen_functions() -> BTreeMap<String, usize> {
        let mut out = BTreeMap::new();
        for module in LUMEN_MODULES {
            let source = crate::stdlib_lm::source(module).expect("a module of the toolchain");
            for line in source.lines() {
                if let Some(head) = line.strip_prefix("pub fn ") {
                    let head = head.trim_end().trim_end_matches(':');
                    let name = &head[..head.find('(').expect("a function has `(`")];
                    out.insert(format!("{module}.{name}"), parameters(head));
                }
            }
        }
        out
    }

    fn functions() -> BTreeSet<String> {
        MODULE_FUNCS
            .iter()
            .filter(|f| !f.module.starts_with('#'))
            .map(|f| format!("{}.{}", f.module, f.name))
            .chain(lumen_functions().into_keys())
            .collect()
    }

    fn rows() -> BTreeSet<String> {
        entries()
            .iter()
            .map(|e| format!("{}.{}", e.module, e.name))
            .collect()
    }

    #[test]
    fn every_library_function_has_a_row() {
        let missing: Vec<_> = functions().difference(&rows()).cloned().collect();
        assert!(missing.is_empty(), "no row in library.md: {missing:?}");
    }

    #[test]
    fn every_library_row_has_a_function() {
        let unknown: Vec<_> = rows().difference(&functions()).cloned().collect();
        assert!(unknown.is_empty(), "no such function: {unknown:?}");
        assert_eq!(rows().len(), entries().len(), "a function has two rows");
    }

    #[test]
    fn library_rows_have_the_parameters_of_their_functions() {
        let lumen = lumen_functions();
        let wrong: Vec<_> = entries()
            .iter()
            .filter(|e| {
                let given = parameters(e.signature);
                match crate::builtins::lookup(e.module, e.name) {
                    // `cffi.callback` also takes one argument less.
                    Some(f) => !accepts_arity(e.module, e.name, f.arity, given),
                    None => lumen
                        .get(&format!("{}.{}", e.module, e.name))
                        .is_some_and(|&n| n != given),
                }
            })
            .map(|e| e.signature)
            .collect();
        assert!(wrong.is_empty(), "parameters differ: {wrong:?}");
    }

    #[test]
    fn a_row_line_of_the_page_is_read() {
        // A line that starts like a row and is not read would hide its function.
        let unread: Vec<_> = PAGE
            .lines()
            .filter(|l| l.starts_with("| `") && row(l).is_none())
            .collect();
        assert!(unread.is_empty(), "not a row: {unread:?}");
    }

    #[test]
    fn doc_lookup_prints_a_function_and_a_module() {
        let one = lookup("json.pretty").unwrap();
        assert!(one.starts_with("json.pretty(value, indent)\n    "), "{one}");
        let module = lookup("json").unwrap();
        assert!(module.contains("json.parse(text)") && module.contains(&one));
        assert!(!lookup("fs").unwrap().contains("]("));
    }

    #[test]
    fn doc_lookup_suggests_a_name() {
        let module = lookup("jsn.pretty").unwrap_err();
        assert!(module.contains("did you mean `json`?"), "{module}");
        let function = lookup("json.prety").unwrap_err();
        assert!(function.contains("did you mean `json.pretty`?"), "{function}");
    }
}
