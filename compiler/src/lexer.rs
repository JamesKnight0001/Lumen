//! Hand-written lexer for Lumen. Turns source bytes into tokens, and crucially
//! implements the off-side rule: it tracks an indentation stack and emits
//! synthetic Indent/Dedent/Newline tokens so the parser can treat blocks like
//! braces. Parens/brackets suppress that so expressions can wrap across lines.
#![allow(dead_code)]
use crate::raw_bytes::{push_byte, push_char};
use std::fmt;

mod characters;
mod layout;
mod soft_words;
use layout::{Layout, Open};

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
    /// In an f-string: line and column where each `{...}` starts, behind the `{`.
    pub holes: Vec<(usize, usize)>,
    /// The type at the end of a number, as in `5u64`.
    pub suffix: Option<&'static str>,
}

impl Token {
    /// A token that does not stand in the source, on `line`.
    pub fn without_text(tok: Tok, line: usize) -> Self {
        Token {
            tok,
            line,
            col: 0,
            start: 0,
            holes: Vec::new(),
            suffix: None,
        }
    }
}

/// A string in single quotation marks, `"..."` or `'...'`, that goes over the
/// end of a line. It is allowed, but it can also be one that lacks its end.
#[derive(Debug, Clone, Copy)]
pub struct LongString {
    pub quote: char,
    pub line: usize,
    pub col: usize,
    pub end_line: usize,
}

/// What the lexer found.
pub struct Lexed {
    /// The tokens up to the end or the error, and an `Eof`.
    pub tokens: Vec<Token>,
    pub error: Option<String>,
    pub long_strings: Vec<LongString>,
    /// First and last line of each string that spans lines, triple-quoted ones
    /// included.
    pub string_lines: Vec<(usize, usize)>,
    /// The same for block comments.
    pub comment_lines: Vec<(usize, usize)>,
    /// Whether a `fn` inside brackets has a block.
    pub has_bracket_blocks: bool,
    /// The error is about a bracket that is missing or does not match.
    pub wrong_brackets: bool,
}

/// The smallest `int` without its sign.
const SMALLEST: u64 = 1 << 63;

pub struct Lexer<'a> {
    src: &'a [u8],
    pos: usize,
    line: usize,
    col: usize,
    /// Line and column where the current token starts.
    start: (usize, usize),
    /// The indentation of each open block, as it is written.
    indents: Vec<Vec<u8>>,
    pending: Vec<Token>,
    at_line_start: bool,
    // The open (, [ and {. Inside them newlines and indentation do not count,
    // so that an expression can span lines, unless a layout says otherwise.
    open: Vec<Open>,
    layouts: Vec<Layout>,
    blocks_in_brackets: bool,
    used_layouts: bool,
    wrong_brackets: bool,
    /// The tokens so far.
    out: Vec<Token>,
    first_line: usize,
    /// Where each line starts, from `first_line` on.
    line_starts: Vec<usize>,
    holes: Vec<(usize, usize)>,
    long_strings: Vec<LongString>,
    string_lines: Vec<(usize, usize)>,
    comment_lines: Vec<(usize, usize)>,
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

/// Whether the grammar uses `s` somewhere. Names made for C declarations keep
/// away from these words, although soft_words.rs lets programs use many of them.
pub fn is_keyword(s: &str) -> bool {
    keyword(s).is_some()
}

/// The spelling of a keyword token, e.g. `let` for `Tok::Let`.
pub fn keyword_spelling(t: &Tok) -> Option<&'static str> {
    KEYWORDS.iter().copied().find(|k| keyword(k).as_ref() == Some(t))
}

impl<'a> Lexer<'a> {
    /// Number lines from `base + 1` (imported modules; see `srcmap`).
    pub fn with_line_base(mut self, base: usize) -> Self {
        self.line = base + 1;
        self.first_line = self.line;
        self
    }

    /// Number lines and columns from this place, for a part of a longer text.
    pub fn starting_at(mut self, line: usize, col: usize) -> Self {
        self.line = line;
        self.first_line = line;
        self.col = col;
        self
    }

    /// Give a `fn` inside brackets no block: its body is one expression, on as
    /// many lines as it likes. This was the only form before Lumen 0.91, and it
    /// is what a program means that is wrong with a block.
    pub fn without_bracket_blocks(mut self) -> Self {
        self.blocks_in_brackets = false;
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
            indents: vec![Vec::new()],
            pending: Vec::new(),
            at_line_start: true,
            open: Vec::new(),
            layouts: Vec::new(),
            blocks_in_brackets: true,
            used_layouts: false,
            wrong_brackets: false,
            out: Vec::new(),
            first_line: 1,
            line_starts: vec![pos],
            holes: Vec::new(),
            long_strings: Vec::new(),
            string_lines: Vec::new(),
            comment_lines: Vec::new(),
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
        // The end of a line is LF, CR LF, or a CR alone.
        if c == b'\n' || c == b'\r' && self.peek() != b'\n' {
            self.line += 1;
            self.col = 1;
            self.line_starts.push(self.pos);
        } else {
            self.col += 1;
        }
        c
    }

    fn at_end(&self) -> bool {
        self.pos >= self.src.len()
    }

    fn at_line_end(&self) -> bool {
        !self.at_end() && matches!(self.peek(), b'\n' | b'\r')
    }

    fn bump_line_end(&mut self) {
        if self.peek() == b'\r' && self.peek2() == b'\n' {
            self.bump();
        }
        if self.at_line_end() {
            self.bump();
        }
    }

    fn skip_blanks(&mut self) {
        while matches!(self.peek(), b' ' | b'\t' | 0x0C) {
            self.bump();
        }
    }

    /// From a `#` to the end of the comment, which is before the line's end.
    fn skip_comment(&mut self) -> Result<(), String> {
        if self.peek2() == b'[' {
            return self.skip_block();
        }
        while !self.at_end() && !self.at_line_end() {
            self.bump();
        }
        Ok(())
    }

    /// An error at the start of the current token.
    fn error(&self, message: &str) -> String {
        format!("line {}, col {}: {message}", self.start.0, self.start.1)
    }

    /// The error for the character at the cursor, which is not one of Lumen's.
    fn wrong_character(&mut self) -> String {
        self.start = (self.line, self.col);
        let rest = &self.src[self.pos..];
        let len = (1..=4).find(|n| std::str::from_utf8(&rest[..(*n).min(rest.len())]).is_ok());
        let c = len
            .and_then(|n| std::str::from_utf8(&rest[..n.min(rest.len())]).ok())
            .and_then(|text| text.chars().next())
            .unwrap_or('\u{FFFD}');
        let before = self.pos.checked_sub(1).map_or(b' ', |i| self.src[i]);
        self.error(&characters::describe(c, before.is_ascii_alphanumeric() || before == b'_'))
    }

    pub fn tokenize(self) -> Result<Vec<Token>, String> {
        let lexed = self.scan();
        lexed.error.map_or(Ok(lexed.tokens), Err)
    }

    pub fn scan(mut self) -> Lexed {
        let error = loop {
            match self.next_token() {
                Ok(t) => {
                    let text = matches!(t.tok, Tok::Str(_) | Tok::FStr(_) | Tok::ByteStr(_) | Tok::Utf16Str(_));
                    if text && self.start.0 != t.line {
                        self.string_lines.push((self.start.0, t.line));
                    }
                    let eof = t.tok == Tok::Eof;
                    self.out.push(t);
                    if eof {
                        break None;
                    }
                }
                Err(e) => {
                    self.out.push(Token::without_text(Tok::Eof, self.line));
                    break Some(e);
                }
            }
        };
        soft_words::settle(&mut self.out);
        Lexed {
            tokens: self.out,
            error,
            long_strings: self.long_strings,
            string_lines: self.string_lines,
            comment_lines: self.comment_lines,
            has_bracket_blocks: self.used_layouts,
            wrong_brackets: self.wrong_brackets,
        }
    }

    fn mk(&self, tok: Tok) -> Token {
        Token {
            tok,
            line: self.line,
            col: self.col,
            start: if self.start.0 == self.line { self.start.1 } else { 0 },
            holes: Vec::new(),
            suffix: None,
        }
    }

    fn next_token(&mut self) -> Result<Token, String> {
        self.start = (0, 0);
        if let Some(t) = self.pending.pop() {
            return Ok(t);
        }

        while self.at_line_start && self.lines_count() && !self.at_end() {
            if let Some(t) = self.handle_line()? {
                return Ok(t);
            }
        }

        loop {
            self.skip_blanks();
            if self.at_line_end() {
                // The ends of lines inside brackets do not count. Eat them here
                // instead of recursing: a file with hundreds of thousands of
                // them inside one bracket must not overflow the stack (ROB-1).
                if self.lines_count() {
                    if self.continue_at_member() {
                        continue;
                    }
                    break;
                }
                if let Some(t) = self.open_layout() {
                    return Ok(t);
                }
                self.bump_line_end();
            } else if self.peek() == b'#' {
                self.skip_comment()?;
            } else if self.peek() != b'\\' || !self.continue_after_backslash() {
                break;
            }
        }

        if self.closes_layout() {
            if let Some(t) = self.close_layout() {
                return Ok(t);
            }
        }

        self.start = (self.line, self.col);
        let c = self.peek();
        if self.at_end() {
            if let Some(error) = self.unclosed_bracket() {
                return Err(error);
            }
            // At end of input, flush any still-open indentation as Dedents
            // before the final Eof so the parser sees balanced blocks.
            if self.indents.len() > 1 {
                self.indents.pop();
                return Ok(self.mk(Tok::Dedent));
            }
            return Ok(self.mk(Tok::Eof));
        }

        if self.at_line_end() {
            self.bump_line_end();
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

        if !c.is_ascii() || c.is_ascii_control() || matches!(c, b'$' | b'`' | b'\\') {
            return Err(self.wrong_character());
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
                self.open_bracket(c);
                Tok::LParen
            }
            b')' => {
                self.close_bracket(')')?;
                Tok::RParen
            }
            b'[' => {
                self.open_bracket(c);
                Tok::LBracket
            }
            b']' => {
                self.close_bracket(']')?;
                Tok::RBracket
            }
            b'{' => {
                self.open_bracket(c);
                Tok::LBrace
            }
            b'}' => {
                self.close_bracket('}')?;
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
                    return Err(self.error("`!` is not an operator of Lumen; write `not`, as in `not x`"));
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
                return Err(self.error("this character is not part of Lumen; delete it"));
            }
        };
        Ok(self.mk(tok))
    }

    // Skip a `#[ ... ]#` block comment, delimiters included, across any number
    // of lines. Cursor must be on the opening `#`; unterminated runs to EOF.
    fn skip_block(&mut self) -> Result<(), String> {
        self.start = (self.line, self.col);
        self.bump(); // #
        self.bump(); // [
        while self.pos < self.src.len() {
            if self.peek() == b']' && self.peek2() == b'#' {
                self.bump();
                self.bump();
                if self.start.0 != self.line {
                    self.comment_lines.push((self.start.0, self.line));
                }
                return Ok(());
            }
            self.bump();
        }
        Err(self.error("this block comment is never closed; end it with `]#`"))
    }

    fn consume_num_suffix(&mut self, allow_float: bool) -> Option<&'static str> {
        let rest = &self.src[self.pos..];
        let candidates: &[&'static str] = if allow_float {
            &["f32", "f64"]
        } else {
            &["u8", "i8", "u16", "i16", "u32", "i32", "u64", "i64"]
        };
        for cand in candidates {
            if rest.starts_with(cand.as_bytes()) {
                let next = rest.get(cand.len()).copied().unwrap_or(0);
                if !(next.is_ascii_alphanumeric() || next == b'_') {
                    for _ in 0..cand.len() {
                        self.bump();
                    }
                    return Some(cand);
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
            let suffix = self.consume_num_suffix(false);
            // If a leftover alphanumeric char immediately follows (e.g., 0b102 or 0x1G),
            // flag an invalid radix literal just as before.
            if self.peek().is_ascii_alphanumeric() || self.peek() == b'_' {
                while self.peek().is_ascii_alphanumeric() || self.peek() == b'_' {
                    self.bump();
                }
                return Err(self.error(&format!("this {label} number has a digit that does not belong in it")));
            }
            if digits.is_empty() {
                return Err(self.error(&format!("this {label} number has no digits")));
            }
            let number = u64::from_str_radix(&digits, radix)
                .map_err(|_| self.error(&format!("this {label} number does not fit in 64 bits")))?;
            return match suffix {
                Some(ty) => self.typed_int(number, ty, true),
                None => Ok(self.mk(Tok::Int(number as i64))),
            };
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
            let suffix = self.consume_num_suffix(true);
            raw.parse::<f64>()
                .map(|f| Token { suffix, ..self.mk(Tok::Float(f)) })
                .map_err(|_| self.error("this number lacks the digits of its exponent, as in `1e9`"))
        } else {
            let suffix = self.consume_num_suffix(false);
            if let Some(ty) = suffix {
                let number = raw.parse::<u64>().map_err(|_| self.error("this number does not fit in 64 bits"))?;
                self.typed_int(number, ty, false)
            } else {
                match (raw.parse::<i64>(), raw.parse::<u64>()) {
                    (Ok(i), _) => Ok(self.mk(Tok::Int(i))),
                    (_, Ok(SMALLEST)) if self.after_a_sign() => Ok(self.mk(Tok::Int(i64::MIN))),
                    (_, Ok(u)) => Err(self.error(&format!(
                        "this number does not fit in an `int`, whose largest is {}; write it as a float, as in `1e19`, or `{u}u64` for its 64 bits",
                        i64::MAX
                    ))),
                    _ => Err(self.error("this number does not fit in 64 bits; write it as a float, as in `1e20`")),
                }
            }
        }
    }

    /// The token of a number with the type `ty` at its end. A hex number can
    /// give all bits of a signed type.
    fn typed_int(&self, number: u64, ty: &'static str, all_bits: bool) -> Result<Token, String> {
        let bits: u32 = ty[1..].parse().expect("the types have their size in the name");
        let largest = u64::MAX >> (64 - bits);
        let positive = if ty.starts_with('u') || all_bits { largest } else { largest / 2 };
        let limit = if positive < largest && self.after_a_sign() { positive + 1 } else { positive };
        if number > limit {
            return Err(self.error(&format!("this number does not fit in `{ty}`, whose largest is {positive}")));
        }
        Ok(Token { suffix: Some(ty), ..self.mk(Tok::Int(number as i64)) })
    }

    /// Whether the last token is the `-` of a negative number.
    fn after_a_sign(&self) -> bool {
        let mut before = self.out.iter().rev().map(|t| &t.tok);
        before.next() == Some(&Tok::Minus)
            && !matches!(
                before.next(),
                Some(
                    Tok::Int(_) | Tok::Float(_) | Tok::Str(_) | Tok::FStr(_) | Tok::Ident(_) | Tok::SelfKw | Tok::Nil
                        | Tok::True | Tok::False | Tok::RParen | Tok::RBracket | Tok::RBrace
                )
            )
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
            _ => Err(self.error_here("`\\x` needs two hexadecimal digits, as in \"\\x41\"; write `\\\\x` for a backslash and an x")),
        }
    }

    /// An error at the cursor, inside a token.
    fn error_here(&self, message: &str) -> String {
        format!("line {}, col {}: {message}", self.line, self.col)
    }

    fn fstring(&mut self, text: String) -> Token {
        let holes = std::mem::take(&mut self.holes);
        Token {
            holes,
            ..self.mk(Tok::FStr(text))
        }
    }

    /// The error for a string that goes on to the end of the file.
    fn unclosed_string(&mut self, quote: u8, triple: bool) -> String {
        let q = quote as char;
        if triple {
            return self.error(&format!("this string is never closed; end it with `{q}{q}{q}`"));
        }
        // `'it's'`: the string ended at the apostrophe.
        if let [.., text, word] = &self.out[..] {
            let ends_at = |t: &Token, col: usize| t.line == self.start.0 && t.col == col;
            if matches!((&text.tok, &word.tok), (Tok::Str(_) | Tok::FStr(_), Tok::Ident(_)))
                && ends_at(word, self.start.1)
                && ends_at(text, word.start)
            {
                self.start.1 = text.col - 1;
                return self.error(&format!("the string ends at this `{q}`; write `\\{q}` for one inside the string"));
            }
        }
        self.error(&format!("this string is never closed; end it with `{q}`"))
    }

    fn lex_byte_string(&mut self, utf16: bool) -> Result<Token, String> {
        let quote = self.bump();
        let mut bytes: Vec<u8> = Vec::new();
        loop {
            let c = self.peek();
            if self.at_end() {
                return Err(self.unclosed_string(quote, false));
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
                .map_err(|_| self.error_here("invalid UTF-8 in u\"...\" literal"))?;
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
            if self.at_end() {
                return Err(self.unclosed_string(quote, triple));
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
            if self.at_end() {
                return Err(self.unclosed_string(quote, triple));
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
                self.holes.push((self.line, self.col));
                self.scan_fstring_expr(&mut bytes)?;
                continue;
            }
            bytes.push(c);
            self.bump();
        }
        let s = String::from_utf8(bytes)
            .map_err(|_| self.error_here("invalid UTF-8 in raw f-string literal"))?;
        Ok(self.fstring(s))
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
            if self.at_end() {
                return Err(self.unclosed_string(quote, triple));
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
            .map_err(|_| self.error_here("invalid UTF-8 in raw string literal"))?;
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
            if self.at_end() {
                return Err(self.unclosed_string(quote, triple));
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
                        while self.peek().is_ascii_hexdigit() {
                            hex.push(self.bump() as char);
                        }
                        if self.bump() != b'}' || hex.is_empty() || hex.len() > 6 {
                            return Err(self.error_here("this `\\u{...}` is wrong; it holds one to six hexadecimal digits, as in `\\u{1F600}`"));
                        }
                        let cp = u32::from_str_radix(&hex, 16)
                            .ok()
                            .and_then(char::from_u32)
                            .ok_or_else(|| self.error_here("invalid Unicode scalar \\u{{{hex}}}"))?;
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
                    self.holes.push((self.line, self.col));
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
            .map_err(|_| self.error_here("invalid UTF-8 in string literal"))?;
        if !triple && self.start.0 != self.line {
            self.long_strings.push(LongString {
                quote: quote as char,
                line: self.start.0,
                col: self.start.1,
                end_line: self.line,
            });
        }
        Ok(if fstring { self.fstring(s) } else { self.mk(Tok::Str(s)) })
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
            if self.at_end() {
                self.start = self.holes.last().copied().unwrap_or(self.start);
                return Err(self.error("this `{` of the f-string is never closed; add the missing `}`, or write `{{` for a brace in the text"));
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
            if self.at_end() {
                self.start = self.holes.last().copied().unwrap_or(self.start);
                return Err(self.error("the string in this `{...}` of the f-string is never closed; end it"));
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
