//! Files of a program that have the name of a standard module.

use std::path::Path;
use std::process::Command;

/// Writes `files` into a new folder and runs the first one. Returns what it
/// printed, errors too.
fn run(folder: &str, files: &[(&str, &str)], engine: &str) -> String {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("module_names_{folder}_{}", &engine[2..]));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, text) in files {
        std::fs::write(dir.join(name), text).unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_lumen"))
        .args(["run", engine, files[0].0])
        .current_dir(&dir)
        .env("LUMEN_RUN_NATIVE", "0")
        .output()
        .unwrap();
    let text = [out.stdout, out.stderr].concat();
    String::from_utf8_lossy(&text).replace('\r', "")
}

fn check(folder: &str, files: &[(&str, &str)], want: &str) {
    for engine in ["--vm", "--interp"] {
        let got = run(folder, files, engine);
        assert!(got.starts_with(want), "{engine}: expected {want:?}, got {got:?}");
    }
}

#[test]
fn a_file_named_like_a_standard_module_can_import_that_module() {
    check("own", &[("json.lm", "import json\nfn main():\n    print(json.stringify([1]))\n")], "[1]\n");
    check("own_lumen", &[("csv.lm", "import csv\nfn main():\n    print(csv.parse(\"a,b\"))\n")], "[[\"a\", \"b\"]]\n");
}

#[test]
fn an_imported_file_named_like_a_standard_module_can_import_that_module() {
    let math = "import math\npub fn root(x):\n    return math.sqrt(x)\n";
    check("imported", &[("main.lm", "import math\nfn main():\n    print(math.root(9.0))\n"), ("math.lm", math)], "3.0\n");
}

#[test]
fn a_standard_module_does_not_import_a_file_of_the_program() {
    let files = [
        ("main.lm", "import toml\nfn main():\n    print(toml.parse(\"a = 1\"))\n"),
        ("json.lm", "pub fn hello():\n    return 1\n"),
    ];
    check("inner", &files, "{\"a\": 1}\n");
}

#[test]
fn an_error_says_that_a_file_hides_a_standard_module() {
    let files = [
        ("main.lm", "import math\nfn main():\n    print(math.sqrt(4.0))\n"),
        ("math.lm", "pub fn hello():\n    return 1\n"),
    ];
    check(
        "hides",
        &files,
        "import error[E0003]: module 'math' has no function 'sqrt'; this 'math' is the file math.lm, \
         which hides the standard module: rename the file to use both\n  --> main.lm:3:11\n",
    );
}

#[test]
fn a_file_that_imports_itself_is_told_so() {
    let files = [("helper.lm", "import helper\nfn main():\n    print(1)\n")];
    check("itself", &files, "import error[E0003]: this file is the module 'helper'; it can use its own names without an import");
}
