//! `LUMEN_GC_STRESS=n` collects after every n allocations. The tests that run
//! under it prove nothing if it collects less often.

use std::process::Command;

const PROGRAM: &str = "\
import gc
import thread

fn make(n):
    let kept = []
    for i in 0..n:
        kept.push([i])
    return kept.len()

print(make(1000))
let before = gc.live()
for t in [thread.spawn(make, 1000) for _ in 0..4]:
    thread.join(t)
gc.collect()
print(gc.live() - before < 100)
";

fn collections(report: &str) -> usize {
    let at = report.find("collections: ").expect(report) + "collections: ".len();
    report[at..].chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap()
}

#[test]
fn stress_mode_collects_after_every_allocation() {
    let dir = std::env::temp_dir().join(format!("lumen_gc_stress_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("p.lm"), PROGRAM).unwrap();
    for &backend in if cfg!(windows) { &["llvm", "asm"][..] } else { &["llvm"] } {
        let exe = dir.join(format!("{backend}.exe"));
        let built = Command::new(env!("CARGO_BIN_EXE_lumen"))
            .args(["build", "--backend", backend, "p.lm", "-o"])
            .arg(&exe)
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
        for (stress, least, most) in [("1", 1000, usize::MAX), ("100", 10, 200), ("0", 1, 30)] {
            let ran =
                Command::new(&exe).env("LUMEN_GC_STRESS", stress).env("LUMEN_GC_STATS", "1").output().unwrap();
            assert_eq!(String::from_utf8_lossy(&ran.stdout), "1000\ntrue\n", "{backend}, stress {stress}");
            let report = String::from_utf8_lossy(&ran.stderr).into_owned();
            let n = collections(&report);
            assert!((least..=most).contains(&n), "{backend}, stress {stress}: {n} collections");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
