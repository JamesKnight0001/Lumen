//! How the VM and the tree interpreter search for struct keys (PERF-37).
//! The calls of `__eq__` and `__hash__` are counted, so no clock is needed.

use std::process::Command;

/// Runs `source` on both engines, with the optimizer on and off.
fn check(name: &str, source: &str, expected: &str) {
    let dir = std::env::temp_dir().join(format!("lumen_struct_keys_{}_{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("keys.lm");
    std::fs::write(&file, source).unwrap();
    for engine in ["--vm", "--interp"] {
        for optimize in [true, false] {
            let mut run = Command::new(env!("CARGO_BIN_EXE_lumen"));
            run.arg("run").arg(engine).arg(&file);
            run.env("LUMEN_RUN_NATIVE", "0").env("LUMEN_VM_STRICT", "1");
            run.env_remove("LUMEN_VM").env_remove("LUMEN_NO_OPT");
            if !optimize {
                run.env("LUMEN_NO_OPT", "1");
            }
            let out = run.output().unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success(), "{engine} optimize={optimize}: {stderr}");
            assert_eq!(stdout, expected, "{engine} optimize={optimize}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

const COUNTED: &str = r#"
struct P:
    x: int
    calls: dynamic
impl P:
    fn __eq__(self, other):
        self.calls["eq"] += 1
        return self.x == other.x
    fn __hash__(self):
        self.calls["hash"] += 1
        return self.x
"#;

#[test]
fn a_struct_key_is_compared_only_with_keys_of_the_same_hash() {
    let main = r#"
fn main():
    let calls = {"eq": 0, "hash": 0}
    let m = {}
    for i in 0..2000:
        m[P(x: i, calls: calls)] = i
    print(calls["hash"], calls["eq"])
    mut sum = 0
    for i in 0..2000:
        sum += m[P(x: i, calls: calls)]
    print(sum, calls["hash"], calls["eq"])
    for i in 0..1500:
        m.remove(P(x: i, calls: calls))
    print(len(m), P(x: 1999, calls: calls) in m, calls["hash"], calls["eq"])
"#;
    check(
        "counted",
        &format!("{COUNTED}{main}"),
        "2000 0\n1999000 4000 2000\n500 true 5501 3501\n",
    );
}

#[test]
fn keys_added_by_the_set_module_are_hashed_once_at_the_next_search() {
    let main = r#"
fn main():
    let calls = {"eq": 0, "hash": 0}
    let s = set.new()
    for i in 0..100:
        set.add(s, P(x: i, calls: calls))
    print(calls["hash"], calls["eq"])
    for i in 0..100:
        if not (P(x: i, calls: calls) in s):
            print("lost", i)
    print(calls["hash"], calls["eq"])
"#;
    check("set_add", &format!("{COUNTED}{main}"), "0 0\n200 100\n");
}

#[test]
fn struct_keys_stay_findable_when_other_keys_leave_the_map() {
    let main = r#"
fn main():
    let calls = {"eq": 0, "hash": 0}
    let m = {}
    for i in 0..20:
        m[i] = i
        m[f"k{i}"] = i
        m[P(x: i, calls: calls)] = i
    for i in 0..20:
        m.remove(i)
        m.remove(f"k{i}")
    mut sum = 0
    for i in 0..20:
        sum += m[P(x: i, calls: calls)]
    print(len(m), sum, calls["eq"])
"#;
    check("mixed", &format!("{COUNTED}{main}"), "20 190 20\n");
}

#[test]
fn a_method_that_changes_the_map_makes_the_search_start_again() {
    let source = r#"
struct Busy:
    n: int
    box: dynamic
impl Busy:
    fn __eq__(self, other): return self.n == other.n
    fn __hash__(self):
        if self.box["hash"]:
            self.box["hash"] = false
            self.box["m"][Busy(n: 200, box: self.box)] = 200
        return 1

struct Id:
    n: int
impl Id:
    fn __hash__(self): return self.n

struct BadHash:
    n: int
impl BadHash:
    fn __hash__(self): return "no"

fn main():
    let m = {}
    let box = {"m": m, "hash": false}
    box["hash"] = true
    print(Busy(n: 200, box: box) in m, len(m))
    let key = Id(n: 1)
    m[key] = 1
    key.n = 2
    print(m[key], m.remove(key), key in m)
    try:
        print(BadHash(n: 1) in m)
    catch e:
        print(e)
"#;
    check("changes", source, "true 1\n1 1 false\n__hash__ must return int\n");
}
