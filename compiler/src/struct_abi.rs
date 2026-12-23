//! How the C ABI passes a `repr(C)` struct by value on each hosted target.
//!
//! LLVM lowers a scalar argument for us, but a struct has to be split into the
//! pieces the platform ABI assigns to registers before LLVM sees it. Extern
//! calls and `export fn` wrappers both take the decision from here.
//!
//! * Win64: 1, 2, 4 or 8 bytes travel in an integer register, anything else
//!   behind a pointer to a copy.
//! * System V x86-64: each 8-byte half is INTEGER or SSE by its fields. A
//!   struct over 16 bytes, one with unaligned fields, or one that no longer
//!   fits the free registers is copied to the stack.
//! * AAPCS64: one to four floats of the same type travel in vector registers.
//!   Other structs use integer registers up to 16 bytes, then a pointer.

use crate::cabi::{CLayout, CStruct, CType};

/// The LLVM attribute that widens a narrow integer of type `name` to a full
/// register. Apple arm64, 32-bit ARM and RISC-V callees read the whole register
/// without widening it themselves, and older clang does on x86-64. It is
/// harmless elsewhere, so every C call argument and C-visible result gets it.
/// Never put it on the parameters of a definition: there it is a promise by
/// the callers.
pub fn extension(triple: &str, name: &str) -> &'static str {
    match name {
        "i8" | "i16" => " signext",
        "u8" | "u16" | "bool" => " zeroext",
        // RISC-V keeps every 32-bit value sign-extended, unsigned ones too.
        "i32" | "u32" if triple.starts_with("riscv64") => " signext",
        _ => "",
    }
}

/// The same attribute in front of a result type, as definitions spell it.
pub fn before_result(extension: &str) -> String {
    match extension.trim_start() {
        "" => String::new(),
        attribute => format!("{attribute} "),
    }
}

/// [`extension`] for a type from the source.
pub fn type_extension(triple: &str, ty: &crate::ast::Type) -> &'static str {
    match ty {
        crate::ast::Type::Named(name) => extension(triple, name),
        _ => "",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Arch {
    Win64,
    SysV,
    Aapcs64,
    /// Targets without a hosted struct ABI here (wasm32): integers by size.
    Other,
}

impl Arch {
    fn of(triple: &str) -> Self {
        if triple.is_empty() || triple.contains("windows") || triple.contains("uefi") {
            Arch::Win64
        } else if triple.starts_with("x86_64") {
            Arch::SysV
        } else if triple.starts_with("aarch64") || triple.starts_with("arm64") {
            Arch::Aapcs64
        } else {
            Arch::Other
        }
    }
}

/// The target whose rules an `extern "abi"` override selects, or None when
/// this module does not know the target's struct rules.
pub fn abi_target<'a>(triple: &'a str, abi: Option<&str>) -> Option<&'a str> {
    let triple = match abi.map(str::to_ascii_lowercase).as_deref() {
        Some("win64" | "win64cc") => "x86_64-pc-windows-gnu",
        Some("sysv64" | "sysv" | "x86_64_sysvcc") => "x86_64-unknown-linux-gnu",
        _ => triple,
    };
    (Arch::of(triple) != Arch::Other).then_some(triple)
}

/// Argument registers one struct needs, for the System V fit check.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Regs {
    int: usize,
    sse: usize,
}

/// Assigns the arguments of one call, in order.
#[derive(Debug)]
pub struct ArgPlacer {
    arch: Arch,
    apple_arm: bool,
    free: Regs,
}

impl ArgPlacer {
    /// `sret` is whether the call returns through a hidden pointer.
    pub fn new(triple: &str, sret: bool) -> Self {
        let arch = Arch::of(triple);
        Self {
            arch,
            apple_arm: arch == Arch::Aapcs64 && triple.contains("apple"),
            free: Regs {
                // AAPCS64 has a register of its own for the hidden pointer.
                int: if arch == Arch::Aapcs64 { 8 } else { 6 - usize::from(sret) },
                sse: 8,
            },
        }
    }

    /// The free integer and float registers that the variadic arguments after
    /// the arguments so far use first. None where a variadic argument is in the
    /// same place whether it is an integer or a float.
    pub fn variadic_registers(&self) -> Option<(usize, usize)> {
        let separate = match self.arch {
            Arch::SysV => true,
            Arch::Aapcs64 => !self.apple_arm,
            Arch::Win64 | Arch::Other => false,
        };
        separate.then_some((self.free.int, self.free.sse))
    }

    /// Record a scalar argument of LLVM type `llty`.
    pub fn scalar(&mut self, llty: &str) {
        let float = matches!(llty, "half" | "bfloat" | "float" | "double") || llty.starts_with('<');
        let (left, n) = if float {
            (&mut self.free.sse, 1)
        } else if llty == "i128" || llty.starts_with('{') {
            (&mut self.free.int, 2)
        } else {
            (&mut self.free.int, 1)
        };
        *left = left.saturating_sub(n);
    }

    /// The LLVM parameter type for struct `st`. A type that starts with `ptr`
    /// takes the address of a copy; any other type is loaded from the struct.
    pub fn structure(&mut self, st: &CStruct, layout: &CLayout) -> String {
        if self.arch == Arch::Aapcs64 && st.size == 16 {
            // A struct aligned to 16 starts at an even register. Apple counts
            // the struct's own align(16), the base ABI only its members'.
            let align = if self.apple_arm {
                st.align
            } else {
                st.fields.iter().map(|f| f.ty.align(layout)).max().unwrap_or(1)
            };
            if align == 16 {
                self.free.int = (self.free.int & !1).saturating_sub(2);
                return "i128".into();
            }
        }
        match register_type(self.arch, st, layout) {
            Some((ty, need)) => {
                if self.arch != Arch::SysV {
                    self.free.int = self.free.int.saturating_sub(need.int);
                    self.free.sse = self.free.sse.saturating_sub(need.sse);
                    return ty;
                }
                // A struct is never split between registers and the stack.
                if need.int <= self.free.int && need.sse <= self.free.sse {
                    self.free.int -= need.int;
                    self.free.sse -= need.sse;
                    return ty;
                }
                self.on_stack(st)
            }
            None if matches!(self.arch, Arch::Win64 | Arch::Aapcs64) => {
                self.scalar("ptr");
                "ptr".into()
            }
            None => self.on_stack(st),
        }
    }

    fn on_stack(&self, st: &CStruct) -> String {
        // With no integer register left, an integer fills the same stack slot.
        if self.arch == Arch::SysV && self.free.int == 0 && (1..=8).contains(&st.size) && st.align <= 8 {
            return integers(self.arch, st.size).0;
        }
        format!("ptr byval([{} x i8]) align {}", st.size, st.align.max(8))
    }
}

/// The LLVM return type for struct `st`, or None when the caller passes a
/// hidden pointer to the result.
pub fn return_type(triple: &str, st: &CStruct, layout: &CLayout) -> Option<String> {
    register_type(Arch::of(triple), st, layout).map(|(ty, _)| ty)
}

fn register_type(arch: Arch, st: &CStruct, layout: &CLayout) -> Option<(String, Regs)> {
    let size = st.size;
    match arch {
        Arch::Win64 => matches!(size, 1 | 2 | 4 | 8).then(|| integers(arch, size)),
        Arch::Other => (1..=16).contains(&size).then(|| integers(arch, size)),
        Arch::Aapcs64 => {
            if let Some((elem, n)) = homogeneous_floats(st, layout) {
                return Some((format!("[{n} x {elem}]"), Regs { int: 0, sse: n }));
            }
            (1..=16).contains(&size).then(|| integers(arch, size))
        }
        Arch::SysV => {
            if !(1..=16).contains(&size) {
                return None;
            }
            let mut leaves = Vec::new();
            scalar_fields(st, 0, layout, &mut leaves);
            if leaves.iter().any(|(ty, off)| off % ty.align(layout) != 0) {
                return None;
            }
            let mut is_int = [false; 2];
            let mut halves = 1;
            for (ty, off) in &leaves {
                // A second half that is only padding, as in an align(16)
                // struct, gets no register.
                halves = halves.max(off / 8 + 1);
                is_int[off / 8] |= !is_float(ty);
            }
            if is_int[..halves].iter().all(|i| *i) {
                return Some(integers(arch, size.min(halves * 8)));
            }
            let int = is_int[..halves].iter().filter(|i| **i).count();
            let need = Regs {
                int,
                sse: halves - int,
            };
            // `double` carries the bits of one float, two floats or a double.
            let name = |h: usize| if is_int[h] { "i64" } else { "double" };
            let ty = if halves == 1 {
                name(0).to_string()
            } else {
                format!("{{ {}, {} }}", name(0), name(1))
            };
            Some((ty, need))
        }
    }
}

fn integers(arch: Arch, size: usize) -> (String, Regs) {
    let ty = match size {
        1 => "i8",
        2 => "i16",
        3..=4 => "i32",
        5..=8 => "i64",
        // An array keeps both halves together when registers run out.
        _ if arch == Arch::Aapcs64 => "[2 x i64]",
        _ => "{ i64, i64 }",
    };
    (
        ty.into(),
        Regs {
            int: size.div_ceil(8),
            sse: 0,
        },
    )
}

/// `(element, count)` when every field is the same float type, one to four of
/// them with no padding (AAPCS64 homogeneous floating-point aggregate).
fn homogeneous_floats(st: &CStruct, layout: &CLayout) -> Option<(&'static str, usize)> {
    if st.size == 0 || st.size > 32 {
        return None;
    }
    let mut leaves = Vec::new();
    scalar_fields(st, 0, layout, &mut leaves);
    let (first, _) = leaves.first()?;
    let elem = match first {
        CType::F16 => "half",
        CType::Bf16 => "bfloat",
        CType::F32 => "float",
        CType::F64 => "double",
        _ => return None,
    };
    let width = first.size(layout);
    let count = st.size / width;
    let same = leaves.iter().all(|(ty, off)| ty == first && off % width == 0);
    let mut covered: Vec<usize> = leaves.iter().map(|(_, off)| off / width).collect();
    covered.sort_unstable();
    covered.dedup();
    (same && st.size % width == 0 && covered.len() == count && count <= 4).then_some((elem, count))
}

fn is_float(ty: &CType) -> bool {
    matches!(ty, CType::F16 | CType::Bf16 | CType::F32 | CType::F64)
}

/// Every scalar in `st` with its byte offset, through nested structs, unions
/// and arrays. Callers check the size first, so this stays short.
fn scalar_fields(st: &CStruct, base: usize, layout: &CLayout, out: &mut Vec<(CType, usize)>) {
    for f in &st.fields {
        scalars_of(&f.ty, base + f.offset, layout, out);
    }
}

fn scalars_of(ty: &CType, at: usize, layout: &CLayout, out: &mut Vec<(CType, usize)>) {
    match ty {
        CType::Array(elem, n) => {
            let step = elem.size(layout);
            for i in 0..*n {
                scalars_of(elem, at + i * step, layout, out);
            }
        }
        CType::Struct(name) => {
            if let Some(inner) = layout.get(name) {
                scalar_fields(inner, at, layout, out);
            }
        }
        CType::Slice(_) => {
            out.push((CType::U64, at));
            out.push((CType::U64, at + layout.ptr_size));
        }
        scalar => out.push((scalar.clone(), at)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cabi::DataModel;

    const LINUX: &str = "x86_64-unknown-linux-gnu";
    const ARM: &str = "aarch64-unknown-linux-gnu";
    const WIN: &str = "x86_64-pc-windows-gnu";

    #[test]
    fn narrow_integers_are_widened_by_the_caller() {
        assert_eq!(extension(LINUX, "i8"), " signext");
        assert_eq!(extension(WIN, "bool"), " zeroext");
        assert_eq!(extension(ARM, "u32"), "");
        assert_eq!(extension("riscv64-unknown-elf", "u32"), " signext");
        assert_eq!(extension(LINUX, "f16"), "");
    }

    fn layout() -> CLayout {
        let src = concat!(
            "repr(C) struct F1:\n    x: f32\n",
            "repr(C) struct F2:\n    x: f32\n    y: f32\n",
            "repr(C) struct F3:\n    x: f32\n    y: f32\n    z: f32\n",
            "repr(C) struct D2:\n    x: f64\n    y: f64\n",
            "repr(C) struct D4:\n    a: f64\n    b: f64\n    c: f64\n    d: f64\n",
            "repr(C) struct FloatInt:\n    f: f32\n    i: i32\n",
            "repr(C) struct DoubleInt:\n    d: f64\n    i: i64\n",
            "repr(C) struct IntDouble:\n    i: i32\n    d: f64\n",
            "repr(C) struct L2:\n    a: i64\n    b: i64\n",
            "repr(C) struct L3:\n    a: i64\n    b: i64\n    c: i64\n",
            "repr(C) struct Nested:\n    p: F2\n    q: F2\n",
            "repr(C) struct Arr:\n    v: [f32; 4]\n",
            "repr(C, align(16)) struct Aligned:\n    a: u8\n    b: u32\n",
            "repr(C) struct HoldsAligned:\n    a: Aligned\n",
        );
        let prog = crate::compile(src, std::path::Path::new("."), false).expect("compile");
        CLayout::from_program_full(&prog, &Default::default(), 8, DataModel::Lp64).expect("layout")
    }

    fn arg(triple: &str, name: &str) -> String {
        let l = layout();
        ArgPlacer::new(triple, false).structure(l.get(name).expect(name), &l)
    }

    #[test]
    fn variadic_arguments_start_after_the_registers_of_the_fixed_ones() {
        let l = layout();
        let free = |triple: &str, sret: bool, structure: &str| {
            let mut placer = ArgPlacer::new(triple, sret);
            placer.scalar("ptr");
            placer.scalar("double");
            placer.structure(l.get(structure).unwrap(), &l);
            placer.variadic_registers()
        };
        assert_eq!(free(LINUX, false, "IntDouble"), Some((4, 6)));
        assert_eq!(free(LINUX, true, "L3"), Some((4, 7)));
        assert_eq!(free("x86_64-apple-darwin", false, "L2"), Some((3, 7)));
        assert_eq!(free(ARM, true, "L2"), Some((5, 7)));
        assert_eq!(free(ARM, false, "D4"), Some((7, 3)));
        assert_eq!(free(ARM, false, "L3"), Some((6, 7)));
        for one_place in [WIN, "aarch64-pc-windows-msvc", "aarch64-apple-darwin", "wasm32-wasi"] {
            assert_eq!(free(one_place, false, "L2"), None, "{one_place}");
        }
    }

    #[test]
    fn sysv_halves_with_only_floats_use_sse_registers() {
        for (name, want) in [
            ("F1", "double"),
            ("F2", "double"),
            ("F3", "{ double, double }"),
            ("D2", "{ double, double }"),
            ("FloatInt", "i64"),
            ("DoubleInt", "{ double, i64 }"),
            ("IntDouble", "{ i64, double }"),
            ("L2", "{ i64, i64 }"),
            ("L3", "ptr byval([24 x i8]) align 8"),
            ("Nested", "{ double, double }"),
            ("Arr", "{ double, double }"),
        ] {
            assert_eq!(arg(LINUX, name), want, "{name}");
        }
    }

    #[test]
    fn aapcs64_same_type_floats_use_vector_registers() {
        for (name, want) in [
            ("F1", "[1 x float]"),
            ("F3", "[3 x float]"),
            ("D4", "[4 x double]"),
            ("Nested", "[4 x float]"),
            ("Arr", "[4 x float]"),
            ("FloatInt", "i64"),
            ("DoubleInt", "[2 x i64]"),
            ("L3", "ptr"),
        ] {
            assert_eq!(arg(ARM, name), want, "{name}");
        }
        let l = layout();
        assert_eq!(
            return_type(ARM, l.get("D4").unwrap(), &l).as_deref(),
            Some("[4 x double]")
        );
        assert_eq!(return_type(ARM, l.get("L3").unwrap(), &l), None);
    }

    #[test]
    fn align16_struct_skips_its_padding_half_and_pairs_on_apple() {
        assert_eq!(arg(LINUX, "Aligned"), "i64");
        assert_eq!(arg(ARM, "Aligned"), "[2 x i64]");
        assert_eq!(arg("aarch64-apple-darwin", "Aligned"), "i128");
        assert_eq!(arg(ARM, "HoldsAligned"), "i128");
    }

    #[test]
    fn win64_goes_by_size_only() {
        for (name, want) in [
            ("F1", "i32"),
            ("F2", "i64"),
            ("F3", "ptr"),
            ("D2", "ptr"),
            ("L3", "ptr"),
        ] {
            assert_eq!(arg(WIN, name), want, "{name}");
        }
    }

    #[test]
    fn sysv_struct_that_does_not_fit_the_free_registers_goes_to_the_stack() {
        let l = layout();
        let mut regs = ArgPlacer::new(LINUX, false);
        for _ in 0..5 {
            regs.scalar("i64");
        }
        assert_eq!(
            regs.structure(l.get("L2").unwrap(), &l),
            "ptr byval([16 x i8]) align 8"
        );
        // The register it could not use stays free for the next argument.
        assert_eq!(regs.structure(l.get("DoubleInt").unwrap(), &l), "{ double, i64 }");
        assert_eq!(
            regs.structure(l.get("DoubleInt").unwrap(), &l),
            "ptr byval([16 x i8]) align 8"
        );
        assert_eq!(regs.structure(l.get("D2").unwrap(), &l), "{ double, double }");

        let mut after_sret = ArgPlacer::new(LINUX, true);
        for _ in 0..4 {
            after_sret.scalar("ptr");
        }
        assert!(after_sret
            .structure(l.get("L2").unwrap(), &l)
            .starts_with("ptr byval"));
    }
}
