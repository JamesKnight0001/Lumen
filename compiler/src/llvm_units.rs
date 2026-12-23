//! Splits generated LLVM IR into units that clang can compile at the same time
//! (PERF-28).
//!
//! The IR of one program is one text, and clang uses one core for it. A large
//! program is split by module: an edit then changes one unit, and the objects
//! of the others come from the cache. The result depends only on the text, not
//! on the machine.

use std::collections::{BTreeMap, HashMap, HashSet};

/// Programs below this size (bytes of IR) stay in one unit.
const SPLIT_ABOVE: usize = 4 << 20;
/// Wanted size of one unit.
const UNIT_SIZE: usize = 3 << 19;
/// Functions up to this size are copied into the units that call them, so that
/// clang can inline them there.
const COPY_BELOW: usize = 2048;

/// How many units a program should have. A power of two, so that a small edit
/// rarely moves functions to other units.
pub fn unit_count(ir: &str) -> usize {
    if ir.len() < SPLIT_ABOVE {
        return 1;
    }
    (ir.len() / UNIT_SIZE).next_power_of_two().min(64)
}

struct Function<'a> {
    text: &'a str,
    unit: usize,
}

enum Global<'a> {
    /// Safe to repeat in every unit: constants, and the cache slots of string
    /// literals.
    Copied(&'a str),
    /// A string. The runtime finds a field by the address of its name, so equal
    /// strings must have one address: they are named by content, and the linker
    /// keeps one of them.
    Text { definition: (&'a str, String), name: String },
    /// Defined once, in the first unit.
    /// Each text comes with the original that it refers to.
    Shared { definition: (&'a str, String), declaration: (&'a str, String) },
    /// Only a declaration.
    Extern(&'a str),
}

/// The program as at most `count` texts (units without a function are left
/// out), or None when it contains something that this
/// pass does not know. The caller then compiles the original.
pub fn split(ir: &str, count: usize) -> Option<Vec<String>> {
    let mut header = String::new();
    let mut globals: HashMap<&str, Global> = HashMap::new();
    let mut declares: HashMap<&str, &str> = HashMap::new();
    let mut functions: BTreeMap<usize, Function> = BTreeMap::new();
    let mut by_name: HashMap<&str, usize> = HashMap::new();

    // Mach-O has no COMDATs; there the linkage alone is enough.
    let comdat = !ir.lines().take(20).any(|l| l.starts_with("target triple") && l.contains("apple"));
    let mut at = 0;
    while at < ir.len() {
        let rest = &ir[at..];
        let line = rest.split_inclusive('\n').next()?;
        let mut len = line.len();
        let text = line.trim_end();
        if text.is_empty() || text.starts_with(';') {
        } else if text.starts_with("target ") || text.starts_with('%') {
            header.push_str(text);
            header.push('\n');
        } else if text.starts_with("declare ") {
            declares.insert(symbols(text).next()?, text);
        } else if text.starts_with("define ") {
            len = rest.find("\n}")? + 2;
            let name = symbols(text).next()?;
            by_name.insert(name, at);
            functions.insert(at, Function { text: &rest[..len], unit: unit_of(name, count) });
        } else if text.starts_with('@') {
            globals.insert(symbols(text).next()?, global(text, comdat)?);
        } else {
            return None;
        }
        at += len;
    }

    let mut units = Vec::with_capacity(count);
    for unit in 0..count {
        // The first unit also holds the statics.
        if unit > 0 && !functions.values().any(|f| f.unit == unit) {
            continue;
        }
        let mut out = Unit { names: HashMap::new(), queue: Vec::new(), text: header.clone() };
        for f in functions.values().filter(|f| f.unit == unit) {
            out.add(f.text, &f.text.replacen("define internal ", "define hidden ", 1));
        }
        if unit == 0 {
            let shared: BTreeMap<_, _> = globals.iter().collect();
            for g in shared.values() {
                if let Global::Shared { definition, .. } = g {
                    out.add(definition.0, &definition.1);
                }
            }
        }
        // Everything the unit refers to and does not define. A copied function
        // or constant can refer to more, so the list grows while it is read.
        let mut texts = HashSet::new();
        let mut next = 0;
        while next < out.queue.len() {
            let name = out.queue[next];
            next += 1;
            if let Some(f) = by_name.get(name).map(|at| &functions[at]) {
                if f.unit == unit {
                    continue;
                }
                let head = f.text.lines().next()?;
                if head.contains(" alwaysinline") || (f.text.len() <= COPY_BELOW && !head.contains(" noinline")) {
                    let rest = f.text.strip_prefix("define ")?;
                    let rest = rest.strip_prefix("internal ").unwrap_or(rest);
                    out.add(f.text, &format!("define available_externally {rest}"));
                } else {
                    out.add("", &declaration(head)?);
                }
            } else if let Some(d) = declares.get(name) {
                out.add("", d);
            } else {
                match globals.get(name)? {
                    Global::Copied(text) | Global::Extern(text) => out.add(text, text),
                    Global::Text { definition, name } => {
                        // Two globals can hold the same text.
                        if texts.insert(name) {
                            out.add(definition.0, &definition.1);
                        }
                    }
                    Global::Shared { .. } if unit == 0 => {}
                    Global::Shared { declaration, .. } => out.add(declaration.0, &declaration.1),
                }
            }
        }
        units.push(out.finish(&globals));
    }
    Some(units)
}

struct Unit<'a> {
    /// Every symbol in the unit, in the order of its first use.
    names: HashMap<&'a str, usize>,
    queue: Vec<&'a str>,
    text: String,
}

impl<'a> Unit<'a> {
    /// Append `text`, made from `source`, and note the symbols of `source`.
    fn add(&mut self, source: &'a str, text: &str) {
        for name in symbols(source) {
            let next = self.queue.len();
            self.names.entry(name).or_insert_with(|| {
                self.queue.push(name);
                next
            });
        }
        self.text.push_str(text);
        self.text.push('\n');
    }

    /// The text of the unit. Copied globals are numbered per unit: the
    /// generator numbers them over the whole program, so one new string would
    /// change every unit after it.
    fn finish(self, globals: &HashMap<&str, Global>) -> String {
        let mut out = String::with_capacity(self.text.len());
        let mut from = 0;
        for name in symbols(&self.text) {
            let at = name.as_ptr() as usize - self.text.as_ptr() as usize;
            let new = match globals.get(name) {
                Some(Global::Copied(_)) => format!(".u{}", self.names[name]),
                Some(Global::Text { name, .. }) => name.clone(),
                _ => continue,
            };
            out.push_str(&self.text[from..at]);
            out.push_str(&new);
            from = at + name.len();
        }
        out.push_str(&self.text[from..]);
        out
    }
}

/// The names after `@` in `text`, without the ones in strings and comments.
fn symbols(text: &str) -> impl Iterator<Item = &str> {
    let bytes = text.as_bytes();
    let mut at = 0;
    std::iter::from_fn(move || loop {
        let here = at;
        at += 1;
        match bytes.get(here)? {
            b'"' => at += bytes[at..].iter().position(|b| *b == b'"')? + 1,
            b';' => at += bytes[at..].iter().position(|b| *b == b'\n')?,
            b'@' => {
                let rest = &bytes[at..];
                let len = if rest.first() == Some(&b'"') {
                    rest[1..].iter().position(|b| *b == b'"')? + 2
                } else {
                    let part = |b: &u8| b.is_ascii_alphanumeric() || b"$._-".contains(b);
                    rest.iter().position(|b| !part(b)).unwrap_or(rest.len())
                };
                let start = at;
                at += len;
                return Some(&text[start..at]);
            }
            _ => {}
        }
    })
}

/// Functions of one module share a unit. The functions of the main file have
/// no module in their name and are spread out.
fn unit_of(name: &str, count: usize) -> usize {
    let module = name
        .strip_prefix("lm___lm_m")
        .and_then(|rest| rest.find("__").map(|end| &rest[..end]))
        .unwrap_or(name);
    let hash = module.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
    // Short names differ only in the low bits of the hash, so mix those up.
    let mixed = (hash ^ (hash >> 29)).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    ((mixed >> 40) % count as u64) as usize
}

/// `define T @f(...) ... {` as a declaration.
fn declaration(head: &str) -> Option<String> {
    let rest = head.strip_prefix("define ")?;
    let rest = rest.strip_prefix("internal ").unwrap_or(rest);
    let open = rest.find('@').and_then(|at| rest[at..].find('(').map(|p| at + p))?;
    Some(format!("declare {}", &rest[..open + balanced(&rest[open..])?]))
}

/// Length of the bracketed text at the start of `text`.
fn balanced(text: &str) -> Option<usize> {
    let mut depth = 0;
    for (i, b) in text.bytes().enumerate() {
        match b {
            b'(' | b'[' | b'{' | b'<' => depth += 1,
            b')' | b']' | b'}' | b'>' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return Some(i + 1);
        }
    }
    None
}

fn global(line: &str, comdat: bool) -> Option<Global<'_>> {
    let (name, rest) = line.split_once(" = ")?;
    if rest.starts_with("external ") {
        return Some(Global::Extern(line));
    }
    if let Some(value) = rest.strip_prefix("private unnamed_addr constant ").filter(|v| v.contains(" x i8] c\"")) {
        let digest = crate::sha256::to_hex(&crate::sha256::digest(value.as_bytes()));
        let text = format!(".s{}", &digest[..32]);
        // The name in the definition is replaced with all others at the end.
        let constant = format!("{name} = linkonce_odr hidden constant {value}");
        let definition =
            if comdat { format!("${text} = comdat any\n{constant}, comdat(${text})") } else { constant };
        return Some(Global::Text { definition: (line, definition), name: text });
    }
    let slot = name.starts_with("@.strlit") && rest.starts_with("internal global ");
    if slot || (rest.starts_with("private ") && rest.contains("constant ")) {
        return Some(Global::Copied(line));
    }
    let rest = rest.strip_prefix("internal ").unwrap_or(rest);
    let definition = (line, format!("{name} = hidden {rest}"));
    if rest.starts_with("constant ") {
        // One address, but its value is known in every unit.
        let declaration = (line, format!("{name} = available_externally hidden {rest}"));
        return Some(Global::Shared { definition, declaration });
    }
    let value = rest.strip_prefix("global ")?;
    let ty = if value.starts_with(['[', '{', '<']) { balanced(value)? } else { value.find(' ')? };
    let align = value.rfind(", align ").map_or("", |at| &value[at..]);
    Some(Global::Shared {
        definition,
        declaration: ("", format!("{name} = external hidden global {}{align}", &value[..ty])),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{compile, llvmgen::LlvmGen};

    /// Three modules, as the generator writes them. `extra` is one more
    /// statement in the second.
    fn program(extra: &str) -> String {
        let mut ir = String::from("target triple = \"x86_64-w64-windows-gnu\"\n");
        for m in 1..4 {
            let extra = if m == 2 { extra } else { "" };
            ir += &format!(
                "@.str{m} = private unnamed_addr constant [5 x i8] c\"name\\00\"\n\
                 define i64 @lm___lm_m{m}__f(i64 %a0) uwtable noinline {{\n  \
                 %r = call i64 @lumen_get(ptr @.str{m}, ptr @lm_static_n) ; a \" here\n{extra}  ret i64 %r\n}}\n"
            );
        }
        ir + "@lm_static_n = internal global i64 7, align 8\ndeclare i64 @lumen_get(ptr, ptr)\n\
              define i32 @main() {\n  %a = call i64 @lm___lm_m1__f(i64 1)\n  \
              %b = call i64 @lm___lm_m2__f(i64 1)\n  ret i32 0\n}\n"
    }

    fn defined(units: &[String], what: &str) -> usize {
        units.iter().map(|u| u.matches(what).count()).sum()
    }

    #[test]
    fn every_function_and_static_is_defined_once() {
        let units = split(&program(""), 4).unwrap();
        for m in 1..4 {
            assert_eq!(defined(&units, &format!("define i64 @lm___lm_m{m}__f(")), 1);
        }
        assert_eq!(defined(&units, "define i32 @main("), 1);
        assert_eq!(defined(&units, "@lm_static_n = hidden global i64 7, align 8"), 1);
        assert_eq!(defined(&units, "internal global"), 0);
        assert!(defined(&units, "declare i64 @lm___lm_m1__f(i64 %a0)") <= 1);
    }

    #[test]
    fn equal_strings_have_one_name() {
        // In one unit, too, each text is defined once.
        let one = split(&program(""), 1).unwrap();
        assert_eq!(defined(&one, " = comdat any"), 1);
        let units = split(&program(""), 4).unwrap().concat();
        let names: std::collections::BTreeSet<_> =
            units.lines().filter(|l| l.contains("c\"name\\00\"")).map(|l| l.split(' ').next()).collect();
        assert_eq!(names.len(), 1);
    }

    #[test]
    fn an_edit_changes_one_unit() {
        let changed = |extra: &str| {
            let (a, b) = (split(&program(""), 8).unwrap(), split(&program(extra), 8).unwrap());
            assert_eq!(a.len(), b.len());
            a.iter().zip(&b).filter(|(a, b)| a != b).count()
        };
        assert_eq!(changed(""), 0);
        assert_eq!(changed("  %x = add i64 1, 2\n"), 1);
    }

    #[test]
    fn generated_programs_can_be_split() {
        let src = "static total: int = 3\nstruct P:\n    x: int\nimpl P:\n    fn len(self) -> int:\n        return self.x\n\
                   fn pick(v):\n    return v.len()\nfn main():\n    let add = fn(a, b): a + b\n    print(pick(P(2)), pick(\"é\"), add(1, total))\n";
        let ir = LlvmGen::new().generate(&compile(src, std::path::Path::new("."), true).unwrap()).unwrap();
        assert!(split(&ir, 5).is_some_and(|units| units.len() > 1));
    }

    #[test]
    fn unknown_text_is_not_split() {
        assert!(split("module asm \"nop\"\n", 2).is_none());
        assert_eq!(unit_count("small"), 1);
    }
}
