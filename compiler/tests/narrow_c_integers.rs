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

/// C functions that show the whole register: what they get as an argument, and
/// a result or an argument of a callback with other bits above the narrow value.
const WHOLE_REGISTERS: &str = r#"
#ifdef _WIN32
#define E __declspec(dllexport)
#else
#define E
#endif
#define FUNCTIONS(T) \
    E long long raw_##T(long long x) { return x; } \
    E long long wide_##T(long long x) { return x; } \
    E long long back_##T(long long (*f)(long long), long long x) { return f(x); }
FUNCTIONS(i8) FUNCTIONS(u8) FUNCTIONS(i16) FUNCTIONS(u16) FUNCTIONS(i32) FUNCTIONS(u32) FUNCTIONS(bool)
"#;

/// The type, a value, and the bottom of 0x11223344556677ff, or of 0x..01 for a
/// bool, as that type.
const NARROW: [(&str, &str, &str); 7] = [
    ("i8", "-5", "-1"),
    ("u8", "200", "255"),
    ("i16", "-300", "30719"),
    ("u16", "60000", "30719"),
    ("i32", "-70000", "1432778751"),
    ("u32", "7", "1432778751"),
    ("bool", "true", "true"),
];

#[test]
fn only_the_bits_of_a_narrow_type_count() {
    let Some(clang) = lumenc::llvm::find_clang() else {
        eprintln!("SKIP only_the_bits_of_a_narrow_type_count: no clang");
        return;
    };
    let dir = std::env::temp_dir().join(format!("lumen_whole_registers_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("whole.c"), WHOLE_REGISTERS).unwrap();
    let library = if cfg!(windows) { "whole.dll" } else { "libwhole.so" };
    let mut command = if cfg!(windows) { Command::new("gcc") } else { Command::new(&clang.program) };
    let Ok(built) = command.args(["-O2", "-shared", "-fPIC", "whole.c", "-o", library]).current_dir(&dir).output() else {
        eprintln!("SKIP only_the_bits_of_a_narrow_type_count: no gcc");
        return;
    };
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    let path = dir.join(library).to_string_lossy().replace('\\', "/");
    let mut source = format!("import cffi\nextern \"C\" from \"{path}\":\n");
    for (ty, ..) in NARROW {
        source += &format!("    fn raw_{ty}(x: {ty}) -> i32\n    fn wide_{ty}(x: i64) -> {ty}\n");
        source += &format!("    fn back_{ty}(f: ptr, x: i64) -> {ty}\n");
    }
    source += "let seen = []\nfn note(x):\n    seen.push(x)\n    return x\n";
    let mut want = String::new();
    for (ty, value, bottom) in NARROW {
        let word = if ty == "bool" { "0x1122334455667701" } else { "0x11223344556677ff" };
        source += &format!("print(raw_{ty}({value}), wide_{ty}({word}))\n");
        source += &format!("print(back_{ty}(cffi.callback(note, \"{ty}({ty})\"), {word}), seen.pop())\n");
        let raw = if ty == "bool" { "1" } else { value };
        want += &format!("{raw} {bottom}\n{bottom} {bottom}\n");
    }
    std::fs::write(dir.join("main.lm"), source).unwrap();
    let backends: &[&str] = if cfg!(all(windows, target_arch = "x86_64")) { &["llvm", "asm"] } else { &["llvm"] };
    for optimize in [true, false] {
        let lumen = || {
            let mut c = Command::new(env!("CARGO_BIN_EXE_lumen"));
            c.current_dir(&dir).env("LUMEN_RUN_NATIVE", "0");
            if !optimize {
                c.env("LUMEN_NO_OPT", "1");
            }
            c
        };
        let mut runs = Vec::new();
        for engine in ["--interp", "--vm"] {
            runs.push((engine, lumen().args(["run", engine, "main.lm"]).output().unwrap()));
        }
        for backend in backends {
            let exe = dir.join(format!("{backend}{optimize}{}", std::env::consts::EXE_SUFFIX));
            let out = lumen().args(["build", "--backend", backend, "main.lm", "-o"]).arg(&exe).output().unwrap();
            assert!(out.status.success(), "{backend}: {}", String::from_utf8_lossy(&out.stderr));
            runs.push((backend, Command::new(&exe).current_dir(&dir).output().unwrap()));
        }
        for (engine, out) in runs {
            let text = String::from_utf8_lossy(&out.stdout).replace('\r', "");
            assert_eq!(text, want, "{engine}, optimizer {optimize}: {}", String::from_utf8_lossy(&out.stderr));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
