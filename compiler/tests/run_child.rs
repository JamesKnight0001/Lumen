//! `lumen run` of a program that starts threads runs it as a native build.
//! The program must behave as if it were the `lumen run` process itself.

use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lumen_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Source that makes `lumen run` choose a native build.
const THREADS: &str = "import thread\n\nfn idle(n):\n    return n\n\nlet started = thread.spawn(idle, 1)\nthread.join(started)\n";

fn lumen_run(dir: &Path, source: &str, args: &[&str]) -> Command {
    let program = dir.join("prog.lm");
    std::fs::write(&program, source).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_lumen"));
    command
        .arg("run")
        .arg(&program)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null());
    command
}

fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

#[test]
fn ending_lumen_run_ends_the_server_it_runs() {
    let dir = scratch("run_child_server");
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let source = format!(
        "import net\nimport os\n{THREADS}\nlet server = net.listen(\"127.0.0.1\", int(os.user_args()[0]))\nwhile true:\n    net.close(net.accept(server))\n"
    );
    let mut run = lumen_run(&dir, &source, &[&port.to_string()])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let listening = || TcpStream::connect(("127.0.0.1", port)).is_ok();
    let started = wait_until(Duration::from_secs(300), || {
        listening() || run.try_wait().unwrap().is_some()
    });
    assert!(started && listening(), "the server did not start");

    // Ends this one process only, not the processes it started.
    run.kill().unwrap();
    run.wait().unwrap();

    assert!(
        wait_until(Duration::from_secs(10), || !listening()),
        "the program still holds port {port} after `lumen run` ended"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_program_that_the_running_program_leaves_behind_goes_on() {
    let dir = scratch("run_child_left_behind");
    let command = if cfg!(windows) {
        std::fs::write(
            dir.join("late.bat"),
            "ping -n 4 127.0.0.1 >nul\r\necho done> marker.txt\r\n",
        )
        .unwrap();
        "start /b cmd /c .\\\\late.bat >nul 2>&1"
    } else {
        "(sleep 3; echo done > marker.txt) >/dev/null 2>&1 &"
    };
    let source = format!("import os\n{THREADS}\nos.system(\"{command}\")\nos.exit(7)\n");
    let status = lumen_run(&dir, &source, &[])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();

    assert_eq!(status.code(), Some(7), "the exit code of the program");
    let marker = dir.join("marker.txt");
    assert!(!marker.exists(), "the left-behind program finished too early");
    assert!(
        wait_until(Duration::from_secs(30), || marker.exists()),
        "the left-behind program was ended with `lumen run`"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
