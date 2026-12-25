//! Structs, enums, traits, generics, generators and type errors.

use super::*;

#[test]
fn wave_g_operator_overloading_and_matmul_all_backends() {
    let src = r#"
struct Vec2:
    x: i64
    y: i64

impl Vec2:
    fn __add__(self, o) = Vec2(x: self.x + o.x, y: self.y + o.y)
    fn __sub__(self, o) = Vec2(x: self.x - o.x, y: self.y - o.y)
    fn __mul__(self, o) = Vec2(x: self.x * o.x, y: self.y * o.y)
    fn __div__(self, o) = Vec2(x: self.x / o.x, y: self.y / o.y)
    fn __mod__(self, o) = Vec2(x: self.x % o.x, y: self.y % o.y)
    fn __matmul__(self, o) = self.x * o.x + self.y * o.y
    fn __neg__(self) = Vec2(x: -self.x, y: -self.y)
    fn __eq__(self, o) = self.x == o.x and self.y == o.y
    fn __lt__(self, o) = (self.x + self.y) < (o.x + o.y)
    fn __len__(self) = 2
    fn __str__(self) = f"({self.x},{self.y})"
    fn __getitem__(self, i):
        return self.x if i == 0 else self.y
    fn __setitem__(self, i, v):
        if i == 0:
            self.x = v
        else:
            self.y = v
    fn __call__(self, k, b) = self.x * k + self.y + b

fn main():
    let a = Vec2(x: 6, y: 10)
    let b = Vec2(x: 2, y: 5)
    let neg_a = -a
    let c = a + b
    let d = a - b
    let e = a * b
    let f = a / b
    let g = a % b
    let dot = a @ b
    b[0] = 3
    let idx = f"{b[0]},{b[1]}"
    let ord = f"{b < a}|{a > b}|{b <= a}|{a >= b}|{a == a}|{a != b}"
    print(f"{c}|{d}|{e}|{f}|{g}|{neg_a}|dot={dot}|len={len(a)}|{idx}|{ord}|call={a(10, 4)}")
"#;
    let expected = "(8,15)|(4,5)|(12,50)|(3,2)|(0,0)|(-6,-10)|dot=62|len=2|3,5|true|true|true|true|true|true|call=74";
    let native_out = run_lumen_all_backends("wave_g_ops", src);
    let vm_out = run_lumen_vm("ops", src);
    assert_eq!(native_out, expected);
    assert_eq!(vm_out, expected);
}

#[test]
fn wave_g_tagged_enum_and_exhaustiveness() {
    let src = r#"
enum ExprNode:
    Zero
    Lit(val: i64)
    Pair(a: i64, b: i64)

enum Color:
    Red
    Blue

fn eval_node(n) -> i64:
    match n:
        case ExprNode.Zero:
            return 0
        case ExprNode.Lit(v) if v > 10:
            return v * 2
        case ExprNode.Lit(v):
            return v
        case ExprNode.Pair(x, y):
            return x + y

fn unit_color(c) -> str:
    match c:
        case Color.Red:
            return "R"
        case Color.Blue:
            return "B"

fn main():
    let e0 = ExprNode.Zero
    let e1 = ExprNode.Lit(5)
    let e2 = ExprNode.Lit(12)
    let e3 = ExprNode.Pair(7, 8)
    print(f"{eval_node(e0)}|{eval_node(e1)}|{eval_node(e2)}|{eval_node(e3)}|{e1 == ExprNode.Lit(5)}|{e1 != e2}|{unit_color(Color.Red)}|{unit_color(Color.Blue)}")
"#;
    let native_out = run_lumen_all_backends("wave_g_enum", src);
    let vm_out = run_lumen_vm("enum", src);
    assert_eq!(native_out, "0|5|24|15|true|true|R|B");
    assert_eq!(vm_out, "0|5|24|15|true|true|R|B");

    // Non-exhaustive match must fail at parse/compile time.
    let bad_exhaust = r#"
enum Mode:
    Fast
    Safe
fn f(m):
    match m:
        case Mode.Fast:
            return 1
"#;
    assert!(parse_program(bad_exhaust).is_err());

    // Wrong variant payload arity must fail.
    let bad_arity = r#"
enum Node:
    Lit(v: i64)
fn f():
    return Node.Lit(1, 2)
"#;
    assert!(parse_program(bad_arity).is_err());
}

#[test]
fn wave_g_traits_and_monomorphized_generics() {
    let src = r#"
trait Scorer:
    fn score(self, x: i64) -> i64
    fn tag(self) -> str:
        return "scorer"

struct Bias:
    b: i64

impl Scorer for Bias:
    fn score(self, x: i64) -> i64:
        return x + self.b

struct Pair[A, B]:
    first: A
    second: B

impl[A, B] Pair[A, B]:
    fn flip(self) -> Pair[B, A]:
        return Pair[B, A](first: self.second, second: self.first)

fn run_scorer[S: Scorer](s: S, x: i64) -> str:
    return f"{s.tag()}:{s.score(x)}"

fn id[T](x: T) -> T:
    return x

fn main():
    let p = Pair[i64, str](first: 42, second: "ok")
    let q = p.flip()
    let b = Bias(b: 8)
    print(f"{q.first},{q.second}|{run_scorer[Bias](b, 10)}|{run_scorer(b, 20)}|{id(99)}|{id[str](\"hi\")}")
"#;
    let native_out = run_lumen_all_backends("wave_g_generics", src);
    let vm_out = run_lumen_vm("generics", src);
    assert_eq!(native_out, "ok,42|scorer:18|scorer:28|99|hi");
    assert_eq!(vm_out, "ok,42|scorer:18|scorer:28|99|hi");

    // Generic @nogc function lowers through LLVM codegen natively.
    let nogc_src = r#"
@nogc
fn add_vals[T](a: T, b: T) -> T:
    return a + b

fn main():
    print(add_vals[i64](15, 27))
"#;
    let prog = compile(nogc_src, Path::new("."), true).unwrap();
    let ir = lumenc::llvmgen::LlvmGen::new().generate(&prog).unwrap();
    assert!(ir.contains("add_vals__i64"), "missing monomorphized @nogc fn: {ir}");

    // Missing trait method error.
    let bad_trait = r#"
trait Foo:
    fn bar(self) -> i64
struct S:
    x: i64
impl Foo for S:
    fn other(self) -> i64 = self.x
"#;
    assert!(compile(bad_trait, Path::new("."), false).is_err());

    // Unsatisfied trait bound error.
    let bad_bound = r#"
trait Foo:
    fn bar(self) -> i64
struct Plain:
    x: i64
fn need_foo[T: Foo](v: T) -> i64:
    return v.bar()
fn main():
    let p = Plain(x: 1)
    print(need_foo[Plain](p))
"#;
    assert!(compile(bad_bound, Path::new("."), false).is_err());
}

#[test]
fn wave_g_transformer_layer_example() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let src = std::fs::read_to_string(root.join("examples/transformer_layer.lm")).unwrap();
    let expected = "Matrix(4x4) Module(unnamed) Linear(4->4) len=16 ck=9328";
    let native_out = run_lumen_all_backends("wave_g_transformer", &src);
    let vm_out = run_lumen_vm("transformer", &src);
    assert_eq!(native_out, expected);
    assert_eq!(vm_out, expected);
}

#[test]
fn wave_h_frontend_escape_desugar_top_level_and_cabi() {
    let src = r#"
import json
import regex

enum Color:
    Red
    Blue

enum Opt:
    None
    Some(v: i64)

struct BoxVal:
    v: i64

struct Pair:
    a: i64
    b: i64?

impl Pair:
    fn get_sum(self, bonus = 5):
        return (self.a ?? 0) + (self.b ?? 0) + bonus

struct Mapper:
    scale: i64

impl Mapper:
    fn map(self, v):
        return self.scale + v

fn endpoints(xs):
    return [xs[0], xs[len(xs) - 1]]

fn warmth(c):
    match c:
        case Color.Red:
            return "warm"
        case Color.Blue:
            return "cool"
        case _:
            return "other"

fn bump(hits: list) -> i64:
    hits[0] += 1
    return 0

fn gdef(a, b = 10):
    return a + b

fn shadow_default_fn():
    let gdef = fn(x) = x + 1
    return gdef(4)

fn println(x):
    return f"user:{x}"

fn check_branch_desugar(flag):
    let xs = [1, 2]
    if flag:
        xs = Mapper(scale: 7)
    else:
        xs = Mapper(scale: 7)
    return xs.map(3)

fn make_non_escape_alias():
    let xs = [10, 20]
    let y = xs ?? nil
    return y

fn run_checks(top_e, top_w):
    let p_not = f"{not 1 == 2}|{not 1 == 1}"
    let arr = [10, 20]
    let hits = [0]
    arr[bump(hits)] += 5
    let eq_mix = Opt.Some(1) == BoxVal(v: 1)
    let p = Pair(10)
    let sum_vm = p.get_sum()
    let j = json.parse("{\"s\":\"café\\uD83D\\uDE00\"}")
    let rx = regex.replace_all("", "hé", "!")
    let big = 0
    for i in 0..17000000:
        if i >= 16999998:
            big += 1
    let aliased = make_non_escape_alias()
    print(f"{p_not}|{hits[0]}:{arr[0]}|{eq_mix}|{top_e[0]}-{top_e[1]}:{top_w}|{sum_vm}|{println(9)}|{shadow_default_fn()}|{check_branch_desugar(true)}|{j[\"s\"]}|{rx}|{big}|{aliased[1]}")

let top_e = endpoints([3, 7, 9])
let top_w = warmth(Color.Blue)
run_checks(top_e, top_w)
"#;
    let expected = "true|false|1:15|false|3-9:cool|15|user:9|5|10|café😀|!h!é!|2|20";
    let native_out = run_lumen_all_backends("wave_h_fe", src);
    let vm_out = run_lumen_vm("wh_fe", src);
    assert_eq!(native_out, expected);
    assert_eq!(vm_out, expected);

    let bad_errdefer = r#"
@nogc
fn bad() -> i64:
    errdefer:
        let x = 1
    return 0
"#;
    assert!(compile(bad_errdefer, Path::new("."), false).is_err());

    let cabi_src = r#"
repr(C) union WordBytes:
    w: usize
    s: isize

repr(C, align(64)) struct Aligned64:
    u: WordBytes
    count: usize

export unsafe fn touch(a: *Aligned64) -> usize:
    return (*a).count
"#;
    let prog = compile(cabi_src, Path::new("."), false).unwrap();
    let plan = lumenc::exports::ExportPlan::from_program(&prog).unwrap();
    let hdr = plan.c_header("wh_abi");
    assert!(hdr.contains("typedef union WordBytes {"));
    assert!(hdr.contains("typedef struct Aligned64 {"));
    assert!(hdr.contains("LUMEN_ALIGNAS(64) WordBytes u;"));

    let dir = temp_dir().join(format!("lumen_wh_hdr_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let hp = dir.join("wh_abi.h");
    std::fs::write(&hp, &hdr).unwrap();
    if let Ok(st) = std::process::Command::new("clang")
        .args(["-fsyntax-only", "-x", "c", "-Wall", "-Wextra", &hp.to_string_lossy()])
        .output()
    {
        assert!(
            st.status.success(),
            "generated C header failed clang check:\n{}\nheader:\n{}",
            String::from_utf8_lossy(&st.stderr),
            hdr
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_i_int64_full_range() {
    let src = r#"
import bits
import gc
import math

# An overflow raises; `math.wrapping_sub` gives the wrapped value.
fn dyn_neg(n):
    try:
        return -n
    catch e:
        return math.wrapping_sub(0, n)

fn div_or(a, b, other):
    try:
        return a / b
    catch e:
        return other

fn add_big(a: i64, b: i64) -> i64:
    return a + b

fn step_loop(n: i64) -> i64:
    let acc = 0
    for i in n..(n + 3):
        acc += i
    return acc

fn dyn_div(a, b):
    return a / b

fn dyn_mod(a, b):
    return a % b

fn main():
    let a = 1 << 50
    let b = 1 << 60
    let imax = 9223372036854775807
    let imin = -9223372036854775807 - 1
    let d1 = -1
    let sum = imin + imax
    let neg_min = dyn_neg(imin)
    let min_div = div_or(imin, d1, imin)
    assert(dyn_neg(5) == -5 and dyn_div(imin, 1) == imin)
    assert(div_or(imin, d1, "raised") == "raised")
    let min_mod = dyn_mod(imin, d1)
    let cmp1 = b < (b + 1)
    let cmp2 = (imax - 1) < imax
    let cmp3 = (1 << 48) == 0

    let k1 = (1 << 58) + 7
    let k2 = (1 << 58) + 3 + 4
    let m = {}
    m[k1] = "ok64"
    let got = m[k2]
    let eq_box = k1 == k2

    # GC stress with live OBJ_INT64 values
    let keep = []
    for i in 0..200:
        keep.push((1 << 55) + i)
    gc.collect()
    let kept = keep[199] - (1 << 55)

    # Full 64-bit IEEE-754 float bit roundtrip
    let pi = 3.141592653589793
    let raw_bits = bits.f64_to_u64(pi)
    let pi2 = bits.u64_to_f64(raw_bits)
    let b60 = bits.get(1 << 60, 60)

    print(f"{a}|{b}|{imax}|{imin}|{sum}|{neg_min}|{min_div}|{min_mod}|{cmp1}|{cmp2}|{cmp3}|{got}|{eq_box}|{kept}|{add_big(1 << 50, 1 << 50)}|{step_loop(1 << 52)}|{pi == pi2}|{b60}")
"#;
    let expected = "1125899906842624|1152921504606846976|9223372036854775807|-9223372036854775808|-1|-9223372036854775808|-9223372036854775808|0|true|true|false|ok64|true|199|2251799813685248|13510798882111491|true|true";
    let native_out = run_lumen_all_backends("wave_i_int64_full_range", src);
    let vm_out = run_lumen_vm("int64_full_range", src);
    assert_eq!(native_out, expected);
    assert_eq!(vm_out, expected);
}

#[test]
fn wave_i_enums_aliases_and_typecheck() {
    let dir = temp_dir().join("lumen_wave_i_enum_alias_test");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    std::fs::write(
        dir.join("mod_enum.lm"),
        r#"
pub enum Hue:
    Red
    Blue

pub enum Maybe[T]:
    None
    Some(val: T)

pub type NumAlias = i64
"#,
    )
    .unwrap();

    let src = r#"
import mod_enum
from mod_enum import Maybe, NumAlias

type MyInt = i64
type IntPtr[T] = *T

enum Boxed[T]:
    Empty
    Full(v: T)

fn describe_hue(h: mod_enum.Hue) -> str:
    match h:
        case mod_enum.Hue.Red:
            return "red"
        case mod_enum.Hue.Blue:
            return "blue"

fn unwrap_maybe(m: Maybe[i64]) -> i64:
    match m:
        case Maybe.Some(v):
            return v
        case Maybe.None:
            return -1

fn swap_pair(p: (i64, str)) -> (str, i64):
    return (p[1], p[0])

fn maybe_len(s: str?) -> i64:
    let actual: str = s ?? "fallback"
    return len(actual)

fn take_ptr_alias(p: IntPtr[i64]) -> IntPtr[i64]:
    return p

fn main():
    let a: MyInt = 20
    let b: NumAlias = 22
    let h = mod_enum.Hue.Blue
    let m1: Maybe[i64] = Maybe[i64].Some(42)
    let m2: Maybe[i64] = Maybe[i64].None
    let bx = Boxed.Full(99)
    let bx_val = match_box(bx)
    let pair: (i64, str) = (7, "ok")
    let swapped = swap_pair(pair)
    let n1 = maybe_len(nil)
    let n2 = maybe_len("abc")
    let p_nil: IntPtr[i64] = take_ptr_alias(nil)
    let is_nil = p_nil == nil
    print(f"{a + b}|{describe_hue(h)}|{unwrap_maybe(m1)}|{unwrap_maybe(m2)}|{bx_val}|{swapped[0]}:{swapped[1]}|{n1}|{n2}|{is_nil}")

fn match_box(b: Boxed[i64]) -> i64:
    match b:
        case Boxed.Full(v):
            return v
        case Boxed.Empty:
            return 0
"#;
    let main_path = dir.join("main.lm");
    std::fs::write(&main_path, src).unwrap();

    let exe_dir = dir.join("out");
    std::fs::create_dir_all(&exe_dir).unwrap();
    let expected = "42|blue|42|-1|99|ok:7|8|3|true";
    let lumen = env!("CARGO_BIN_EXE_lumen");

    let run_interp = std::process::Command::new(lumen)
        .args(["run", &main_path.to_string_lossy()])
        .output()
        .unwrap();
    assert!(
        run_interp.status.success(),
        "interp failed: {}",
        String::from_utf8_lossy(&run_interp.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run_interp.stdout).trim(), expected);

    let run_vm = std::process::Command::new(lumen)
        .args(["run", "--vm", &main_path.to_string_lossy()])
        .output()
        .unwrap();
    assert!(
        run_vm.status.success(),
        "vm failed: {}",
        String::from_utf8_lossy(&run_vm.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run_vm.stdout).trim(), expected);

    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &backend in backends {
        let exe_path = exe_dir.join(format!("wave_i2_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        let bld = std::process::Command::new(lumen)
            .args([
                "build",
                &main_path.to_string_lossy(),
                "--backend",
                backend,
                "-o",
                &exe_path.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            bld.status.success(),
            "{backend} build failed: {}",
            String::from_utf8_lossy(&bld.stderr)
        );
        let out = std::process::Command::new(&exe_path).output().unwrap();
        assert!(
            out.status.success(),
            "{backend} run failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), expected);
    }

    // Exhaustiveness failure on imported enum
    let bad_imp_exhaust = r#"
import mod_enum
fn f(h: mod_enum.Hue) -> i64:
    match h:
        case mod_enum.Hue.Red:
            return 1
"#;
    assert!(
        lumenc::compile(bad_imp_exhaust, &dir, false).is_err(),
        "incomplete match on imported pub enum must fail"
    );

    // Assigning to const must fail
    let bad_const = "const K: i64 = 5\nfn main():\n    K = 6\n";
    assert!(lumenc::compile(bad_const, &dir, false).is_err());

    // Annotated local mismatch
    let bad_let = "fn main():\n    let x: i64 = \"bad\"\n";
    assert!(lumenc::compile(bad_let, &dir, false).is_err());

    // Non-optional assigned nil
    let bad_nil = "fn main():\n    let x: i64 = nil\n";
    assert!(lumenc::compile(bad_nil, &dir, false).is_err());

    // Return type mismatch
    let bad_ret = "fn f() -> i64:\n    return \"nope\"\nfn main():\n    f()\n";
    assert!(lumenc::compile(bad_ret, &dir, false).is_err());

    // Call arg mismatch
    let bad_arg = "fn f(a: str) -> str:\n    return a\nfn main():\n    f(123)\n";
    assert!(lumenc::compile(bad_arg, &dir, false).is_err());

    // Cyclic type alias
    let bad_cycle = "type A = B\ntype B = A\nfn main():\n    let x: A = 1\n";
    assert!(lumenc::compile(bad_cycle, &dir, false).is_err());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_i_generics_syntax_and_closures() {
    let dir = temp_dir().join("lumen_wave_i_syntax_test");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    std::fs::write(
        dir.join("helpers.lm"),
        r#"
pub fn triple(n: i64) -> i64:
    return n * 3

pub fn shout(s: str) -> str:
    return s + "!"
"#,
    )
    .unwrap();

    let src = r#"
from helpers import triple as t3
from helpers import *

struct Holder[T]:
    v: T

impl[T] Holder[T]:
    fn get(self) -> T:
        return self.v

struct GenObj:
    tag: str

impl GenObj:
    fn pair_with[U](self, x: U) -> (str, U):
        return (self.tag, x)

enum ItemOpt:
    Empty
    Full(n: i64)

fn next_opt(state: list) -> ItemOpt:
    let k = state[0]
    state[0] = k + 1
    if k < 3:
        return ItemOpt.Full(k + 1)
    return ItemOpt.Empty

fn test_finally_return(log: list) -> i64:
    try:
        log.push("try")
        return 77
    catch e:
        log.push("catch")
    finally:
        log.push("fin")
    return 0

fn add1(x: i64) -> i64:
    return x + 1

fn to_s(x: i64) -> str:
    return str(x)

type FnI64 = fn(i64) -> i64
type FnStr = fn(i64) -> str

fn main():
    let h = Holder(42)
    let f1 = Holder[FnI64](add1)
    let f2 = Holder[FnStr](to_s)
    let gobj = GenObj(tag: "ok")
    let gp = gobj.pair_with(9)

    let nc = nil
    nc ??= 10
    nc ??= 99
    let rsum = 0
    for i in 1..=4:
        rsum += i
    let fd1 = -7 // 2
    let fd2 = 7.0 // 2.0
    let pval = 2
    pval **= 5
    let dv = 19
    dv //= 4

    let maybe_none = nil
    let c1 = maybe_none?.tag
    let c2 = gobj?.pair_with(5)

    let ml = """line1
line2"""
    let uchr = "\u{0041}"
    let rf = rf"\n{pval}"
    let ffmt = f"{3.14159:.2f}|{255:X}|{42:04d}"

    let opt1 = ItemOpt.Full(88)
    let ilv = 0
    if let ItemOpt.Full(v) = opt1:
        ilv = v
    else:
        ilv = -1

    let st = [0]
    let wsum = 0
    while let ItemOpt.Full(v) = next_opt(st):
        wsum += v

    let flog = []
    let fret = test_finally_return(flog)

    let fact = fn(n):
        if n <= 1:
            return 1
        return n * fact(n - 1)

    let fh = f1.get()
    let sh = f2.get()
    print(f"{h.get()}|{fh(4)}|{sh(9)}|{gp[0]}:{gp[1]}|{t3(5)}|{shout(\"hi\")}|{nc}|{rsum}|{fd1}|{fd2}|{pval}|{dv}|{c1}|{c2[0]}:{c2[1]}|{len(ml)}|{uchr}|{rf}|{ffmt}|{ilv}|{wsum}|{fret}:{flog.join(\",\")}|{fact(5)}")
"#;

    let main_path = dir.join("main.lm");
    std::fs::write(&main_path, src).unwrap();
    let exe_dir = dir.join("out");
    std::fs::create_dir_all(&exe_dir).unwrap();
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let expected = "42|5|9|ok:9|15|hi!|10|10|-4|3.0|32|4|nil|ok:5|11|A|\\n32|3.14|FF|0042|88|6|77:try,fin|120";

    let run_interp = std::process::Command::new(lumen)
        .args(["run", &main_path.to_string_lossy()])
        .output()
        .unwrap();
    assert!(
        run_interp.status.success(),
        "interp failed: {}",
        String::from_utf8_lossy(&run_interp.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run_interp.stdout).trim(), expected);

    let run_vm = std::process::Command::new(lumen)
        .args(["run", "--vm", &main_path.to_string_lossy()])
        .output()
        .unwrap();
    assert!(
        run_vm.status.success(),
        "vm failed: {}",
        String::from_utf8_lossy(&run_vm.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run_vm.stdout).trim(), expected);

    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &backend in backends {
        let exe_path = exe_dir.join(format!("wave_i3_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        let bld = std::process::Command::new(lumen)
            .args([
                "build",
                &main_path.to_string_lossy(),
                "--backend",
                backend,
                "-o",
                &exe_path.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            bld.status.success(),
            "{backend} build failed: {}",
            String::from_utf8_lossy(&bld.stderr)
        );
        let out = std::process::Command::new(&exe_path).output().unwrap();
        assert!(
            out.status.success(),
            "{backend} run failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), expected);
    }

    // Trait signature return type mismatch must error
    let bad_trait = r#"
trait Scorer:
    fn score(self) -> i64
struct Bad:
    x: i64
impl Scorer for Bad:
    fn score(self) -> str:
        return "oops"
fn main():
    return
"#;
    assert!(lumenc::compile(bad_trait, &dir, false).is_err());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_j_dunders_parity_and_optimizer() {
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let dir = temp_dir().join(format!("lumen_wave_j1_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let src = r#"
struct Vec1:
    v: i64

impl Vec1:
    fn __ne__(self, other: Vec1) -> bool:
        return self.v != other.v
    fn __le__(self, other: Vec1) -> bool:
        return self.v <= other.v
    fn __gt__(self, other: Vec1) -> bool:
        return self.v > other.v
    fn __ge__(self, other: Vec1) -> bool:
        return self.v >= other.v
    fn __pow__(self, e: Vec1) -> Vec1:
        return Vec1(self.v ** e.v)
    fn __floordiv__(self, d: Vec1) -> Vec1:
        return Vec1(self.v // d.v)
    fn __bitand__(self, o: Vec1) -> Vec1:
        return Vec1(self.v & o.v)
    fn __bitor__(self, o: Vec1) -> Vec1:
        return Vec1(self.v | o.v)
    fn __bitxor__(self, o: Vec1) -> Vec1:
        return Vec1(self.v ^ o.v)
    fn __shl__(self, o: Vec1) -> Vec1:
        return Vec1(self.v << o.v)
    fn __shr__(self, o: Vec1) -> Vec1:
        return Vec1(self.v >> o.v)
    fn __bitnot__(self) -> Vec1:
        return Vec1(~self.v)
    fn __str__(self) -> str:
        return f"S({self.v})"
    fn __repr__(self) -> str:
        return f"R({self.v})"
    fn __bool__(self) -> bool:
        return self.v != 0

struct Bag:
    items: list

impl Bag:
    fn __contains__(self, x: i64) -> bool:
        return x in self.items

struct Key:
    k: i64
    tag: str

impl Key:
    fn __eq__(self, o: Key) -> bool:
        return self.k == o.k and self.tag == o.tag
    fn __hash__(self) -> i64:
        return self.k * 31

struct Scale:
    factor: i64

impl Scale:
    fn __call__(self, x: i64) -> i64:
        return x * self.factor

struct Pred:
    min_v: i64

impl Pred:
    fn __call__(self, x: i64) -> Vec1:
        if x >= self.min_v:
            return Vec1(1)
        return Vec1(0)

struct ErrBox:
    code: i64

impl ErrBox:
    fn __str__(self) -> str:
        return f"err:{self.code}"

fn deep_try(n: i64) -> i64:
    if n <= 0:
        raise ErrBox(77)
    try:
        let r = deep_try(n - 1)
        return r
    catch msg:
        if n == 270:
            return -1
        raise msg

fn dead_private_helper(z: i64) -> i64:
    return z * 999

fn main():
    let a = Vec1(7)
    let b = Vec1(3)
    print(a != b, a <= a, a > b, a >= a)
    print((a ** Vec1(2)).v, (Vec1(-7) // Vec1(2)).v)
    print((a & b).v, (a | b).v, (a ^ b).v, (b << Vec1(2)).v, (a >> Vec1(1)).v, (~b).v)
    print(str(a), str([a]))

    let bag = Bag([2, 4, 6])
    print(4 in bag, 5 not in bag)

    assert(a)
    let truth_cnt = 0
    if a and not Vec1(0):
        truth_cnt = truth_cnt + 1
    let neg_f = 1 if Vec1(0) else 2
    print(truth_cnt, neg_f)

    let m = {Key(1, "x"): 10, Key(2, "y"): 20}
    m[Key(1, "x")] = 99
    print(m[Key(1, "x")], Key(2, "y") in m, m.has(Key(3, "z")), m.remove(Key(2, "y")))

    let sc = Scale(3)
    let pr = Pred(3)
    print([1, 2, 3, 4].map(sc), [1, 2, 3, 4].filter(pr))

    let caught = ""
    try:
        raise ErrBox(42)
    catch e:
        caught = e
    print(caught, deep_try(270))
"#;

    let expected = [
        "true true true true",
        "49 -4",
        "3 7 4 12 3 -4",
        "S(7) [R(7)]",
        "true true",
        "1 2",
        "99 true false 20",
        "[3, 6, 9, 12] [3, 4]",
        "err:42 -1",
    ]
    .join("\n");

    let prog = lumenc::compile(src, &dir, true).expect("wave_j1 compile");
    let main_path = dir.join("wave_j1.lm");
    std::fs::write(&main_path, src).unwrap();

    // Verify optimizer constant/copy propagation & dead private function elimination
    let opt_src = r#"
fn unused_dead_fn(a: i64) -> i64:
    let t = a * 2
    return t + 1

fn live_fn(a: i64) -> i64:
    let t = a * 2
    return t + 2

fn main(x: i64):
    let c = 10
    let k = c
    let unused_var = 99
    print(k + 5, live_fn(x))
"#;
    let opt_prog = lumenc::compile(opt_src, &dir, true).unwrap();
    let opt_dbg = format!("{opt_prog:?}");
    assert!(!opt_dbg.contains("unused_dead_fn"), "dead fn remained:\n{opt_dbg}");
    assert!(!opt_dbg.contains("Int(99)"), "dead local remained:\n{opt_dbg}");
    assert!(opt_dbg.contains("Int(15)"), "const/copy prop + fold failed:\n{opt_dbg}");
    assert!(opt_dbg.contains("live_fn"), "live fn missing:\n{opt_dbg}");
    let _ = prog;

    for engine in ["interp", "vm"] {
        let out = std::process::Command::new(lumen)
            .args([
                "run",
                &main_path.to_string_lossy(),
                "--engine",
                engine,
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{engine} run failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
        assert_eq!(stdout.trim(), expected, "{engine} output mismatch");
    }

    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &backend in backends {
        let exe_path = dir.join(format!("wave_j1_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        let bld = std::process::Command::new(lumen)
            .args([
                "build",
                &main_path.to_string_lossy(),
                "--backend",
                backend,
                "-o",
                &exe_path.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            bld.status.success(),
            "{backend} build failed: {}",
            String::from_utf8_lossy(&bld.stderr)
        );
        let out = std::process::Command::new(&exe_path).output().unwrap();
        assert!(
            out.status.success(),
            "{backend} run failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
        assert_eq!(stdout.trim(), expected, "{backend} output mismatch");
    }

    // Native __drop__ finalizer test (arena auto-fallback to GC)
    let drop_src = r#"
import gc

struct Resource:
    id: i64

impl Resource:
    fn __drop__(self):
        print(f"dropped:{self.id}")

fn churn():
    for i in 0..16:
        let r = Resource(i)
        if i == 15:
            print("made")

fn main():
    churn()
    gc.collect()
    print("done")
"#;
    let drop_path = dir.join("wave_j1_drop.lm");
    std::fs::write(&drop_path, drop_src).unwrap();
    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &backend in backends {
        let exe_path = dir.join(format!("wave_j1_drop_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        let bld = std::process::Command::new(lumen)
            .args([
                "build",
                &drop_path.to_string_lossy(),
                "--backend",
                backend,
                "-o",
                &exe_path.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(bld.status.success(), "{backend} drop build failed");
        let out = std::process::Command::new(&exe_path)
            .env("LUMEN_GC_STRESS", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{backend} drop run failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains("dropped:"),
            "{backend} expected __drop__ output under GC stress, got:\n{stdout}"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wave_j2_async_and_generators() {
    let lumen = env!("CARGO_BIN_EXE_lumen");
    let dir = temp_dir().join(format!("lumen_wave_j2_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let src = r#"
import async
import net

fn gen_doubles(lo: i64, hi: i64):
    for i in lo..hi:
        yield i * 2

fn inf_nats(start: i64):
    let x = start
    while true:
        yield x
        x += 1

fn gen_with_nil():
    yield 10
    yield
    yield 20

struct CustomSeq:
    cur: i64
    limit: i64

impl CustomSeq:
    fn __iter__(self):
        return self
    fn __next__(self):
        if self.cur >= self.limit:
            return nil
        let v = self.cur * 10
        self.cur += 1
        return v

struct Worker:
    base: i64

impl Worker:
    async fn work(self, d: i64) -> i64:
        await async.yield_now()
        return self.base + d * 2

async fn mul2(x: i64) -> i64:
    await async.yield_now()
    return x * 2

async fn chain(n: i64) -> i64:
    let a = await mul2(n)
    let b = await mul2(a)
    return a + b

async fn fail_if(bad: bool) -> i64:
    await async.yield_now()
    if bad:
        raise "async-boom"
    return 7

async fn test_try(bad: bool) -> i64:
    try:
        return await fail_if(bad)
    catch msg:
        if msg == "async-boom":
            return -99
        return -1

async fn echo_server(srv: i64, out_box: list):
    let cli = await async.tcp_accept(srv)
    let req = await async.tcp_read(cli, 64)
    out_box.push(req)
    await async.tcp_write(cli, f"echo:{req}")
    net.close(cli)
    net.close(srv)

async fn run_all():
    # Generators
    let g1 = gen_doubles(1, 5)
    let sum1 = 0
    for v in g1:
        sum1 += v
    let g2 = inf_nats(10)
    let inf_vals = []
    for n in g2:
        if n == 14:
            break
        inf_vals.push(n)

    let g3 = gen_doubles(3, 5)
    let n1 = g3.next()
    let d_before = g3.done()
    let n2 = g3.next()
    let n3 = g3.next()
    let d_after = g3.done()

    let nil_cnt = 0
    for _item in gen_with_nil():
        nil_cnt += 1

    let custom_sum = 0
    for c in CustomSeq(1, 4):
        custom_sum += c

    print(sum1, inf_vals, n1, d_before, n2, n3, d_after, nil_cnt, custom_sum)

    # Async / await expressions & methods
    let c = await chain(5)
    let w = Worker(100)
    let wr = await w.work(12)
    let ok_v = await test_try(false)
    let err_v = await test_try(true)
    print(c, wr, ok_v, err_v)

    # Spawn, gather, sleep_ms, select
    let j = async.spawn(mul2(21))
    await async.sleep_ms(5)
    let gathered = await async.gather([mul2(3), mul2(4), await_helper()])
    let joined = await j
    # The sleep outlasts any scheduling stall, so it can only be returned if
    # select ignores which task finished first.
    let winner = await async.select([async.sleep_ms(60000), mul2(9)])
    print(joined, gathered, winner)

    # Async TCP loopback echo
    let srv = async.tcp_listen("127.0.0.1", 0)
    let port = net.local_port(srv)
    let box = []
    let srv_task = async.spawn(echo_server(srv, box))
    let sock = await async.tcp_connect("127.0.0.1", port)
    await async.tcp_write(sock, "ping")
    let resp = await async.tcp_read(sock, 64)
    net.close(sock)
    await srv_task
    print(box, resp)

async fn await_helper() -> i64:
    let x = await mul2(5)
    return x + 1

fn main():
    await run_all()
"#;

    let expected = [
        "20 [10, 11, 12, 13] 6 false 8 nil true 3 60",
        "30 124 7 -99",
        "42 [6, 8, 11] [1, 18]",
        "[\"ping\"] echo:ping",
    ]
    .join("\n");

    let main_path = dir.join("wave_j2.lm");
    std::fs::write(&main_path, src).unwrap();

    for engine in ["interp", "vm"] {
        let out = std::process::Command::new(lumen)
            .args([
                "run",
                &main_path.to_string_lossy(),
                "--engine",
                engine,
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{engine} run failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
        assert_eq!(stdout.trim(), expected, "{engine} output mismatch");
    }

    let backends: &[&str] = if cfg!(windows) { &["llvm", "asm"] } else { &["llvm"] };
    for &backend in backends {
        let exe_path = dir.join(format!("wave_j2_{backend}{}", if cfg!(windows) { ".exe" } else { "" }));
        let bld = std::process::Command::new(lumen)
            .args([
                "build",
                &main_path.to_string_lossy(),
                "--backend",
                backend,
                "-o",
                &exe_path.to_string_lossy(),
            ])
            .output()
            .unwrap();
        assert!(
            bld.status.success(),
            "{backend} build failed: {}",
            String::from_utf8_lossy(&bld.stderr)
        );
        let out = std::process::Command::new(&exe_path).output().unwrap();
        assert!(
            out.status.success(),
            "{backend} run failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
        assert_eq!(stdout.trim(), expected, "{backend} output mismatch");
    }

    // Also verify `async fn main()` entry point + rejecting `yield` in `async fn`
    let async_main_src = r#"
async fn val(x: i64) -> i64:
    return x + 5

async fn main():
    let r = await val(37)
    print(r)
"#;
    let am_path = dir.join("wave_j2_am.lm");
    std::fs::write(&am_path, async_main_src).unwrap();
    let am_out = std::process::Command::new(lumen)
        .args(["run", &am_path.to_string_lossy()])
        .output()
        .unwrap();
    assert!(am_out.status.success());
    assert_eq!(String::from_utf8_lossy(&am_out.stdout).trim(), "42");

    let bad_src = "async fn bad():\n    yield 1\nfn main():\n    return\n";
    assert!(lumenc::compile(bad_src, &dir, false).is_err());

    let _ = std::fs::remove_dir_all(&dir);
}

/// Field assignments are checked against the field's declared type when the
/// receiver's struct is known, as constructor arguments already were.
/// Compatible values (int into f64, nil or a struct into `T?`) still pass.
#[test]
fn field_assignment_is_type_checked() {
    let dir = temp_dir();
    let bad = "struct P:\n    x: f64\n\nfn main():\n    let p = P(1.0)\n    p.x = \"s\"\n";
    let err = lumenc::compile(bad, &dir, false).expect_err("must be rejected").to_string();
    assert!(err.contains("assignment to 'P.x'") && err.contains("expected 'f64', found 'str'"), "{err}");
    let ok = "struct P:\n    x: f64\n    n: P?\n\nfn main():\n    let p = P(1.0, nil)\n    p.x = 2\n    p.n = P(3.0, nil)\n    p.n = nil\n";
    assert!(lumenc::compile(ok, &dir, false).is_ok());
}

#[test]
fn range_loop_variables_are_type_checked() {
    let bad = diagnostic_json(
        "rangevar",
        &[("r.lm", "fn main():\n    for i in 0..3:\n        let t: str = i\n")],
        &["check"],
        "r.lm",
    );
    assert!(bad.contains(r#""code":"E0004""#) && bad.contains(r#""line":3"#), "{bad}");
    // A loop over a list leaves its variable unchecked, as before.
    let ok = diagnostic_json(
        "listvar",
        &[("l.lm", "fn main():\n    for v in [\"a\", \"b\"]:\n        let t: str = v\n        print(t)\n")],
        &["check"],
        "l.lm",
    );
    assert!(ok.is_empty(), "{ok}");
}
