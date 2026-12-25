//! From source text to a program: the lexer, the parser, and what only both
//! together know about a mistake.
use crate::ast::{DeclSpan, Program};
use crate::lexer::{Lexer, LongString, Token};
use crate::parser::{Parser, Session, UnknownType};
use crate::CompileError;

pub(crate) struct Parsed {
    pub program: Program,
    /// The place of each declared name, if asked for.
    pub names: Vec<DeclSpan>,
    pub unknown_types: Vec<UnknownType>,
    pub session: Session,
}

/// Parses `src`, with its lines numbered from `line_base`.
pub(crate) fn parse(src: &str, line_base: usize, spans: bool) -> Result<Parsed, CompileError> {
    parse_after(src, line_base, spans, None)
}

/// Parses an input of an interactive session.
pub(crate) fn parse_after(src: &str, line_base: usize, spans: bool, session: Option<&Session>) -> Result<Parsed, CompileError> {
    let lexer = || Lexer::new(src).with_line_base(line_base);
    let parse = |tokens: Vec<Token>| {
        let mut parser = if spans {
            Parser::new_spanned(tokens)
        } else {
            Parser::new(tokens)
        };
        if let Some(session) = session {
            parser = parser.after(session.clone());
        }
        match parser.parse_program() {
            Ok(program) => Ok(Parsed {
                program,
                names: parser.take_decls(),
                unknown_types: parser.take_unknown_types(),
                session: parser.take_session(),
            }),
            Err(e) => Err((CompileError::Parse(e), parser.is_at_end())),
        }
    };
    let lexed = lexer().scan();
    let result = match (parse(lexed.tokens), lexed.error) {
        (result, None) => result.map_err(|(error, _)| error),
        // The first of the mistakes counts. What the parser misses behind the
        // last token is due to the other one, and so is what it says about a
        // line with a character that no program has.
        (Err((CompileError::Parse(error), at_end)), Some(wrong))
            if !(at_end && !lexed.wrong_brackets)
                && !error.contains("found the end of the file")
                && is_before(&error, &wrong, lexed.wrong_brackets) =>
        {
            Err(CompileError::Parse(error))
        }
        (_, Some(wrong)) if lexed.wrong_brackets => Err(CompileError::Parse(wrong)),
        (_, Some(wrong)) => Err(CompileError::Lex(wrong)),
    };
    result.or_else(|error| {
        // `f(fn(x):` with an expression on several lines below it.
        if lexed.has_bracket_blocks {
            let tokens = lexer().without_bracket_blocks().tokenize();
            if let Ok(parsed) = tokens
                .map_err(|e| (CompileError::Lex(e), false))
                .and_then(parse)
            {
                return Ok(parsed);
            }
        }
        Err(blame_long_string(error, &lexed.long_strings))
    })
}

/// Whether `error` is on a line above `wrong`, or, with `columns`, left of it.
fn is_before(error: &str, wrong: &str, columns: bool) -> bool {
    let at = |message| place(message).map(|(line, column)| (line, if columns { column } else { 0 }));
    at(error).is_some() && at(error) < at(wrong)
}

/// The line and column that a message starts with.
fn place(message: &str) -> Option<(usize, usize)> {
    let digits = |s: &str| s.chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok();
    let rest = message.strip_prefix("line ")?;
    let col = rest.split_once(", col ").and_then(|(_, col)| digits(col));
    Some((digits(rest)?, col.unwrap_or(0)))
}

/// A string that lacks its closing quotation mark ends at the first mark of the
/// next string, and the error comes there. Point at the string that lacks it.
fn blame_long_string(error: CompileError, strings: &[LongString]) -> CompileError {
    let (CompileError::Lex(message) | CompileError::Parse(message)) = &error else {
        return error;
    };
    let Some((mut line, _)) = place(message) else {
        return error;
    };
    let mut found: Option<&LongString> = None;
    while let Some(string) = strings.iter().find(|s| s.end_line == line) {
        line = string.line;
        found = Some(string);
    }
    let Some(LongString { quote, line, col, .. }) = found else {
        return error;
    };
    CompileError::Lex(format!(
        "line {line}, col {col}: this string has no closing `{quote}` on its line; add it, or write `{quote}{quote}{quote}` around a text of several lines"
    ))
}
