//! Names of types that mean nothing are errors, with the name that Lumen has.
use std::path::Path;

fn compile(source: &str, dir: &Path) -> Result<(), String> {
    lumenc::compile(source, dir, true).map(|_| ()).map_err(|e| e.to_string())
}

#[test]
fn a_type_of_another_language_names_the_one_of_lumen() {
    for (written, want) in [
        ("dict", "unknown type 'dict'; write `map`"),
        ("Dict[string, List[int]]", "unknown type 'Dict'; write `map[str, list[int]]`"),
        ("HashMap[str, int]", "unknown type 'HashMap'; write `map[str, int]`"),
        ("Vec[boolean]", "unknown type 'Vec'; write `list[bool]`"),
        ("string", "unknown type 'string'; write `str`"),
        ("float32", "unknown type 'float32'; write `f32`"),
        ("Optional[integer]", "unknown type 'Optional'; write `int?`"),
        ("Tuple[int, string]", "unknown type 'Tuple'; write `(int, str)`"),
        ("list[Any]", "unknown type 'Any'; write `any`"),
        ("flaot", "unknown type 'flaot'; did you mean 'float'?"),
        ("Pont", "unknown type 'Pont'; did you mean 'Point'?"),
        ("*FILE", "for a C type without known fields, write `ptr` for the pointer"),
        ("map[str]", "'map' takes a type for its keys and one for its values, as in `map[str, int]`"),
        ("int[str]", "type 'int' takes no types in brackets"),
    ] {
        for source in [
            format!("struct Point:\n    x: int\nfn f(a: {written}):\n    return a\n"),
            format!("struct Point:\n    x: int\nstruct Q:\n    a: {written}\n"),
            format!("struct Point:\n    x: int\nfn f(a):\n    let b: {written} = a\n    return b\n"),
        ] {
            let error = compile(&source, Path::new(".")).expect_err(&source);
            assert!(error.contains(want), "{written}: {error}");
            assert!(error.contains("line 3") || error.contains("line 4"), "{written}: {error}");
        }
    }
}

#[test]
fn types_of_the_program_and_its_modules_are_known() {
    let dir = std::env::temp_dir().join(format!("lumen_type_names_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("shapes.lm"), "pub struct List:\n    x: int\nstruct Hidden:\n    x: int\n").unwrap();
    for source in [
        "struct string:\n    x: int\nfn f(a: string) -> string:\n    return a\n",
        "type number = float\nenum Color:\n    Red\nfn f(a: number, b: Color) -> number:\n    return a\n",
        "trait Shape:\n    fn area(self) -> int\nfn f[T: Shape](a: T, b: list[map[str, T]]) -> T:\n    return a\n",
        "import shapes\nfn f(a: shapes.List) -> int:\n    return a.x\n",
        "from shapes import List\nfn f(a: List) -> int:\n    return a.x\n",
        "from shapes import *\nfn f(a: List) -> int:\n    return a.x\n",
    ] {
        compile(source, &dir).unwrap_or_else(|e| panic!("{source}{e}"));
    }
    for (name, want) in [
        ("Lst", "unknown type 'shapes.Lst'; did you mean 'shapes.List'?"),
        ("Hidden", "module 'shapes' has a private 'Hidden'"),
    ] {
        let source = format!("import shapes\nfn f(a: shapes.{name}):\n    return a\n");
        let error = compile(&source, &dir).expect_err(name);
        assert!(error.contains(want) && error.contains("line 2"), "{error}");
    }
}
