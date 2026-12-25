//! Files that are not UTF-8 text: every command says where, and how to fix it.
use std::process::Command;

#[test]
fn every_command_names_the_byte_that_is_not_utf8() {
    let dir = std::env::temp_dir().join(format!("lumen_encoding_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("latin.lm"), b"let a = 1\nprint(\"caf\xE9\")\n").unwrap();
    std::fs::write(dir.join("wide.lm"), b"\xFF\xFEp\0r\0").unwrap();
    std::fs::write(dir.join("user.lm"), b"import latin\n").unwrap();
    let latin = "the byte 0xE9 at line 2, column 11 is not UTF-8 text; save the file as UTF-8";
    let wide = "it is UTF-16 text; save it as UTF-8";
    let mut wrong = Vec::new();
    for (command, file, expected) in [
        ("run", "latin.lm", latin),
        ("check", "latin.lm", latin),
        ("fmt", "latin.lm", latin),
        ("lint", "latin.lm", latin),
        ("test", "latin.lm", latin),
        ("run", "user.lm", latin),
        ("run", "wide.lm", wide),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_lumen")).args([command, file]).current_dir(&dir).output().unwrap();
        let text = String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned();
        if out.status.success() || !text.contains(expected) {
            wrong.push(format!("lumen {command} {file}: {text}"));
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
