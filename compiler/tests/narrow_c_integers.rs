//! Narrow integers are widened for C (COMPAT-19). Callees on Apple arm64,
//! 32-bit ARM and RISC-V read the whole register, so an unmarked `i8` argument
//! reaches them with garbage in its upper bits.

use std::process::Command;

const HOSTED: &str = r#"
extern "C":
    fn narrow(a: i8, b: u8, c: i16, d: u16, e: bool, f: i32, g: u32) -> i32
@nogc
fn from_nogc(a: i8, e: bool) -> i16:
    unsafe:
        return narrow(a, 1, -2, 3, e, 5, 6) as i16
export fn result(a: i8) -> u8:
    return 200
print(narrow(-1, 255, -2, 65535, true, -3, 7))
"#;

const FREESTANDING: &str = r#"
extern "C" from "c":
    fn narrow(a: i8, b: u8, e: bool, f: i32, g: u32) -> i32
export extern "C" fn result(a: i8) -> u16:
    unsafe:
        return narrow(a, 1, true, 5, 6)
fn entry() -> i64:
    return 0
"#;

/// The attribute and type of each argument of the calls to `narrow`, and the
/// definitions of `names` up to their parameters.
fn emit(source: &str, kind: &str, target: &str, names: &[&str]) -> (Vec<String>, Vec<String>) {
    let file = std::env::temp_dir().join(format!("lumen_narrow_{}_{kind}_{target}.lm", std::process::id()));
    std::fs::write(&file, source).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_lumen"))
        .arg("emit")
        .arg(&file)
        .args(["--backend", "llvm", "--kind", kind, "--target", target])
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&file);
    assert!(out.status.success(), "{target}: {}", String::from_utf8_lossy(&out.stderr));
    let ir = String::from_utf8_lossy(&out.stdout).into_owned();
    let calls = ir
        .lines()
        .filter_map(|l| l.split_once("call i32 @narrow("))
        .map(|(_, args)| {
            let types = args.trim_end_matches(')').split(", ").map(|a| a.rsplit_once(' ').unwrap().0);
            types.collect::<Vec<_>>().join(", ")
        })
        .collect();
    let definitions = names
        .iter()
        .map(|name| {
            let line = ir.lines().find(|l| l.starts_with("define") && l.contains(&format!("@{name}(")));
            line.unwrap_or_else(|| panic!("no {name}:\n{ir}")).split('@').next().unwrap().trim().to_string()
        })
        .collect();
    (calls, definitions)
}

#[test]
fn hosted_calls_and_results_widen_narrow_integers() {
    for target in ["x86_64-pc-windows-gnu", "x86_64-unknown-linux-gnu", "aarch64-apple-darwin"] {
        let (calls, definitions) = emit(HOSTED, "cdylib", target, &["lmc_from_nogc", "lumen_export_result"]);
        let common = "i8 signext, i8 zeroext, i16 signext, i16 zeroext";
        assert_eq!(
            calls,
            [format!("{common}, i1 zeroext, i32, i32"), format!("{common}, i8 zeroext, i32, i32")],
            "{target}"
        );
        assert_eq!(definitions, ["define signext i16", "define zeroext i8"], "{target}");
    }
}

#[test]
fn freestanding_calls_and_results_widen_narrow_integers() {
    for (target, word) in [("thumbv7em-none-eabihf", "i32"), ("riscv64-unknown-none-elf", "i32 signext")] {
        let (calls, definitions) = emit(FREESTANDING, "freestanding", target, &["result"]);
        assert_eq!(calls, [format!("i8 signext, i8 zeroext, i8 zeroext, {word}, {word}")], "{target}");
        assert_eq!(definitions, ["define zeroext i16"], "{target}");
    }
}
