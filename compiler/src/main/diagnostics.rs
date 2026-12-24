//! Printing errors with their source line.

use super::*;
pub(super) use lumenc::check::{display_path, error_code_for, kind_and_message, locate, Diagnostic};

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

pub(super) fn print_pretty(kind: &str, msg: &str, src: &str) {
    let Diagnostic { code, headline, file, line: line_no, columns: span, text, .. } = &locate(kind, msg, src);
    let file = file.as_deref().map(display_path).unwrap_or_else(current_file);
    if MESSAGE_FORMAT_JSON.load(Ordering::Relaxed) {
        let line_j = line_no.map_or("null".to_string(), |n| n.to_string());
        let (col_j, end_j) =
            span.map_or(("null".to_string(), "null".to_string()), |(a, b)| (a.to_string(), b.to_string()));
        eprintln!(
            "{{\"code\":\"{code}\",\"kind\":\"{}\",\"message\":\"{}\",\"file\":\"{}\",\"line\":{line_j},\"column\":{col_j},\"end_column\":{end_j}}}",
            json_escape(kind),
            json_escape(headline),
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
    match text.as_deref().and_then(|t| lumenc::srcmap::lines(t).nth(line.saturating_sub(1))) {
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
    let (kind, msg) = kind_and_message(&err);
    fatal_pretty(kind, msg, src);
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
