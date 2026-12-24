//! What is wrong where the parser stopped, if it is the syntax of another
//! language.
use super::{is_type, keyword};
use crate::lexer::{keyword_spelling, Tok, Token};

/// A sign of another language, the token it starts at, and what to write.
type Found = (usize, String);

/// A better message for the parser's `error`, which names a line and a column.
pub(crate) fn explain(tokens: &[Token], error: &str) -> Option<String> {
    let at = token_of(tokens, error)?;
    let (start, message) = equals(tokens, at, error)
        .or_else(|| signs(tokens, at))
        .or_else(|| words(tokens, at))
        .or_else(|| words(tokens, at.checked_sub(1)?))
        .or_else(|| layout(tokens, at))?;
    let t = &tokens[start];
    Some(format!("line {}, col {}: {message}", t.line, t.start))
}

/// The token that the message "line L, col C: …" is about. The end of a line
/// is named by the end of its last token.
pub(crate) fn token_of(tokens: &[Token], error: &str) -> Option<usize> {
    let rest = error.strip_prefix("line ")?;
    let (line, rest) = rest.split_once(", col ")?;
    let (col, _) = rest.split_once(':')?;
    let (line, col): (usize, usize) = (line.parse().ok()?, col.parse().ok()?);
    let layout = |t: &Token| matches!(t.tok, Tok::Newline | Tok::Indent | Tok::Dedent);
    let here = |t: &Token| t.line == line && t.start > 0 && !layout(t);
    let exact = tokens.iter().position(|t| here(t) && t.start == col);
    exact.or_else(|| tokens.iter().rposition(|t| here(t) && t.col == col).map(|i| i + 1))
}

/// `=` where a comparison belongs, and `==` where a value is stored.
fn equals(tokens: &[Token], at: usize, error: &str) -> Option<Found> {
    let wanted = |end: &str| error.contains(&format!("expected `{end}`, found"));
    let glued = |i: usize| tokens.get(i + 1).is_some_and(|t| t.tok == Tok::Assign && t.start == tokens[i].col);
    match tokens.get(at)?.tok {
        Tok::Assign if in_condition(tokens, at) && [":", ")", "]", "}", "else"].iter().any(|end| wanted(end)) => {
            Some((at, "`=` stores a value; write `==` to compare".into()))
        }
        Tok::EqEq if wanted("=") && !glued(at) => Some((at, "`==` compares; write `=` to give a variable its value".into())),
        _ => None,
    }
}

/// Whether `at` is in the condition of a block or in brackets.
fn in_condition(tokens: &[Token], at: usize) -> bool {
    let line = tokens[..at].iter().rev().take_while(|t| !matches!(t.tok, Tok::Newline | Tok::Indent | Tok::Dedent));
    line.into_iter().any(|t| {
        matches!(t.tok, Tok::If | Tok::Elif | Tok::While | Tok::Case | Tok::Match | Tok::LParen | Tok::LBracket)
    })
}

/// Whether a statement starts at `i`.
fn starts_statement(tokens: &[Token], i: usize) -> bool {
    match i.checked_sub(1).map(|b| &tokens[b].tok) {
        None => true,
        Some(before) => matches!(before, Tok::Newline | Tok::Indent | Tok::Dedent | Tok::Semi | Tok::Colon),
    }
}

/// Signs, some of which the lexer reads as two tokens.
fn signs(tokens: &[Token], at: usize) -> Option<Found> {
    let pair = |i: usize| -> Option<(&Tok, &Tok)> {
        let (a, b) = (tokens.get(i)?, tokens.get(i + 1)?);
        (a.line == b.line && a.col == b.start).then_some((&a.tok, &b.tok))
    };
    for i in at.saturating_sub(2)..=at {
        let sign = |sign: &str, help: &str| Some((i, format!("`{sign}` is not an operator of Lumen; {help}")));
        let found = match pair(i) {
            Some((Tok::Assign, Tok::Plus)) if i + 1 == at => sign("=+", "write `x += 1` to add, or `x = 1`"),
            Some((Tok::EqEq, Tok::Assign)) => sign("===", "write `==`"),
            Some((Tok::NotEq, Tok::Assign)) => sign("!==", "write `!=`"),
            Some((Tok::Lt, Tok::Gt)) => sign("<>", "write `!=`"),
            Some((Tok::Colon, Tok::Assign)) => sign(":=", "write `let x = 1` on a line of its own for a new variable"),
            Some((Tok::Amp, Tok::Amp)) => sign("&&", "write `and`"),
            Some((Tok::Pipe, Tok::Pipe)) => sign("||", "write `or`"),
            Some((Tok::Plus, Tok::Plus)) => sign("++", "write `i += 1`"),
            Some((Tok::Minus, Tok::Minus)) => sign("--", "write `i -= 1`; a comment starts with `#`"),
            Some((Tok::Slash, Tok::Star)) => Some((i, "a comment starts with `#`, and a longer one stands between `#[` and `]#`".into())),
            Some((Tok::Star, Tok::Slash)) => Some((i, "a comment starts with `#`".into())),
            _ => None,
        };
        if found.is_some() {
            return found;
        }
        let tok = tokens.get(i).map(|t| &t.tok);
        if tok == Some(&Tok::SlashSlash) && starts_statement(tokens, i) {
            return Some((i, "a comment starts with `#`, not with `//`".into()));
        }
        if tok == Some(&Tok::Question) {
            return Some((i, "a choice between two values is written `a if condition else b`".into()));
        }
    }
    match tokens.get(at).map(|t| &t.tok)? {
        Tok::FatArrow => {
            let in_match = tokens[..at].iter().rev().take_while(|t| t.tok != Tok::Newline).any(|t| t.tok == Tok::Case);
            let help = if in_match {
                "the pattern of a `case` ends with `:`, not with `=>`"
            } else {
                "a function without a name is `fn(x) = x + 1`"
            };
            Some((at, help.into()))
        }
        Tok::Pipe => Some((at, "a function without a name is `fn(x) = x + 1`".into())),
        Tok::Plus => Some((at, "a number needs no `+` in front; delete it".into())),
        Tok::LBrace => Some((at, "a block starts with `:` and is indented, without braces".into())),
        Tok::Dot if matches!(tokens.get(at + 1).map(|t| &t.tok), Some(Tok::Int(_))) => {
            Some((at, "a number has a digit before its point, as in `0.5`".into()))
        }
        Tok::Newline | Tok::RParen | Tok::Comma
            if at > 1 && tokens[at - 1].tok == Tok::Dot && matches!(tokens[at - 2].tok, Tok::Int(_)) =>
        {
            Some((at - 2, "a number has a digit behind its point, as in `5.0`".into()))
        }
        _ => None,
    }
}

/// Words. `i` is the token of the error or the one before it.
fn words(tokens: &[Token], i: usize) -> Option<Found> {
    let next = tokens.get(i + 1).map(|t| &t.tok);
    let before = i.checked_sub(1).map(|b| &tokens[b].tok);
    let word = match &tokens.get(i)?.tok {
        Tok::Ident(word) => word.as_str(),
        Tok::With => "with",
        Tok::Do => "do",
        Tok::End => "end",
        Tok::Else if starts_statement(tokens, i) => {
            let is_case = |t: &Token| t.tok == Tok::Case || t.tok == Tok::Match;
            let head = tokens[..i].iter().rev().find(|t| {
                let layout = matches!(t.tok, Tok::Newline | Tok::Indent | Tok::Dedent);
                !layout && t.start > 0 && t.start <= tokens[i].start
            });
            return head.filter(|t| is_case(t)).map(|_| (i, "the last branch of a `match` is `case _:`".into()));
        }
        Tok::Repr if next == Some(&Tok::LParen) => return Some((i, "write `str(x)` for the text of a value".into())),
        Tok::Fn => {
            // `const fn`, `public static fn`
            return match before {
                Some(Tok::Const | Tok::Static) => {
                    let word = keyword_spelling(before?)?;
                    Some((i - 1, format!("a function starts with `fn` alone; delete `{word}`")))
                }
                Some(Tok::Ident(word)) => {
                    let help = keyword(word)?;
                    Some((i - 1, format!("`{word}` is not a word of Lumen; {help}")))
                }
                _ => None,
            };
        }
        _ => return None,
    };
    let is_name = |t: Option<&Tok>| matches!(t, Some(Tok::Ident(_)));
    // `async def`, `pub class`
    let marked = matches!(before, Some(Tok::Ident(w)) if w == "async" || w == "pub") && starts_statement(tokens, i - 1);
    let first = marked || starts_statement(tokens, i);
    if is_type(word) && is_name(next) {
        return if first {
            Some((i, "a variable starts with `let`, as in `let x = 1`, or with a type `let x: int = 1`".into()))
        } else if matches!(before, Some(Tok::Let | Tok::Mut | Tok::LParen | Tok::Comma | Tok::Const)) {
            Some((i, "a type follows the name, with a `:` between them: `x: int`".into()))
        } else {
            None
        };
    }
    let own_help = match word {
        "then" => Some("a condition ends with `:`"),
        "to" | "upto" => Some("a range is written `0..n`, without `n`, or `0..=n`"),
        "of" => Some("write `for x in xs:`"),
        "do" if first => Some("write `while true:`, and end the loop with `if not (…): break`"),
        "do" => Some("a block starts with `:`"),
        "default" | "otherwise" if first => Some("the last branch of a `match` is `case _:`"),
        "div" => Some("write `a // b`"),
        "mod" => Some("write `a % b`"),
        "xor" => Some("write `a != b` for two booleans, or `a ^ b` for integers"),
        "extends" | "implements" => Some("a struct has no parent; write `impl Trait for P:` for what several structs share"),
        "typeof" | "instanceof" => Some("`type(x)` gives the name of a type, such as \"i64\" or \"str\""),
        "begin" | "end" | "endif" | "endfor" | "fi" | "done" | "esac" if first => Some("a block ends where its indentation ends"),
        _ => None,
    };
    if let Some(help) = own_help {
        return Some((i, format!("`{word}` is not a word of Lumen; {help}")));
    }
    // These words start a statement, or stand before a value.
    let joins = matches!(word, "is" | "lambda" | "new");
    if !first && !joins {
        return None;
    }
    let help = keyword(word)?;
    Some(match word {
        // A call of these is not what is wrong.
        "print" | "assert" | "require" | "puts" | "echo" if next == Some(&Tok::LParen) => return None,
        "print" | "assert" | "yield" | "elif" => (i, help.into()),
        _ => (i, format!("`{word}` is not a word of Lumen; {help}")),
    })
}

/// Loops, `catch` and `match` that are written in another way.
fn layout(tokens: &[Token], at: usize) -> Option<Found> {
    let tok = |back: usize| at.checked_sub(back).and_then(|i| tokens.get(i)).map(|t| &t.tok);
    let start = tokens[..at.min(tokens.len())].iter().rposition(|t| t.tok == Tok::Newline).map_or(0, |i| i + 1);
    let line = &tokens[start..];
    let head = line.iter().position(|t| !matches!(t.tok, Tok::Indent | Tok::Dedent)).map_or(start, |i| start + i);
    let in_brackets = tokens.get(head).is_some_and(|t| t.tok == Tok::For)
        && matches!(tokens.get(head + 1).map(|t| &t.tok), Some(Tok::LParen));
    let c_loop = in_brackets && tokens[head..].iter().take_while(|t| t.tok != Tok::Newline).any(|t| t.tok == Tok::Semi);
    if in_brackets && !c_loop {
        return Some((head + 1, "write `for x in xs:`, without parentheses around the name".into()));
    }
    if c_loop || tok(2) == Some(&Tok::For) && tok(0) == Some(&Tok::Assign) {
        return Some((head, "a loop over numbers is written `for i in 0..n:`".into()));
    }
    if tok(1) == Some(&Tok::Catch) && tok(0) == Some(&Tok::Colon) {
        return Some((at - 1, "`catch` needs a name for the error: `catch e:`".into()));
    }
    if tok(1) == Some(&Tok::Catch) && tok(0) == Some(&Tok::LParen) {
        return Some((at, "write `catch e:`, without parentheses".into()));
    }
    None
}
