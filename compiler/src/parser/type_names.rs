//! A type name that means nothing is an error, not an annotation that is never
//! checked.
use super::*;
use crate::interp::closest_name;
use std::collections::HashSet;

/// The name of a type that the file neither has nor imports by name. It may
/// still come from a module; `imports.rs` knows.
pub struct UnknownType {
    pub name: String,
    /// What to write instead, or "".
    pub hint: String,
    /// `line N, col C`
    pub place: String,
}

impl UnknownType {
    pub fn error(&self, hint: &str) -> String {
        format!("unknown type '{}'{hint} ({})", self.name, self.place)
    }
}

/// The types that every program has.
const BUILTIN: &[&str] = &[
    "int",
    "float",
    "str",
    "bool",
    "list",
    "map",
    "any",
    "nil",
    "ptr",
    "void",
    "handle",
    "cbuf",
    "fn",
    "Self",
    "i8",
    "u8",
    "i16",
    "u16",
    "i32",
    "u32",
    "i64",
    "u64",
    "i128",
    "u128",
    "isize",
    "usize",
    "f16",
    "bf16",
    "f32",
    "f64",
    "c_char",
    "c_schar",
    "c_uchar",
    "c_short",
    "c_ushort",
    "c_int",
    "c_uint",
    "c_long",
    "c_ulong",
    "c_longlong",
    "c_ulonglong",
    "intptr_t",
    "uintptr_t",
    "ptrdiff_t",
    "c_float",
    "c_double",
    "c_void",
    "size_t",
    "ssize_t",
    "c_size_t",
    "c_ssize_t",
];

fn is_builtin(name: &str) -> bool {
    BUILTIN.contains(&name) || crate::llvm_nogc::NativeTy::vec_from_name(name).is_some()
}

/// The type that is called `name` in Python, C, Rust, Go, Java or JavaScript.
fn foreign(name: &str) -> Option<&'static str> {
    Some(match name {
        "dict" | "Dict" | "Map" | "HashMap" | "BTreeMap" | "Hashtable" | "Record"
        | "defaultdict" | "OrderedDict" | "Mapping" | "set" | "Set" | "HashSet" => "map[K, V]",
        "List" | "Vec" | "vec" | "vector" | "Array" | "array" | "ArrayList" | "Sequence"
        | "slice" | "deque" | "Iterable" => "list[T]",
        "string" | "String" | "text" | "Text" | "char" | "Char" | "wchar_t" => "str",
        "boolean" | "Boolean" | "Bool" | "_Bool" => "bool",
        "integer" | "Integer" | "Int" | "long" | "Long" | "bigint" | "BigInt" | "int64"
        | "Int64" | "int64_t" => "int",
        "double" | "Double" | "Float" | "number" | "Number" | "float64" | "Float64" | "real" => {
            "float"
        }
        "float32" | "Float32" => "f32",
        "float16" => "f16",
        "int8" | "Int8" | "int8_t" | "sbyte" => "i8",
        "int16" | "Int16" | "int16_t" | "short" => "i16",
        "int32" | "Int32" | "int32_t" => "i32",
        "uint8" | "UInt8" | "uint8_t" | "byte" | "Byte" | "uchar" => "u8",
        "uint16" | "UInt16" | "uint16_t" | "ushort" => "u16",
        "uint32" | "UInt32" | "uint32_t" | "uint" => "u32",
        "uint64" | "UInt64" | "uint64_t" | "ulong" => "u64",
        "object" | "Object" | "Any" | "unknown" | "var" | "auto" => "any",
        "None" | "NoneType" | "null" | "undefined" | "Unit" | "unit" => "nil",
        "Optional" | "Option" | "Maybe" => "T?",
        "Callable" | "Function" | "function" | "func" | "Fn" => "fn(int) -> int",
        "tuple" | "Tuple" => "(int, str)",
        _ => return None,
    })
}

impl Parser {
    /// Look at each name of a type that `parse_type_primary` met.
    pub(super) fn check_type_names(&mut self, items: &[Item]) -> PResult<()> {
        let mut unknown = Vec::new();
        let mut own: HashSet<&str> = self.type_params.iter().map(String::as_str).collect();
        own.extend(self.enums.keys().map(String::as_str));
        for item in items {
            match item {
                Item::Struct(s) => drop(own.insert(&s.name)),
                Item::Enum(e) => drop(own.insert(&e.name)),
                Item::TypeAlias { name, .. } => drop(own.insert(name)),
                Item::Trait(t) => drop(own.insert(&t.name)),
                _ => {}
            }
        }
        for &at in &self.type_names {
            let Tok::Ident(name) = &self.toks[at].tok else {
                continue;
            };
            let name = name.as_str();
            let place = self.place(at);
            if let [Token { tok: Tok::Dot, .. }, Token {
                tok: Tok::Ident(member),
                ..
            }, after, ..] = &self.toks[at + 1..]
            {
                if after.tok != Tok::Dot {
                    let name = format!("{name}.{member}");
                    unknown.push(UnknownType {
                        name,
                        hint: String::new(),
                        place: self.place(at + 2),
                    });
                }
                continue;
            }
            if own.contains(name) {
                continue;
            }
            let (written, args) = self.in_lumen(&mut at.clone());
            if let Some(args) = args {
                match (name, args) {
                    ("list", 1) | ("map", 2) => continue,
                    ("list", _) => return Err(format!("{place}: 'list' takes the type of its items, as in `list[int]`")),
                    ("map", _) => {
                        return Err(format!("{place}: 'map' takes a type for its keys and one for its values, as in `map[str, int]`"))
                    }
                    _ if is_builtin(name) => {
                        return Err(format!("{place}: type '{name}' takes no types in brackets"));
                    }
                    _ => {}
                }
            }
            if is_builtin(name) {
                continue;
            }
            let hint = if foreign(name).is_some() {
                format!("; write `{written}`")
            } else {
                let known = own.iter().copied().chain(BUILTIN.iter().copied());
                let is_pointer = matches!(self.toks[at - 1].tok, Tok::Star | Tok::StarStar);
                match closest_name(name, known) {
                    Some(c) => format!("; did you mean '{c}'?"),
                    None if is_pointer => {
                        "; for a C type without known fields, write `ptr` for the pointer".into()
                    }
                    None => String::new(),
                }
            };
            unknown.push(UnknownType {
                name: name.into(),
                hint,
                place,
            });
        }
        self.unknown_types = unknown;
        Ok(())
    }

    /// The type that starts at `at`, with Lumen's names for the types of other
    /// languages, and the number of types in its brackets. `at` moves behind it.
    fn in_lumen(&self, at: &mut usize) -> (String, Option<usize>) {
        let Tok::Ident(name) = &self.toks[*at].tok else {
            *at += 1;
            return (String::new(), None);
        };
        *at += 1;
        let mut args = Vec::new();
        let has_args = self.toks[*at].tok == Tok::LBracket;
        if has_args {
            *at += 1;
            let mut arg = String::new();
            let mut depth = 0;
            while *at < self.toks.len() {
                let text = match &self.toks[*at].tok {
                    Tok::Ident(_) => {
                        arg.push_str(&self.in_lumen(at).0);
                        continue;
                    }
                    Tok::RBracket if depth == 0 => break,
                    Tok::Comma if depth == 0 => {
                        args.push(std::mem::take(&mut arg));
                        ""
                    }
                    Tok::Comma => ", ",
                    Tok::LBracket | Tok::LParen => {
                        depth += 1;
                        ["(", "["][usize::from(self.toks[*at].tok == Tok::LBracket)]
                    }
                    Tok::RBracket | Tok::RParen => {
                        depth -= 1;
                        [")", "]"][usize::from(self.toks[*at].tok == Tok::RBracket)]
                    }
                    Tok::Question => "?",
                    Tok::Star => "*",
                    Tok::Dot => ".",
                    _ => "",
                };
                arg.push_str(text);
                *at += 1;
            }
            *at += 1;
            args.extend(Some(arg).filter(|a| !a.is_empty()));
        }
        let name = match (foreign(name).unwrap_or(name), &args[..]) {
            ("map[K, V]", []) => "map".into(),
            ("list[T]", []) => "list".into(),
            ("map[K, V]", [k, v]) => format!("map[{k}, {v}]"),
            // A set is a map whose values say nothing.
            ("map[K, V]", [k]) => format!("map[{k}, bool]"),
            ("list[T]", [item, ..]) => format!("list[{item}]"),
            ("T?", [item]) => format!("{item}?"),
            ("(int, str)", [_, ..]) => format!("({})", args.join(", ")),
            (same, [_, ..]) if same == name => format!("{name}[{}]", args.join(", ")),
            (other, _) => other.into(),
        };
        (name, has_args.then_some(args.len()))
    }
}
