//! Windows C export contract (ABI v2).
//!
//! `export fn` is the only way a Lumen function becomes callable from C. The
//! internal Lumen ABI is NaN-boxed and GC-managed, so every boundary type has an
//! explicit translation:
//!
//! * fixed-width integers and `f64` -> the matching C scalar;
//! * `str` -> `(const char *, size_t)` on input, an allocated `char *` on
//!   output (freed with `lumen_string_free`);
//! * `ptr` / `*ReprCStruct` -> a raw C pointer (requires `unsafe`);
//! * `handle` -> a 48-bit table token for a managed value, released explicitly;
//! * `export fallible fn` -> `int32_t` status plus an out-parameter.
//!
//! `repr(C)` structs are described, not boxed: the generated header contains
//! the layout and compile-time `offsetof`/size/alignment assertions, and both
//! backends use the same computed offsets for field access.
//!
//! The exported symbol in the image is `lumen_export_<name>`; the `.def` maps
//! the public name to it. That keeps public names from colliding with runtime
//! symbols, FFI imports, or internal `lm_*` functions.

use std::collections::HashSet;

use crate::ast::{Item, Program, Type};
use crate::cabi::{valid_c_name, CLayout, CStruct};

pub const ABI_VERSION: u32 = 3;

/// Public helpers that the generated header may declare. They are runtime
/// symbols, exported under the same name (they are part of the documented
/// surface, not internal plumbing).
pub const STRING_FREE: &str = "lumen_string_free";
pub const LAST_ERROR: &str = "lumen_last_error";
pub const HANDLE_RELEASE: &str = "lumen_handle_release";
pub const SET_ALLOCATOR: &str = "lumen_set_allocator";
pub const THREAD_ATTACH: &str = "lumen_thread_attach";
pub const THREAD_DETACH: &str = "lumen_thread_detach";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbiScalar {
    I8,
    I16,
    I32,
    I64,
    Isize,
    U8,
    U16,
    U32,
    U64,
    Usize,
    F32,
    F64,
    Bool,
}

impl AbiScalar {
    pub fn c_name(self) -> &'static str {
        match self {
            AbiScalar::I8 => "int8_t",
            AbiScalar::I16 => "int16_t",
            AbiScalar::I32 => "int32_t",
            AbiScalar::I64 => "int64_t",
            AbiScalar::Isize => "intptr_t",
            AbiScalar::U8 => "uint8_t",
            AbiScalar::U16 => "uint16_t",
            AbiScalar::U32 => "uint32_t",
            AbiScalar::U64 => "uint64_t",
            AbiScalar::Usize => "size_t",
            AbiScalar::F32 => "float",
            AbiScalar::F64 => "double",
            AbiScalar::Bool => "bool",
        }
    }

    pub fn llvm_name(self) -> &'static str {
        match self {
            AbiScalar::I8 => "i8",
            AbiScalar::I16 => "i16",
            AbiScalar::I32 => "i32",
            AbiScalar::I64 | AbiScalar::Isize => "i64",
            AbiScalar::U8 | AbiScalar::Bool => "i8",
            AbiScalar::U16 => "i16",
            AbiScalar::U32 => "i32",
            AbiScalar::U64 | AbiScalar::Usize => "i64",
            AbiScalar::F32 => "float",
            AbiScalar::F64 => "double",
        }
    }

    pub fn lumen_name(self) -> &'static str {
        match self {
            AbiScalar::I8 => "i8",
            AbiScalar::I16 => "i16",
            AbiScalar::I32 => "i32",
            AbiScalar::I64 => "i64",
            AbiScalar::Isize => "isize",
            AbiScalar::U8 => "u8",
            AbiScalar::U16 => "u16",
            AbiScalar::U32 => "u32",
            AbiScalar::U64 => "u64",
            AbiScalar::Usize => "usize",
            AbiScalar::F32 => "f32",
            AbiScalar::F64 => "f64",
            AbiScalar::Bool => "bool",
        }
    }

    pub fn int_bytes(self) -> usize {
        match self {
            AbiScalar::I8 | AbiScalar::U8 | AbiScalar::Bool => 1,
            AbiScalar::I16 | AbiScalar::U16 => 2,
            AbiScalar::I32 | AbiScalar::U32 | AbiScalar::F32 => 4,
            AbiScalar::I64 | AbiScalar::Isize | AbiScalar::U64 | AbiScalar::Usize | AbiScalar::F64 => 8,
        }
    }

    pub fn is_signed(self) -> bool {
        matches!(
            self,
            AbiScalar::I8 | AbiScalar::I16 | AbiScalar::I32 | AbiScalar::I64 | AbiScalar::Isize
        )
    }

    pub fn is_float(self) -> bool {
        matches!(self, AbiScalar::F32 | AbiScalar::F64)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AbiParamKind {
    Scalar(AbiScalar),
    /// `const char *p` + `size_t p_len`; the library copies the bytes.
    Str,
    /// `void *` or `Struct *`; requires an `unsafe` export.
    Ptr(Option<String>),
    /// 48-bit token for a managed value.
    Handle,
}

impl AbiParamKind {
    pub fn c_components(&self) -> usize {
        match self {
            AbiParamKind::Str => 2,
            _ => 1,
        }
    }

    pub fn is_pointer(&self) -> bool {
        matches!(self, AbiParamKind::Ptr(_))
    }
}

#[derive(Debug, Clone)]
pub struct ExportParam {
    pub name: String,
    pub kind: AbiParamKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AbiRet {
    Void,
    Scalar(AbiScalar),
    Str,
    Ptr(Option<String>),
    Handle,
}

impl AbiRet {
    pub fn c_name(&self) -> String {
        match self {
            AbiRet::Void => "void".into(),
            AbiRet::Scalar(s) => s.c_name().into(),
            AbiRet::Str => "char *".into(),
            AbiRet::Ptr(None) => "void *".into(),
            AbiRet::Ptr(Some(s)) => format!("{s} *"),
            AbiRet::Handle => "uint64_t".into(),
        }
    }

    pub fn out_c_name(&self) -> Option<String> {
        match self {
            AbiRet::Void => None,
            AbiRet::Str => Some("char **".into()),
            AbiRet::Ptr(p) => Some(format!("{} *", AbiRet::Ptr(p.clone()).c_name())),
            other => Some(format!("{} *", other.c_name())),
        }
    }

    pub fn is_pointer(&self) -> bool {
        matches!(self, AbiRet::Ptr(_))
    }
}

#[derive(Debug, Clone)]
pub struct CParam {
    pub name: String,
    pub c_type: String,
    /// LLVM spelling of the same C ABI slot (pointers are opaque `ptr`).
    pub llvm_type: String,
}

#[derive(Debug, Clone)]
pub struct ExportFn {
    pub name: String,
    /// Symbol defined by the compiler; the `.def` aliases the public name here.
    pub symbol: String,
    pub params: Vec<ExportParam>,
    pub ret: AbiRet,
    pub fallible: bool,
    /// Flattened C signature (strings use two entries; fallible appends out).
    pub c_params: Vec<CParam>,
    /// For each logical parameter: (first C component, component count).
    pub slots: Vec<(usize, usize)>,
    /// Index in `c_params` of the fallible out-parameter.
    pub out_index: Option<usize>,
    /// The C return type: `int32_t` when fallible, otherwise `ret.c_name()`.
    pub c_ret: String,
}

impl ExportFn {
    pub fn is_fallible(&self) -> bool {
        self.fallible
    }

    /// True when this export needs a per-call error guard.
    pub fn needs_guard(&self) -> bool {
        self.fallible
    }
}

#[derive(Debug, Clone, Default)]
pub struct ExportPlan {
    pub fns: Vec<ExportFn>,
    pub layout: CLayout,
    pub uses_strings: bool,
    pub uses_handles: bool,
    pub uses_fallible: bool,
}

impl ExportPlan {
    pub fn is_empty(&self) -> bool {
        self.fns.is_empty()
    }

    pub fn structs(&self) -> &CLayout {
        &self.layout
    }

    /// Validate every `export fn` in the merged program.
    pub fn from_program(prog: &Program) -> Result<Self, String> {
        let layout = CLayout::from_program(prog)?;
        let mut externs = HashSet::new();
        for item in prog {
            if let Item::ExternBlock(b) = item {
                for f in &b.fns {
                    externs.insert(f.name.clone());
                }
            }
        }

        let c_struct_names: HashSet<&str> = layout.structs.keys().map(String::as_str).collect();
        let mut fns = Vec::new();
        let mut seen = HashSet::new();
        let mut uses_strings = false;
        let mut uses_handles = false;
        let mut uses_fallible = false;

        for item in prog {
            let Item::Fn(f) = item else { continue };
            if !f.exported {
                continue;
            }
            if !valid_c_name(&f.name) || f.name == "main" {
                return Err(format!(
                    "export fn '{}' is not a valid C function name (must be a non-keyword C identifier, and not 'main')",
                    f.name
                ));
            }
            if matches!(
                f.name.as_str(),
                STRING_FREE | LAST_ERROR | HANDLE_RELEASE | SET_ALLOCATOR
            ) {
                return Err(format!(
                    "export fn '{}' collides with a generated ABI helper of the same name",
                    f.name
                ));
            }
            if f.name.starts_with("lumen_") || f.name.starts_with("lm_") {
                return Err(format!(
                    "export fn '{}' is reserved: public names may not use the runtime `lumen_`/`lm_` prefixes",
                    f.name
                ));
            }
            if !seen.insert(f.name.clone()) {
                return Err(format!("duplicate export fn '{}'", f.name));
            }
            if c_struct_names.contains(f.name.as_str()) {
                return Err(format!(
                    "export fn '{}' collides with the repr(C) struct typedef of the same name",
                    f.name
                ));
            }
            if externs.contains(&f.name) {
                return Err(format!(
                    "export fn '{}' collides with an extern declaration of the same name",
                    f.name
                ));
            }
            if f.is_method {
                return Err(format!("export fn '{}' cannot be a method", f.name));
            }

            let mut params = Vec::new();
            let mut has_pointer = matches!(&f.ret, Type::Ptr(_));
            for p in &f.params {
                if p.default.is_some() {
                    return Err(format!(
                        "export fn '{}': parameter '{}' has a default; a C caller must pass every argument explicitly",
                        f.name, p.name
                    ));
                }
                let kind = param_kind(&p.ty, &layout, &f.name, &p.name)?;
                has_pointer |= kind.is_pointer();
                if matches!(kind, AbiParamKind::Str | AbiParamKind::Handle) {
                    // used below for helper emission
                }
                params.push(ExportParam {
                    name: p.name.clone(),
                    kind,
                });
            }
            let ret = ret_kind(&f.ret, &layout, &f.name)?;
            if has_pointer && !f.is_unsafe {
                return Err(format!(
                    "export fn '{}': raw pointers cross this boundary; declare it `unsafe fn` to mark the trusted surface",
                    f.name
                ));
            }
            if f.fallible {
                uses_fallible = true;
            }

            let (slots, c_params) = flatten_signature(&params, &ret, f.fallible);
            let mut out_index = None;
            let mut c_params = c_params;
            if f.fallible {
                if let Some(out_ty) = ret.out_c_name() {
                    let used: HashSet<String> = c_params.iter().map(|p| p.name.clone()).collect();
                    let name = unique_name("out", &used);
                    out_index = Some(c_params.len());
                    c_params.push(CParam {
                        name,
                        c_type: out_ty,
                        llvm_type: "ptr".into(),
                    });
                }
            }
            if params.iter().any(|p| matches!(p.kind, AbiParamKind::Str))
                || matches!(ret, AbiRet::Str)
            {
                uses_strings = true;
            }
            if params.iter().any(|p| matches!(p.kind, AbiParamKind::Handle))
                || matches!(ret, AbiRet::Handle)
            {
                uses_handles = true;
            }

            fns.push(ExportFn {
                name: f.name.clone(),
                symbol: format!("lumen_export_{}", f.name),
                params,
                ret: ret.clone(),
                fallible: f.fallible,
                c_params,
                slots,
                out_index,
                c_ret: if f.fallible {
                    "int32_t".into()
                } else {
                    ret.c_name()
                },
            });
        }

        Ok(ExportPlan {
            fns,
            layout,
            uses_strings,
            uses_handles,
            uses_fallible,
        })
    }

    /// Generate the public C header. `library` is the output file stem.
    pub fn c_header(&self, library: &str) -> String {
        let guard = header_guard(library);
        let mut s = String::new();
        s.push_str("/* Generated by the Lumen compiler. Do not edit. */\n");
        s.push_str(&format!(
            "/* LUMEN_ABI_VERSION {} -- Windows x86-64, C ABI.\n",
            ABI_VERSION
        ));
        s.push_str(" *\n");
        s.push_str(" * Integer parameters are narrowed to the declared width; results are\n");
        s.push_str(" * truncated to it. `i64` still uses Lumen's 48-bit wrapping payload, so\n");
        s.push_str(" * values outside that range wrap. Calls are single-threaded; the library\n");
        s.push_str(" * initializes once, lazily, on the first export call (never in DllMain).\n");
        s.push_str(" *\n");
        s.push_str(" * String parameters: (const char *bytes, size_t len). The library copies\n");
        s.push_str(" * exactly `len` bytes, so embedded NUL bytes are preserved; the caller keeps\n");
        s.push_str(" * ownership of `bytes`. String results are a malloc'd NUL-terminated copy\n");
        s.push_str(" * owned by the caller; release it with lumen_string_free().\n");
        s.push_str(" *\n");
        s.push_str(" * Handles are opaque 48-bit tokens for library-owned managed values. They\n");
        s.push_str(" * stay alive until lumen_handle_release() (or an exported release call).\n");
        s.push_str(" * Using a released handle is an error, not undefined behavior.\n");
        s.push_str(" *\n");
        s.push_str(" * Fallible exports return a status: 0 on success, 1 when a Lumen error was\n");
        s.push_str(" * caught (the out-parameter is left untouched). The message is available\n");
        s.push_str(" * from lumen_last_error() until the next call. No exception unwinds into C.\n");
        s.push_str(" *\n");
        s.push_str(" * An embedder may install an allocator before the first export call; every\n");
        s.push_str(" * runtime allocation then uses it. `alloc` must return zero-filled memory,\n");
        s.push_str(" * `realloc` must preserve bytes, and `free` must accept NULL. The vtable and\n");
        s.push_str(" * its context must outlive the library. Switching after allocation fails.\n");
        s.push_str(" */\n");
        s.push_str(&format!("#ifndef {guard}\n#define {guard}\n\n"));
        let uses_bool = self.layout.structs.values().any(|st| {
            st.fields.iter().any(|f| f.ty.contains_bool())
        }) || self.fns.iter().any(|f| {
            f.params.iter().any(|p| {
                matches!(&p.kind, AbiParamKind::Scalar(AbiScalar::Bool))
                    || matches!(&p.kind, AbiParamKind::Ptr(Some(s)) if s == "bool")
            }) || matches!(&f.ret, AbiRet::Scalar(AbiScalar::Bool))
                || matches!(&f.ret, AbiRet::Ptr(Some(s)) if s == "bool")
        });
        s.push_str("#include <stddef.h>\n#include <stdint.h>\n");
        if uses_bool {
            s.push_str("#include <stdbool.h>\n");
        }
        s.push('\n');
        s.push_str(&format!("#define LUMEN_ABI_VERSION {}\n\n", ABI_VERSION));
        s.push_str("#if defined(__cplusplus)\n");
        s.push_str("#define LUMEN_STATIC_ASSERT(c, m) static_assert(c, m)\n");
        s.push_str("#define LUMEN_ALIGNOF(T) alignof(T)\n");
        s.push_str("#define LUMEN_ALIGNAS(N) alignas(N)\n");
        s.push_str("#else\n");
        s.push_str("#define LUMEN_STATIC_ASSERT(c, m) _Static_assert(c, m)\n");
        s.push_str("#define LUMEN_ALIGNOF(T) _Alignof(T)\n");
        s.push_str("#define LUMEN_ALIGNAS(N) _Alignas(N)\n");
        s.push_str("#endif\n");
        s.push_str("#if defined(__GNUC__) || defined(__clang__)\n");
        s.push_str("#define LUMEN_ALIGN_TYPE(N) __attribute__((aligned(N)))\n");
        s.push_str("#elif defined(_MSC_VER)\n");
        s.push_str("#define LUMEN_ALIGN_TYPE(N) __declspec(align(N))\n");
        s.push_str("#else\n");
        s.push_str("#define LUMEN_ALIGN_TYPE(N)\n");
        s.push_str("#endif\n\n");
        s.push_str("#ifdef __cplusplus\nextern \"C\" {\n#endif\n\n");

        for st in self.layout.ordered() {
            s.push_str(&struct_definition(st, &self.layout));
        }

        s.push_str("typedef struct LumenAllocator {\n");
        s.push_str("    void *ctx;\n");
        s.push_str("    void *(*alloc)(void *ctx, size_t size);\n");
        s.push_str("    void *(*realloc)(void *ctx, void *ptr, size_t size);\n");
        s.push_str("    void (*free)(void *ctx, void *ptr);\n");
        s.push_str("} LumenAllocator;\n\n");
        s.push_str("/* Installs an allocator. Returns 0 on success, -1 for an invalid vtable,\n");
        s.push_str(" * -2 if the runtime has already allocated. Call before the first export. */\n");
        s.push_str(&format!(
            "int32_t {SET_ALLOCATOR}(const LumenAllocator *allocator);\n\n"
        ));
        s.push_str("/* Registers an external host thread's GC roots before calling exports from\n");
        s.push_str(" * that thread; call lumen_thread_detach() before the thread exits. */\n");
        s.push_str(&format!("int32_t {THREAD_ATTACH}(void);\n"));
        s.push_str(&format!("void {THREAD_DETACH}(void);\n\n"));

        if self.uses_strings {
            s.push_str("/* Releases a string returned by this library. */\n");
            s.push_str(&format!("void {STRING_FREE}(char *p);\n\n"));
        }
        if self.uses_handles {
            s.push_str("/* Releases a handle. Returns 0 on success, -1 for an invalid handle. */\n");
            s.push_str(&format!("int32_t {HANDLE_RELEASE}(uint64_t handle);\n\n"));
        }
        if self.uses_fallible {
            s.push_str("/* Last caught Lumen error, or \"\" if the last call did not fail. */\n");
            s.push_str(&format!("const char *{LAST_ERROR}(void);\n\n"));
        }

        for f in &self.fns {
            let params = if f.c_params.is_empty() {
                "void".to_string()
            } else {
                f.c_params
                    .iter()
                    .map(|p| c_decl(&p.c_type, &p.name))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let decl = c_decl(&f.c_ret, &f.name);
            s.push_str(&format!("{decl}({params});\n"));
        }
        s.push_str("\n#ifdef __cplusplus\n}\n#endif\n\n");
        s.push_str(&format!("#endif /* {guard} */\n"));
        s
    }

    /// Generate the module-definition file. The public name aliases the
    /// compiler-generated wrapper, so internal/runtime symbols cannot collide
    /// with a user's chosen export name.
    pub fn def_file(&self, library: &str) -> String {
        let mut s = String::new();
        s.push_str(&format!("LIBRARY {library}\n"));
        s.push_str("EXPORTS\n");
        for f in &self.fns {
            s.push_str(&format!("    {0}={1}\n", f.name, f.symbol));
        }
        s.push_str(&format!("    {0}={0}\n", SET_ALLOCATOR));
        s.push_str(&format!("    {0}={0}\n", THREAD_ATTACH));
        s.push_str(&format!("    {0}={0}\n", THREAD_DETACH));
        if self.uses_strings {
            s.push_str(&format!("    {0}={0}\n", STRING_FREE));
        }
        if self.uses_handles {
            s.push_str(&format!("    {0}={0}\n", HANDLE_RELEASE));
        }
        if self.uses_fallible {
            s.push_str(&format!("    {0}={0}\n", LAST_ERROR));
        }
        s
    }

    /// Generate a ready-to-import Lumen `extern "C"` binding module for this DLL.
    pub fn emit_lumen_extern(&self, library: &str) -> String {
        let mut s = String::new();
        s.push_str(&format!(
            "# Auto-generated Lumen extern bindings for {library}.dll (ABI v{ABI_VERSION})\n"
        ));
        s.push_str(&format!("extern \"C\" from \"{library}.dll\":\n"));
        s.push_str(&format!("    fn {SET_ALLOCATOR}(allocator: ptr) -> i32\n"));
        s.push_str(&format!("    fn {THREAD_ATTACH}() -> i32\n"));
        s.push_str(&format!("    fn {THREAD_DETACH}() -> nil\n"));
        if self.uses_strings {
            s.push_str(&format!("    fn {STRING_FREE}(p: ptr) -> nil\n"));
        }
        if self.uses_handles {
            s.push_str(&format!("    fn {HANDLE_RELEASE}(handle: u64) -> i32\n"));
        }
        if self.uses_fallible {
            s.push_str(&format!("    fn {LAST_ERROR}() -> ptr\n"));
        }
        for f in &self.fns {
            let mut ps = Vec::new();
            let mut used: HashSet<String> = HashSet::new();
            for (i, p) in f.params.iter().enumerate() {
                let base = c_param_name(&p.name, i);
                match &p.kind {
                    AbiParamKind::Scalar(sc) => {
                        let name = unique_name(&base, &used);
                        used.insert(name.clone());
                        ps.push(format!("{name}: {}", sc.lumen_name()));
                    }
                    AbiParamKind::Str => {
                        let name = unique_name(&base, &used);
                        used.insert(name.clone());
                        let len = unique_name(&format!("{base}_len"), &used);
                        used.insert(len.clone());
                        ps.push(format!("{name}: ptr"));
                        ps.push(format!("{len}: u64"));
                    }
                    AbiParamKind::Ptr(_) => {
                        let name = unique_name(&base, &used);
                        used.insert(name.clone());
                        ps.push(format!("{name}: ptr"));
                    }
                    AbiParamKind::Handle => {
                        let name = unique_name(&base, &used);
                        used.insert(name.clone());
                        ps.push(format!("{name}: u64"));
                    }
                }
            }
            if f.out_index.is_some() {
                let out_name = unique_name("out", &used);
                ps.push(format!("{out_name}: ptr"));
            }
            let ret = if f.fallible {
                "i32"
            } else {
                match &f.ret {
                    AbiRet::Void => "nil",
                    AbiRet::Scalar(sc) => sc.lumen_name(),
                    AbiRet::Str | AbiRet::Ptr(_) => "ptr",
                    AbiRet::Handle => "u64",
                }
            };
            s.push_str(&format!("    fn {}({}) -> {}\n", f.name, ps.join(", "), ret));
        }
        s
    }

    pub fn public_names(&self) -> impl Iterator<Item = &str> {
        self.fns.iter().map(|f| f.name.as_str())
    }
}

fn c_decl(c_type: &str, name: &str) -> String {
    if c_type.ends_with('*') {
        format!("{c_type}{name}")
    } else {
        format!("{c_type} {name}")
    }
}

fn struct_definition(st: &CStruct, layout: &CLayout) -> String {
    let mut s = String::new();
    if st.packed {
        s.push_str("#pragma pack(push, 1)\n");
    }
    let kind = if st.is_union { "union" } else { "struct" };
    let natural_align = st
        .fields
        .iter()
        .map(|f| f.ty.align(layout))
        .max()
        .unwrap_or(1)
        .max(1);
    let need_align = !st.packed && st.align > natural_align;
    if need_align && st.fields.is_empty() {
        s.push_str(&format!(
            "typedef {kind} LUMEN_ALIGN_TYPE({}) {} {{\n",
            st.align, st.name
        ));
    } else {
        s.push_str(&format!("typedef {kind} {} {{\n", st.name));
    }
    for (idx, f) in st.fields.iter().enumerate() {
        let decl = f.ty.c_field_decl(&f.name, f.is_volatile);
        if need_align && idx == 0 {
            s.push_str(&format!("    LUMEN_ALIGNAS({}) {decl};\n", st.align));
        } else {
            s.push_str(&format!("    {decl};\n"));
        }
    }
    s.push_str(&format!("}} {};\n", st.name));
    if st.packed {
        s.push_str("#pragma pack(pop)\n");
    }
    s.push_str(&format!(
        "LUMEN_STATIC_ASSERT(sizeof({0}) == {1}, \"{0} size\");\n",
        st.name, st.size
    ));
    s.push_str(&format!(
        "LUMEN_STATIC_ASSERT(LUMEN_ALIGNOF({0}) == {1}, \"{0} alignment\");\n",
        st.name, st.align
    ));
    for f in &st.fields {
        s.push_str(&format!(
            "LUMEN_STATIC_ASSERT(offsetof({0}, {1}) == {2}, \"{0}.{1} offset\");\n",
            st.name, f.name, f.offset
        ));
    }
    s.push('\n');
    s
}

fn param_kind(ty: &Type, layout: &CLayout, fname: &str, pname: &str) -> Result<AbiParamKind, String> {
    match ty {
        Type::Named(t) => match t.as_str() {
            "i8" => Ok(AbiParamKind::Scalar(AbiScalar::I8)),
            "i16" => Ok(AbiParamKind::Scalar(AbiScalar::I16)),
            "i32" => Ok(AbiParamKind::Scalar(AbiScalar::I32)),
            "i64" | "int" => Ok(AbiParamKind::Scalar(AbiScalar::I64)),
            "isize" => Ok(AbiParamKind::Scalar(AbiScalar::Isize)),
            "u8" => Ok(AbiParamKind::Scalar(AbiScalar::U8)),
            "u16" => Ok(AbiParamKind::Scalar(AbiScalar::U16)),
            "u32" => Ok(AbiParamKind::Scalar(AbiScalar::U32)),
            "u64" => Ok(AbiParamKind::Scalar(AbiScalar::U64)),
            "usize" => Ok(AbiParamKind::Scalar(AbiScalar::Usize)),
            "f32" => Ok(AbiParamKind::Scalar(AbiScalar::F32)),
            "f64" | "float" => Ok(AbiParamKind::Scalar(AbiScalar::F64)),
            "bool" => Ok(AbiParamKind::Scalar(AbiScalar::Bool)),
            "str" => Ok(AbiParamKind::Str),
            "ptr" => Ok(AbiParamKind::Ptr(None)),
            "handle" => Ok(AbiParamKind::Handle),
            other if layout.get(other).is_some() => Err(format!(
                "export fn '{fname}': parameter '{pname}' is a repr(C) struct and must be passed as a pointer (`*{other}`)"
            )),
            other => Err(format!(
                "export fn '{fname}': parameter '{pname}' has type '{other}', which has no C ABI mapping \
                 (use a fixed-width integer, f64, str, ptr, handle, or *ReprCStruct)"
            )),
        },
        Type::Ptr(inner) => match layout.resolve_type(inner) {
            Ok(crate::cabi::CType::Struct(n)) => Ok(AbiParamKind::Ptr(Some(n))),
            Ok(ct) if !matches!(ct, crate::cabi::CType::Array(_, _)) => {
                Ok(AbiParamKind::Ptr(Some(ct.c_name())))
            }
            _ => Err(format!(
                "export fn '{fname}': parameter '{pname}' must point to a repr(C) struct (`*Name`) or C scalar"
            )),
        },
        _ => Err(format!(
            "export fn '{fname}': parameter '{pname}' must be declared with a concrete C ABI type \
             (managed and dynamic values cannot cross the C ABI)"
        )),
    }
}

fn ret_kind(ty: &Type, layout: &CLayout, fname: &str) -> Result<AbiRet, String> {
    match ty {
        Type::Nil => Ok(AbiRet::Void),
        Type::Named(t) => match t.as_str() {
            "i8" => Ok(AbiRet::Scalar(AbiScalar::I8)),
            "i16" => Ok(AbiRet::Scalar(AbiScalar::I16)),
            "i32" => Ok(AbiRet::Scalar(AbiScalar::I32)),
            "i64" | "int" => Ok(AbiRet::Scalar(AbiScalar::I64)),
            "isize" => Ok(AbiRet::Scalar(AbiScalar::Isize)),
            "u8" => Ok(AbiRet::Scalar(AbiScalar::U8)),
            "u16" => Ok(AbiRet::Scalar(AbiScalar::U16)),
            "u32" => Ok(AbiRet::Scalar(AbiScalar::U32)),
            "u64" => Ok(AbiRet::Scalar(AbiScalar::U64)),
            "usize" => Ok(AbiRet::Scalar(AbiScalar::Usize)),
            "f32" => Ok(AbiRet::Scalar(AbiScalar::F32)),
            "f64" | "float" => Ok(AbiRet::Scalar(AbiScalar::F64)),
            "bool" => Ok(AbiRet::Scalar(AbiScalar::Bool)),
            "str" => Ok(AbiRet::Str),
            "ptr" => Ok(AbiRet::Ptr(None)),
            "handle" => Ok(AbiRet::Handle),
            other if layout.get(other).is_some() => Err(format!(
                "export fn '{fname}': returning a repr(C) struct by value needs ABI aggregate lowering; \
                 return a pointer or use an out-parameter"
            )),
            other => Err(format!(
                "export fn '{fname}': return type '{other}' has no C ABI mapping"
            )),
        },
        Type::Ptr(inner) => match layout.resolve_type(inner) {
            Ok(crate::cabi::CType::Struct(n)) => Ok(AbiRet::Ptr(Some(n))),
            Ok(ct) if !matches!(ct, crate::cabi::CType::Array(_, _)) => {
                Ok(AbiRet::Ptr(Some(ct.c_name())))
            }
            _ => Err(format!(
                "export fn '{fname}': pointer return must point to a repr(C) struct (`*Name`) or C scalar"
            )),
        },
        Type::Unknown => Err(format!(
            "export fn '{fname}': return type must be declared (nil, a fixed-width integer, f64, str, ptr, handle, or *ReprCStruct)"
        )),
        _ => Err(format!(
            "export fn '{fname}': return type has no C ABI mapping"
        )),
    }
}

fn flatten_signature(
    params: &[ExportParam],
    _ret: &AbiRet,
    _fallible: bool,
) -> (Vec<(usize, usize)>, Vec<CParam>) {
    let mut slots = Vec::new();
    let mut c_params: Vec<CParam> = Vec::new();
    let mut used: HashSet<String> = HashSet::new();
    for (i, p) in params.iter().enumerate() {
        let base = c_param_name(&p.name, i);
        let start = c_params.len();
        match &p.kind {
            AbiParamKind::Scalar(s) => {
                let name = unique_name(&base, &used);
                used.insert(name.clone());
                c_params.push(CParam {
                    name,
                    c_type: s.c_name().into(),
                    llvm_type: s.llvm_name().into(),
                });
            }
            AbiParamKind::Str => {
                let name = unique_name(&base, &used);
                used.insert(name.clone());
                let len = unique_name(&format!("{base}_len"), &used);
                used.insert(len.clone());
                c_params.push(CParam {
                    name,
                    c_type: "const char *".into(),
                    llvm_type: "ptr".into(),
                });
                c_params.push(CParam {
                    name: len,
                    c_type: "size_t".into(),
                    llvm_type: "i64".into(),
                });
            }
            AbiParamKind::Ptr(None) => {
                let name = unique_name(&base, &used);
                used.insert(name.clone());
                c_params.push(CParam {
                    name,
                    c_type: "void *".into(),
                    llvm_type: "ptr".into(),
                });
            }
            AbiParamKind::Ptr(Some(s)) => {
                let name = unique_name(&base, &used);
                used.insert(name.clone());
                c_params.push(CParam {
                    name,
                    c_type: format!("{s} *"),
                    llvm_type: "ptr".into(),
                });
            }
            AbiParamKind::Handle => {
                let name = unique_name(&base, &used);
                used.insert(name.clone());
                c_params.push(CParam {
                    name,
                    c_type: "uint64_t".into(),
                    llvm_type: "i64".into(),
                });
            }
        }
        slots.push((start, c_params.len() - start));
    }
    (slots, c_params)
}

fn unique_name(base: &str, used: &HashSet<String>) -> String {
    if !used.contains(base) {
        return base.to_string();
    }
    let mut i = 2;
    loop {
        let candidate = format!("{base}_{i}");
        if !used.contains(&candidate) {
            return candidate;
        }
        i += 1;
    }
}

fn header_guard(library: &str) -> String {
    let mut out = String::from("LUMEN_");
    for c in library.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_uppercase());
        } else {
            out.push('_');
        }
    }
    out.push_str("_H");
    out
}

fn c_param_name(name: &str, index: usize) -> String {
    let reserved = name.starts_with("__")
        || (name.starts_with('_')
            && name.chars().nth(1).is_some_and(|c| c.is_ascii_uppercase()));
    if valid_c_name(name) && !reserved {
        name.to_string()
    } else {
        format!("arg{index}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(src: &str) -> Result<ExportPlan, String> {
        let prog = crate::parse_program(src).expect("parse");
        ExportPlan::from_program(&prog)
    }

    #[test]
    fn accepts_scalar_exports_and_emits_contract() {
        let p = plan(
            "export fn add(a: i64, b: i64) -> i64:\n    return a + b\n\
             export fn scale(x: f64) -> f64:\n    return x * 2.0\n\
             export fn ping() -> nil:\n    print(\"p\")\n",
        )
        .expect("valid exports");
        assert_eq!(p.fns.len(), 3);
        assert_eq!(p.fns[0].symbol, "lumen_export_add");

        let h = p.c_header("mathlib");
        assert!(h.contains("#define LUMEN_ABI_VERSION 3"));
        assert!(h.contains("int32_t lumen_thread_attach(void);"));
        assert!(h.contains("void lumen_thread_detach(void);"));
        assert!(h.contains("int64_t add(int64_t a, int64_t b);"));
        assert!(h.contains("double scale(double x);"));
        assert!(h.contains("void ping(void);"));
        assert!(h.contains("#ifndef LUMEN_MATHLIB_H"));
        assert!(h.contains("typedef struct LumenAllocator"));
        assert!(h.contains("int32_t lumen_set_allocator(const LumenAllocator *allocator);"));

        let d = p.def_file("mathlib");
        assert!(d.contains("LIBRARY mathlib"));
        assert!(d.contains("    add=lumen_export_add"));
        assert!(d.contains("    ping=lumen_export_ping"));
    }

    #[test]
    fn emits_repr_c_layout_and_assertions() {
        let p = plan(
            "repr(C) struct Vec2:\n    x: f64\n    y: f64\n\
             repr(C) struct Rect:\n    lo: Vec2\n    hi: Vec2\n    tag: i32\n\
             export unsafe fn area(r: *Rect) -> f64:\n    return 1.0\n",
        )
        .unwrap();
        let h = p.c_header("geo");
        assert!(h.contains("typedef struct Vec2 {"));
        assert!(h.contains("    double x;"));
        assert!(h.contains("sizeof(Vec2) == 16"));
        assert!(h.contains("offsetof(Rect, tag) == 32"));
        assert!(h.contains("Vec2 lo;"));
        assert!(h.contains("double area(Rect *r);"));

        let p = plan(
            "repr(C) struct M:\n    volatile status: u32\n    data: u32\n\
             export unsafe fn step(m: *M) -> i64:\n    return 0\n",
        )
        .unwrap();
        let h = p.c_header("m");
        assert!(h.contains("volatile uint32_t status;"));
        assert!(h.contains("uint32_t data;"));
        assert!(h.contains("sizeof(M) == 8"));
    }

    #[test]
    fn fixed_width_and_pointer_signatures() {
        let p = plan(
            "export fn f(a: i8, b: u32, c: u64, d: i16) -> i32:\n    return 0\n\
             export unsafe fn p(x: ptr, y: *T) -> ptr:\n    return x\n\
             repr(C) struct T:\n    v: i64\n",
        )
        .unwrap();
        let h = p.c_header("x");
        assert!(h.contains("int32_t f(int8_t a, uint32_t b, uint64_t c, int16_t d);"));
        assert!(h.contains("void *p(void *x, T *y);"));
    }

    #[test]
    fn strings_use_ptr_len_and_allocate_outputs() {
        let p = plan(
            "export fn n(s: str) -> i64:\n    return len(s)\n\
             export fn g(s: str) -> str:\n    return s\n",
        )
        .unwrap();
        let h = p.c_header("s");
        assert!(h.contains("int64_t n(const char *s, size_t s_len);"));
        assert!(h.contains("char *g(const char *s, size_t s_len);"));
        assert!(h.contains("void lumen_string_free(char *p);"));
        assert!(p.def_file("s").contains("lumen_string_free=lumen_string_free"));
    }

    #[test]
    fn fallible_exports_become_status_plus_out_param() {
        let p = plan(
            "export fallible fn d(a: i64, b: i64) -> i64:\n    return a / b\n\
             export fallible fn ping() -> nil:\n    print(1)\n",
        )
        .unwrap();
        let h = p.c_header("f");
        assert!(h.contains("int32_t d(int64_t a, int64_t b, int64_t *out);"));
        assert!(h.contains("int32_t ping(void);"));
        assert!(h.contains("const char *lumen_last_error(void);"));
        assert_eq!(p.fns[0].out_index, Some(2));
        assert_eq!(p.fns[1].out_index, None);
    }

    #[test]
    fn handle_exports_are_opaque_tokens() {
        let p = plan(
            "export fn make(x: i64) -> handle:\n    return [x]\n\
             export fn bump(h: handle) -> i64:\n    return 0\n",
        )
        .unwrap();
        let h = p.c_header("h");
        assert!(h.contains("uint64_t make(int64_t x);"));
        assert!(h.contains("int64_t bump(uint64_t h);"));
        assert!(h.contains("int32_t lumen_handle_release(uint64_t handle);"));
    }

    #[test]
    fn rejects_managed_and_untyped_boundaries() {
        let err = plan("export fn f() -> i64:\n    return 1\n\
                        export fn g(s: str, n: i64) -> i64:\n    return n\n")
            .unwrap();
        assert_eq!(err.fns.len(), 2);
        let err = plan("export fn f(x) -> i64:\n    return 1\n").unwrap_err();
        assert!(err.contains("must be declared"));
        let err = plan("export fn f(x: i64):\n    return\n").unwrap_err();
        assert!(err.contains("return type must be declared"));
        let err = plan("export fn f(x: dynamic) -> i64:\n    return 1\n").unwrap_err();
        assert!(err.contains("must be declared"));
    }

    #[test]
    fn rejects_pointers_without_unsafe() {
        let err = plan("export fn f(p: ptr) -> i64:\n    return 0\n").unwrap_err();
        assert!(err.contains("unsafe"));
        let err = plan("repr(C) struct S:\n    x: i64\n\
                        export fn f(s: S) -> i64:\n    return 0\n")
            .unwrap_err();
        assert!(err.contains("must be passed as a pointer"));
    }

    #[test]
    fn rejects_bad_names_duplicates_and_extern_collisions() {
        let err = plan("export fn int(a: i64) -> i64:\n    return a\n").unwrap_err();
        assert!(err.contains("not a valid C function name"));
        let err = plan("export fn main() -> i64:\n    return 0\n").unwrap_err();
        assert!(err.contains("not 'main'"));
        let err = plan(
            "extern \"C\" from \"kernel32.dll\":\n    fn ping() -> i64\n\
             export fn ping() -> i64:\n    return 0\n",
        )
        .unwrap_err();
        assert!(err.contains("collides with an extern"));
        let err = plan("repr(C) struct S:\n    x: i64\n\
                        export fn S() -> i64:\n    return 0\n")
            .unwrap_err();
        assert!(err.contains("typedef"));
    }

    #[test]
    fn rejects_default_arguments() {
        let err = plan("export fn f(a: i64 = 1) -> i64:\n    return a\n").unwrap_err();
        assert!(err.contains("must pass every argument"));
    }

    #[test]
    fn header_param_names_are_safe_c_identifiers() {
        let p = plan("export fn f(int: i64, ok: i64) -> i64:\n    return ok\n").unwrap();
        let h = p.c_header("x");
        assert!(h.contains("int64_t f(int64_t arg0, int64_t ok);"));
    }

    #[test]
    fn string_component_names_cannot_collide() {
        let p = plan(
            "export fn f(s: str, s_len: i64) -> i64:\n    return s_len\n\
             export fn g(a: str, a_len: str) -> i64:\n    return 0\n",
        )
        .unwrap();
        let h = p.c_header("x");
        assert!(h.contains("int64_t f(const char *s, size_t s_len, int64_t s_len_2);"));
        let names: Vec<&str> = p.fns[1].c_params.iter().map(|p| p.name.as_str()).collect();
        let unique: HashSet<&&str> = names.iter().collect();
        assert_eq!(names.len(), unique.len());
    }

    #[test]
    fn empty_plan_is_rejected_by_the_cli_not_the_planner() {
        // The planner can represent an empty set; main.rs turns it into a
        // cdylib-specific error so `export fn` stays optional for executables.
        let p = plan("fn main():\n    print(1)\n").unwrap();
        assert!(p.is_empty());
    }

    #[test]
    fn f32_bool_and_lumen_extern_generation() {
        let p = plan(
            "export fn mix(a: f32, flag: bool) -> f32:\n    if flag:\n        return a * 2.0\n    return a\n\
             export fn flip(flag: bool) -> bool:\n    return not flag\n\
             export fallible fn check(s: str) -> f32:\n    return 1.5\n",
        )
        .unwrap();
        let h = p.c_header("mlib");
        assert!(h.contains("#include <stdbool.h>"));
        assert!(h.contains("float mix(float a, bool flag);"));
        assert!(h.contains("bool flip(bool flag);"));
        assert!(h.contains("int32_t check(const char *s, size_t s_len, float *out);"));

        let d = p.def_file("mlib");
        assert!(d.contains("    lumen_thread_attach=lumen_thread_attach"));
        assert!(d.contains("    lumen_thread_detach=lumen_thread_detach"));

        let lm = p.emit_lumen_extern("mlib");
        assert!(lm.contains("extern \"C\" from \"mlib.dll\":"));
        assert!(lm.contains("fn lumen_thread_attach() -> i32"));
        assert!(lm.contains("fn mix(a: f32, flag: bool) -> f32"));
        assert!(lm.contains("fn flip(flag: bool) -> bool"));
        assert!(lm.contains("fn check(s: ptr, s_len: u64, out: ptr) -> i32"));
    }
}
