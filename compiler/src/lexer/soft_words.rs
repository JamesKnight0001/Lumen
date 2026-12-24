//! Words that the grammar needs in one place only, and that are names
//! everywhere else: `let from = 1`, `p.match(x)`, `f(union=2)`.
//!
//! The lexer reads such a word as a keyword. This pass looks at the tokens
//! around it and makes it a name unless it stands where the grammar uses it,
//! so the parser needs no exceptions.
use super::{keyword_spelling, Tok, Token};

/// What the indented block around a line holds.
#[derive(Clone, Copy, PartialEq)]
enum Block {
    /// Fields, as in `from: str`.
    Fields,
    Cases,
    Statements,
}

fn is_soft(t: &Tok) -> bool {
    matches!(
        t,
        Tok::Case
            | Tok::Do
            | Tok::Dynamic
            | Tok::End
            | Tok::ErrDefer
            | Tok::Export
            | Tok::Extern
            | Tok::From
            | Tok::Match
            | Tok::Mut
            | Tok::Repr
            | Tok::Trait
            | Tok::Union
            | Tok::Unsafe
            | Tok::Weak
            | Tok::With
    )
}

pub(super) fn settle(tokens: &mut [Token]) {
    let mut blocks = vec![Block::Statements];
    let mut line = 0;
    let mut open = 0usize;
    for i in 0..tokens.len() {
        match tokens[i].tok {
            Tok::Newline => line = i + 1,
            Tok::Indent => {
                blocks.push(block_after(tokens, i));
                line = i + 1;
            }
            Tok::Dedent => {
                if blocks.len() > 1 {
                    blocks.pop();
                }
                line = i + 1;
            }
            Tok::LParen | Tok::LBracket | Tok::LBrace => open += 1,
            Tok::RParen | Tok::RBracket | Tok::RBrace => open = open.saturating_sub(1),
            _ => {}
        }
        if !is_soft(&tokens[i].tok) {
            continue;
        }
        let block = blocks[blocks.len() - 1];
        let before = i.checked_sub(1).map(|b| &tokens[b].tok);
        let public = i == line + 1 && matches!(before, Some(Tok::Ident(w)) if w == "pub");
        let starts = i == line || public || before == Some(&Tok::Semi) || before == Some(&Tok::Colon) && open == 0;
        if !is_keyword_at(tokens, i, starts, block) {
            let word = keyword_spelling(&tokens[i].tok).unwrap_or_default();
            tokens[i].tok = Tok::Ident(word.to_string());
        }
    }
}

/// The kind of the block that the `Indent` at `at` opens.
fn block_after(tokens: &[Token], at: usize) -> Block {
    let header = tokens[..at].iter().rev().skip_while(|t| t.tok == Tok::Newline);
    for t in header.take_while(|t| !matches!(t.tok, Tok::Newline | Tok::Indent | Tok::Dedent)) {
        match t.tok {
            Tok::Struct | Tok::Union => return Block::Fields,
            Tok::Match => return Block::Cases,
            _ => {}
        }
    }
    Block::Statements
}

/// Whether the soft word at `i` is a keyword there. `starts` says that a
/// statement begins with it.
fn is_keyword_at(tokens: &[Token], i: usize, starts: bool, block: Block) -> bool {
    let next = |n: usize| tokens.get(i + n).map_or(&Tok::Eof, |t| &t.tok);
    let word = &tokens[i].tok;
    let starts = starts && (block != Block::Fields || *next(1) != Tok::Colon);
    let opens_block = starts && *next(1) == Tok::Colon;
    match word {
        Tok::Do | Tok::Dynamic | Tok::End | Tok::Weak | Tok::With => false,
        Tok::Case if block == Block::Cases => starts,
        Tok::Repr => *next(1) == Tok::LParen && is_layout_of_struct(tokens, i + 1),
        // `x.match y` is wrong in any case, and the word is a name in it.
        _ if i > 0 && tokens[i - 1].tok == Tok::Dot => false,
        _ if cannot_follow_a_name(next(1), next(2)) => true,
        Tok::From => {
            let dots = matches!(next(1), Tok::Dot | Tok::DotDot | Tok::Ellipsis);
            starts && (*next(1) == Tok::Import || dots && line_has_import(tokens, i))
        }
        Tok::Unsafe => opens_block || starts && ends_with_block(tokens, i + 1),
        Tok::ErrDefer => {
            opens_block
                || starts && matches!(next(1), Tok::If | Tok::For)
                || starts && *next(1) == Tok::LParen && !declares(tokens, "errdefer")
        }
        Tok::Trait | Tok::Union => opens_block && *next(2) == Tok::Newline,
        Tok::Match | Tok::Case => {
            let value = matches!(
                next(1),
                Tok::LParen | Tok::LBracket | Tok::LBrace | Tok::Minus | Tok::Star | Tok::Amp | Tok::Tilde
            );
            opens_block || starts && value && ends_with_block(tokens, i + 1)
        }
        _ => false,
    }
}

/// Whether a name before `t` would be an error, so that a soft word there is
/// the keyword.
fn cannot_follow_a_name(t: &Tok, after: &Tok) -> bool {
    match t {
        Tok::Not => *after != Tok::In,
        Tok::Ident(_) | Tok::Int(_) | Tok::Float(_) | Tok::Str(_) | Tok::FStr(_) => true,
        Tok::ByteStr(_) | Tok::Utf16Str(_) | Tok::True | Tok::False | Tok::Nil | Tok::SelfKw => true,
        Tok::Fn | Tok::Let | Tok::Struct | Tok::Enum | Tok::Impl | Tok::Const | Tok::Static => true,
        Tok::Raise | Tok::Return | Tok::Break | Tok::Continue | Tok::Try | Tok::While | Tok::Defer => true,
        other => is_soft(other),
    }
}

/// Whether the line has an `import`.
fn line_has_import(tokens: &[Token], from: usize) -> bool {
    tokens[from..].iter().take_while(|t| t.tok != Tok::Newline).any(|t| t.tok == Tok::Import)
}

/// Whether `(` at `open` belongs to `repr(C) struct`, also with the `struct` on
/// the next line, which the parser refuses with a better message.
fn is_layout_of_struct(tokens: &[Token], open: usize) -> bool {
    let mut depth = 0;
    let close = tokens[open..].iter().position(|t| {
        match t.tok {
            Tok::LParen => depth += 1,
            Tok::RParen => depth -= 1,
            _ => {}
        }
        depth == 0
    });
    let Some(close) = close else {
        return false;
    };
    let after = tokens[open + close + 1..].iter().find(|t| t.tok != Tok::Newline);
    after.is_some_and(|t| matches!(t.tok, Tok::Struct | Tok::Union | Tok::Enum | Tok::Repr | Tok::At))
}

/// Whether the statement goes on to a `:` outside brackets, or to a block
/// whose `:` is missing.
fn ends_with_block(tokens: &[Token], from: usize) -> bool {
    let mut open = 0;
    for (i, t) in tokens.iter().enumerate().skip(from) {
        match t.tok {
            Tok::LParen | Tok::LBracket | Tok::LBrace => open += 1,
            Tok::RParen | Tok::RBracket | Tok::RBrace if open == 0 => return false,
            Tok::RParen | Tok::RBracket | Tok::RBrace => open -= 1,
            Tok::Colon if open == 0 => return true,
            Tok::Assign | Tok::Semi | Tok::Eof if open == 0 => return false,
            Tok::Newline if open == 0 => return tokens.get(i + 1).is_some_and(|t| t.tok == Tok::Indent),
            _ => {}
        }
    }
    false
}

/// Whether the file gives `word` to a function or a variable.
fn declares(tokens: &[Token], word: &str) -> bool {
    tokens.windows(2).any(|pair| {
        matches!(pair[0].tok, Tok::Fn | Tok::Let | Tok::Mut | Tok::Import | Tok::Comma | Tok::LParen)
            && match &pair[1].tok {
                Tok::Ident(name) => name == word,
                other => keyword_spelling(other) == Some(word),
            }
    })
}

#[cfg(test)]
mod tests {
    use super::super::Lexer;

    /// The words of `source` that are keywords there.
    fn keywords(source: &str) -> Vec<&'static str> {
        let tokens = Lexer::new(source).tokenize().unwrap();
        let soft = tokens.iter().filter(|t| super::is_soft(&t.tok));
        soft.filter_map(|t| super::keyword_spelling(&t.tok)).collect()
    }

    #[test]
    fn a_soft_word_is_a_keyword_only_where_the_grammar_needs_it() {
        for (source, want) in [
            ("match (x):\n    case (1): pass\n    case -1: pass\n", &["match", "case", "case"][..]),
            ("match (x)\nmatch(x)\nmatch[0] = xs[1:2]\nmatch.x = 1\n", &[]),
            ("match match:\n    case case: pass\n", &["match", "case"]),
            ("fn f(x): match x:\n    case 1: pass\n", &["match", "case"]),
            ("for match, case in xs: pass\n", &[]),
            ("from .from import from\nfrom = 1\nfrom.x = 1\n", &["from"]),
            ("pub from a import b\n", &["from"]),
            ("extern \"C\" from \"m\":\n    fn from(x: int)\n", &["extern", "from"]),
            ("export unsafe extern \"C\" fn export(): return 1\n", &["export", "unsafe", "extern"]),
            ("unsafe:\n    f(unsafe)\nunsafe: f()\nunsafe()\n", &["unsafe", "unsafe"]),
            ("struct S:\n    unsafe: bool\n    match: int\n    union: int\n", &[]),
            ("repr(C, align(16)) union union:\n    a: int\nrepr(1)\n", &["repr", "union"]),
            ("mut mut = 1\nmut += 1\nstatic mut N: int = 0\n", &["mut", "mut"]),
            ("errdefer f()\nerrdefer (x).f()\nerrdefer = 1\n", &["errdefer", "errdefer"]),
            ("errdefer raise x\nerrdefer:\n    f()\nerrdefer if x: f()\n", &["errdefer"; 3]),
            ("fn errdefer(x): return x\nerrdefer(1)\n", &[]),
            ("trait trait:\n    fn trait(self)\n", &["trait"]),
            ("let x: dynamic = with + do + end + weak\n", &[]),
            ("x.match(1)\nf(match=1, case=2, from=3)\nlet m = {match: 1}\n", &[]),
        ] {
            assert_eq!(keywords(source), want, "{source}");
        }
    }
}
