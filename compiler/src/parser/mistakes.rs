//! What to do about a token that cannot stand where it is.
//!
//! The parser says what it expected and what it found. This module adds the
//! fix for the mistakes that are common.
use crate::lexer::{Tok, Token};
use crate::other_languages;

/// The parser's `error` with a column and with the fix. `pos` is the token at
/// which the parser stopped.
pub(super) fn explain(tokens: &[Token], pos: usize, error: String) -> String {
    let error = with_column(tokens, pos, error);
    let unexpected = error.contains(": expected ") || error.contains("is a keyword and cannot be used as a name");
    if !unexpected {
        return error;
    }
    if let Some(better) = other_languages::explain(tokens, &error) {
        return better;
    }
    if error.contains("; ") {
        return error;
    }
    match other_languages::token_of(tokens, &error).and_then(|at| fix(tokens, at, &error)) {
        Some(help) => format!("{error}; {help}"),
        None => error,
    }
}

/// `error` with the place where the parser stopped, if it names none.
fn with_column(tokens: &[Token], pos: usize, error: String) -> String {
    let at = &tokens[pos.min(tokens.len() - 1)];
    let shown = |line: usize| crate::srcmap::decode(line).1;
    let (line, text) = match error.strip_prefix("line ").and_then(|rest| rest.split_once(": ")) {
        Some((place, _)) if place.contains("col ") => return error,
        Some((line, text)) => match line.parse::<usize>() {
            Ok(line) => (line, text),
            Err(_) => return error,
        },
        None => (at.line, error.as_str()),
    };
    // A check may look back at a statement that is read already.
    let same_line = |t: &&Token| shown(t.line) == shown(line) && t.start > 0;
    let token = Some(at).filter(same_line).or_else(|| tokens.iter().find(same_line));
    match token {
        Some(t) => format!("line {line}, col {}: {text}", t.start),
        None => error,
    }
}

fn is_layout(t: &Tok) -> bool {
    matches!(t, Tok::Newline | Tok::Indent | Tok::Dedent | Tok::Eof)
}

/// Whether `t` can start a value.
fn starts_value(t: &Tok) -> bool {
    matches!(
        t,
        Tok::Ident(_) | Tok::Int(_) | Tok::Float(_) | Tok::Str(_) | Tok::True | Tok::False | Tok::Nil | Tok::LBrace | Tok::SelfKw
    )
}

/// The fix for `error`, which is about the token `at`.
fn fix(tokens: &[Token], at: usize, error: &str) -> Option<String> {
    let found = &tokens.get(at)?.tok;
    let before = at.checked_sub(1).map(|i| &tokens[i].tok);
    let expected = |what: &str| error.contains(&format!("expected {what}, found"));
    let line = first_of_line(tokens, at);
    let head = &tokens[line].tok;
    if expected("an expression") {
        return match found {
            Tok::Import | Tok::From => {
                Some("an `import` stands at the start of a file, outside functions and blocks".into())
            }
            Tok::Struct | Tok::Enum | Tok::Trait | Tok::Impl | Tok::Extern | Tok::Union => {
                Some("a declaration stands outside functions and blocks".into())
            }
            Tok::Colon if before == Some(&Tok::Case) => Some("write the value to compare with before the `:`, or `case _:`".into()),
            Tok::Colon if matches!(before, Some(Tok::If | Tok::Elif | Tok::While)) => {
                Some("write a condition before the `:`".into())
            }
            Tok::Colon if matches!(before, Some(Tok::Match | Tok::In)) => Some("write a value before the `:`".into()),
            Tok::Comma => Some("a value is missing before this `,`, or the `,` is one too many".into()),
            t if is_layout(t) && before == Some(&Tok::Raise) => {
                Some("`raise` needs a value; in a `catch e:` block, `raise e` passes the error on".into())
            }
            t if is_layout(t) => Some("write the missing value here; a line can go on inside brackets or after `\\`".into()),
            Tok::RParen | Tok::RBracket | Tok::RBrace | Tok::Colon => Some(format!("a value is missing before this {found}")),
            Tok::If => Some("a choice between two values is written `a if x else b`".into()),
            Tok::For => Some("a list is built with `[x * 2 for x in xs]`".into()),
            Tok::Match => Some("`match` is a statement and has no value; `return` or assign in each `case`".into()),
            t if crate::lexer::keyword_spelling(t).is_some() => Some(format!("{found} is a keyword and is no value")),
            _ => Some("a value is missing before it".into()),
        };
    }
    if expected("`)`") && *found == Tok::For {
        return Some("a list is built with square brackets, as in `[x * 2 for x in xs]`".into());
    }
    if expected("`)`") && *found == Tok::Colon && before_params(tokens, at) {
        return Some("only a function with a name can have types, as in `fn f(x: int) = x + 1`".into());
    }
    if expected("`else`") {
        return Some("a choice needs both values, as in `a if x else b`".into());
    }
    for close in ["`)`", "`]`", "`}`"] {
        if expected(close) && starts_value(found) {
            let declares = *head == Tok::Fn || matches!(tokens.get(line + 1).map(|t| &t.tok), Some(Tok::Fn));
            if declares && matches!(found, Tok::Ident(word) if other_languages::is_type(word)) {
                return Some("a type follows the name, with a `:` between them, as in `x: int`".into());
            }
            return Some(if declares && close == "`)`" {
                "parameters are separated by `,`".into()
            } else {
                "an operator or a `,` is missing before it".into()
            });
        }
    }
    if expected("`:`") {
        return match (head, found) {
            (Tok::Struct, Tok::LParen) => {
                Some("a struct has no parent; put the other struct in a field, or share methods with a `trait`".into())
            }
            (Tok::Static, _) => Some("a `static` has a type and a value, as in `static mut n: int = 0`".into()),
            (Tok::Catch, Tok::As) => Some("a `catch` takes every error; write `catch e:` and test `e` in the block".into()),
            (_, Tok::Assign) => Some("a field has a type, as in `x: int = 1`".into()),
            (Tok::Case, Tok::Comma) => Some("several values of one case are written `case 1 | 2:`".into()),
            (_, t) if is_layout(t) => None,
            (_, Tok::Comma | Tok::RBrace) => Some("a map holds a key and a value, as in `{\"a\": 1}`".into()),
            (Tok::Ident(_), Tok::Ident(_)) => Some("a type follows the name of a field, as in `x: int`".into()),
            _ => None,
        };
    }
    if expected("`(`") {
        return Some(match before {
            Some(Tok::Fn) => "a function without a name is `fn(x) = x + 1`".into(),
            _ => "parentheses follow the name of a function, also without parameters, as in `fn f():`".into(),
        });
    }
    if expected("`fn`") && *found != Tok::Fn {
        return Some(match error_block(tokens, line) {
            _ if *head == Tok::Unsafe && is_layout(found) => "a block starts with `unsafe:`".into(),
            Some(Tok::Impl) => "`impl` holds methods only; a field stands in the `struct`".into(),
            Some(Tok::Trait) => "a trait holds methods only, as in `fn area(self)`".into(),
            _ => return None,
        });
    }
    if expected("the end of the line") {
        return match found {
            Tok::Colon if *head == Tok::Fn || tokens.get(line + 1).map(|t| &t.tok) == Some(&Tok::Fn) => {
                Some("the type of the result follows `->`, as in `fn f(x) -> int:`".into())
            }
            Tok::Colon if tokens.get(at + 1).is_some_and(|t| t.tok == Tok::Colon) => {
                Some("a member of a module follows `.`, as in `math.sin`".into())
            }
            _ if matches!(before, Some(Tok::Ident(word)) if word == "pub") => {
                Some("`pub` stands before `fn`, `struct`, `enum`, `trait`, `const` or `import`".into())
            }
            Tok::Assign => Some("a statement gives a value to one name; write one line for each".into()),
            Tok::Colon if matches!(head, Tok::Ident(_)) && line + 1 == at => {
                Some("a variable with a type starts with `let`, as in `let x: int = 1`".into())
            }
            Tok::Colon => Some("only a line that starts a block ends with `:`".into()),
            t if starts_value(t) => Some("an operator or a `,` is missing before it, or it belongs on a new line".into()),
            _ => None,
        };
    }
    if expected("`=`") && is_layout(found) {
        return Some("give the variable its first value, as in `let x = 0`".into());
    }
    if expected("`in`") && before == Some(&Tok::Not) {
        return Some("the operator is `not in`, as in `x not in xs`".into());
    }
    if expected("`in`") {
        return Some("a loop is written `for x in xs:`".into());
    }
    if expected("`import`") {
        return Some("name what to import, as in `from math import sin`".into());
    }
    if expected("a name") {
        return match found {
            Tok::Str(_) if *head == Tok::Import => Some("a module is imported by its name alone, as in `import math`".into()),
            Tok::Comma => Some("write each one on a line of its own, without `,`".into()),
            Tok::Assign if *head != Tok::Let && error_block(tokens, line) == Some(&Tok::Enum) => {
                Some("a variant of an `enum` has no number; write its name alone".into())
            }
            Tok::Int(_) | Tok::Float(_) | Tok::Str(_) => Some("a name starts with a letter or `_`".into()),
            _ => None,
        };
    }
    if error.contains("is a keyword and cannot be used as a name") {
        return match (before, found) {
            (Some(Tok::Let), Tok::Mut) => Some("a variable that changes is written `mut x = 1`, without `let`".into()),
            (_, Tok::Fn) if error_block(tokens, line) == Some(&Tok::Struct) => {
                Some("methods stand in a block of their own: `impl P:`".into())
            }
            _ => None,
        };
    }
    None
}

/// Whether `at` follows the first name in the parentheses of a `fn (`.
fn before_params(tokens: &[Token], at: usize) -> bool {
    let open = tokens[..at].iter().rposition(|t| t.tok == Tok::LParen);
    open.and_then(|i| i.checked_sub(1)).is_some_and(|i| tokens[i].tok == Tok::Fn)
}

/// The first token of the line of `at`.
fn first_of_line(tokens: &[Token], at: usize) -> usize {
    let start = tokens[..at].iter().rposition(|t| is_layout(&t.tok)).map_or(0, |i| i + 1);
    start.min(at)
}

/// The keyword of the block that the line starting at `line` is in.
fn error_block(tokens: &[Token], line: usize) -> Option<&Tok> {
    let mut depth = 0;
    for i in (0..line).rev() {
        match tokens[i].tok {
            Tok::Dedent => depth += 1,
            Tok::Indent if depth > 0 => depth -= 1,
            Tok::Indent => {
                let head = first_of_line(tokens, i.saturating_sub(1));
                let is_pub = matches!(&tokens[head].tok, Tok::Ident(w) if w == "pub");
                return tokens.get(head + usize::from(is_pub)).map(|t| &t.tok);
            }
            _ => {}
        }
    }
    None
}
