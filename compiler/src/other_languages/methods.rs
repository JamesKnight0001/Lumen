//! Methods of other languages that Lumen spells differently.
use crate::arity::Kind;

/// What to write for the method `name` of a value of this type.
fn on(kind: Kind, name: &str) -> Option<&'static str> {
    let all = match name {
        "size" | "length" | "getLength" => "write `len(x)`",
        "is_empty" | "isEmpty" | "empty" => "write `len(x) == 0`",
        "toString" | "to_string" | "to_s" | "to_str" => "write `str(x)`",
        "forEach" | "for_each" | "foreach" | "each" => match kind {
            Kind::Str => "write `for c in s.chars():`",
            Kind::List => "write `for x in xs:`",
            Kind::Map => "write `for key, value in m.items():`",
        },
        "clone" | "dup" | "deepcopy" if kind != Kind::Str => "write `x.copy()`",
        _ => "",
    };
    if !all.is_empty() {
        return Some(all);
    }
    Some(match (kind, name) {
        (Kind::List, "add" | "push_back" | "add_last" | "Add") => "write `xs.push(x)`",
        (Kind::List, "includes" | "has" | "include") => "write `x in xs`",
        (Kind::List, "first" | "front" | "head") => "write `xs[0]`",
        (Kind::List, "last" | "back" | "peek") => "write `xs[len(xs) - 1]`",
        (Kind::List, "get" | "at" | "nth") => "write `xs[i]`",
        (Kind::List, "slice" | "subList" | "sublist") => "write `xs[a:b]`",
        (Kind::List, "splice") => "write `xs[a:b]` for a part, or `xs.pop(i)` to take an item out",
        (Kind::List, "take") => "write `xs[:n]`",
        (Kind::List, "skip" | "drop") => "write `xs[n:]`",
        (Kind::List, "concat" | "append_all" | "addAll" | "extend_from_slice") => {
            "write `xs + ys` for a new list, or `xs.extend(ys)`"
        }
        (Kind::List, "shift" | "pop_front" | "popleft") => "write `xs.pop(0)`",
        (Kind::List, "unshift" | "push_front" | "appendleft" | "prepend") => {
            "write `xs.insert(0, x)`"
        }
        (Kind::List, "pop_back") => "write `xs.pop()`",
        (Kind::List, "delete" | "remove_at" | "removeAt" | "erase" | "delete_at") => {
            "write `xs.pop(i)` for a place, or `xs.remove(x)` for a value"
        }
        (Kind::List, "sum") => "write `sum(xs)`",
        (Kind::List, "min") => "write `min(xs)`",
        (Kind::List, "max") => "write `max(xs)`",
        (Kind::List, "sorted" | "toSorted") => "write `sorted(xs)`",
        (Kind::List, "reversed" | "rev" | "toReversed") => "write `reversed(xs)`",
        (Kind::List, "select" | "where" | "findAll" | "find_all") => "write `xs.filter(f)`",
        (Kind::List, "fold" | "foldl" | "inject" | "aggregate") => "write `xs.reduce(start, f)`",
        (Kind::List, "every") => "write `xs.all(f)`",
        (Kind::List, "some") => "write `xs.any(f)`",
        (Kind::List, "flatMap") => "write `xs.flat_map(f)`",
        (
            Kind::List,
            "iter" | "into_iter" | "iter_mut" | "stream" | "collect" | "to_vec" | "toList"
            | "tolist",
        ) => "leave it out: a list has `map`, `filter` and `for x in xs` itself",
        (Kind::List, "find" | "indexOf" | "index_of" | "position" | "findIndex") => {
            "write `xs.index(x)` for the place of a value, or `xs.filter(f)`"
        }
        (Kind::List, "split") => "write `xs[a:b]` for a part of a list",
        (Kind::Str, "to_upper" | "toUpperCase" | "to_uppercase" | "ToUpper" | "upcase") => {
            "write `s.upper()`"
        }
        (
            Kind::Str,
            "to_lower" | "toLowerCase" | "to_lowercase" | "ToLower" | "downcase" | "casefold",
        ) => "write `s.lower()`",
        (Kind::Str, "trimStart" | "trim_start" | "trimLeft" | "trim_left") => "write `s.lstrip()`",
        (Kind::Str, "trimEnd" | "trim_end" | "trimRight" | "trim_right" | "chomp") => {
            "write `s.rstrip()`"
        }
        (Kind::Str, "startsWith" | "hasPrefix") => "write `s.starts_with(text)`",
        (Kind::Str, "endsWith" | "hasSuffix") => "write `s.ends_with(text)`",
        (Kind::Str, "substring" | "substr" | "slice" | "sub") => "write `s[a:b]`",
        (Kind::Str, "charAt" | "char_at" | "at" | "get" | "nth") => "write `s[i]`",
        (Kind::Str, "lines") => "write `s.splitlines()`",
        (Kind::Str, "includes" | "has" | "include") => "write `text in s`",
        (Kind::Str, "indexOf" | "index_of" | "index") => {
            "write `s.find(text)`, which is -1 if there is none"
        }
        (Kind::Str, "replaceAll" | "replace_all" | "gsub") => "write `s.replace(old, new)`",
        (Kind::Str, "format") => "write the values into the text: f\"{name} is {age}\"",
        (Kind::Str, "encode" | "bytes" | "as_bytes" | "getBytes") => {
            "write `import bytes`, then `bytes.from_str(s)`"
        }
        (Kind::Str, "isnumeric" | "isdecimal" | "is_numeric" | "is_digit") => "write `s.isdigit()`",
        (Kind::Str, "is_alpha" | "isLetter") => "write `s.isalpha()`",
        (Kind::Str, "is_space" | "isWhitespace") => "write `s.isspace()`",
        (Kind::Str, "parse" | "toInt" | "to_int" | "to_i") => "write `int(s)` or `float(s)`",
        (Kind::Str, "toFloat" | "to_float" | "to_f") => "write `float(s)`",
        (Kind::Str, "removeprefix" | "strip_prefix") => {
            "write `s[len(prefix):] if s.starts_with(prefix) else s`"
        }
        (Kind::Str, "removesuffix" | "strip_suffix") => {
            "write `s[:len(s) - len(suffix)] if s.ends_with(suffix) else s`"
        }
        (Kind::Str, "concat" | "append" | "push" | "push_str" | "add") => "write `s + text`",
        (Kind::Str, "reverse" | "reversed" | "rev") => "write `s[::-1]`",
        (
            Kind::Map,
            "has_key" | "containsKey" | "contains_key" | "hasOwnProperty" | "includes"
            | "ContainsKey",
        ) => "write `key in m`",
        (Kind::Map, "put" | "set" | "insert" | "add" | "Add") => "write `m[key] = value`",
        (Kind::Map, "entries" | "iteritems" | "iter" | "entrySet") => "write `m.items()`",
        (Kind::Map, "keySet") => "write `m.keys()`",
        (Kind::Map, "delete" | "erase" | "del" | "discard") => "write `m.remove(key)`",
        (Kind::Map, "getOrDefault" | "get_or" | "fetch" | "unwrap_or") => {
            "write `m.get(key, default)`"
        }
        (Kind::Map, "merge" | "putAll" | "assign") => "write `m.update(other)`",
        (Kind::Map, "map" | "filter" | "sort" | "sort_by") => {
            "`m.items()` is a list of `[key, value]`, and a list has the method"
        }
        _ => return None,
    })
}

/// The end of an error for a method that a value has not: `; write ...`, or
/// "". Without a `kind`, the value can be a string, a list or a map.
pub(crate) fn method(kind: Option<Kind>, name: &str) -> String {
    if let Some(kind) = kind {
        return on(kind, name).map_or(String::new(), |fix| format!("; {fix}"));
    }
    let mut fixes: Vec<(Kind, &str)> = Vec::new();
    for kind in Kind::ALL {
        if let Some(fix) = on(kind, name) {
            if fixes.iter().all(|(_, f)| *f != fix) {
                fixes.push((kind, fix));
            }
        }
    }
    match &fixes[..] {
        [] => String::new(),
        [(_, fix)] => format!("; {fix}"),
        several => several
            .iter()
            .map(|(kind, fix)| format!("; for a {}, {fix}", kind.name()))
            .collect(),
    }
}
