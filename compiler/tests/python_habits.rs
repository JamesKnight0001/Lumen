//! Errors for what a Python programmer writes first name Lumen's way.

fn error_of(source: &str) -> String {
    match lumenc::parse_program(source) {
        Ok(_) => panic!("parsed: {source}"),
        Err(e) => e.to_string(),
    }
}

#[test]
fn a_named_argument_may_be_a_word_of_lumen() {
    for (source, wanted) in [
        ("print(\"a\", with=1)\n", "`print` has no parameter `with`; it has `sep`, `end`, `flush`"),
        ("fn f(a): return a\nprint(f(for=1))\n", "`f` has no parameter `for`; it has `a`"),
    ] {
        let error = match lumenc::compile(source, std::path::Path::new("."), false) {
            Ok(_) => panic!("compiled: {source}"),
            Err(e) => e.to_string(),
        };
        assert!(error.contains(wanted), "{error}");
    }
}

#[test]
fn repr_and_conversions_in_f_strings_name_str() {
    // `repr` is a free name, so the error comes after parsing.
    let file = std::env::temp_dir().join(format!("lumen_repr_{}.lm", std::process::id()));
    std::fs::write(&file, "print(repr(1))\n").unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let out = std::process::Command::new(lumen).arg("check").arg(&file).output().unwrap();
    let _ = std::fs::remove_file(&file);
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(error.contains("write `str(x)`"), "{error}");
    let error = error_of("let x = 1\nprint(f\"{x!r}\")\n");
    assert!(error.contains("`!r` is not supported; write {str(x)}"), "{error}");
}

#[test]
fn nil_for_a_typed_field_names_the_type_to_write() {
    let source = "struct Job:\n    log: str\n\nprint(Job(nil))\n";
    let error = match lumenc::compile(source, std::path::Path::new("."), false) {
        Ok(_) => panic!("compiled"),
        Err(e) => e.to_string(),
    };
    assert!(error.contains("write `str?` for a value that may be nil"), "{error}");
}
