//! `lumen check` and `lumen lint` warn of a name that is assigned, never read
//! and close to another one. The program still passes the check.

use std::process::{Command, Output};

fn lumen(args: &[&str], program: &str) -> Output {
    let dir = std::env::temp_dir().join(format!("lumen_name_warnings_{}_{}", std::process::id(), args.concat()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("p.lm"), program).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_lumen")).args(args).arg("p.lm").current_dir(&dir).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    out
}

const PROGRAM: &str = "\
fn sum(rows):
    total = 0
    for r in rows:
        totl = total + r
    return total

print(sum([1, 2]))
";

#[test]
fn check_names_the_line_and_the_other_name() {
    let out = lumen(&["check"], PROGRAM);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stderr).replace('\r', "");
    let want = "\
warning[W0001]: 'totl' is assigned but never read; did you mean 'total'? If not, call it '_totl'
  --> p.lm:4:9
     4 |         totl = total + r
       |         ^^^^
";
    assert_eq!(text, want);

    let fixed = lumen(&["check"], &PROGRAM.replace("totl", "total"));
    assert!(fixed.status.success() && fixed.stderr.is_empty(), "{}", String::from_utf8_lossy(&fixed.stderr));
}

#[test]
fn json_and_lint_have_the_same_warning() {
    let json = lumen(&["check", "--message-format", "json"], PROGRAM);
    let text = String::from_utf8_lossy(&json.stderr).to_string();
    assert!(text.contains("\"code\":\"W0001\",\"kind\":\"warning\"") && text.contains("\"line\":4,\"column\":9"), "{text}");

    let lint = lumen(&["lint"], PROGRAM);
    let text = String::from_utf8_lossy(&lint.stdout).to_string();
    assert!(text.contains("warning[L0006] p.lm:4: 'totl' is assigned but never read"), "{text}");
}
