//! Errors of spawned tasks that nobody awaits.
use super::*;

const PROGRAM: &str = r#"import async

async fn check(n):
    await async.sleep_ms(1)
    if n > 1:
        raise f"no {n}"
    return n

async fn deep():
    return await check(3)

fn divide(a, b):
    return a / b

async fn divides():
    return divide(1, 0)

async fn main():
    async.spawn(check(1))
    async.spawn(check(2))
    async.spawn(deep())
    async.spawn(divides())
    let awaited = async.spawn(check(4))
    let late = async.spawn(check(5))
    let both = [async.spawn(check(6)), async.spawn(check(1))]
    # Each wait lets every task run at least once, however slow the machine is.
    for i in 0..5:
        await async.sleep_ms(20)
    for task in [awaited, late, async.gather(both)]:
        try:
            await task
        catch e:
            print("caught", e)
    AT_THE_END
"#;

/// The output, and the sorted reports, of the program on an engine.
fn run(engine: &str, end: &str) -> (String, Vec<String>) {
    let dir = temp_dir().join(format!("lumen_tasks_{engine}_{}", end.len()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("tasks.lm"), PROGRAM.replace("AT_THE_END", end)).unwrap();
    let lumen = || {
        let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_lumen"));
        c.current_dir(&dir).env("LUMEN_RUN_NATIVE", "0");
        c
    };
    let out = if engine.starts_with("--") {
        lumen().args(["run", engine, "tasks.lm"]).output().unwrap()
    } else {
        let built = lumen().args(["build", "--backend", engine, "tasks.lm", "-o", "tasks.exe"]).output().unwrap();
        assert!(built.status.success(), "{engine}: {}", String::from_utf8_lossy(&built.stderr));
        std::process::Command::new(dir.join("tasks.exe")).current_dir(&dir).output().unwrap()
    };
    let text = |b: &[u8]| String::from_utf8_lossy(b).replace("\r\n", "\n");
    let mut reports: Vec<String> = text(&out.stderr).lines().map(str::to_string).collect();
    reports.sort();
    assert_eq!(out.status.code(), Some(0), "{engine}: {reports:?}");
    let _ = std::fs::remove_dir_all(&dir);
    (text(&out.stdout), reports)
}

/// The engines that can run here.
fn engines() -> &'static [&'static str] {
    if cfg!(windows) { &["--interp", "--vm", "llvm", "asm"] } else { &["--interp", "--vm", "llvm"] }
}

const REPORTS: [&str; 3] = [
    "error in a task that nobody awaited at tasks.lm:13: division by zero",
    "error in a task that nobody awaited at tasks.lm:6: no 2",
    "error in a task that nobody awaited at tasks.lm:6: no 3",
];

#[test]
fn unawaited_task_errors_are_reported_at_the_end() {
    for engine in engines() {
        let (out, reports) = run(engine, "print(\"end\")");
        assert_eq!(out, "caught no 4\ncaught no 5\ncaught no 6\nend\n", "{engine}");
        assert_eq!(reports, REPORTS, "{engine}");
    }
}

/// A server that waits for ever still tells which of its tasks failed.
#[test]
fn unawaited_task_errors_are_reported_while_the_program_waits() {
    for engine in engines() {
        let (_, reports) = run(engine, "await async.sleep_ms(1500)\n    os.exit(0)");
        assert_eq!(reports, REPORTS, "{engine}");
    }
}
