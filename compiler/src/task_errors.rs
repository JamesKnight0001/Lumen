//! Errors of spawned tasks that nobody awaited. The event loop
//! (`async_lower/runtime.rs`) finds them, and here is what it needs from the
//! engine: the line of the last error that a `try` caught, and the report.
//! `runtime/lumen_rt/task_errors.c` does the same for native programs.
use crate::interp::Value;

thread_local! {
    #[allow(clippy::missing_const_for_thread_local)] // clippy 1.100 reports const initializers
    static CAUGHT_LINE: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Called by the engines when a `try` catches an error of this line.
pub(crate) fn caught_at(line: u32) {
    CAUGHT_LINE.with(|l| l.set(line));
}

pub(crate) fn caught_line() -> u32 {
    CAUGHT_LINE.with(std::cell::Cell::get)
}

/// One line on stderr: the place of the error and its text.
pub(crate) fn report(error: &Value, line: i64) {
    let (path, line) = crate::srcmap::decode(usize::try_from(line).unwrap_or_default());
    let place = if line == 0 {
        String::new()
    } else {
        let path = path.unwrap_or_else(crate::srcmap::entry);
        format!(" at {}:{line}", crate::srcmap::display_path(&path))
    };
    let mut text = format!("error in a task that nobody awaited{place}: ").into_bytes();
    error.write_to(&mut text);
    text.push(b'\n');
    let _ = std::io::Write::flush(&mut std::io::stdout());
    // Without a stderr there is nobody to tell.
    let _ = std::io::Write::write_all(&mut std::io::stderr(), &text);
}
