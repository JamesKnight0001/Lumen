//! Words and signs of Python, C and JavaScript, and what Lumen writes instead.
//!
//! They only add to an error that is reported anyway: a program may use most
//! of these words as names.
use crate::lexer::{Tok, Token};

/// What to write for a word that starts or joins a statement.
fn keyword(word: &str) -> Option<&'static str> {
    Some(match word {
        "def" | "func" | "function" | "fun" => "a function starts with `fn`: `fn f(x):`",
        "class" => "write `struct P:` for the fields and `impl P:` for the methods",
        "lambda" => "a function without a name is `fn(x) = x + 1`",
        "except" => "an error is caught with `catch e:`",
        "throw" => "an error is raised with `raise`",
        "del" => "`m.remove(key)` removes a key from a map",
        "with" | "using" => "write `defer f.close()` after opening `f`",
        "is" => "compare with `==` or `!=`",
        "elseif" | "elsif" => "write `elif`",
        "switch" => "write `match x:`",
        "foreach" => "write `for x in xs:`",
        "var" | "auto" | "int" | "float" | "double" | "char" | "bool" | "string" | "void" => {
            "a variable starts with `let`: `let x = 1`"
        }
        "global" | "nonlocal" => "a `fn` value changes the variables around it as they are, and `static` is for shared ones",
        "print" => "write `print(x)`",
        _ => return None,
    })
}

/// What to write for a name that is not defined.
pub fn undefined_name(word: &str) -> Option<&'static str> {
    Some(match word {
        "None" | "null" | "NULL" | "nullptr" | "undefined" => "write `nil`",
        "True" => "write `true`",
        "False" => "write `false`",
        "pass" => "write `nil` for a block that does nothing",
        "this" => "a method names its object: `fn area(self):`",
        "isinstance" | "typeof" => "`type(x)` gives the name of a type, such as \"i64\" or \"str\"",
        "list" => "`[]` is a list, and `xs.copy()` copies one",
        "dict" => "`{}` is a map",
        "open" => "`os.read(path)` and `os.write(path, text)` read and write a whole file",
        "printf" | "println" | "echo" => "write `print(x)`",
        "__name__" => "write `main()`: the statements outside functions run only in the file that is started",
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

/// What to write when the parser stopped at `tokens[at]`, or just behind it.
pub fn syntax_help(tokens: &[Token], at: usize) -> Option<&'static str> {
    // Behind the end of a line stands the next one, which is not to blame.
    let ends_line = |i: usize| tokens.get(i).is_some_and(|t| t.tok == Tok::Newline);
    let at = if at > 0 && ends_line(at - 1) { at - 1 } else { at };
    let tok = |i: Option<usize>| i.and_then(|i| tokens.get(i)).map(|t| &t.tok);
    let (here, before, first) = (tok(Some(at)), tok(at.checked_sub(1)), tok(at.checked_sub(2)));
    let twice = |sign: Tok| {
        let next_to = |a: usize, b: usize| {
            tokens.get(b).is_some_and(|t| t.tok == sign)
                && tokens[a].tok == sign
                && tokens[a].line == tokens[b].line
                && tokens[a].col == tokens[b].start
        };
        at >= 1 && (next_to(at - 1, at) || at >= 2 && next_to(at - 2, at - 1))
    };
    match (before, here) {
        (Some(Tok::Else), Some(Tok::If)) => return Some("write `elif`"),
        (Some(Tok::For), Some(Tok::LParen)) | (Some(Tok::LParen), _) if first == Some(&Tok::For) || before == Some(&Tok::For) => {
            return Some("write `for i in 0..n:`")
        }
        (Some(Tok::Colon), _) if first == Some(&Tok::Catch) => return Some("write `catch e:`"),
        _ => {}
    }
    if before == Some(&Tok::SlashSlash) {
        return Some("a comment starts with `#`");
    }
    if here == Some(&Tok::LBrace) {
        return Some("a block starts with `:` and is indented, without braces");
    }
    if here == Some(&Tok::FatArrow) {
        return Some("a function without a name is `fn(x) = x + 1`");
    }
    if twice(Tok::Plus) {
        return Some("write `i += 1`");
    }
    if twice(Tok::Minus) {
        return Some("write `i -= 1`");
    }
    if twice(Tok::Pipe) {
        return Some("write `or`");
    }
    if twice(Tok::Amp) {
        return Some("write `and`");
    }
    [before, here].into_iter().flatten().find_map(|t| match t {
        Tok::Ident(word) => keyword(word),
        Tok::With => keyword("with"),
        Tok::Repr => Some("write `str(x)` for the text of a value"),
        _ => None,
    })
}
