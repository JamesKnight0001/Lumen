//! What happens when nobody reads the output any more, as in
//! `lumen run big.lm | head -1`: the program ends without a message, as other
//! tools do. `runtime/lumen_rt/output.c` does the same for builds.

use std::io::Write;

/// The exit code that shells show for a program that SIGPIPE ended.
const NO_READER: i32 = 141;

/// `print!` and `write_stdout` panic if the output cannot be written. Call this
/// once, at the start of a program that owns its output.
pub fn end_when_nobody_reads() {
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        let text = panic.payload();
        let text = text.downcast_ref::<String>().map(String::as_str).or(text.downcast_ref::<&str>().copied());
        match text.and_then(|t| t.strip_prefix("failed printing to std")) {
            Some(error) if is_closed_pipe(error) => std::process::exit(NO_READER),
            Some(error) => {
                let error = error.split_once(": ").map_or(error, |(_, e)| e);
                let _ = writeln!(std::io::stderr(), "error: cannot write the output: {error}");
                std::process::exit(1);
            }
            None => report(panic),
        }
    }));
}

/// Writes to standard error. Only a reader that is gone matters.
pub fn write_stderr(data: &[u8]) {
    if let Err(e) = std::io::stderr().write_all(data) {
        if e.kind() == std::io::ErrorKind::BrokenPipe {
            panic!("failed printing to stderr: {e}");
        }
    }
}

fn is_closed_pipe(error: &str) -> bool {
    let codes: &[&str] = if cfg!(windows) { &["109", "232"] } else { &["32"] };
    codes.iter().any(|c| error.ends_with(&format!("(os error {c})")))
}
