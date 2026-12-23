//! Errors for what a Python programmer writes first name Lumen's way.

fn error_of(source: &str) -> String {
    match lumenc::parse_program(source) {
        Ok(_) => panic!("parsed: {source}"),
        Err(e) => e.to_string(),
    }
}

#[test]
fn a_keyword_argument_that_is_a_word_of_lumen_gets_the_same_message() {
    for source in ["print(\"a\", end=\"\")\n", "print(open(\"f\", with=1))\n"] {
        let error = error_of(source);
        assert!(error.contains("arguments cannot be named with `=`"), "{error}");
    }
}

#[test]
fn repr_and_conversions_in_f_strings_name_str() {
    let error = error_of("print(repr(1))\n");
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
