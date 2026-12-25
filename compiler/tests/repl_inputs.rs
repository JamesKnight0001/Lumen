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

/// An input sees constants, types, enums and traits of the ones before it.
#[test]
fn interactive_contract_keeps_declarations() {
    let out = repl(
        "const K = 2\nK + 1\nfn twice(): return K * 2\n\ntwice()\nenum Color:\n    Red\n    Mix(int)\n\nColor.Red\n\
         match Color.Mix(3):\n    case Color.Mix(n): print(\"mix\", n)\n    case _: print(\"no\")\n\n\
         type Id = int\nlet id: Id = 7\nid\ntrait Named:\n    fn name(self)\n\nstruct P:\n    a: int\n\n\
         impl Named for P:\n    fn name(self): return \"p\"\n\nP(1).name()\n",
    );
    assert!(out.contains("3\n4\nColor.Red\nmix 3\n7\np\n"), "{out}");
}

/// What a file refuses, the prompt refuses too, and the old value stays.
#[test]
fn interactive_contract_refuses_what_a_file_refuses() {
    let out = repl(
        "const K = 2\nK = 3\nK\nlet x: int = 4\nx = \"a\"\nx\nlet p: Nothing = 1\nlet x = \"new\"\nx\n\
         print(missing); print(\"not reached\")\n",
    );
    for part in ["cannot assign to const 'K'", "expected 'int', found 'str'", "unknown type 'Nothing'", "2\n4\nnew\n"] {
        assert!(out.contains(part), "{part}: {out}");
    }
    assert!(!out.contains("not reached"), "{out}");
}

/// The prompt waits for the end of a string, a `try` and a decorated function.
#[test]
fn interactive_contract_waits_for_the_rest() {
    let out = repl(
        "let s = \"\"\"a\n\nb\"\"\"\ns\nlet xs = [1, # one\n 2]\nlen(xs)\ntry: raise \"x\"\ncatch e: print(\"caught\", e)\n\n\
         @nogc\nfn add(a: i64, b: i64) -> i64:\n    return a + b\n\nadd(2, 5)\n",
    );
    assert!(out.contains("a\n\nb\n2\ncaught x\n7\n"), "{out}");
}
