//! Commands for the shell of the system.

use std::process::Command;

/// The shell with `command` as its command line. Python starts `cmd` with the
/// same quotes: `cmd` removes them, and those in the command stay.
#[cfg(windows)]
pub(super) fn shell(command: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let mut shell = Command::new("cmd.exe");
    shell.raw_arg(format!("/C \"{command}\""));
    shell
}

#[cfg(not(windows))]
pub(super) fn shell(command: &str) -> Command {
    let mut shell = Command::new("/bin/sh");
    shell.args(["-c", command]);
    shell
}
