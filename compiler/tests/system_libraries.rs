//! Libraries of Windows are loaded from the system folder. A file of the same
//! name beside the program is not looked at.
#![cfg(windows)]

use std::process::Command;

const PROGRAM: &str = "\
import crypto
import sqlite

let db = sqlite.open(\":memory:\")
print(sqlite.query(db, \"select 6 * 7 as answer\")[0][\"answer\"])
sqlite.close(db)
print(crypto.random_hex(8).len())
print({\"name\": 1}[\"name\"])
";

#[test]
fn a_planted_library_is_not_loaded() {
    let dir = std::env::temp_dir().join(format!("lumen_system_libraries_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("p.lm"), PROGRAM).unwrap();
    for name in ["bcrypt.dll", "advapi32.dll", "secur32.dll", "winhttp.dll", "winsqlite3.dll"] {
        std::fs::write(dir.join(name), "not a library").unwrap();
    }
    for backend in ["llvm", "asm"] {
        let exe = dir.join(format!("{backend}.exe"));
        let built = Command::new(env!("CARGO_BIN_EXE_lumen"))
            .args(["build", "--backend", backend, "p.lm", "-o"])
            .arg(&exe)
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
        let ran = Command::new(&exe).output().unwrap();
        let text = String::from_utf8_lossy(&ran.stdout).replace('\r', "");
        assert_eq!(text, "42\n16\n1\n", "{backend}: {}", String::from_utf8_lossy(&ran.stderr));
    }
    let _ = std::fs::remove_dir_all(&dir);
}
