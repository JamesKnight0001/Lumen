//! Line ends, tabs, blank lines and comments that an editor or another system
//! may leave in a file do not change what the program means (LANG-92).
use std::path::PathBuf;
use std::process::{Command, Output};

const LUMEN: &str = env!("CARGO_BIN_EXE_lumen");

struct Source(PathBuf);
impl Source {
    fn new(tag: &str, text: &str) -> Self {
        let file = std::env::temp_dir().join(format!("lumen_layout_{tag}_{}.lm", std::process::id()));
        std::fs::write(&file, text).unwrap();
        Source(file)
    }
    fn run(&self, engine: &str) -> Output {
        let mut command = Command::new(LUMEN);
        command.args(["run", engine]).arg(&self.0).env("LUMEN_RUN_NATIVE", "0");
        command.output().unwrap()
    }
}
impl Drop for Source {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

const PROGRAM: &str = "\
fn f(n):
    # a comment
    if n > 1:
        let text = \"\"\"a
b\"\"\"

        return len(text)
    return 1 + \\
        n

print(f(1), f(2))
for i in 0..2:
    print(i)
";

#[test]
fn line_ends_tabs_and_blank_lines_do_not_change_a_program() {
    let tabs = PROGRAM.replace("    ", "\t");
    let sources = [
        ("lf", PROGRAM.to_string()),
        ("no_end", PROGRAM.trim_end().to_string()),
        ("cr", PROGRAM.replace('\n', "\r")),
        ("bom", format!("\u{feff}{PROGRAM}")),
        ("form_feed", PROGRAM.replace("\nprint", "\n\u{c}\nprint")),
        ("tabs", tabs.clone()),
        ("tab_functions", tabs.replace("\tprint(i)", "    print(i)")),
        ("spaces_then_tab", PROGRAM.replace("        ", "    \t")),
        ("blank_lines", PROGRAM.replace("\n\n", "\n \t \n\t\n  # c\n\t # d\n")),
        ("blanks_behind", PROGRAM.replace('\n', " \t\n")),
        ("ends_in_blanks", format!("{PROGRAM}    \t ")),
        ("ends_in_comment", format!("{PROGRAM}  # the end")),
    ];
    for (tag, text) in &sources {
        // A CR alone inside a string stays what it is: one character.
        for engine in ["--interp", "--vm"] {
            let out = Source::new(tag, text).run(engine);
            let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
            let want = if *tag == "blanks_behind" { "2 5\n0\n1\n" } else { "2 3\n0\n1\n" };
            assert_eq!(stdout.replace("\r\n", "\n"), want, "{tag} {engine}: {stderr}");
        }
    }
    let crlf = Source::new("crlf", &PROGRAM.replace('\n', "\r\n")).run("--vm");
    assert!(crlf.status.success(), "{}", String::from_utf8_lossy(&crlf.stderr));
}

#[test]
fn an_error_names_its_line_when_lines_end_with_a_cr() {
    let source = Source::new("cr_error", "let xs = [1]\r# comment\r  \rprint(xs[4])\r");
    for engine in ["--interp", "--vm"] {
        let out = source.run(engine);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(".lm:4:1"), "{stderr}");
        assert!(stderr.contains("4 | print(xs[4])"), "{stderr}");
    }
}

#[test]
fn an_indentation_that_depends_on_the_width_of_a_tab_is_an_error() {
    let source = Source::new("mixed", "if true:\n\t  print(1)\n    \tprint(2)\n");
    let out = source.run("--vm");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("depends on the width of a tab"), "{stderr}");
    assert!(stderr.contains(".lm:3:6"), "{stderr}");
}
