//! `lumen doc <module>[.<function>]` prints the library reference, and a file
//! keeps its own documentation (DOC-04).

use std::process::Command;

fn doc(dir: &std::path::Path, what: &str) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_lumen"))
        .args(["doc", what])
        .current_dir(dir)
        .output()
        .expect("lumen starts");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn doc_prints_library_rows_and_still_documents_files() {
    let dir = std::env::temp_dir().join(format!("lumen-library-doc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let (ok, out, err) = doc(&dir, "json.pretty");
    assert!(ok, "{err}");
    assert!(out.starts_with("json.pretty(value, indent)"), "{out}");

    let (ok, out, err) = doc(&dir, "csv");
    assert!(ok, "{err}");
    assert!(out.contains("csv.parse(text, delimiter = \",\")"), "{out}");

    let (ok, _, err) = doc(&dir, "json.prety");
    assert!(!ok);
    assert!(err.contains("did you mean `json.pretty`?"), "{err}");

    // A file wins over a module of the same name.
    std::fs::write(dir.join("json"), "").unwrap();
    std::fs::write(dir.join("a.lm"), "pub fn twice(n):\n    return n * 2\n").unwrap();
    let (ok, out, err) = doc(&dir, "a.lm");
    assert!(ok && out.contains("twice"), "{out}{err}");
    let (_, out, _) = doc(&dir, "json");
    assert!(!out.contains("json.parse(text)"), "{out}");

    std::fs::remove_dir_all(&dir).unwrap();
}
