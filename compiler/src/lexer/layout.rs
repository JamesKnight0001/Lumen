//! Lines: indentation, statements that go on in the next line, brackets, and
//! the body of a `fn` that stands inside brackets.
//!
//! Between brackets, lines and indentation do not count. The exception is a
//! `fn(...):` at the end of a line: the lines below it are a block, as they
//! would be outside. The block ends where the bracket around it closes, at a
//! line that starts with `,`, or at a line indented less than its first one.

use super::*;
use std::cmp::Ordering;

/// An open bracket and where it stands.
#[derive(Clone, Copy)]
pub(super) struct Open {
    pub sign: u8,
    pub line: usize,
    pub col: usize,
}

/// The body of a `fn` inside brackets.
pub(super) struct Layout {
    /// How many brackets are open around it.
    depth: usize,
    /// How many entries of `Lexer::indents` are around it. The last of them is
    /// what the body has to be deeper than.
    indents: usize,
}

/// How wide an indentation is if a tab goes to the next multiple of `tab`.
fn width(indent: &[u8], tab: usize) -> usize {
    indent.iter().fold(0, |w, b| if *b == b'\t' { (w / tab + 1) * tab } else { w + 1 })
}

/// Which of two indentations is deeper. None if that depends on how wide a tab
/// is. Lines with only tabs and lines with only spaces can be in one file; a
/// tab counts as four spaces then.
fn order(a: &[u8], b: &[u8]) -> Option<Ordering> {
    if a.starts_with(b) || b.starts_with(a) {
        return Some(a.len().cmp(&b.len()));
    }
    let same = |indent: &[u8]| indent.windows(2).all(|p| p[0] == p[1]);
    let at = |tab| width(a, tab).cmp(&width(b, tab));
    if same(a) && same(b) {
        return Some(at(4));
    }
    let first = at(1);
    [2, 4, 8].iter().all(|tab| at(*tab) == first).then_some(first)
}

pub(super) fn closing(open: u8) -> char {
    match open {
        b'(' => ')',
        b'[' => ']',
        _ => '}',
    }
}

impl Lexer<'_> {
    /// Whether the end of a line ends a statement here.
    pub(super) fn lines_count(&self) -> bool {
        self.open.len() == self.layouts.last().map_or(0, |l| l.depth)
    }

    /// The indentation of the line of the token at `idx`, and whether the
    /// token is the first on it.
    fn indent_of(&self, idx: usize) -> (Vec<u8>, bool) {
        let token = &self.out[idx];
        let start = self.line_starts[token.line - self.first_line];
        let line = &self.src[start..];
        let len = line.iter().take_while(|b| matches!(b, b' ' | b'\t')).count();
        (line[..len].to_vec(), token.start == len + 1)
    }

    /// If the tokens so far end in the `fn(...):` of a function without a name,
    /// what its body has to be indented more than.
    fn fn_header_indent(&self) -> Option<Vec<u8>> {
        let is = |i: usize, tok: &Tok| self.out.get(i).is_some_and(|t| t.tok == *tok);
        let colon = self.out.len().checked_sub(1).filter(|i| is(*i, &Tok::Colon))?;
        let mut i = colon.checked_sub(1).filter(|i| is(*i, &Tok::RParen))?;
        let mut depth = 1;
        while depth > 0 {
            i = i.checked_sub(1)?;
            match self.out[i].tok {
                Tok::RParen | Tok::RBracket | Tok::RBrace => depth += 1,
                Tok::LParen | Tok::LBracket | Tok::LBrace => depth -= 1,
                _ => {}
            }
        }
        let header = i.checked_sub(1).filter(|i| is(*i, &Tok::Fn))?;
        let (own, first) = self.indent_of(header);
        Some(if first { own } else { self.indents.last().cloned().unwrap_or_default() })
    }

    /// At the end of a line inside brackets: the end-of-line token, if the body
    /// of a `fn` starts on the next line.
    pub(super) fn open_layout(&mut self) -> Option<Token> {
        if !self.blocks_in_brackets {
            return None;
        }
        let around = self.fn_header_indent()?;
        self.indents.push(around);
        self.layouts.push(Layout {
            depth: self.open.len(),
            indents: self.indents.len(),
        });
        self.used_layouts = true;
        self.bump_line_end();
        self.at_line_start = true;
        Some(self.mk(Tok::Newline))
    }

    /// The tokens that end the innermost body inside brackets: the first is
    /// returned, the others are pending. None if it had no lines.
    pub(super) fn close_layout(&mut self) -> Option<Token> {
        let layout = self.layouts.pop()?;
        let levels = self.indents.len() - layout.indents;
        self.indents.truncate(layout.indents - 1);
        self.at_line_start = false;
        let mut tokens = Vec::new();
        // A `,` at the end of the last line separates the function from what
        // follows it in the brackets.
        if matches!(&self.out[..], [.., comma, end] if comma.tok == Tok::Comma && end.tok == Tok::Newline) {
            self.out.pop();
            tokens.extend(self.out.pop());
        }
        tokens.extend(vec![self.mk(Tok::Dedent); levels]);
        if !matches!(self.out.last().map(|t| &t.tok), Some(Tok::Newline | Tok::Dedent)) {
            tokens.push(self.mk(Tok::Newline));
        }
        let first = tokens.pop();
        self.pending.append(&mut tokens);
        first
    }

    /// Whether the next character is a `)`, `]` or `}` that closes a bracket
    /// around the innermost body inside brackets.
    pub(super) fn closes_layout(&self) -> bool {
        !self.layouts.is_empty() && self.lines_count() && matches!(self.peek(), b')' | b']' | b'}')
    }

    /// At the start of a line whose indentation counts: skips it if it has
    /// nothing but blanks and comments, else gives the token for a change of
    /// indentation, if there is one.
    pub(super) fn handle_line(&mut self) -> Result<Option<Token>, String> {
        let from = self.pos;
        while matches!(self.peek(), b' ' | b'\t' | 0x0C) {
            self.bump();
        }
        let indent: Vec<u8> = self.src[from..self.pos].iter().copied().filter(|b| *b != 0x0C).collect();
        // A block comment can span lines. What follows it counts as if it
        // stood where the comment starts.
        while self.peek() == b'#' {
            self.skip_comment()?;
            self.skip_blanks();
        }
        self.skip_blanks();
        if self.at_line_end() {
            self.bump_line_end();
            return Ok(None);
        }
        if self.at_end() {
            return Ok(None);
        }
        self.at_line_start = false;
        self.start = (self.line, self.col);
        if !self.peek().is_ascii() || self.peek() == 0 {
            return Err(self.wrong_character());
        }
        self.change_indent(indent)
    }

    fn change_indent(&mut self, indent: Vec<u8>) -> Result<Option<Token>, String> {
        if let Some(layout) = self.layouts.last() {
            // The first line has to be deeper than what is around the body,
            // the others at least as deep as the first.
            let ends = match self.indents.get(layout.indents) {
                Some(body) => order(&indent, body) == Some(Ordering::Less),
                None => order(&indent, &self.indents[layout.indents - 1]) != Some(Ordering::Greater),
            };
            if matches!(self.peek(), b')' | b']' | b'}' | b',') || ends {
                return Ok(self.close_layout());
            }
        }
        let current = self.indents.last().expect("the file has an indentation");
        match order(&indent, current) {
            Some(Ordering::Equal) => Ok(None),
            Some(Ordering::Greater) => {
                self.indents.push(indent);
                Ok(Some(self.mk(Tok::Indent)))
            }
            Some(Ordering::Less) => {
                let mut levels = 0;
                while order(&indent, self.indents.last().expect("nothing is less than none")) == Some(Ordering::Less) {
                    self.indents.pop();
                    levels += 1;
                }
                let block = self.indents.last().expect("the file has an indentation");
                if order(&indent, block) != Some(Ordering::Equal) {
                    return Err(self.error("this line is indented less than the line above it, but it lines up with no block that is open; indent it like the block it belongs to"));
                }
                let dedent = self.mk(Tok::Dedent);
                self.pending.extend(vec![dedent.clone(); levels - 1]);
                Ok(Some(dedent))
            }
            None => Err(self.error("this line is indented with tabs and spaces in another order than the lines above it, so its depth depends on the width of a tab; indent all lines with four spaces for each block")),
        }
    }

    /// Whether the statement goes on in the next line with text, because that
    /// line starts with `.name`, `?.name` or `|>`. If so, moves there.
    pub(super) fn continue_at_member(&mut self) -> bool {
        if matches!(
            self.out.last().map(|t| &t.tok),
            None | Some(Tok::Newline | Tok::Indent | Tok::Dedent | Tok::Colon | Tok::Semi)
        ) {
            return false;
        }
        let at = |i: usize| self.src.get(i).copied().unwrap_or(0);
        let mut i = self.pos;
        let mut line = i;
        loop {
            match at(i) {
                b'\n' | b'\r' => {
                    i += 1;
                    line = i;
                }
                b' ' | b'\t' | 0x0C => i += 1,
                b'#' if at(i + 1) == b'[' => match self.src[i..].windows(2).position(|p| p == b"]#") {
                    Some(end) => i += end + 2,
                    None => return false,
                },
                b'#' => {
                    while !matches!(at(i), b'\n' | b'\r') && i < self.src.len() {
                        i += 1;
                    }
                }
                _ => break,
            }
        }
        let name = |b: u8| b.is_ascii_alphabetic() || b == b'_';
        let member = match at(i) {
            b'.' => name(at(i + 1)),
            b'?' => at(i + 1) == b'.' && name(at(i + 2)),
            b'|' => at(i + 1) == b'>',
            _ => false,
        };
        let len = self.src[line..].iter().take_while(|b| matches!(b, b' ' | b'\t')).count();
        let current = self.indents.last().map_or(&[][..], |indent| indent);
        if !member || order(&self.src[line..line + len], current) == Some(Ordering::Less) {
            return false;
        }
        while self.pos < i {
            self.bump();
        }
        true
    }

    /// At a `\`: whether the line ends right behind it. If so, moves to the
    /// next line.
    pub(super) fn continue_after_backslash(&mut self) -> bool {
        let blanks = self.src[self.pos + 1..].iter().take_while(|b| matches!(b, b' ' | b'\t' | 0x0C)).count();
        let end = self.pos + 1 + blanks;
        if self.src.get(end).is_some_and(|b| !matches!(b, b'\n' | b'\r')) {
            return false;
        }
        while self.pos < end {
            self.bump();
        }
        if !self.at_end() {
            self.bump_line_end();
        }
        true
    }

    pub(super) fn open_bracket(&mut self, sign: u8) {
        self.open.push(Open {
            sign,
            line: self.start.0,
            col: self.start.1,
        });
    }

    pub(super) fn close_bracket(&mut self, sign: char) -> Result<(), String> {
        let Some(open) = self.open.pop() else {
            self.wrong_brackets = true;
            return Err(self.error(&format!("this `{sign}` closes nothing; delete it, or add the opening bracket before it")));
        };
        if closing(open.sign) == sign {
            return Ok(());
        }
        self.wrong_brackets = true;
        // The bracket that was forgotten is the inner one, unless the outer
        // ones do not fit either.
        let (inner, want) = (open.sign as char, closing(open.sign));
        if self.open.last().is_some_and(|outer| closing(outer.sign) == sign) {
            self.start = (open.line, open.col);
            return Err(self.error(&format!("this `{inner}` is never closed; add the missing `{want}`")));
        }
        Err(self.error(&format!("this `{sign}` does not match the `{inner}` on line {}; write `{want}`", crate::srcmap::decode(open.line).1)))
    }

    /// The error for the innermost bracket that is still open at the end.
    pub(super) fn unclosed_bracket(&mut self) -> Option<String> {
        let open = *self.open.last()?;
        self.wrong_brackets = true;
        self.start = (open.line, open.col);
        let (sign, want) = (open.sign as char, closing(open.sign));
        Some(self.error(&format!("this `{sign}` is never closed; add the missing `{want}`")))
    }
}
