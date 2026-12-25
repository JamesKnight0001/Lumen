//! How many arguments the builtin functions and the methods of lists, maps and
//! strings take. Every engine uses this table.
//!
//! `typecheck/check.rs` compares a call with it if the function, or the type
//! of the receiver, is known. Otherwise the running program does: the
//! interpreter and the VM with `check`, compiled code with the call of
//! `#types.receiver` that `receiver` writes around the receiver.

use crate::ast::{Expr, FnDef};
use crate::interp::{closest_name, kind_name, Value, LIST_METHODS, MAP_METHODS, STR_METHODS};

/// The least and the most arguments, without the receiver.
type Range = (usize, usize);

/// No most.
const ANY: usize = usize::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Str,
    List,
    Map,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Str, Kind::List, Kind::Map];

    /// The name in messages.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Str => "str",
            Kind::List => "list",
            Kind::Map => "map",
        }
    }

    /// `OBJ_*` in `runtime/lumen_rt/values.c`.
    pub fn tag(self) -> char {
        match self {
            Kind::Str => '1',
            Kind::List => '2',
            Kind::Map => '4',
        }
    }
}

/// `OBJ_STRUCT` in the runtime.
const STRUCT_TAG: char = '3';

pub fn function(name: &str) -> Option<Range> {
    Some(match name {
        // `fn_values.rs` makes one argument of several.
        "min" | "max" => (1, ANY),
        "round" | "assert" => (1, 2),
        "print" => (0, ANY),
        "int" => (1, 2),
        "len" | "str" | "float" | "ord" | "chr" | "is_digit" | "is_alpha" | "is_space"
        | "abs" | "sum" | "type" | "drop" | "likely" | "unlikely"
        | "enumerate" | "handle_get" | "handle_release" => (1, 1),
        "zip" => (2, 2),
        "input" => (0, 1),
        "range" => (1, 3),
        _ => return None,
    })
}

/// Includes the Python names of `desugar.rs`, which it replaces after the check.
pub fn method(kind: Kind, name: &str) -> Option<Range> {
    Some(match (kind, name) {
        (_, "len") => (0, 0),
        (Kind::List | Kind::Map, "copy" | "clear") => (0, 0),
        (Kind::List | Kind::Map, "remove") => (1, 1),
        (_, "contains") => (1, 1),
        (Kind::List, "reverse" | "sort" | "enumerate") => (0, 0),
        (Kind::List, "pop") => (0, 1),
        (Kind::List, "insert" | "reduce") => (2, 2),
        (Kind::List, "push" | "append" | "extend" | "index" | "count" | "join") => (1, 1),
        (Kind::List, "map" | "filter" | "flat_map" | "any" | "all" | "sort_by" | "group_by") => (1, 1),
        (Kind::List, "chunk" | "zip") => (1, 1),
        (Kind::Map, "keys" | "values" | "items") => (0, 0),
        (Kind::Map, "has" | "update") => (1, 1),
        (Kind::Map, "get" | "pop") => (1, 2),
        (Kind::Map, "setdefault") => (2, 2),
        (Kind::Str, "trim" | "strip" | "lstrip" | "rstrip") => (0, 1),
        (Kind::Str, "upper" | "lower" | "capitalize") => (0, 0),
        (Kind::Str, "swapcase" | "title" | "words" | "splitlines" | "chars" | "char_count" | "isalnum" | "isalpha" | "isdigit" | "islower" | "isspace" | "isupper") => (0, 0),
        (Kind::Str, "find") => (1, 2),
        (Kind::Str, "split" | "rsplit") => (0, 2),
        (Kind::Str, "starts_with" | "startswith" | "ends_with" | "endswith") => (1, 1),
        (Kind::Str, "count" | "rfind" | "partition" | "rpartition") => (1, 1),
        (Kind::Str, "ljust" | "rjust" | "center" | "zfill" | "join" | "repeat") => (1, 1),
        (Kind::Str, "replace") => (2, 2),
        _ => return None,
    })
}

/// What an argument of a method must be, if not every value will do.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Takes {
    Any,
    Text,
    Int,
    List,
    Map,
    Function,
}

fn takes(kind: Kind, name: &str) -> &'static [Takes] {
    use Takes::*;
    match (kind, name) {
        (Kind::List, "pop" | "insert" | "chunk") => &[Int],
        (Kind::List, "extend" | "zip") => &[List],
        (Kind::List, "join") => &[Text],
        (Kind::List, "reduce") => &[Any, Function],
        (Kind::List, _) if callback(name).is_some() => &[Function],
        (Kind::Map, "update") => &[Map],
        (Kind::Str, "join") => &[List],
        (Kind::Str, "ljust" | "rjust" | "center" | "zfill" | "repeat") => &[Int],
        (Kind::Str, "find" | "split" | "rsplit") => &[Text, Int],
        (Kind::Str, "replace") => &[Text, Text],
        (Kind::Str, _) => &[Text],
        _ => &[],
    }
}

/// Checks the types of the arguments of a method, for the interpreter and the
/// VM. `can_call` says whether a value is a function, or a struct with
/// `__call__`. The C runtime does the same with `str_arg`, `int_arg`,
/// `function_arg` and `die_argument`.
pub fn check_types(kind: Kind, name: &str, args: &[Value], mut can_call: impl FnMut(&Value) -> bool) -> Result<(), String> {
    if args.is_empty() {
        return Ok(());
    }
    for (value, want) in args.iter().zip(takes(kind, name)) {
        let (is_right, what) = match want {
            Takes::Any => continue,
            Takes::Text => (matches!(value, Value::Str(_)), "a string"),
            Takes::Int => (matches!(value, Value::Int(_)), "an int"),
            Takes::List => (matches!(value, Value::List(_)), "a list"),
            Takes::Map => (matches!(value, Value::Map(_)), "a map"),
            Takes::Function => (can_call(value), "a function"),
        };
        // A type without the method, and a wrong count, have errors of their own.
        if !is_right && method(kind, name).is_some_and(|range| fits(range, args.len())) {
            return Err(format!("{name}() takes {what}, got {}", kind_name(value)));
        }
    }
    Ok(())
}

/// How many arguments a list method gives to the function it calls.
pub fn callback(method: &str) -> Option<usize> {
    match method {
        "map" | "filter" | "flat_map" | "any" | "all" | "sort_by" | "group_by" => Some(1),
        "reduce" => Some(2),
        _ => None,
    }
}

fn fits((least, most): Range, got: usize) -> bool {
    (least..=most).contains(&got)
}

fn range((least, most): Range) -> String {
    match most - least {
        0 => format!("{least}"),
        1 => format!("{least} or {most}"),
        _ if most == ANY => format!("at least {least}"),
        _ => format!("{least} to {most}"),
    }
}

/// `what` is for example `function 'len'`.
pub fn mismatch(what: &str, want: Range, got: usize) -> String {
    format!("{what} expects {} argument(s), got {got}", range(want))
}

/// Checks a call of a function that takes `want` arguments.
pub fn check_count(what: &str, want: Range, got: usize) -> Result<(), String> {
    if fits(want, got) {
        return Ok(());
    }
    Err(mismatch(what, want, got))
}

/// The error for a call of the function `name` of the program.
pub fn wrong_function_call(name: &str, want: usize, got: usize) -> String {
    let name = crate::imports::source_name(name);
    let name = name.strip_prefix("__").unwrap_or(name);
    mismatch(&format!("function '{name}'"), (want, want), got)
}

/// The error for a call of a function value. `closure_ptr` in the runtime has
/// the same text.
pub fn wrong_value_call(want: usize, got: usize) -> String {
    mismatch("the function", (want, want), got)
}

/// Checks a call of method `m` of a struct. `got` leaves out the receiver.
pub fn check_struct_method(owner: &str, m: &FnDef, got: usize) -> Result<(), String> {
    let params = m.params.iter().filter(|p| p.name != "self");
    let least = params.clone().filter(|p| p.default.is_none()).count();
    let owner = crate::imports::source_name(owner);
    check_count(&format!("method '{}' on struct '{owner}'", m.name), (least, params.count()), got)
}

/// What to write instead, for calls that Python programmers try.
fn hint(kind: Kind, name: &str, got: usize) -> &'static str {
    match (kind, name) {
        (Kind::List, "push" | "append") if got > 1 => "; to add several values, write xs.extend([a, b])",
        (Kind::List, "sort") if got > 0 => "; to sort by a key, write xs.sort_by(f)",
        _ => "",
    }
}

/// Checks a call of a method, if this type has a method of that name.
pub fn check(kind: Kind, name: &str, got: usize) -> Result<(), String> {
    match method(kind, name) {
        Some(want) if !fits(want, got) => {
            let what = format!("method '{name}' on {}", kind.name());
            Err(mismatch(&what, want, got) + hint(kind, name, got))
        }
        _ => Ok(()),
    }
}

/// The error if no type takes `got` arguments for `name`, or `None` if one
/// does or if no builtin type has such a method.
pub fn check_unknown(name: &str, got: usize) -> Option<String> {
    let mut first = None;
    for kind in Kind::ALL {
        if method(kind, name).is_some() {
            match check(kind, name, got) {
                Ok(()) => return None,
                Err(e) => first = first.or(Some(e)),
            }
        }
    }
    first
}

/// The error for `name` on a type that has no such method.
pub fn no_method(kind: Kind, name: &str) -> String {
    let others: Vec<&str> = Kind::ALL.into_iter().filter(|k| method(*k, name).is_some()).map(Kind::name).collect();
    let start = format!("no method '{name}' on {}", kind.name());
    let foreign = crate::other_languages::method(Some(kind), name);
    if !others.is_empty() {
        return format!("{start}, only on {}{foreign}", others.join(" and "));
    }
    if !foreign.is_empty() {
        return start + &foreign;
    }
    let known = match kind {
        Kind::Str => STR_METHODS,
        Kind::List => LIST_METHODS,
        Kind::Map => MAP_METHODS,
    };
    match closest_name(name, known.iter().copied()) {
        Some(close) => format!("{start}; did you mean '{close}'?"),
        None => start,
    }
}

/// The receiver of `obj.name(got arguments)` in compiled code, if its type is
/// not known there. The value is that of `obj`, after a check that its type
/// has the method and takes the count. `structs` are those that can be meant.
///
/// The arguments of `#types.receiver` are the value, the tags of the types that
/// take the call, the name, and the messages for the others: a line with the
/// tag, for a struct its name and `;`, and the text. The runtime has the
/// messages for types without methods.
pub fn receiver(obj: &Expr, name: &str, got: usize, structs: &[(&str, &FnDef)]) -> Expr {
    let (mut tags, mut refusals) = (String::new(), String::new());
    for kind in Kind::ALL {
        let refusal = match method(kind, name) {
            Some(_) => check(kind, name, got).err(),
            None => Some(no_method(kind, name)),
        };
        match refusal {
            Some(message) => refusals.push_str(&format!("{}{message}\n", kind.tag())),
            None => tags.push(kind.tag()),
        }
    }
    let mut all_fit = !structs.is_empty();
    for (owner, m) in structs {
        if let Err(message) = check_struct_method(owner, m, got) {
            all_fit = false;
            refusals.push_str(&format!("{STRUCT_TAG}{owner};{message}\n"));
        }
    }
    if all_fit {
        tags.push(STRUCT_TAG);
    }
    let text = |s: &str| Expr::Str(std::sync::Arc::new(s.into()));
    let mut args = vec![obj.clone(), text(&tags), text(name), text(&refusals)];
    if !structs.is_empty() && !all_fit {
        // A struct that is not refused by name has the method.
        args[1] = text(&(tags + "?"));
    }
    Expr::Method { obj: Box::new(Expr::Ident("#types".into())), name: "receiver".into(), args }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_method_has_a_count_and_native_code_for_it() {
        for (kind, names) in [(Kind::List, LIST_METHODS), (Kind::Map, MAP_METHODS), (Kind::Str, STR_METHODS)] {
            for name in names {
                let (least, most) = method(kind, name).unwrap_or_else(|| panic!("{kind:?}.{name}"));
                // `desugar.rs` makes `s.words()` of `s.split()`.
                let least = if name.ends_with("split") { 1 } else { least };
                for n in least..=most {
                    assert!(crate::dispatch::dyn_builtin(name, n).is_some(), "{kind:?}.{name}/{n}");
                }
            }
        }
    }

    #[test]
    fn a_count_that_no_type_takes_is_known_without_the_type() {
        assert_eq!(check_unknown("pop", 2), None);
        assert_eq!(check_unknown("nope", 2), None);
        let message = check_unknown("pop", 3).unwrap();
        assert_eq!(message, "method 'pop' on list expects 0 or 1 argument(s), got 3");
    }
}
