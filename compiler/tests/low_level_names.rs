//! Code without a runtime cannot report a variable without a value when it
//! runs, so the compiler refuses the program.
use lumenc::freestanding;

fn error(src: &str) -> String {
    let dir = std::env::temp_dir();
    match lumenc::compile_with_target(src, &dir, true, 4, None) {
        Err(e) => e.to_string(),
        Ok(p) => freestanding::generate_ir_for_target(&p, freestanding::TARGET).expect_err("this program compiled"),
    }
}

#[test]
fn an_unknown_name_is_an_error() {
    let e = error("fn entry() -> i64:\n    return nothere + 1\n");
    assert!(e.contains("undefined variable 'nothere'"), "{e}");
    let e = error("fn entry() -> i64:\n    let p: *u8 = null\n    return p as i64\n");
    assert!(e.contains("undefined variable 'null'; write `nil`"), "{e}");
}

#[test]
fn a_variable_that_may_have_no_value_is_an_error() {
    let e = error("fn f(n: i64) -> i64:\n    if n > 0:\n        let x = 5\n    return x\n\nfn entry() -> i64: return f(1)\n");
    assert!(e.contains("line 4: 'x' may have no value here; give it one before"), "{e}");
}

const LEASE: &str = "repr(C) struct Lease:\n    address: i64\n    seconds: i64\n\n";

#[test]
fn a_named_first_field_leaves_the_others_zero() {
    let src = format!("{LEASE}fn entry() -> i64:\n    let l = Lease(address: 5)\n    return l.seconds\n");
    let program = lumenc::compile_with_target(&src, &std::env::temp_dir(), true, 4, None).expect("it compiles");
    freestanding::generate_ir_for_target(&program, freestanding::TARGET).expect("a struct with one named field");
    let e = error(&format!("{LEASE}fn entry() -> i64:\n    let l = Lease(5)\n    return l.seconds\n"));
    assert!(e.contains("name the fields to leave the rest zero"), "{e}");
}
