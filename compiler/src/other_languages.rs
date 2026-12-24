//! Words and signs of Python, C, Rust and JavaScript, and what Lumen writes
//! instead.
//!
//! They only change an error that is reported anyway: a program may use most
//! of these words as names.
mod methods;
mod modules;
mod syntax;

pub(crate) use methods::method;
pub(crate) use modules::{function, module};
pub(crate) use syntax::{explain, token_of};

/// What to write for a word that starts or joins a statement.
fn keyword(word: &str) -> Option<&'static str> {
    Some(match word {
        "def" | "func" | "function" | "fun" | "proc" | "sub" | "defun" => "a function starts with `fn`: `fn f(x):`",
        "class" | "interface" | "protocol" | "record" => {
            "write `struct P:` for the fields and `impl P:` for the methods; what several structs share is a `trait`"
        }
        "lambda" => "a function without a name is `fn(x) = x + 1`",
        "except" | "rescue" => "an error is caught with `catch e:`",
        "throw" => "an error is raised with `raise`",
        "del" | "delete" => "`m.remove(key)` removes a key from a map, and `xs.pop(i)` an item from a list",
        "with" | "using" => "write `defer f.close()` after opening `f`",
        "is" => "compare with `==` or `!=`, and use `match` to ask for a variant of an enum",
        "elseif" | "elsif" | "elif" => "write `elif`",
        "switch" | "when" | "select" => "write `match x:`, with a `case` for each value",
        "foreach" => "write `for x in xs:`",
        "loop" | "repeat" | "forever" => "write `while true:`, and leave it with `break`",
        "until" => "write `while not (…):`",
        "unless" => "write `if not (…):`",
        "var" | "val" | "auto" | "local" | "my" => "a variable starts with `let`: `let x = 1`",
        "global" => "a variable that functions change is declared outside them with `static mut x: int = 0`",
        "nonlocal" => "a function inside another one can change its variables without a word before them",
        "public" => "write `pub`, as in `pub fn f(x):`",
        "private" | "protected" | "internal" => "without `pub` a name is private to its file",
        "new" => "a struct is made with its name alone: `P(1, 2)`",
        "namespace" | "module" | "package" => "a file is a module; other files `import` it by its name",
        "include" | "require" | "use" => "write `import name`, or `from name import f`",
        "assert" => "write `assert(x == 1, \"message\")`",
        "print" | "echo" | "puts" => "write `print(x)`",
        "yield" => "write `yield x`; a generator passes on another one with `for x in xs: yield x`",
        "goto" => "leave a loop with `break`, or a function with `return`",
        _ => return None,
    })
}

/// Types of C, which stand before a name there.
pub(crate) fn is_type(word: &str) -> bool {
    matches!(
        word,
        "int" | "float" | "double" | "char" | "bool" | "string" | "str" | "void" | "long" | "short" | "unsigned"
            | "signed" | "size_t" | "uint" | "byte" | "String" | "i32" | "i64" | "u8" | "u32" | "u64" | "f32" | "f64"
    )
}

/// What to write for a name that is not defined.
pub fn undefined_name(word: &str) -> Option<&'static str> {
    Some(match word {
        "None" | "null" | "NULL" | "nullptr" | "undefined" | "Null" | "none" => "write `nil`",
        "True" | "TRUE" => "write `true`",
        "False" | "FALSE" => "write `false`",
        "pass" => "`pass` is a statement of its own; write `nil` for no value",
        "this" => "a method names its object: `fn area(self):`",
        "super" => "a struct has no parent; put the other struct in a field and call its method",
        "isinstance" | "typeof" | "instanceof" => "`type(x)` gives the name of a type, such as \"i64\" or \"str\"",
        "list" => "`[]` is a list, and `xs.copy()` copies one",
        "dict" => "`{}` is a map",
        "tuple" => "a list holds several values: `[a, b]`",
        "map" => "write `xs.map(f)`, or `[f(x) for x in xs]`",
        "filter" => "write `xs.filter(f)`, or `[x for x in xs if f(x)]`",
        "reduce" => "write `xs.reduce(start, f)`",
        "pow" => "write `a ** b`",
        "divmod" => "write `a // b` and `a % b`",
        "hex" => "write f\"{x:x}\"",
        "bin" => "write f\"{x:b}\"",
        "open" => "`os.read(path)` and `os.write(path, text)` read and write a whole file",
        "printf" | "println" | "echo" | "console" | "puts" | "fmt" | "cout" => "write `print(x)`",
        "sizeof" => "write `sizeof(T)` with a type",
        "strlen" | "length" | "size" | "count" => "`len(x)` gives the length",
        "__name__" => "write `main()`: the statements outside functions run only in the file that is started",
        "bool" => "a comparison gives a boolean, as in `x != 0`",
        "set" => "`import set`, then `set.from_list(xs)` makes a set",
        "String" | "toString" | "to_string" | "strconv" => "write `str(x)`",
        "parseInt" | "atoi" | "stoi" | "Integer" => "write `int(x)`",
        "parseFloat" | "atof" => "write `float(x)`",
        "repr" => "write `str(x)` for the text of a value",
        "Math" => "write `import math`, then `math.floor(x)`",
        "JSON" => "write `import json`, then `json.parse(text)` or `json.stringify(x)`",
        "System" | "std" | "stdout" => "`print(x)` writes a line, and `import os` gives files, arguments and the environment",
        "sys" => "`import os` gives `os.user_args()` and `os.exit(code)`",
        "hasattr" | "getattr" | "setattr" => "a struct has the same fields in every value; a map holds changing names: `\"a\" in m`",
        "format" => "write f\"{x:.2f}\"",
        "exit" | "quit" => "`import os`, then `os.exit(0)` ends the program",
        "id" => "`==` compares values",
        "next" | "iter" => "write `for x in xs:`",
        "Exception" | "ValueError" | "TypeError" | "RuntimeError" | "KeyError" | "IndexError" | "Error" => {
            "any value can be raised: `raise \"what is wrong\"`"
        }
        _ => return keyword(word),
    })
}

/// The message for a name that is not defined, after the name.
pub fn undefined_help(word: &str, otherwise: &str) -> String {
    match undefined_name(word) {
        Some(help) => format!("; {help}"),
        None => format!(" - {otherwise}"),
    }
}
