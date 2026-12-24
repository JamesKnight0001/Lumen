//! What one input of `lumen repl` sees of the inputs before it.
use std::io::Write;
use std::process::{Command, Stdio};

/// The output of the REPL for `input`, without its prompts.
fn repl(input: &str) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_lumen"))
        .arg("repl")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the REPL");
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
    text.replace("\r\n", "\n").replace("lumen> ", "").replace("  ... ", "")
}

#[test]
fn methods_of_one_name_follow_the_receiver_across_inputs() {
    let out = repl(
        "struct A:\n    x: int\nstruct B:\n    x: int\nimpl A:\n    fn f(self, *v): return [\"A\", v]\n\
         impl B:\n    fn f(self, a, b=9): return [\"B\", a, b]\n\n\
         fn one(p): return p.f(1)\n\n\
         fn named(p): return p.f(1, b=3)\n\n\
         one(A(1))\none(B(1))\nnamed(B(1))\n",
    );
    assert!(out.contains("[\"A\", [1]]\n[\"B\", 1, 9]\n[\"B\", 1, 3]\n"), "{out}");
}
