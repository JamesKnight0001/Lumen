//! Hand-written lexer for Lumen. Turns source bytes into tokens, and crucially
//! implements the off-side rule: it tracks an indentation stack and emits
//! synthetic Indent/Dedent/Newline tokens so the parser can treat blocks like
//! braces. Parens/brackets suppress that so expressions can wrap across lines.
#![allow(dead_code)]
use crate::raw_bytes::{push_byte, push_char};
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Int(i64),
    Float(f64),
    Str(String),
    FStr(String),
    ByteStr(Vec<u8>),
    Utf16Str(Vec<u16>),
    Ident(String),

    Let,
    Mut,
    Fn,
    If,
    Elif,
    Else,
    For,
    In,
    While,
    Return,
    Match,
    Case,
    Struct,
    Enum,
    Trait,
    Impl,
    Import,
    From,
    As,
    Const,
    Export,
    Extern,
    Repr,
    Unsafe,
    Union,
    Static,
    TypeKw,
    Dynamic,
    Weak,
    And,
    Or,
    Not,
    True,
    False,
    Nil,
    Break,
    Continue,
    Try,
    Catch,
    Raise,
    Defer,
    ErrDefer,
    Do,
    End,
    SelfKw,
    With,

    Plus,
    Minus,
    Star,
    StarStar,
    Slash,
    Percent,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    EqEq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    Assign,
    Colon,
    Comma,
    Dot,
    Arrow,
    FatArrow,
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    DotDot,
    DotDotEq,
    Ellipsis,
    Semi,
    At,
    AtEq,
    Amp,
    Pipe,
    PipeGt,
    Question,
    QuestionDot,
    QuestionQuestion,
    QuestionQuestionEq,
    Caret,
    Tilde,
    Shl,
    Shr,
    AmpEq,
    PipeEq,
    CaretEq,
    ShlEq,
    ShrEq,
    PercentEq,
    SlashSlash,
    SlashSlashEq,
    StarStarEq,

    Newline,
    Indent,
    Dedent,
    Eof,
}

/// The token as a reader of an error message knows it.
impl fmt::Display for Tok {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let symbol = match self {
            Tok::Int(n) => return write!(f, "`{n}`"),
            Tok::Float(x) => return write!(f, "`{x}`"),
            Tok::Ident(n) => return write!(f, "`{n}`"),
            Tok::Str(_) | Tok::FStr(_) | Tok::ByteStr(_) | Tok::Utf16Str(_) => return f.write_str("a string"),
            Tok::Newline => return f.write_str("the end of the line"),
            Tok::Indent => return f.write_str("an indented block"),
            Tok::Dedent => return f.write_str("the end of the block"),
            Tok::Eof => return f.write_str("the end of the file"),
            Tok::SelfKw => "self",
            Tok::TypeKw => "type",
            Tok::Plus => "+",
            Tok::Minus => "-",
            Tok::Star => "*",
            Tok::StarStar => "**",
            Tok::Slash => "/",
            Tok::Percent => "%",
            Tok::PlusEq => "+=",
            Tok::MinusEq => "-=",
            Tok::StarEq => "*=",
            Tok::SlashEq => "/=",
            Tok::EqEq => "==",
            Tok::NotEq => "!=",
            Tok::Lt => "<",
            Tok::LtEq => "<=",
            Tok::Gt => ">",
            Tok::GtEq => ">=",
            Tok::Assign => "=",
            Tok::Colon => ":",
            Tok::Comma => ",",
            Tok::Dot => ".",
            Tok::Arrow => "->",
            Tok::FatArrow => "=>",
            Tok::LParen => "(",
            Tok::RParen => ")",
            Tok::LBracket => "[",
            Tok::RBracket => "]",
            Tok::LBrace => "{",
            Tok::RBrace => "}",
            Tok::DotDot => "..",
            Tok::DotDotEq => "..=",
            Tok::Ellipsis => "...",
            Tok::Semi => ";",
            Tok::At => "@",
            Tok::AtEq => "@=",
            Tok::Amp => "&",
            Tok::Pipe => "|",
            Tok::PipeGt => "|>",
            Tok::Question => "?",
            Tok::QuestionDot => "?.",
            Tok::QuestionQuestion => "??",
            Tok::QuestionQuestionEq => "??=",
            Tok::Caret => "^",
            Tok::Tilde => "~",
            Tok::Shl => "<<",
            Tok::Shr => ">>",
            Tok::AmpEq => "&=",
            Tok::PipeEq => "|=",
            Tok::CaretEq => "^=",
            Tok::ShlEq => "<<=",
            Tok::ShrEq => ">>=",
            Tok::PercentEq => "%=",
            Tok::SlashSlash => "//",
            Tok::SlashSlashEq => "//=",
            Tok::StarStarEq => "**=",
            // Every other token is a keyword, spelled like its variant.
            keyword => return write!(f, "`{}`", format!("{keyword:?}").to_lowercase()),
        };
        write!(f, "`{symbol}`")
    }
}

#[derive(Debug, Clone)]
pub struct Token {
    pub tok: Tok,
    pub line: usize,
    /// Where the token ends: the 1-based byte column after it.
    pub col: usize,
    /// The 1-based byte column where it starts, 0 if that is on another line
    /// or the token has no text.
    pub start: usize,
}

pub struct Lexer<'a> {
    src: &'a [u8],
    pos: usize,
    line: usize,
    col: usize,
    /// Line and column where the current token starts.
    start: (usize, usize),
    indents: Vec<usize>,
    pending: Vec<Token>,
    at_line_start: bool,
    // Depth of open (), [], {}. While > 0 we ignore newlines and indentation so
    // bracketed expressions can span lines without emitting layout tokens.
    paren_depth: i32,
}

fn keyword(s: &str) -> Option<Tok> {
    Some(match s {
        "let" => Tok::Let,
        "mut" => Tok::Mut,
        "fn" => Tok::Fn,
        "if" => Tok::If,
        "elif" => Tok::Elif,
        "else" => Tok::Else,
        "for" => Tok::For,
        "in" => Tok::In,
        "while" => Tok::While,
        "return" => Tok::Return,
        "match" => Tok::Match,
        "case" => Tok::Case,
        "struct" => Tok::Struct,
        "enum" => Tok::Enum,
        "trait" => Tok::Trait,
        "impl" => Tok::Impl,
        "import" => Tok::Import,
        "from" => Tok::From,
        "as" => Tok::As,
        "const" => Tok::Const,
        "export" => Tok::Export,
        "extern" => Tok::Extern,
        "repr" => Tok::Repr,
        "unsafe" => Tok::Unsafe,
        "union" => Tok::Union,
        "static" => Tok::Static,
        "dynamic" => Tok::Dynamic,
        "weak" => Tok::Weak,
        "and" => Tok::And,
        "or" => Tok::Or,
        "not" => Tok::Not,
        "true" => Tok::True,
        "false" => Tok::False,
        "nil" => Tok::Nil,
        "break" => Tok::Break,
        "continue" => Tok::Continue,
        "try" => Tok::Try,
        "catch" => Tok::Catch,
        "raise" => Tok::Raise,
        "defer" => Tok::Defer,
        "errdefer" => Tok::ErrDefer,
        "do" => Tok::Do,
        "end" => Tok::End,
        "self" => Tok::SelfKw,
        "with" => Tok::With,
        _ => return None,
    })
}

/// Every keyword, for error messages that name one.
const KEYWORDS: &[&str] = &["let", "mut", "fn", "if", "elif", "else", "for", "in", "while", "return", "match", "case", "struct", "enum", "trait", "impl", "import", "from", "as", "const", "export", "extern", "repr", "unsafe", "union", "static", "dynamic", "weak", "and", "or", "not", "true", "false", "nil", "break", "continue", "try", "catch", "raise", "defer", "errdefer", "do", "end", "self", "with"];

/// Whether `s` is reserved and cannot name a declaration, field or parameter.
pub fn is_keyword(s: &str) -> bool {
    keyword(s).is_some()
}

/// The spelling of a keyword token, e.g. `end` for `Tok::End`.
pub fn keyword_spelling(t: &Tok) -> Option<&'static str> {
    KEYWORDS.iter().copied().find(|k| keyword(k).as_ref() == Some(t))
}

impl<'a> Lexer<'a> {
    /// Number lines from `base + 1` (imported modules; see `srcmap`).
    pub fn with_line_base(mut self, base: usize) -> Self {
        self.line = base + 1;
        self
    }

    pub fn new(src: &'a str) -> Self {
        let bytes = src.as_bytes();
        // A UTF-8 BOM is a file-format marker, not source text. Windows editors
        // add it routinely; accepting it costs nothing and avoids a lex error.
        let pos = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
            3
        } else {
            0
        };
        Lexer {
            src: bytes,
            pos,
            line: 1,
            col: 1,
            start: (0, 0),
            indents: vec![0],
            pending: Vec::new(),
            at_line_start: true,
            paren_depth: 0,
        }
    }

    fn peek(&self) -> u8 {
        if self.pos < self.src.len() {
            self.src[self.pos]
        } else {
            0
        }
    }
    fn peek2(&self) -> u8 {
        if self.pos + 1 < self.src.len() {
            self.src[self.pos + 1]
        } else {
            0
        }
    }
    fn bump(&mut self) -> u8 {
        let c = self.peek();
        self.pos += 1;
        if c == b'\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        c
    }

    pub fn tokenize(mut self) -> Result<Vec<Token>, String> {
        let mut out = Vec::new();
        loop {
            let t = self.next_token()?;
            let eof = t.tok == Tok::Eof;
            out.push(t);
            if eof {
                break;
            }
        }
        Ok(out)
    }

    fn mk(&self, tok: Tok) -> Token {
        Token {
            tok,
            line: self.line,
            col: self.col,
            start: if self.start.0 == self.line { self.start.1 } else { 0 },
        }
    }

    fn next_token(&mut self) -> Result<Token, String> {
        self.start = (0, 0);
        if let Some(t) = self.pending.pop() {
            return Ok(t);
        }

        while self.at_line_start && self.paren_depth == 0 {
            let before = self.at_line_start;
            if let Some(t) = self.handle_line()? {
                return Ok(t);
            }

            if before && !self.at_line_start {
                break;
            }

            if self.peek() == 0 {
                break;
            }
        }

        loop {
            let c = self.peek();
            if c == b' ' || c == b'\t' || c == b'\r' {
                self.bump();
            } else if c == b'\n' && self.paren_depth > 0 {
                // Newlines inside brackets are insignificant. Eat them here in
                // the skip loop instead of recursing: a file with hundreds of
                // thousands of newlines inside one bracket expression must not
                // overflow the stack (ROB-1).
                self.bump();
            } else if c == b'#' {
                if self.peek2() == b'[' {
                    self.skip_block()?;
                } else {
                    while self.pos < self.src.len() && self.peek() != b'\n' {
                        self.bump();
                    }
                }
            } else {
                break;
            }
        }

        self.start = (self.line, self.col);
        let c = self.peek();
        if c == 0 {
            // At end of input, flush any still-open indentation as Dedents
            // before the final Eof so the parser sees balanced blocks.
            if self.indents.len() > 1 {
                self.indents.pop();
                return Ok(self.mk(Tok::Dedent));
            }
            return Ok(self.mk(Tok::Eof));
        }

        if c == b'\n' {
            // Only reachable with paren_depth == 0 now; bracketed newlines were
            // already consumed by the skip loop above.
            self.bump();
            self.at_line_start = true;
            return Ok(self.mk(Tok::Newline));
        }

        // f"..." / r"..." / b"..." / u"..." / rf"..." / fr"..." / rb"..." prefixes.
        if c.is_ascii_alphabetic() || c == b'_' {
            let p2 = self.peek2();
            let p3 = self.src.get(self.pos + 2).copied().unwrap_or(0);
            if matches!(c, b'r' | b'R') && matches!(p2, b'f' | b'F') && (p3 == b'"' || p3 == b'\'')
            {
                self.bump();
                self.bump();
                return self.lex_raw_fstring();
            }
            if matches!(c, b'f' | b'F') && matches!(p2, b'r' | b'R') && (p3 == b'"' || p3 == b'\'')
            {
                self.bump();
                self.bump();
                return self.lex_raw_fstring();
            }
            if matches!(c, b'r' | b'R') && matches!(p2, b'b' | b'B') && (p3 == b'"' || p3 == b'\'')
            {
                self.bump();
                self.bump();
                return self.lex_raw_bytes();
            }
            if (c == b'f' || c == b'F') && (p2 == b'"' || p2 == b'\'') {
                self.bump();
                return self.lex_string(true);
            }
            if (c == b'b' || c == b'B') && (p2 == b'"' || p2 == b'\'') {
                self.bump();
                return self.lex_byte_string(false);
            }
            if (c == b'u' || c == b'U') && (p2 == b'"' || p2 == b'\'') {
                self.bump();
                return self.lex_byte_string(true);
            }
            if (c == b'r' || c == b'R') && (p2 == b'"' || p2 == b'\'') {
                self.bump();
                return self.lex_raw_string();
            }
            let start = self.pos;
            while self.peek().is_ascii_alphanumeric() || self.peek() == b'_' {
                self.bump();
            }
            let s = std::str::from_utf8(&self.src[start..self.pos])
                .unwrap()
                .to_string();
            if let Some(kw) = keyword(&s) {
                return Ok(self.mk(kw));
            }
            return Ok(self.mk(Tok::Ident(s)));
        }

        if c.is_ascii_digit() {
            return self.lex_number();
        }

        if c == b'"' || c == b'\'' {
            return self.lex_string(false);
        }

        self.bump();
        let tok = match c {
            b'+' => {
                if self.peek() == b'=' {
                    self.bump();
                    Tok::PlusEq
                } else {
                    Tok::Plus
                }
            }
            b'-' => {
                if self.peek() == b'>' {
                    self.bump();
                    Tok::Arrow
                } else if self.peek() == b'=' {
                    self.bump();
                    Tok::MinusEq
                } else {
                    Tok::Minus
                }
            }
            b'*' => {
                if self.peek() == b'*' {
                    self.bump();
                    if self.peek() == b'=' {
                        self.bump();
                        Tok::StarStarEq
                    } else {
                        Tok::StarStar
                    }
                } else if self.peek() == b'=' {
                    self.bump();
                    Tok::StarEq
                } else {
                    Tok::Star
                }
            }
            b'/' => {
                if self.peek() == b'/' {
                    self.bump();
                    if self.peek() == b'=' {
                        self.bump();
                        Tok::SlashSlashEq
                    } else {
                        Tok::SlashSlash
                    }
                } else if self.peek() == b'=' {
                    self.bump();
                    Tok::SlashEq
                } else {
                    Tok::Slash
                }
            }
            b'%' => {
                if self.peek() == b'=' {
                    self.bump();
                    Tok::PercentEq
                } else {
                    Tok::Percent
                }
            }
            b'&' => {
                if self.peek() == b'=' {
                    self.bump();
                    Tok::AmpEq
                } else {
                    Tok::Amp
                }
            }
            b'|' => {
                if self.peek() == b'=' {
                    self.bump();
                    Tok::PipeEq
                } else if self.peek() == b'>' {
                    self.bump();
                    Tok::PipeGt
                } else {
                    Tok::Pipe
                }
            }
            b'?' => {
                if self.peek() == b'?' {
                    self.bump();
                    if self.peek() == b'=' {
                        self.bump();
                        Tok::QuestionQuestionEq
                    } else {
                        Tok::QuestionQuestion
                    }
                } else if self.peek() == b'.' {
                    self.bump();
                    Tok::QuestionDot
                } else {
                    Tok::Question
                }
            }
            b'^' => {
                if self.peek() == b'=' {
                    self.bump();
                    Tok::CaretEq
                } else {
                    Tok::Caret
                }
            }
            b'~' => Tok::Tilde,
            b'@' => {
                if self.peek() == b'=' {
                    self.bump();
                    Tok::AtEq
                } else {
                    Tok::At
                }
            }
            b'(' => {
                self.paren_depth += 1;
                Tok::LParen
            }
            b')' => {
                self.paren_depth = self.paren_depth.saturating_sub(1);
                Tok::RParen
            }
            b'[' => {
                self.paren_depth += 1;
                Tok::LBracket
            }
            b']' => {
                self.paren_depth = self.paren_depth.saturating_sub(1);
                Tok::RBracket
            }
            b'{' => {
                self.paren_depth += 1;
                Tok::LBrace
            }
            b'}' => {
                self.paren_depth = self.paren_depth.saturating_sub(1);
                Tok::RBrace
            }
            b':' => Tok::Colon,
            b',' => Tok::Comma,
            b'.' => {
                if self.peek() == b'.' {
                    self.bump();
                    if self.peek() == b'.' {
                        self.bump();
                        Tok::Ellipsis
                    } else if self.peek() == b'=' {
                        self.bump();
                        Tok::DotDotEq
                    } else {
                        Tok::DotDot
                    }
                } else {
                    Tok::Dot
                }
            }
            b'=' => {
                if self.peek() == b'=' {
                    self.bump();
                    Tok::EqEq
                } else if self.peek() == b'>' {
                    self.bump();
                    Tok::FatArrow
                } else {
                    Tok::Assign
                }
            }
            b'!' => {
                if self.peek() == b'=' {
                    self.bump();
                    Tok::NotEq
                } else {
                    return Err(format!("line {}: unexpected '!'; write `not`", self.line));
                }
            }
            b'<' => {
                if self.peek() == b'=' {
                    self.bump();
                    Tok::LtEq
                } else if self.peek() == b'<' {
                    self.bump();
                    if self.peek() == b'=' {
                        self.bump();
                        Tok::ShlEq
                    } else {
                        Tok::Shl
                    }
                } else {
                    Tok::Lt
                }
            }
            b'>' => {
                if self.peek() == b'=' {
                    self.bump();
                    Tok::GtEq
                } else if self.peek() == b'>' {
                    self.bump();
                    if self.peek() == b'=' {
                        self.bump();
                        Tok::ShrEq
                    } else {
                        Tok::Shr
                    }
                } else {
                    Tok::Gt
                }
            }
            b';' => Tok::Semi,
            _ => {
                return Err(format!(
                    "line {}: unexpected character {:?}",
                    self.line, c as char
                ))
            }
        };
        Ok(self.mk(tok))
    }

    // Skip a `#[ ... ]#` block comment, delimiters included, across any number
    // of lines. Cursor must be on the opening `#`; unterminated runs to EOF.
    fn skip_block(&mut self) -> Result<(), String> {
        let start_line = self.line;
        self.bump(); // #
        self.bump(); // [
        while self.pos < self.src.len() {
            if self.peek() == b']' && self.peek2() == b'#' {
                self.bump();
                self.bump();
                return Ok(());
            }
            self.bump();
        }
        Err(format!("line {start_line}: unterminated block comment"))
    }

    // At line start: measure indent width, skip blank/comment-only lines, else
    // emit the layout token (Indent/Dedent/none) for this line.
    fn handle_line(&mut self) -> Result<Option<Token>, String> {
        let mut width = 0usize;
        let mut has_space = false;
        let mut has_tab = false;
        loop {
            match self.peek() {
                b' ' => {
                    has_space = true;
                    width += 1;
                    self.bump();
                }
                b'\t' => {
                    has_tab = true;
                    width += 4;
                    self.bump();
                }
                _ => break,
            }
        }
        if has_space && has_tab {
            return Err(format!(
                "line {}: mixed tabs and spaces in indentation",
                self.line
            ));
        }

        let c = self.peek();
        // A block comment can span lines, so `#[` consumes through its `]#` even
        // across newlines, unlike a `#` line comment.
        if c == b'#' && self.peek2() == b'[' {
            self.skip_block()?;
            // Skip trailing space; if the line is now empty it carries no layout,
            // otherwise emit indent and let the caller tokenize the rest.
            while self.peek() == b' ' || self.peek() == b'\t' || self.peek() == b'\r' {
                self.bump();
            }
            let after = self.peek();
            if after == b'\n' {
                self.bump();
                self.at_line_start = true;
                return Ok(None);
            }
            if after == 0 {
                self.at_line_start = true;
                return Ok(None);
            }
            self.at_line_start = false;
            return self.emit_indent(width);
        }
        if c == b'\r' {
            while self.peek() == b'\r' {
                self.bump();
            }
        }
        let c = self.peek();
        if c == b'\n' || c == b'#' || c == 0 {
            if c == b'\n' {
                self.bump();
            } else if c == b'#' {
                while self.pos < self.src.len() && self.peek() != b'\n' {
                    self.bump();
                }
                if self.peek() == b'\n' {
                    self.bump();
                }
            }

            self.at_line_start = true;
            return Ok(None);
        }

        self.at_line_start = false;
        self.emit_indent(width)
    }

    // Emit the layout token for `width` vs the indent stack: Indent, Dedent(s),
    // or none. Shared so handle_line can reuse it after a leading block comment.
    fn emit_indent(&mut self, width: usize) -> Result<Option<Token>, String> {
        let cur = *self.indents.last().unwrap();
        if width > cur {
            self.indents.push(width);
            return Ok(Some(self.mk(Tok::Indent)));
        } else if width < cur {
            let mut emitted = None;
            while width < *self.indents.last().unwrap() {
                self.indents.pop();
                let d = self.mk(Tok::Dedent);
                if emitted.is_none() {
                    emitted = Some(d);
                } else {
                    self.pending.push(d);
                }
            }
            if width != *self.indents.last().unwrap() {
                return Err(format!("line {}: inconsistent indentation", self.line));
            }
            return Ok(emitted);
        }
        Ok(None)
    }

    fn consume_num_suffix(&mut self, allow_float: bool) -> Option<String> {
        let rest = &self.src[self.pos..];
        let candidates: &[&[u8]] = if allow_float {
            &[b"f32", b"f64"]
        } else {
            &[b"u8", b"i8", b"u16", b"i16", b"u32", b"i32", b"u64", b"i64"]
        };
        for cand in candidates {
            if rest.starts_with(cand) {
                let next = rest.get(cand.len()).copied().unwrap_or(0);
                if !(next.is_ascii_alphanumeric() || next == b'_') {
                    for _ in 0..cand.len() {
                        self.bump();
                    }
                    return Some(String::from_utf8_lossy(cand).into_owned());
                }
            }
        }
        None
    }

    fn lex_number(&mut self) -> Result<Token, String> {
        if self.peek() == b'0' && matches!(self.peek2(), b'x' | b'X' | b'b' | b'B' | b'o' | b'O') {
            let (radix, label) = match self.peek2() {
                b'x' | b'X' => (16, "hex"),
                b'b' | b'B' => (2, "binary"),
                _ => (8, "octal"),
            };
            self.bump();
            self.bump();
            let dstart = self.pos;
            while matches!(self.peek(), b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F' | b'_') {
                // Only consume hex digits in hex mode, binary/octal digits otherwise,
                // unless not matching an integer type suffix (u8..i64).
                let ch = self.peek();
                if radix == 2 && !matches!(ch, b'0' | b'1' | b'_') {
                    break;
                }
                if radix == 8 && !matches!(ch, b'0'..=b'7' | b'_') {
                    break;
                }
                self.bump();
            }
            let digits: String = std::str::from_utf8(&self.src[dstart..self.pos])
                .unwrap()
                .chars()
                .filter(|&c| c != '_')
                .collect();
            let _suffix = self.consume_num_suffix(false);
            // If a leftover alphanumeric char immediately follows (e.g., 0b102 or 0x1G),
            // flag an invalid radix literal just as before.
            if self.peek().is_ascii_alphanumeric() || self.peek() == b'_' {
                while self.peek().is_ascii_alphanumeric() || self.peek() == b'_' {
                    self.bump();
                }
                return Err(format!("line {}: bad {} literal", self.line, label));
            }
            if digits.is_empty() {
                return Err(format!("line {}: empty {} literal", self.line, label));
            }
            return u64::from_str_radix(&digits, radix)
                .map(|u| self.mk(Tok::Int(u as i64)))
                .map_err(|e| format!("line {}: bad {} literal: {}", self.line, label, e));
        }
        let start = self.pos;
        while self.peek().is_ascii_digit() || self.peek() == b'_' {
            self.bump();
        }
        let mut is_float = false;
        if self.peek() == b'.' && self.peek2().is_ascii_digit() {
            is_float = true;
            self.bump();
            while self.peek().is_ascii_digit() || self.peek() == b'_' {
                self.bump();
            }
        }
        if self.peek() == b'e' || self.peek() == b'E' {
            is_float = true;
            self.bump();
            if self.peek() == b'+' || self.peek() == b'-' {
                self.bump();
            }
            while self.peek().is_ascii_digit() {
                self.bump();
            }
        }
        let raw: String = std::str::from_utf8(&self.src[start..self.pos])
            .unwrap()
            .chars()
            .filter(|&c| c != '_')
            .collect();
        if is_float {
            let _suffix = self.consume_num_suffix(true);
            raw.parse::<f64>()
                .map(|f| self.mk(Tok::Float(f)))
                .map_err(|e| format!("line {}: bad float: {}", self.line, e))
        } else {
            let suffix = self.consume_num_suffix(false);
            if suffix.as_deref() == Some("u64") {
                raw.parse::<u64>()
                    .map(|u| self.mk(Tok::Int(u as i64)))
                    .map_err(|e| format!("line {}: bad u64 literal: {}", self.line, e))
            } else {
                raw.parse::<i64>()
                    .or_else(|_| raw.parse::<u64>().map(|u| u as i64))
                    .map(|i| self.mk(Tok::Int(i)))
                    .map_err(|e| format!("line {}: bad int: {}", self.line, e))
            }
        }
    }

    /// The two digits after `\x`.
    fn hex_byte(&mut self) -> Result<u8, String> {
        let digit = |b: u8| (b as char).to_digit(16);
        match (digit(self.peek()), digit(self.peek2())) {
            (Some(high), Some(low)) => {
                self.bump();
                self.bump();
                Ok((high * 16 + low) as u8)
            }
            _ => Err(format!(
                "line {}: `\\x` needs two hexadecimal digits, as in \"\\x41\"; write `\\\\x` for a backslash and an x",
                self.line
            )),
        }
    }

    fn lex_byte_string(&mut self, utf16: bool) -> Result<Token, String> {
        let quote = self.bump();
        let mut bytes: Vec<u8> = Vec::new();
        loop {
            let c = self.peek();
            if c == 0 {
                return Err(format!("line {}: unterminated string", self.line));
            }
            if c == quote {
                self.bump();
                break;
            }
            if c == b'\\' {
                self.bump();
                let e = self.bump();
                match e {
                    b'n' => bytes.push(b'\n'),
                    b't' => bytes.push(b'\t'),
                    b'r' => bytes.push(b'\r'),
                    b'\\' => bytes.push(b'\\'),
                    b'"' => bytes.push(b'"'),
                    b'\'' => bytes.push(b'\''),
                    b'0' => bytes.push(b'\0'),
                    b'x' => {
                        let b = self.hex_byte()?;
                        bytes.push(b);
                    }
                    other => {
                        bytes.push(b'\\');
                        bytes.push(other);
                    }
                }
                continue;
            }
            bytes.push(c);
            self.bump();
        }
        if utf16 {
            let s = String::from_utf8(bytes)
                .map_err(|_| format!("line {}: invalid UTF-8 in u\"...\" literal", self.line))?;
            let units: Vec<u16> = s.encode_utf16().collect();
            Ok(self.mk(Tok::Utf16Str(units)))
        } else {
            Ok(self.mk(Tok::ByteStr(bytes)))
        }
    }

    fn lex_raw_bytes(&mut self) -> Result<Token, String> {
        let quote = self.bump();
        let triple = self.peek() == quote && self.peek2() == quote;
        if triple {
            self.bump();
            self.bump();
        }
        let mut bytes: Vec<u8> = Vec::new();
        loop {
            let c = self.peek();
            if c == 0 {
                return Err(format!("line {}: unterminated raw byte string", self.line));
            }
            if triple {
                if c == quote && self.peek2() == quote && self.src.get(self.pos + 2).copied() == Some(quote) {
                    self.bump();
                    self.bump();
                    self.bump();
                    break;
                }
            } else if c == quote {
                self.bump();
                break;
            }
            bytes.push(c);
            self.bump();
        }
        Ok(self.mk(Tok::ByteStr(bytes)))
    }

    fn lex_raw_fstring(&mut self) -> Result<Token, String> {
        let quote = self.bump();
        let triple = self.peek() == quote && self.peek2() == quote;
        if triple {
            self.bump();
            self.bump();
        }
        let mut bytes: Vec<u8> = Vec::new();
        loop {
            let c = self.peek();
            if c == 0 {
                return Err(format!("line {}: unterminated raw f-string", self.line));
            }
            if triple {
                if c == quote && self.peek2() == quote && self.src.get(self.pos + 2).copied() == Some(quote) {
                    self.bump();
                    self.bump();
                    self.bump();
                    break;
                }
            } else if c == quote {
                self.bump();
                break;
            }
            if (c == b'{' || c == b'}') && self.peek2() == c {
                bytes.push(c);
                bytes.push(c);
                self.bump();
                self.bump();
                continue;
            }
            if c == b'{' {
                bytes.push(b'{');
                self.bump();
                self.scan_fstring_expr(&mut bytes)?;
                continue;
            }
            bytes.push(c);
            self.bump();
        }
        let s = String::from_utf8(bytes)
            .map_err(|_| format!("line {}: invalid UTF-8 in raw f-string literal", self.line))?;
        Ok(self.mk(Tok::FStr(s)))
    }

    fn lex_raw_string(&mut self) -> Result<Token, String> {
        let quote = self.bump();
        let triple = self.peek() == quote && self.peek2() == quote;
        if triple {
            self.bump();
            self.bump();
        }
        let mut bytes: Vec<u8> = Vec::new();
        loop {
            let c = self.peek();
            if c == 0 {
                return Err(format!("line {}: unterminated raw string", self.line));
            }
            if triple {
                if c == quote && self.peek2() == quote && self.src.get(self.pos + 2).copied() == Some(quote) {
                    self.bump();
                    self.bump();
                    self.bump();
                    break;
                }
            } else if c == quote {
                self.bump();
                break;
            }
            bytes.push(c);
            self.bump();
        }
        let s = String::from_utf8(bytes)
            .map_err(|_| format!("line {}: invalid UTF-8 in raw string literal", self.line))?;
        Ok(self.mk(Tok::Str(s)))
    }

    fn lex_string(&mut self, fstring: bool) -> Result<Token, String> {
        let quote = self.bump();
        let triple = self.peek() == quote && self.peek2() == quote;
        if triple {
            self.bump();
            self.bump();
        }
        let mut bytes: Vec<u8> = Vec::new();
        loop {
            let c = self.peek();
            if c == 0 {
                return Err(format!("line {}: unterminated string", self.line));
            }
            if triple {
                if c == quote && self.peek2() == quote && self.src.get(self.pos + 2).copied() == Some(quote) {
                    self.bump();
                    self.bump();
                    self.bump();
                    break;
                }
            } else if c == quote {
                self.bump();
                break;
            }
            if c == b'\\' {
                self.bump();
                let e = self.bump();
                match e {
                    b'n' => bytes.push(b'\n'),
                    b't' => bytes.push(b'\t'),
                    b'r' => bytes.push(b'\r'),
                    b'\\' => bytes.push(b'\\'),
                    b'"' => bytes.push(b'"'),
                    b'\'' => bytes.push(b'\''),
                    b'0' => bytes.push(b'\0'),
                    b'{' => bytes.push(b'{'),
                    b'}' => bytes.push(b'}'),
                    b'u' if self.peek() == b'{' => {
                        self.bump(); // '{'
                        let mut hex = String::new();
                        while self.peek() != 0 && self.peek() != b'}' {
                            hex.push(self.bump() as char);
                        }
                        if self.bump() != b'}' || hex.is_empty() || hex.len() > 6 {
                            return Err(format!("line {}: invalid \\u{{...}} escape", self.line));
                        }
                        let cp = u32::from_str_radix(&hex, 16)
                            .ok()
                            .and_then(char::from_u32)
                            .ok_or_else(|| format!("line {}: invalid Unicode scalar \\u{{{hex}}}", self.line))?;
                        push_char(&mut bytes, cp);
                    }
                    b'x' => {
                        let b = self.hex_byte()?;
                        // A brace from an escape is text, never an interpolation.
                        if fstring && matches!(b, b'{' | b'}') {
                            bytes.push(b);
                        }
                        push_byte(&mut bytes, b);
                    }
                    other => {
                        bytes.push(b'\\');
                        bytes.push(other);
                    }
                }
                continue;
            }
            if fstring {
                // `{{` / `}}` are literal braces; keep both bytes so the
                // f-string parser can recognize the escape. A single `{`
                // opens an interpolation whose contents are scanned as
                // expression source, not as literal string text.
                if (c == b'{' || c == b'}') && self.peek2() == c {
                    bytes.push(c);
                    bytes.push(c);
                    self.bump();
                    self.bump();
                    continue;
                }
                if c == b'{' {
                    bytes.push(b'{');
                    self.bump();
                    self.scan_fstring_expr(&mut bytes)?;
                    continue;
                }
            }
            // The first byte of the characters that stand for a `\xNN`.
            if c == 0xf4 {
                if let Some(c) = self.src.get(self.pos..self.pos + 4).and_then(|b| std::str::from_utf8(b).ok()) {
                    push_char(&mut bytes, c.chars().next().unwrap_or_default());
                    for _ in 0..4 {
                        self.bump();
                    }
                    continue;
                }
            }
            bytes.push(c);
            self.bump();
        }
        let s = String::from_utf8(bytes)
            .map_err(|_| format!("line {}: invalid UTF-8 in string literal", self.line))?;
        Ok(self.mk(if fstring { Tok::FStr(s) } else { Tok::Str(s) }))
    }

    /// Scan one `{ ... }` interpolation after the opening `{` was consumed.
    /// Bytes are copied verbatim so the parser can re-lex the expression.
    /// Track nested braces and skip nested string literals (including nested
    /// f-strings), so a `}` or `"` inside a string literal cannot terminate
    /// the interpolation early (LB-13).
    fn scan_fstring_expr(&mut self, out: &mut Vec<u8>) -> Result<(), String> {
        let mut depth = 1usize;
        while depth > 0 {
            let c = self.peek();
            if c == 0 {
                return Err(format!("line {}: unterminated f-string interpolation", self.line));
            }
            if c == b'\\' {
                self.bump();
                let n = self.bump();
                // A backslash before a quote escapes that quote for the outer
                // f-string. The interpolation is re-lexed as ordinary Lumen
                // source, so drop only that escape and let the quote delimit a
                // normal nested string (`f"{m[\"k\"]}"` -> `m["k"]`). Other
                // escapes are copied through for the nested expression lexer.
                if n == b'"' || n == b'\'' {
                    out.push(n);
                } else {
                    out.push(c);
                    out.push(n);
                }
                continue;
            }
            if c == b'"' || c == b'\'' {
                self.scan_nested_string(out, c, false)?;
                continue;
            }
            if (c == b'f' || c == b'F') && (self.peek2() == b'"' || self.peek2() == b'\'') {
                out.push(c);
                self.bump();
                let q = self.peek();
                self.scan_nested_string(out, q, true)?;
                continue;
            }
            if c == b'{' {
                depth += 1;
            } else if c == b'}' {
                depth -= 1;
            }
            out.push(c);
            self.bump();
        }
        Ok(())
    }

    /// Copy a quoted string literal into an f-string expression verbatim.
    /// `fstring` enables nested `{...}` interpolation handling.
    fn scan_nested_string(
        &mut self,
        out: &mut Vec<u8>,
        quote: u8,
        fstring: bool,
    ) -> Result<(), String> {
        out.push(self.bump()); // opening quote
        loop {
            let c = self.peek();
            if c == 0 {
                return Err(format!("line {}: unterminated string in f-string", self.line));
            }
            if c == quote {
                out.push(c);
                self.bump();
                return Ok(());
            }
            if c == b'\\' {
                out.push(c);
                self.bump();
                out.push(self.bump());
                continue;
            }
            if fstring && c == b'{' && self.peek2() != b'{' {
                out.push(c);
                self.bump();
                self.scan_fstring_expr(out)?;
                continue;
            }
            out.push(c);
            self.bump();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(src: &str) -> Vec<Tok> {
        Lexer::new(src)
            .tokenize()
            .unwrap()
            .into_iter()
            .map(|t| t.tok)
            .collect()
    }

    #[test]
    fn single_comment() {
        let t = toks("#[ hi ]#\nlet x = 1\n");
        assert!(matches!(t[0], Tok::Let));
    }

    #[test]
    fn multiline_comment() {
        // Regression: a multi-line block comment must be fully skipped (incl.
        // continuation indent) and not leak Newline/Indent tokens.
        let t = toks("#[ line one\n   line two\n   line three ]#\nlet x = 1\n");
        assert!(matches!(t[0], Tok::Let), "got {:?}", &t[..t.len().min(4)]);
    }

    #[test]
    fn block_comment() {
        let src = "fn f():\n    #[ a\n    b ]#\n    return 1\n";
        let t = toks(src);
        assert!(t.iter().any(|x| matches!(x, Tok::Return)));
        assert!(t.iter().any(|x| matches!(x, Tok::Indent)));
    }

    #[test]
    fn block_code() {
        // Code after `]#` on the same line survives.
        let t = toks("#[ c ]# let x = 1\n");
        assert!(matches!(t[0], Tok::Let));
    }

    #[test]
    fn line_ok() {
        let t = toks("# just a line\nlet y = 2\n");
        assert!(matches!(t[0], Tok::Let));
    }

    #[test]
    fn unterminated_block_comment_is_error() {
        assert!(Lexer::new("#[ never closes").tokenize().is_err());
        assert!(Lexer::new("let x = 1 #[ never closes").tokenize().is_err());
    }

    #[test]
    fn radix_literals_and_errors() {
        let t = toks("0xFF 0x1a_2B 0b1010_0101 0o755 0X10 0B11 0O70\n");
        assert!(matches!(t[0], Tok::Int(255)));
        assert!(matches!(t[1], Tok::Int(0x1a2b)));
        assert!(matches!(t[2], Tok::Int(0b1010_0101)));
        assert!(matches!(t[3], Tok::Int(0o755)));
        assert!(matches!(t[4], Tok::Int(16)));
        assert!(matches!(t[5], Tok::Int(3)));
        assert!(matches!(t[6], Tok::Int(0o70)));

        let max_hex = toks("0xFFFF_FFFF_FFFF_FFFF\n");
        assert!(matches!(max_hex[0], Tok::Int(-1)));

        assert!(Lexer::new("0x\n").tokenize().is_err());
        assert!(Lexer::new("0x_\n").tokenize().is_err());
        assert!(Lexer::new("0b102\n").tokenize().is_err());
        assert!(Lexer::new("0o89\n").tokenize().is_err());
        assert!(Lexer::new("0x1G\n").tokenize().is_err());
    }

    #[test]
    fn bitwise_const_and_semi_tokens() {
        let t = toks("const MASK = ~0 & 1 | 2 ^ 3 << 4 >> 1; &= |= ^= <<= >>= %=\n");
        assert!(matches!(t[0], Tok::Const));
        assert!(t.iter().any(|x| matches!(x, Tok::Tilde)));
        assert!(t.iter().any(|x| matches!(x, Tok::Amp)));
        assert!(t.iter().any(|x| matches!(x, Tok::Pipe)));
        assert!(t.iter().any(|x| matches!(x, Tok::Caret)));
        assert!(t.iter().any(|x| matches!(x, Tok::Shl)));
        assert!(t.iter().any(|x| matches!(x, Tok::Shr)));
        assert!(t.iter().any(|x| matches!(x, Tok::Semi)));
        assert!(t.iter().any(|x| matches!(x, Tok::AmpEq)));
        assert!(t.iter().any(|x| matches!(x, Tok::PipeEq)));
        assert!(t.iter().any(|x| matches!(x, Tok::CaretEq)));
        assert!(t.iter().any(|x| matches!(x, Tok::ShlEq)));
        assert!(t.iter().any(|x| matches!(x, Tok::ShrEq)));
        assert!(t.iter().any(|x| matches!(x, Tok::PercentEq)));
    }

    #[test]
    fn crlf_blank_lines_and_systems_tokens() {
        let crlf = "fn f():\r\n    let x = 1\r\n\r\n    return x\r\n";
        let t = toks(crlf);
        assert!(t.iter().any(|x| matches!(x, Tok::Return)));
        assert_eq!(t.iter().filter(|x| matches!(x, Tok::Indent)).count(), 1);
        assert_eq!(t.iter().filter(|x| matches!(x, Tok::Dedent)).count(), 1);

        let sys = toks("@nogc union static b\"hi\\0\" u\"OK\\0\" 1u64 0xFFu32 1.5f32\n");
        assert!(matches!(sys[0], Tok::At));
        assert!(sys.iter().any(|x| matches!(x, Tok::Union)));
        assert!(sys.iter().any(|x| matches!(x, Tok::Static)));
        assert!(sys.iter().any(|x| matches!(x, Tok::ByteStr(b) if b == b"hi\0")));
        assert!(sys.iter().any(|x| matches!(x, Tok::Utf16Str(u) if u == &[79, 75, 0])));
        assert!(sys.iter().any(|x| matches!(x, Tok::Int(1))));
        assert!(sys.iter().any(|x| matches!(x, Tok::Int(255))));
    }
}
