//! Programs that use a package which itself uses packages, libraries and
//! threads.
use std::path::{Path, PathBuf};
use std::process::Command;

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let path = std::env::temp_dir().join(format!("lumen_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Folder(path)
    }

    /// A package with one file, and the packages beside it that it uses.
    fn package(&self, name: &str, uses: &[&str], entry: &str, source: &str) {
        let uses: String = uses.iter().map(|u| format!("{u} = {{ path = \"../{u}\" }}\n")).collect();
        let manifest = format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nentry = \"{entry}\"\n\n[dependencies]\n{uses}"
        );
        self.file(&format!("{name}/lumen.toml"), &manifest);
        self.file(&format!("{name}/{entry}"), source);
    }

    fn file(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn lumen(folder: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_lumen")).args(args).current_dir(folder).output().unwrap();
    let text = [out.stdout, out.stderr].concat();
    (out.status.success(), String::from_utf8_lossy(&text).replace("\r\n", "\n"))
}

#[test]
fn a_package_brings_its_own_path_dependencies() {
    let f = Folder::new("transitive");
    f.package("inner", &[], "src/lib.lm", "from . import part\npub fn seven(): return part.N\n");
    f.file("inner/src/part.lm", "pub const N = 7\n");
    f.package("outer", &["inner"], "src/lib.lm", "import inner\nimport inner.part as p\npub fn sum(): return inner.seven() + p.N\n");
    f.package("app", &["outer"], "main.lm", "import outer\nprint(outer.sum())\n");
    assert_eq!(lumen(&f.0.join("app"), &["run", "main.lm"]), (true, "14\n".into()));

    // The app itself has no such dependency.
    f.file("app/other.lm", "import inner\n");
    let (ok, text) = lumen(&f.0.join("app"), &["run", "other.lm"]);
    assert!(!ok && text.contains("module 'inner' not found") && !text.contains(r"\\?\"), "{text}");
}

#[test]
fn run_builds_a_program_whose_package_starts_threads() {
    if lumenc::llvm::find_clang().is_none() {
        eprintln!("SKIP: clang is not installed");
        return;
    }
    let f = Folder::new("spawning");
    let source = "import thread\npub fn plain(): return 3\nfn work(x): return x + 1\n\
                  pub fn both(): return thread.join(thread.spawn(work, 4))\n";
    f.package("worker", &[], "src/lib.lm", source);
    f.package("app", &["worker"], "main.lm", "import worker\nprint(worker.both())\n");
    assert_eq!(lumen(&f.0.join("app"), &["run", "main.lm"]), (true, "5\n".into()));
}

#[cfg(windows)]
#[test]
fn tests_link_the_libraries_of_a_package() {
    if lumenc::llvm::find_clang().is_none() || lumenc::toolchain::find_cc().is_none() {
        eprintln!("SKIP: clang or gcc is not installed");
        return;
    }
    let f = Folder::new("libraries");
    f.package("clock", &[], "src/lib.lm", "import .system\npub fn now() -> i64 = system.now()\n");
    let system = "extern \"C\" from \"winmm.dll\":\n    fn timeGetTime() -> u32\n\npub fn now() -> i64: return timeGetTime()\n";
    f.file("clock/src/system.lm", system);
    f.file("clock/tests/clock_test.lm", "import clock\n\n@test\nfn test_now(): assert(clock.now() > 0)\n");
    let (ok, text) = lumen(&f.0.join("clock"), &["test", "--all-backends"]);
    assert!(ok, "{text}");
    for engine in ["interp", "vm", "llvm", "asm"] {
        assert!(text.contains(engine), "{engine} did not run: {text}");
    }
}

#[test]
fn run_refuses_the_backends_of_build() {
    let f = Folder::new("run_backend");
    f.file("a.lm", "print(1)\n");
    let (ok, text) = lumen(&f.0, &["run", "--backend", "llvm", "a.lm"]);
    assert!(!ok && text.contains("`lumen build --backend llvm a.lm`"), "{text}");
}
