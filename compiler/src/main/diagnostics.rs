//! Printing errors with their source line.

use super::*;

pub(super) fn fatal(msg: &str) -> ! {
    if MESSAGE_FORMAT_JSON.load(Ordering::Relaxed) {
        let code = error_code_for("error", msg);
        let file = current_file();
        eprintln!(
            "{{\"code\":\"{code}\",\"kind\":\"error\",\"message\":\"{}\",\"file\":\"{}\",\"line\":null,\"column\":null,\"end_column\":null}}",
            json_escape(msg),
            json_escape(&file)
        );
    } else {
        eprintln!("{msg}");
    }
    std::process::exit(1);
}

pub(super) fn error_code_for(kind: &str, msg: &str) -> &'static str {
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
pub(super) fn find_line_col(msg: &str) -> (Option<usize>, Option<usize>) {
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

/// The part of source line `text` that an error is about, as 1-based character
/// columns: the first one and the one after the last. `byte_col` is the start
/// if the compiler pass knew it. Otherwise it is where the first name that the
/// message quotes stands in the line, if there is no doubt which one is meant.
fn error_span(text: &str, byte_col: Option<usize>, msg: &str) -> Option<(usize, usize)> {
    use lumenc::lexer::{Lexer, Tok};
    let indent = text.len() - text.trim_start().len();
    let tokens = Lexer::new(&text[indent..]).tokenize().unwrap_or_default();
    let (start, end) = match byte_col {
        Some(c) => {
            let end = tokens.iter().find(|t| t.start + indent == c && t.start > 0).map(|t| t.col + indent);
            (c, end.unwrap_or(c + 1))
        }
        None => {
            let name = msg.split('\'').nth(1)?;
            let mut places = tokens.iter().enumerate().filter(|(i, t)| {
                let member = *i > 0 && matches!(tokens[i - 1].tok, Tok::Dot | Tok::QuestionDot);
                t.start > 0 && matches!(&t.tok, Tok::Ident(n) if n == name) && !(member && msg.contains("undefined"))
            });
            let (_, first) = places.next()?;
            if !msg.contains("undefined") && !msg.contains("has no value") && places.next().is_some() {
                return None;
            }
            (first.start + indent, first.col + indent)
        }
    };
    let column = |byte: usize| text.char_indices().take_while(|(i, _)| *i + 1 < byte).count() + 1;
    let first = column(start);
    Some((first, column(end).max(first + 1)))
}

pub(super) fn print_pretty(kind: &str, msg: &str, src: &str) {
    let msg = &lumenc::imports::demangle_message(msg);
    let (raw_line, col_no) = find_line_col(msg);
    // A line inside an imported module is encoded with its file (srcmap):
    // name that file and show its source instead of the entry file's.
    let (module_file, line_no) = match raw_line {
        Some(n) => {
            let (f, l) = lumenc::srcmap::decode(n);
            (f, Some(l))
        }
        None => (None, None),
    };
    let module_src = module_file.as_ref().map(|f| lumenc::srcmap::source_text(f).unwrap_or_default());
    let src: &str = module_src.as_deref().unwrap_or(src);
    let mut headline = match line_no {
        Some(_) => msg
            .rfind(" (line ")
            .map(|i| &msg[..i])
            .unwrap_or(msg)
            .trim_end()
            .to_string(),
        None => msg.to_string(),
    };
    if let (Some(f), Some(raw), Some(l)) = (&module_file, raw_line, line_no) {
        let shown = display_path(f);
        headline = headline.replace(&format!("line {raw}"), &format!("{shown} line {l}"));
    }
    if let Some(c) = col_no {
        headline = headline.replacen(&format!(", col {c}:"), ":", 1);
    }
    let text = line_no.and_then(|n| src.lines().nth(n.checked_sub(1)?));
    let span = text.and_then(|t| error_span(t, col_no, msg));
    let code = error_code_for(kind, msg);
    if MESSAGE_FORMAT_JSON.load(Ordering::Relaxed) {
        let file = module_file.as_deref().map(display_path).unwrap_or_else(current_file);
        let line_j = line_no.map_or("null".to_string(), |n| n.to_string());
        let (col_j, end_j) =
            span.map_or(("null".to_string(), "null".to_string()), |(a, b)| (a.to_string(), b.to_string()));
        eprintln!(
            "{{\"code\":\"{code}\",\"kind\":\"{}\",\"message\":\"{}\",\"file\":\"{}\",\"line\":{line_j},\"column\":{col_j},\"end_column\":{end_j}}}",
            json_escape(kind),
            json_escape(&headline),
            json_escape(&file),
        );
        return;
    }
    let tag = if kind == "warning" {
        format!("warning[{code}]")
    } else if kind.is_empty() {
        format!("error[{code}]")
    } else {
        format!("{kind} error[{code}]")
    };
    eprintln!("{tag}: {headline}");
    if let Some(l) = line_no {
        let file = module_file.as_deref().map(display_path).unwrap_or_else(current_file);
        if !file.is_empty() {
            let col = span.map_or(String::new(), |(c, _)| format!(":{c}"));
            eprintln!("  --> {file}:{l}{col}");
        }
    }
    if let Some(n) = line_no {
        if let Some(text) = text {
            eprintln!("  {n:>4} | {text}");
            let indent = text.chars().take_while(|c| c.is_whitespace()).count();
            let (first, end) = span.unwrap_or((indent + 1, indent + 2));
            // Keep tabs, so that the marks stand under the text.
            let pad: String = text.chars().take(first - 1).map(|c| if c == '\t' { c } else { ' ' }).collect();
            eprintln!("       | {pad}{}", "^".repeat(end - first));
        } else {
            eprintln!("  (at line {n})");
        }
    }
}

/// Print a runtime error: the message, `--> path:line:column` (the entry file
/// included), the source line with a caret under the statement, and a hint for
/// common errors. The native runtime prints the same heading (`lumen_print_err_line` in lumen_rt.c).
pub(super) fn print_runtime(msg: &str, line: u32, src: &str) {
    let msg = &lumenc::imports::demangle_message(msg);
    if MESSAGE_FORMAT_JSON.load(Ordering::Relaxed) {
        let msg = if line == 0 { msg.to_string() } else { format!("{msg} (line {line})") };
        return print_pretty("runtime", &msg, src);
    }
    eprintln!("runtime error[{}]: {msg}", error_code_for("runtime", msg));
    if line != 0 {
        print_runtime_location(line, src);
    }
    if let Some(help) = lumenc::hints::runtime_hint(msg) {
        eprintln!("  = help: {help}");
    }
}

pub(super) fn print_runtime_location(line: u32, src: &str) {
    let (module, line) = lumenc::srcmap::decode(line as usize);
    let path = lumenc::srcmap::display_path(&module.clone().unwrap_or_else(lumenc::srcmap::entry));
    let text = match &module {
        Some(file) => lumenc::srcmap::source_text(file),
        None => Some(src.to_string()),
    };
    match text.as_deref().and_then(|t| t.lines().nth(line.saturating_sub(1))) {
        Some(text) => {
            let col = lumenc::srcmap::statement_column(text);
            eprintln!("  --> {path}:{line}:{col}");
            eprintln!("  {line:>4} | {text}");
            eprintln!("       | {}^", " ".repeat(col - 1));
        }
        None => eprintln!("  --> {path}:{line}"),
    }
}

pub(super) fn fatal_pretty(kind: &str, msg: &str, src: &str) -> ! {
    print_pretty(kind, msg, src);
    std::process::exit(1);
}

/// Runtime failure with the interpreter's call frames. Native backends print a
/// native stack trace from the runtime instead.
/// `line` is the engine's encoded line number, 0 when it has none.
pub(super) fn fatal_runtime(msg: &str, line: u32, src: &str, trace: &[String]) -> ! {
    print_runtime(msg, line, src);
    if !trace.is_empty() {
        eprintln!("stack trace:");
        for (i, name) in trace.iter().take(16).enumerate() {
            eprintln!("  #{i} {name}");
        }
    }
    std::process::exit(1);
}

pub(super) fn fatal_compile(err: CompileError, src: &str) -> ! {
    let (kind, msg) = match &err {
        CompileError::Lex(m) => ("lex", m.clone()),
        // The type checker's errors travel as parse errors; report them as
        // type errors (E0004) without repeating the word in the headline.
        CompileError::Parse(m) => match m.strip_prefix("type error in ") {
            Some(rest) => ("type", rest.to_string()),
            None if [" argument(s)", "no method '", "no type has a method '", "and is no function"]
                .iter()
                .any(|text| m.contains(text)) =>
            {
                ("type", m.clone())
            }
            None => ("parse", m.clone()),
        },
        CompileError::Import(m) => ("import", m.clone()),
        CompileError::Name(m) => ("compile", m.clone()),
    };
    fatal_pretty(kind, &msg, src);
}

/// A module path as the user would type it: relative to the working
/// directory when possible, without Windows' `\\?\` prefix.
pub(super) fn display_path(p: &str) -> String {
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

pub(super) fn run_source(src: &str, base_dir: &std::path::Path) {
    let optimize = std::env::var("LUMEN_NO_OPT").as_deref() != Ok("1");
    let prog = match lumenc::compile(src, base_dir, optimize) {
        Ok(p) => p,
        Err(e) => fatal_compile(e, src),
    };
    let mut interp = interp::Interp::new();
    if let Err(e) = interp.run(&prog) {
        fatal_runtime(&e, interp.current_line(), src, &interp.trace());
    }
}
