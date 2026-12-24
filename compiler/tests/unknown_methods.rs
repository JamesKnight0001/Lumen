//! A method name that nothing has is one compile error, whichever engine is
//! asked, also in a function that is never called, and so is one that the known
//! type of the value has not. Where the type is not known, a name that some type
//! has is left to the running program (tests/regressions/method_of_another_type.lm).

use std::process::Command;

const BUTTON: &str = "\
struct Button:
    name: str
    on_click: any

impl Button:
    fn rename(self, name):
        self.name = name

";

/// The error text of every engine, the location included.
fn errors(program: &str) -> Vec<(String, String)> {
    let dir = std::env::temp_dir().join(format!("lumen_unknown_methods_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("p.lm"), program).unwrap();
    let mut all = Vec::new();
    for command in ["check", "run --vm", "run --interp", "build --backend llvm", "build --backend asm"] {
        let out = Command::new(env!("CARGO_BIN_EXE_lumen"))
            .args(command.split(' '))
            .arg("p.lm")
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(!out.status.success(), "{command} accepts\n{program}");
        assert!(out.stdout.is_empty(), "{command} ran before the error");
        all.push((command.to_string(), String::from_utf8_lossy(&out.stderr).replace('\r', "")));
    }
    all
}

#[test]
fn every_engine_has_the_same_error_with_its_place() {
    for (body, want) in [
        (
            "print(1)\nfn f(x):\n    return x.nam(\"a\")\n",
            "type error[E0004]: no type has a method 'nam'\n  --> p.lm:11:14\n    11 |     return x.nam(\"a\")\n       |              ^^^\n",
        ),
        (
            "print(1)\nfn f(x):\n    return x.renam(\"a\")\n",
            "type error[E0004]: no type has a method 'renam'; did you mean 'rename'?\n  --> p.lm:11:14\n    11 |     return x.renam(\"a\")\n       |              ^^^^^\n",
        ),
        (
            "print(1)\nfn f(x):\n    return x.name(\"a\")\n",
            "type error[E0004]: field 'name' of struct 'Button' holds a str and is no function; read it without ()\n  --> p.lm:11:14\n    11 |     return x.name(\"a\")\n       |              ^^^^\n",
        ),
        (
            "print(\"a\".uper())\n",
            "type error[E0004]: no method 'uper' on str; did you mean 'upper'?\n  --> p.lm:9:11\n     9 | print(\"a\".uper())\n       |           ^^^^\n",
        ),
        (
            "let xs = [1]\nprint(xs.find(1))\n",
            "type error[E0004]: no method 'find' on list, only on str; write `xs.index(x)` for the place of a value, or `xs.filter(f)`\n  --> p.lm:10:10\n    10 | print(xs.find(1))\n       |          ^^^^\n",
        ),
        (
            "let b = Button(\"ok\", nil)\nprint(b.upper())\n",
            "type error[E0004]: no method 'upper' on struct 'Button'\n  --> p.lm:10:9\n    10 | print(b.upper())\n       |         ^^^^^\n",
        ),
        (
            "Button(\"ok\", nil).renam(\"a\")\n",
            "type error[E0004]: no method 'renam' on struct 'Button'; did you mean 'rename'?\n  --> p.lm:9:19\n     9 | Button(\"ok\", nil).renam(\"a\")\n       |                   ^^^^^\n",
        ),
    ] {
        for (command, error) in errors(&format!("{BUTTON}{body}")) {
            assert_eq!(error, want, "{command}\n{body}");
        }
    }
}

#[test]
fn names_that_something_has_are_no_compile_error() {
    for body in [
        "fn f(x):\n    return x.on_click(1)\n",
        "fn f(x):\n    return x.rename(\"a\")\n",
        "fn f(x):\n    return x.push(1)\n",
        "fn numbers():\n    yield 1\nprint(numbers().collect())\n",
    ] {
        let source = format!("{BUTTON}{body}");
        lumenc::compile(&source, std::path::Path::new("."), true).unwrap_or_else(|e| panic!("{body}{e}"));
    }
}

#[test]
fn an_interactive_session_can_add_the_method_later() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_lumen"))
        .arg("repl")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let lines = "fn turn(pin):\n    return pin.turned()\n\nstruct Pin:\n    n: int\n\nimpl Pin:\n    fn turned(self):\n        return self.n + 40\n\nturn(Pin(2))\n\"a\".uper()\n";
    std::io::Write::write_all(child.stdin.as_mut().unwrap(), lines.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    assert!(text.contains("42"), "{text}");
    assert!(text.contains("no method 'uper' on str"), "{text}");
}
