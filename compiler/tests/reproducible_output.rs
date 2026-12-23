//! The same source gives the same code in every build.

use lumenc::{codegen::Codegen, compile, llvmgen::LlvmGen};
use std::path::Path;

#[test]
fn generated_code_does_not_change_between_builds() {
    let mut src = String::from("import json\n");
    for s in 0..6 {
        src += &format!("struct S{s}:\n    a{s}: int\n    b: str\nimpl S{s}:\n");
        for m in 0..4 {
            src += &format!("    fn m{m}(self, k: int) -> int:\n        return self.a{s} + len(self.b) + k\n");
        }
    }
    src += "fn main():\n    for v in [S0(1, \"x\"), S1(2, \"y\"), S5(3, \"z\")]:\n        print(v.m0(1), v.m3(2))\n    print(json.stringify([1]))\n";
    let generate = || {
        let prog = compile(&src, Path::new("."), true).unwrap();
        (Codegen::new().generate(&prog).unwrap(), LlvmGen::new().generate(&prog).unwrap())
    };
    let first = generate();
    for _ in 0..4 {
        // Not assert_eq: a failure would print two whole programs.
        assert!(generate() == first, "two builds of one source gave different code");
    }
}
