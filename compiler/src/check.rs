//! `lumen check` for the command line and for editors: compile a source text
//! and say what is wrong and where.

use crate::ast::Program;
use crate::{codegen, file_lookup, hosted_target, imports, llvmgen, srcmap, unset, CompileError};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Room for the deepest nesting that the compiler accepts.
pub const COMPILER_STACK: usize = 512 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct Diagnostic {
    pub code: &'static str,
    pub kind: String,
    /// What is wrong, without its place.
    pub message: String,
    /// The same as the first line that `lumen check` prints.
    pub headline: String,
    /// The path of the imported module; `None` for the checked source.
    pub file: Option<String>,
    pub line: Option<usize>,
    /// First character and the one after the last, counted from 1.
    pub columns: Option<(usize, usize)>,
    /// The source line.
    pub text: Option<String>,
}

pub struct Checked {
    pub error: Option<Diagnostic>,
    /// The canonical paths of the modules that were read.
    pub modules: Vec<PathBuf>,
}

/// Check `src` as `lumen check` checks `file`, a canonical path that need not
/// exist. Without a file, imports are looked up in `base_dir`. `unsaved` holds
/// texts that take the place of files, by canonical path.
pub fn check(src: &str, file: Option<&Path>, base_dir: &Path, unsaved: &HashMap<PathBuf, String>) -> Checked {
    // The files in `srcmap` belong to one compilation.
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    srcmap::forget_files();
    srcmap::set_entry(&file.map_or(String::new(), |f| f.to_string_lossy().into_owned()));
    let result = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(COMPILER_STACK)
            .spawn_scoped(scope, || {
                let _unsaved = file_lookup::use_unsaved(unsaved.clone());
                check_here(src, base_dir)
            })
            .map(|t| t.join())
    });
    let error = match result {
        Ok(Ok(error)) => error,
        Ok(Err(panic)) => {
            let text = panic.downcast_ref::<String>().map(String::as_str);
            let text = text.or_else(|| panic.downcast_ref::<&str>().copied()).unwrap_or("no message");
            Some(locate("", &format!("the compiler stopped on this program, which is a bug in Lumen: {text}"), src))
        }
        Err(e) => Some(locate("", &format!("cannot start the compiler: {e}"), src)),
    };
    let modules = srcmap::files().into_iter().map(PathBuf::from).collect();
    Checked { error, modules }
}

fn check_here(src: &str, base_dir: &Path) -> Option<Diagnostic> {
    let optimize = std::env::var("LUMEN_NO_OPT").as_deref() != Ok("1");
    let target = hosted_target::HostedTarget::host();
    let mut prog = match crate::compile_with_target(src, base_dir, optimize, 8, target) {
        Ok(prog) => prog,
        Err(e) => {
            let (kind, msg) = kind_and_message(&e);
            return Some(locate(kind, msg, src));
        }
    };
    if target.is_some() {
        unset::check_program(&mut prog, unset::Scope::All);
    }
    check_backends(&prog).err().map(|(kind, msg)| locate(kind, &msg, src))
}

/// Validate every lowerer that `build` could use, and return the first error
/// with its kind. Both backends support FFI equally. They only read the
/// program, so they run side by side.
pub fn check_backends(prog: &Program) -> Result<(), (&'static str, String)> {
    let (asm, llvm) = std::thread::scope(|scope| {
        let asm = std::thread::Builder::new()
            .stack_size(COMPILER_STACK)
            .spawn_scoped(scope, || codegen::Codegen::new().generate(prog).err());
        let llvm = llvmgen::LlvmGen::new().generate(prog).err();
        let asm = match asm.map(|t| t.join()) {
            Ok(Ok(e)) => e,
            Ok(Err(panic)) => std::panic::resume_unwind(panic),
            // No room for another thread.
            Err(_) => codegen::Codegen::new().generate(prog).err(),
        };
        (asm, llvm)
    });
    if let Some(e) = asm {
        if !e.contains("require the LLVM backend") && !e.contains("requires the LLVM backend") {
            return Err(("compile (asm backend)", e));
        }
    }
    llvm.map_or(Ok(()), |e| Err(("compile (llvm backend)", e)))
}

/// The kind of an error as it is printed, and its text.
pub fn kind_and_message(err: &CompileError) -> (&'static str, &str) {
    match err {
        CompileError::Lex(m) => ("lex", m),
        // The type checker's errors travel as parse errors; report them as
        // type errors (E0004) without repeating the word in the headline.
        CompileError::Parse(m) => match m.strip_prefix("type error in ") {
            Some(rest) => ("type", rest),
            None if [" argument(s)", "unknown type '", " in brackets", "'list' takes", "'map' takes", "no method '", "no type has a method '", "and is no function", "' has no function '"]
                .iter()
                .any(|text| m.contains(text)) =>
            {
                ("type", m)
            }
            None => ("parse", m),
        },
        CompileError::Import(m) => ("import", m),
        CompileError::Name(m) => ("compile", m),
    }
}

/// Find the place that a compiler message carries, in `src` or in the module
/// that the message is about.
pub fn locate(kind: &str, msg: &str, src: &str) -> Diagnostic {
    let msg = &imports::demangle_message(msg);
    let (raw_line, col_no) = find_line_col(msg);
    // A line inside an imported module is encoded with its file (srcmap):
    // name that file and show its source instead of the entry file's.
    let (file, line) = match raw_line {
        Some(n) => {
            let (f, l) = srcmap::decode(n);
            (f, Some(l))
        }
        None => (None, None),
    };
    let module_src = file.as_ref().map(|f| srcmap::source_text(f).unwrap_or_default());
    let src = module_src.as_deref().unwrap_or(src);
    // A byte order mark is not a character of the first line.
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let mut headline = match line {
        Some(_) => msg.rfind(" (line ").map(|i| &msg[..i]).unwrap_or(msg).trim_end().to_string(),
        None => msg.to_string(),
    };
    if let Some(c) = col_no {
        headline = headline.replacen(&format!(", col {c}:"), ":", 1);
    }
    let message = raw_line
        .and_then(|raw| headline.trim_start().strip_prefix(&format!("line {raw}:")))
        .map_or_else(|| headline.clone(), |rest| rest.trim_start().to_string());
    if let (Some(f), Some(raw), Some(l)) = (&file, raw_line, line) {
        headline = headline.replace(&format!("line {raw}"), &format!("{} line {l}", display_path(f)));
    }
    let text = line.and_then(|n| srcmap::lines(src).nth(n.checked_sub(1)?));
    let columns = text.and_then(|t| error_span(t, col_no, msg));
    Diagnostic {
        code: error_code_for(kind, msg),
        kind: kind.to_string(),
        message,
        headline,
        file,
        line,
        columns,
        text: text.map(str::to_string),
    }
}

/// A module path as the user would type it: relative to the working
/// directory when possible, without Windows' `\\?\` prefix.
pub fn display_path(p: &str) -> String {
    let p = p.strip_prefix(r"\\?\").unwrap_or(p);
    let path = std::path::Path::new(p);
    if let Ok(cwd) = std::env::current_dir() {
        let cwd = std::fs::canonicalize(&cwd).unwrap_or(cwd);
        let cwd_s = cwd.to_string_lossy().to_string();
        let cwd_s = cwd_s.strip_prefix(r"\\?\").unwrap_or(&cwd_s).to_string();
        if let Ok(rel) = path.strip_prefix(&cwd_s) {
            return rel.to_string_lossy().replace('\\', "/");
        }
    }
    p.replace('\\', "/")
}

pub fn error_code_for(kind: &str, msg: &str) -> &'static str {
    if kind == "warning" {
        "W0001"
    } else if kind.starts_with("lex") {
        "E0001"
    } else if kind.starts_with("parse") {
        "E0002"
    } else if kind.starts_with("import") {
        "E0003"
    } else if kind.starts_with("runtime") {
        "E0006"
    } else if kind == "type"
        || msg.contains("type")
        || msg.contains("immutable")
        || msg.contains("mismatch")
        || msg.contains("undefined")
        || msg.contains("has no value")
        || msg.contains("unknown")
        || msg.contains("no struct named")
    {
        "E0004"
    } else {
        "E0005"
    }
}

/// The location a compiler message carries: a leading `line N[, col C]:`
/// (parser) or a trailing ` (line N[, col C])` (type checker and later
/// passes). Only those two places count, so a name or string in the message
/// that happens to read "line 99" is never taken for the location.
fn find_line_col(msg: &str) -> (Option<usize>, Option<usize>) {
    fn number(s: &str) -> Option<usize> {
        let d: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
        d.parse().ok()
    }
    fn col_after(s: &str) -> Option<usize> {
        let digits = s.chars().take_while(|c| c.is_ascii_digit()).count();
        s[digits..].strip_prefix(", col ").and_then(number).filter(|&c| c > 0)
    }
    let text = msg.trim_start();
    if let Some(rest) = text.strip_prefix("line ") {
        if let Some(n) = number(rest) {
            return (Some(n), col_after(rest));
        }
    }
    if msg.trim_end().ends_with(')') {
        if let Some(i) = msg.rfind(" (line ") {
            let rest = &msg[i + 7..];
            if let Some(n) = number(rest) {
                return (Some(n), col_after(rest));
            }
        }
    }
    (None, None)
}

/// `tokens` of the line `text`, with those in the `{...}` of its f-strings.
fn with_holes(text: &str, tokens: Vec<crate::lexer::Token>) -> Vec<crate::lexer::Token> {
    use crate::lexer::{Lexer, Tok};
    let mut all = Vec::with_capacity(tokens.len());
    for token in tokens {
        let holes = token.holes.clone();
        all.push(token);
        for (_, column) in holes.into_iter().filter(|(line, _)| *line == 1) {
            let Some(rest) = text.get(column - 1..) else { continue };
            let mut depth = 0;
            // What follows the `}` is text, where the lexer may stop.
            for mut inner in Lexer::new(rest).scan().tokens {
                match inner.tok {
                    Tok::LBrace => depth += 1,
                    Tok::RBrace if depth == 0 => break,
                    Tok::RBrace => depth -= 1,
                    _ => {}
                }
                if inner.start > 0 {
                    inner.start += column - 1;
                    inner.col += column - 1;
                    all.push(inner);
                }
            }
        }
    }
    all
}

/// The first name that `msg` quotes, as `sqrt` in "function 'math.sqrt' …".
fn quoted_name(msg: &str) -> Option<&str> {
    let quote = msg.chars().find(|c| matches!(c, '\'' | '`'))?;
    let name = msg.split(quote).nth(1)?.rsplit('.').next()?;
    let word = |c: char| c.is_alphanumeric() || c == '_';
    (!name.is_empty() && name.chars().all(word)).then_some(name)
}

/// The number of arguments in the call that `tokens` start with.
fn arguments(tokens: &[crate::lexer::Token]) -> Option<usize> {
    use crate::lexer::Tok;
    if tokens.first()?.tok != Tok::LParen {
        return None;
    }
    let (mut depth, mut commas, mut since) = (0, 0, 0);
    for t in tokens {
        match t.tok {
            Tok::LParen | Tok::LBracket | Tok::LBrace => depth += 1,
            Tok::RParen | Tok::RBracket | Tok::RBrace => depth -= 1,
            Tok::Comma if depth == 1 => {
                (commas, since) = (commas + 1, 0);
                continue;
            }
            _ => {}
        }
        if depth == 0 {
            // The opening parenthesis counts for the first argument.
            return Some(commas + usize::from(since > usize::from(commas == 0)));
        }
        since += 1;
    }
    None
}

/// The part of source line `text` that an error is about, as 1-based character
/// columns: the first one and the one after the last. `byte_col` is the start
/// if the compiler pass knew it. Otherwise it is where the first name that the
/// message quotes stands in the line, if there is no doubt which one is meant.
fn error_span(text: &str, byte_col: Option<usize>, msg: &str) -> Option<(usize, usize)> {
    use crate::lexer::{Lexer, Tok, Token};
    let indent = text.len() - text.trim_start().len();
    let tokens = with_holes(&text[indent..], Lexer::new(&text[indent..]).tokenize().unwrap_or_default());
    let column = |byte: usize| text.char_indices().take_while(|(i, _)| *i + 1 < byte).count() + 1;
    let columns = |start: usize, end: usize| (column(start), column(end).max(column(start) + 1));
    let (start, end) = match byte_col {
        Some(c) => {
            let end = tokens.iter().find(|t| t.start + indent == c && t.start > 0).map(|t| t.col + indent);
            (c, end.unwrap_or(c + 1))
        }
        None => {
            if msg.contains(crate::byte_pointers::USED_AS_TEXT) {
                let literal = tokens.iter().find(|t| matches!(t.tok, Tok::ByteStr(_) | Tok::Utf16Str(_)))?;
                return Some(columns(literal.start + indent, literal.col + indent));
            }
            let name = quoted_name(msg)?;
            let mut places: Vec<(usize, &Token)> = tokens
                .iter()
                .enumerate()
                .filter(|(i, t)| {
                    let member = *i > 0 && matches!(tokens[i - 1].tok, Tok::Dot | Tok::QuestionDot);
                    let named = match &t.tok {
                        Tok::Ident(n) => n == name,
                        Tok::SelfKw => name == "self",
                        _ => false,
                    };
                    t.start > 0 && named && !(member && msg.contains("undefined"))
                })
                .collect();
            // Of several calls, those with the wrong number of arguments.
            let given = msg.split(", got ").nth(1).and_then(|s| s.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok());
            let wrong: Vec<_> = places.iter().copied().filter(|(i, _)| given.is_some() && arguments(&tokens[i + 1..]) == given).collect();
            if !wrong.is_empty() {
                places = vec![wrong[0]];
            }
            let mut places = places.into_iter();
            let (_, first) = places.next()?;
            if !msg.contains("undefined") && !msg.contains("has no value") && places.next().is_some() {
                return None;
            }
            (first.start + indent, first.col + indent)
        }
    };
    Some(columns(start, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lumen-check-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    #[test]
    fn unsaved_text_takes_the_place_of_a_module() {
        let dir = folder("unsaved");
        let main = dir.join("main.lm");
        let helper = dir.join("helper.lm");
        std::fs::write(&helper, "fn one():\n    return gone\n").unwrap();
        let src = "import helper\nprint(helper.one())\n";
        let on_disk = check(src, Some(&main), &dir, &HashMap::new());
        let error = on_disk.error.expect("the module on the disk has an error");
        assert_eq!((error.line, error.columns), (Some(2), Some((12, 16))), "{error:?}");
        assert_eq!(error.file.map(PathBuf::from), Some(helper.clone()));
        assert_eq!(on_disk.modules, std::slice::from_ref(&helper));

        let mut unsaved = HashMap::from([(helper, "fn one():\n    return 1\n".to_string())]);
        assert_eq!(check(src, Some(&main), &dir, &unsaved).error, None);
        // A module that was never saved.
        unsaved.insert(dir.join("fresh.lm"), "fn two():\n    return 2\n".to_string());
        assert_eq!(check("import fresh\nprint(fresh.two())\n", Some(&main), &dir, &unsaved).error, None);
        // The next compilation reads the disk again.
        assert!(check(src, Some(&main), &dir, &HashMap::new()).error.is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_unsaved_file_can_have_the_name_of_a_standard_module() {
        let dir = folder("names");
        let file = dir.join("json.lm");
        let src = "import json\nprint(json.parse(\"[1]\"))\n";
        let unsaved = HashMap::from([(file.clone(), src.to_string())]);
        assert_eq!(check(src, Some(&file), &dir, &unsaved).error, None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_byte_order_mark_is_not_a_column() {
        let columns = |src: &str| locate("parse", "line 1, col 5: x", src).columns;
        assert_eq!(columns("let = 1\n"), Some((5, 6)));
        assert_eq!(columns("\u{feff}let = 1\n"), Some((5, 6)));
    }

    #[test]
    fn the_message_and_the_headline_differ_by_the_line() {
        let found = locate("parse", "line 2, col 1: bad\u{1}", "a\nb\n");
        assert_eq!((found.message.as_str(), found.headline.as_str()), ("bad\u{1}", "line 2: bad\u{1}"));
        let found = locate("type", "'x' is bad (line 2)", "a\nx = 1\n");
        assert_eq!((found.message.as_str(), found.columns), ("'x' is bad", Some((1, 2))));
    }
}
