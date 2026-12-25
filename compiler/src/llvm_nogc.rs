//! Native unboxed `@nogc` and C-ABI code generation for the LLVM backend.
//!
//! Functions marked `@nogc` (or declared with `extern "C"` / `"system" fn`)
//! bypass NaN-boxing, 48-bit truncation, GC safepoints, and `@lumen_current_line`
//! stores completely. Every variable, pointer, and expression carries its exact
//! machine type (`i8..i64`, `u8..u64`, `f32`, `f64`, `bool`, `ptr`, `repr(C)`).
use crate::ast::*;
use crate::cabi::{CLayout, CType, ResolvedCAccess};
use crate::debug_info::{DebugType, DebugVar};
use crate::llvmgen::LlvmGen;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

mod functions;
mod statements;
mod memory;
mod expressions;
mod threads;
mod numbers;
mod types;

pub(crate) use types::{math_result, module_result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NativeTy {
    Void,
    Bool,
    I8,
    I16,
    I32,
    I64,
    I128,
    U8,
    U16,
    U32,
    U64,
    U128,
    F16,
    Bf16,
    F32,
    F64,
    Ptr(Option<Box<NativeTy>>),
    Struct(String),
    Array(Box<NativeTy>, usize),
    Slice(Box<NativeTy>),
    Vec(Box<NativeTy>, usize),
    FnPtr,
}

impl NativeTy {
    pub(crate) fn vec_from_name(name: &str) -> Option<Self> {
        match name {
            "f32x4" => Some(NativeTy::Vec(Box::new(NativeTy::F32), 4)),
            "f32x8" => Some(NativeTy::Vec(Box::new(NativeTy::F32), 8)),
            "f32x16" => Some(NativeTy::Vec(Box::new(NativeTy::F32), 16)),
            "f64x2" => Some(NativeTy::Vec(Box::new(NativeTy::F64), 2)),
            "f64x4" => Some(NativeTy::Vec(Box::new(NativeTy::F64), 4)),
            "f64x8" => Some(NativeTy::Vec(Box::new(NativeTy::F64), 8)),
            "i8x16" => Some(NativeTy::Vec(Box::new(NativeTy::I8), 16)),
            "u8x16" => Some(NativeTy::Vec(Box::new(NativeTy::U8), 16)),
            "i16x8" => Some(NativeTy::Vec(Box::new(NativeTy::I16), 8)),
            "i32x4" => Some(NativeTy::Vec(Box::new(NativeTy::I32), 4)),
            "i32x8" => Some(NativeTy::Vec(Box::new(NativeTy::I32), 8)),
            "i64x4" => Some(NativeTy::Vec(Box::new(NativeTy::I64), 4)),
            "f16x8" => Some(NativeTy::Vec(Box::new(NativeTy::F16), 8)),
            "bf16x8" => Some(NativeTy::Vec(Box::new(NativeTy::Bf16), 8)),
            _ => None,
        }
    }

    pub(crate) fn from_ast(ty: &Type, cabi: &CLayout) -> Result<Self, String> {
        match ty {
            Type::Nil | Type::Unknown => Ok(NativeTy::Void),
            Type::Named(n) => {
                if let Some(v) = Self::vec_from_name(n.as_str()) {
                    return Ok(v);
                }
                match n.as_str() {
                    "void" => Ok(NativeTy::Void),
                    "bool" => Ok(NativeTy::Bool),
                    "i8" => Ok(NativeTy::I8),
                    "i16" => Ok(NativeTy::I16),
                    "i32" => Ok(NativeTy::I32),
                    "i64" | "int" | "isize" => Ok(NativeTy::I64),
                    "i128" => Ok(NativeTy::I128),
                    "u8" => Ok(NativeTy::U8),
                    "u16" => Ok(NativeTy::U16),
                    "u32" => Ok(NativeTy::U32),
                    "u64" | "usize" => Ok(NativeTy::U64),
                    "u128" => Ok(NativeTy::U128),
                    "f16" => Ok(NativeTy::F16),
                    "bf16" => Ok(NativeTy::Bf16),
                    "f32" => Ok(NativeTy::F32),
                    "f64" | "float" => Ok(NativeTy::F64),
                    "ptr" => Ok(NativeTy::Ptr(None)),
                    other if cabi.get(other).is_some() => Ok(NativeTy::Struct(other.to_string())),
                    other => Err(format!("`{other}` has no fixed size in memory, which a type in a `@nogc` function needs; use a number type, a pointer or a `repr(C)` struct")),
                }
            }
            Type::Ptr(inner) => match &**inner {
                Type::Named(n) if n == "ptr" => Ok(NativeTy::Ptr(None)),
                other => Ok(NativeTy::Ptr(Some(Box::new(Self::from_ast(other, cabi)?)))),
            },
            Type::Array(elem, len) => {
                let n = match len {
                    ArrayLen::Lit(n) => *n,
                    ArrayLen::Const(c) => {
                        return Err(format!("@nogc: unresolved const array length '{c}'"))
                    }
                };
                Ok(NativeTy::Array(
                    Box::new(Self::from_ast(elem, cabi)?),
                    n,
                ))
            }
            Type::Slice(elem) => Ok(NativeTy::Slice(Box::new(Self::from_ast(elem, cabi)?))),
            Type::FnPtr { .. } => Ok(NativeTy::FnPtr),
            Type::Dynamic | Type::Generic(_, _) | Type::Optional(_) | Type::Tuple(_) => {
                Err("@nogc: dynamic/generic/optional/tuple type not supported in native signature".into())
            }
        }
    }

    pub(crate) fn from_ctype(ct: &CType) -> Self {
        match ct {
            CType::I8 => NativeTy::I8,
            CType::I16 => NativeTy::I16,
            CType::I32 => NativeTy::I32,
            CType::I64 => NativeTy::I64,
            CType::U8 => NativeTy::U8,
            CType::U16 => NativeTy::U16,
            CType::U32 => NativeTy::U32,
            CType::U64 => NativeTy::U64,
            CType::F16 => NativeTy::F16,
            CType::Bf16 => NativeTy::Bf16,
            CType::F32 => NativeTy::F32,
            CType::F64 => NativeTy::F64,
            CType::Bool => NativeTy::Bool,
            CType::Ptr(None) => NativeTy::Ptr(None),
            CType::Ptr(Some(inner)) => NativeTy::Ptr(Some(Box::new(Self::from_ctype(inner)))),
            CType::Array(elem, n) => NativeTy::Array(Box::new(Self::from_ctype(elem)), *n),
            CType::Struct(s) => NativeTy::Struct(s.clone()),
            CType::FnPtr => NativeTy::FnPtr,
            CType::Slice(_) => NativeTy::Ptr(None),
        }
    }

    pub(crate) fn to_ast(&self) -> Type {
        match self {
            NativeTy::Void => Type::Nil,
            NativeTy::Bool => Type::Named("bool".into()),
            NativeTy::I8 => Type::Named("i8".into()),
            NativeTy::I16 => Type::Named("i16".into()),
            NativeTy::I32 => Type::Named("i32".into()),
            NativeTy::I64 => Type::Named("i64".into()),
            NativeTy::I128 => Type::Named("i128".into()),
            NativeTy::U8 => Type::Named("u8".into()),
            NativeTy::U16 => Type::Named("u16".into()),
            NativeTy::U32 => Type::Named("u32".into()),
            NativeTy::U64 => Type::Named("u64".into()),
            NativeTy::U128 => Type::Named("u128".into()),
            NativeTy::F16 => Type::Named("f16".into()),
            NativeTy::Bf16 => Type::Named("bf16".into()),
            NativeTy::F32 => Type::Named("f32".into()),
            NativeTy::F64 => Type::Named("f64".into()),
            NativeTy::Ptr(None) | NativeTy::FnPtr => Type::Named("ptr".into()),
            NativeTy::Ptr(Some(inner)) => Type::Ptr(Box::new(inner.to_ast())),
            NativeTy::Struct(s) => Type::Named(s.clone()),
            NativeTy::Array(elem, n) => Type::Array(Box::new(elem.to_ast()), ArrayLen::Lit(*n)),
            NativeTy::Slice(elem) => Type::Slice(Box::new(elem.to_ast())),
            NativeTy::Vec(elem, n) => {
                let name = match (&**elem, *n) {
                    (NativeTy::F32, 4) => "f32x4",
                    (NativeTy::F32, 8) => "f32x8",
                    (NativeTy::F32, 16) => "f32x16",
                    (NativeTy::F64, 2) => "f64x2",
                    (NativeTy::F64, 4) => "f64x4",
                    (NativeTy::F64, 8) => "f64x8",
                    (NativeTy::I8, 16) => "i8x16",
                    (NativeTy::U8, 16) => "u8x16",
                    (NativeTy::I16, 8) => "i16x8",
                    (NativeTy::I32, 4) => "i32x4",
                    (NativeTy::I32, 8) => "i32x8",
                    (NativeTy::I64, 4) => "i64x4",
                    (NativeTy::F16, 8) => "f16x8",
                    (NativeTy::Bf16, 8) => "bf16x8",
                    _ => "f32x4",
                };
                Type::Named(name.into())
            }
        }
    }

    pub(crate) fn llty(&self) -> &'static str {
        match self {
            NativeTy::Void => "void",
            NativeTy::Bool => "i1",
            NativeTy::I8 | NativeTy::U8 => "i8",
            NativeTy::I16 | NativeTy::U16 => "i16",
            NativeTy::I32 | NativeTy::U32 => "i32",
            NativeTy::I64 | NativeTy::U64 => "i64",
            NativeTy::I128 | NativeTy::U128 => "i128",
            NativeTy::F16 => "half",
            NativeTy::Bf16 => "bfloat",
            NativeTy::F32 => "float",
            NativeTy::F64 => "double",
            NativeTy::Ptr(_) | NativeTy::FnPtr => "ptr",
            NativeTy::Struct(_) | NativeTy::Array(_, _) => "ptr",
            NativeTy::Slice(_) => "{ ptr, i64 }",
            NativeTy::Vec(elem, n) => match (&**elem, *n) {
                (NativeTy::F32, 4) => "<4 x float>",
                (NativeTy::F32, 8) => "<8 x float>",
                (NativeTy::F32, 16) => "<16 x float>",
                (NativeTy::F64, 2) => "<2 x double>",
                (NativeTy::F64, 4) => "<4 x double>",
                (NativeTy::F64, 8) => "<8 x double>",
                (NativeTy::I8 | NativeTy::U8, 16) => "<16 x i8>",
                (NativeTy::I16, 8) => "<8 x i16>",
                (NativeTy::I32, 4) => "<4 x i32>",
                (NativeTy::I32, 8) => "<8 x i32>",
                (NativeTy::I64, 4) => "<4 x i64>",
                (NativeTy::F16, 8) => "<8 x half>",
                (NativeTy::Bf16, 8) => "<8 x bfloat>",
                _ => "<4 x float>",
            },
        }
    }

    pub(crate) fn is_vec(&self) -> bool {
        matches!(self, NativeTy::Vec(_, _))
    }

    /// The type for a `getelementptr` from one element to the next.
    pub(crate) fn stride(&self, cabi: &CLayout) -> String {
        if self.is_aggregate() {
            format!("[{} x i8]", self.elem_size(cabi))
        } else {
            self.llty().to_string()
        }
    }

    pub(crate) fn elem_size(&self, cabi: &CLayout) -> usize {
        match self {
            NativeTy::Void => 0,
            NativeTy::Bool | NativeTy::I8 | NativeTy::U8 => 1,
            NativeTy::I16 | NativeTy::U16 | NativeTy::F16 | NativeTy::Bf16 => 2,
            NativeTy::I32 | NativeTy::U32 | NativeTy::F32 => 4,
            NativeTy::I64 | NativeTy::U64 | NativeTy::F64 | NativeTy::Ptr(_) | NativeTy::FnPtr => 8,
            NativeTy::I128 | NativeTy::U128 | NativeTy::Slice(_) => 16,
            NativeTy::Struct(s) => cabi.get(s).map(|st| st.size).unwrap_or(0),
            NativeTy::Array(el, n) => el.elem_size(cabi) * *n,
            NativeTy::Vec(el, n) => el.elem_size(cabi) * *n,
        }
    }

    /// How a debugger reads a variable of this type.
    fn debug_type(&self, cabi: &CLayout) -> DebugType {
        match self {
            NativeTy::Bool => DebugType::Bool,
            NativeTy::I8 => DebugType::Signed(8),
            NativeTy::I16 => DebugType::Signed(16),
            NativeTy::I32 => DebugType::Signed(32),
            NativeTy::I64 => DebugType::Signed(64),
            NativeTy::U8 => DebugType::Unsigned(8),
            NativeTy::U16 => DebugType::Unsigned(16),
            NativeTy::U32 => DebugType::Unsigned(32),
            NativeTy::U64 => DebugType::Unsigned(64),
            NativeTy::F32 => DebugType::Float(32),
            NativeTy::F64 => DebugType::Float(64),
            NativeTy::Ptr(_) | NativeTy::FnPtr => DebugType::Pointer,
            other => DebugType::Bytes(other.elem_size(cabi).max(1)),
        }
    }

    pub(crate) fn slot_llty(&self, cabi: &CLayout) -> String {
        match self {
            NativeTy::Struct(s) => {
                let sz = cabi.get(s).map(|st| st.size.max(1)).unwrap_or(1);
                format!("[{sz} x i8]")
            }
            NativeTy::Array(_, _) => {
                let sz = self.elem_size(cabi).max(1);
                format!("[{sz} x i8]")
            }
            _ => self.llty().to_string(),
        }
    }

    pub(crate) fn align(&self, cabi: &CLayout) -> usize {
        match self {
            NativeTy::Bool | NativeTy::I8 | NativeTy::U8 => 1,
            NativeTy::I16 | NativeTy::U16 | NativeTy::F16 | NativeTy::Bf16 => 2,
            NativeTy::I32 | NativeTy::U32 | NativeTy::F32 => 4,
            NativeTy::I64 | NativeTy::U64 | NativeTy::F64 | NativeTy::Ptr(_) | NativeTy::FnPtr => 8,
            NativeTy::I128 | NativeTy::U128 => 16,
            NativeTy::Struct(s) => cabi.get(s).map(|st| st.align.max(1)).unwrap_or(8),
            NativeTy::Array(elem, _) => elem.align(cabi),
            NativeTy::Slice(_) => 8,
            NativeTy::Vec(elem, n) => (elem.align(cabi) * *n).clamp(16, 64),
            NativeTy::Void => 1,
        }
    }

    pub(crate) fn is_int(&self) -> bool {
        matches!(
            self,
            NativeTy::I8
                | NativeTy::I16
                | NativeTy::I32
                | NativeTy::I64
                | NativeTy::I128
                | NativeTy::U8
                | NativeTy::U16
                | NativeTy::U32
                | NativeTy::U64
                | NativeTy::U128
        )
    }

    pub(crate) fn is_unsigned(&self) -> bool {
        matches!(
            self,
            NativeTy::U8 | NativeTy::U16 | NativeTy::U32 | NativeTy::U64 | NativeTy::U128 | NativeTy::Bool
        )
    }

    pub(crate) fn is_float(&self) -> bool {
        matches!(
            self,
            NativeTy::F16 | NativeTy::Bf16 | NativeTy::F32 | NativeTy::F64
        )
    }

    pub(crate) fn is_ptr(&self) -> bool {
        matches!(self, NativeTy::Ptr(_) | NativeTy::FnPtr)
    }

    pub(crate) fn is_aggregate(&self) -> bool {
        matches!(self, NativeTy::Struct(_) | NativeTy::Array(_, _))
    }

    pub(crate) fn bit_width(&self) -> u32 {
        match self {
            NativeTy::Bool => 1,
            NativeTy::I8 | NativeTy::U8 => 8,
            NativeTy::I16 | NativeTy::U16 => 16,
            NativeTy::I32 | NativeTy::U32 => 32,
            NativeTy::I64 | NativeTy::U64 => 64,
            NativeTy::I128 | NativeTy::U128 => 128,
            _ => 0,
        }
    }
}

/// How a `@nogc` signature passes its values, after the C struct rules.
struct NgSignature {
    /// The hidden result pointer, with its attributes.
    sret: Option<String>,
    /// The type that carries a struct result in registers.
    ret_regs: Option<String>,
    ret_llty: String,
    params: Vec<NgParam>,
}

struct NgParam {
    llty: String,
    /// A struct that is loaded into registers instead of passed by address.
    in_registers: bool,
}

impl NgSignature {
    fn param_list(&self) -> String {
        let params = self.params.iter().map(|p| p.llty.as_str());
        self.sret.as_deref().into_iter().chain(params).collect::<Vec<_>>().join(", ")
    }
}

struct NogcCtx {
    func_name: String,
    ret_ty: NativeTy,
    sret_slot: Option<(String, NativeTy)>,
    /// The LLVM type to load from `sret_slot` when the ABI returns the struct in
    /// registers. None for a real hidden pointer.
    ret_regs: Option<String>,
    fastmath: bool,
    locals: HashMap<String, (String, NativeTy)>, // name -> (slot ptr reg, NativeTy)
    var_types: HashMap<String, Type>,
    loops: Vec<(String, String)>, // (continue, break)
    allocated: HashSet<String>,   // allocas already emitted in entry/body
    dbg_sp: Option<usize>,
    dbg_line: usize,
    dbg_vars: Vec<DebugVar>,
}

impl LlvmGen {
    pub(crate) fn ll_cconv(abi: Option<&str>) -> &'static str {
        match abi.map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("win64") | Some("win64cc") => "win64cc ",
            Some("sysv64") | Some("sysv") | Some("x86_64_sysvcc") => "x86_64_sysvcc ",
            Some("stdcall") | Some("x86_stdcallcc") => {
                if cfg!(all(windows, target_arch = "x86")) {
                    "x86_stdcallcc "
                } else {
                    ""
                }
            }
            Some("system") => {
                if cfg!(all(windows, target_arch = "x86")) {
                    "x86_stdcallcc "
                } else {
                    ""
                }
            }
            _ => "",
        }
    }

    pub(crate) fn static_sym(name: &str, attrs: &[Attr]) -> String {
        if attrs.iter().any(|a| a.name == "no_mangle" || a.name == "extern") {
            name.to_string()
        } else {
            format!("lm_static_{name}")
        }
    }

    pub(crate) fn nogc_sym(name: &str) -> String {
        format!("lmc_{name}")
    }

    pub(crate) fn nogc_msym(sname: &str, mname: &str) -> String {
        format!("lmc_{sname}__{mname}")
    }

    pub(crate) fn fn_is_nogc(f: &FnDef) -> bool {
        f.has_attr("nogc") || f.abi.is_some()
    }

    fn static_const_init(&self, name: &str, nty: &NativeTy, value: &Expr) -> Result<(String, String), String> {
        match (nty, value) {
            (_, Expr::Zeroed) => Ok((nty.slot_llty(&self.cabi), "zeroinitializer".to_string())),
            (NativeTy::Array(elem, n), Expr::List(items)) => {
                if items.len() != *n {
                    return Err(format!(
                        "static '{name}': array length mismatch (expected {n}, got {})",
                        items.len()
                    ));
                }
                let el_ty = elem.slot_llty(&self.cabi);
                let mut parts = Vec::with_capacity(*n);
                for item in items {
                    let (_, val) = self.static_const_init(name, elem, item)?;
                    parts.push(format!("{el_ty} {val}"));
                }
                Ok((format!("[{n} x {el_ty}]"), format!("[{}]", parts.join(", "))))
            }
            (NativeTy::Struct(sname), Expr::Call { callee, args })
                if matches!(&**callee, Expr::Ident(id) if id == sname) =>
            {
                let cst = self
                    .cabi
                    .get(sname)
                    .ok_or_else(|| format!("static '{name}': unknown struct '{sname}'"))?
                    .clone();
                if cst.is_union {
                    return Err(format!("static '{name}': non-zero union initializer not supported"));
                }
                if args.len() != cst.fields.len() {
                    return Err(format!("static '{name}': struct field count mismatch"));
                }
                let mut f_tys = Vec::new();
                let mut f_vals = Vec::new();
                let mut off = 0usize;
                for (cf, fval) in cst.fields.iter().zip(args.iter()) {
                    if cf.offset > off {
                        let pad = cf.offset - off;
                        f_tys.push(format!("[{pad} x i8]"));
                        f_vals.push(format!("[{pad} x i8] zeroinitializer"));
                    }
                    let fnty = NativeTy::from_ctype(&cf.ty);
                    let (ft, fv) = self.static_const_init(name, &fnty, fval)?;
                    f_tys.push(ft.clone());
                    f_vals.push(format!("{ft} {fv}"));
                    off = cf.offset + fnty.elem_size(&self.cabi);
                }
                if cst.size > off {
                    let pad = cst.size - off;
                    f_tys.push(format!("[{pad} x i8]"));
                    f_vals.push(format!("[{pad} x i8] zeroinitializer"));
                }
                Ok((format!("<{{ {} }}>", f_tys.join(", ")), format!("<{{ {} }}>", f_vals.join(", "))))
            }
            (NativeTy::Struct(sname), Expr::NamedCall { callee, args })
                if matches!(&**callee, Expr::Ident(id) if id == sname) =>
            {
                let cst = self
                    .cabi
                    .get(sname)
                    .ok_or_else(|| format!("static '{name}': unknown struct '{sname}'"))?
                    .clone();
                if cst.is_union {
                    return Err(format!("static '{name}': non-zero union initializer not supported"));
                }
                let zero = Expr::Zeroed;
                let mut ordered = Vec::with_capacity(cst.fields.len());
                for cf in &cst.fields {
                    let e = args
                        .iter()
                        .find(|(fnm, _)| fnm == &cf.name)
                        .map(|(_, v)| v)
                        .unwrap_or(&zero);
                    ordered.push(e.clone());
                }
                self.static_const_init(
                    name,
                    nty,
                    &Expr::Call {
                        callee: Box::new(Expr::Ident(sname.clone())),
                        args: ordered,
                    },
                )
            }
            _ => {
                if nty.is_aggregate() {
                    return Err(format!(
                        "static '{name}': aggregate initializer must be zeroed(), [...], or Struct(...)"
                    ));
                }
                let init = match value {
                    Expr::Int(n) => {
                        if nty.is_float() {
                            return self.static_const_init(name, nty, &Expr::Float(*n as f64));
                        }
                        if nty.is_ptr() {
                            if *n == 0 {
                                "null".into()
                            } else {
                                format!("inttoptr (i64 {n} to ptr)")
                            }
                        } else {
                            n.to_string()
                        }
                    }
                    Expr::Unary {
                        op: UnOp::Neg,
                        expr,
                    } => match &**expr {
                        Expr::Int(n) if nty.is_float() => {
                            return self.static_const_init(name, nty, &Expr::Float(-(*n as f64)));
                        }
                        Expr::Int(n) => (-n).to_string(),
                        Expr::Float(f) => return self.static_const_init(name, nty, &Expr::Float(-f)),
                        _ => {
                            return Err(format!(
                                "static '{name}': initializer must be constant"
                            ))
                        }
                    },
                    // The bits, for LLVM takes no decimal such as 1e300.
                    Expr::Float(f) if nty.is_float() => match nty {
                        NativeTy::F16 => format!("0xH{:04X}", crate::builtins::f32_to_f16_bits(*f as f32)),
                        NativeTy::Bf16 => format!("0xR{:04X}", crate::builtins::f32_to_bf16_bits(*f as f32)),
                        NativeTy::F32 => format!("0x{:016X}", f64::from(*f as f32).to_bits()),
                        _ => format!("0x{:016X}", f.to_bits()),
                    },
                    Expr::Bool(b) => if *b { "1" } else { "0" }.to_string(),
                    Expr::Nil => "null".into(),
                    _ => {
                        return Err(format!(
                            "static '{name}': initializer must be a constant literal or zeroed()"
                        ))
                    }
                };
                Ok((nty.llty().to_string(), init))
            }
        }
    }

    pub(crate) fn emit_statics(&mut self, prog: &Program) -> Result<(), String> {
        for item in prog {
            match item {
                Item::ExternBlock(eb) => {
                    for es in &eb.statics {
                        let nty = NativeTy::from_ast(&es.ty, &self.cabi)?;
                        let align = nty.align(&self.cabi);
                        let llty = nty.slot_llty(&self.cabi);
                        let _ = writeln!(
                            self.globals,
                            "@{} = external global {llty}, align {align}",
                            es.name
                        );
                        self.statics
                            .insert(es.name.clone(), (es.name.clone(), es.ty.clone(), nty));
                    }
                }
                Item::Static {
                    name,
                    mutable,
                    ty,
                    value,
                    attrs,
                    is_pub,
                } => {
                    let sym = Self::static_sym(name, attrs);
                    // A static of a hosted type (list, map, str, a plain
                    // struct, ...) holds a Lumen value in a boxed slot.
                    let machine = NativeTy::from_ast(ty, &self.cabi);
                    if (machine.is_err() || *ty == Type::Unknown)
                        && !matches!(ty, Type::Ptr(_) | Type::Array(..) | Type::FnPtr { .. })
                        && !attrs.iter().any(|a| a.name == "extern" || a.name == "section")
                    {
                        let _ = writeln!(self.globals, "@{sym} = internal global i64 0, align 8");
                        self.value_statics.push((name.clone(), sym));
                        continue;
                    }
                    let nty = machine?;
                    let align = nty.align(&self.cabi);
                    let sec = attrs
                        .iter()
                        .find(|a| a.name == "section")
                        .and_then(|a| a.arg.as_deref())
                        .map(|s| format!(", section \"{s}\""))
                        .unwrap_or_default();
                    if attrs.iter().any(|a| a.name == "extern") {
                        let llty = nty.slot_llty(&self.cabi);
                        let kind = if *mutable { "global" } else { "constant" };
                        let _ = writeln!(
                            self.globals,
                            "@{sym} = external {kind} {llty}, align {align}{sec}"
                        );
                    } else {
                        let is_external =
                            *is_pub || attrs.iter().any(|a| a.name == "no_mangle" || a.name == "export");
                        // A number that the program computes is set before
                        // the top-level statements, see `late_statics`.
                        let first = match self.static_const_init(name, &nty, value) {
                            Err(_) if !nty.is_aggregate() && !nty.is_ptr() => {
                                self.late_statics.push(name.clone());
                                let zero = if nty.is_float() { Expr::Float(0.0) } else { Expr::Int(0) };
                                self.static_const_init(name, &nty, &zero)
                            }
                            init => init,
                        };
                        let (llty, init) = first?;
                        let is_variable = *mutable || self.late_statics.contains(name);
                        let linkage = match (is_external, is_variable) {
                            (true, true) => "global",
                            (true, false) => "constant",
                            (false, true) => "internal global",
                            (false, false) => "internal constant",
                        };
                        let _ = writeln!(
                            self.globals,
                            "@{sym} = {linkage} {llty} {init}, align {align}{sec}"
                        );
                    }
                    self.statics.insert(name.clone(), (sym, ty.clone(), nty));
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// The bytes of a `b"..."` literal, followed by a zero byte.
    pub(crate) fn add_bytes_global(&mut self, bytes: &[u8]) -> String {
        let g = format!("@.bstr{}", self.str_count);
        self.str_count += 1;
        let mut enc = String::with_capacity(bytes.len() * 3);
        for &b in bytes {
            if (0x20..=0x7e).contains(&b) && b != b'\\' && b != b'"' {
                enc.push(b as char);
            } else {
                let _ = write!(enc, "\\{b:02X}");
            }
        }
        let n = bytes.len() + 1;
        let _ = writeln!(
            self.globals,
            "{g} = private unnamed_addr constant [{n} x i8] c\"{enc}\\00\", align 1"
        );
        g
    }

    /// The units of a `u"..."` literal, followed by a zero unit.
    pub(crate) fn add_utf16_global(&mut self, units: &[u16]) -> String {
        let g = format!("@.ustr{}", self.str_count);
        self.str_count += 1;
        let elems: Vec<String> = units.iter().chain(&[0]).map(|u| format!("i16 {u}")).collect();
        let n = elems.len();
        let _ = writeln!(
            self.globals,
            "{g} = private unnamed_addr constant [{n} x i16] [{}], align 2",
            elems.join(", ")
        );
        g
    }

    fn ng_slot(
        &mut self,
        name: &str,
        nty: &NativeTy,
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> String {
        if let Some((s, existing_ty)) = ctx.locals.get(name) {
            if existing_ty == nty {
                return s.clone();
            }
        }
        let s = format!("%nl.{}.{}", Self::sanitize_id(name), self.tmp + 1);
        self.tmp += 1;
        let align = nty.align(&self.cabi);
        let slot_ty = nty.slot_llty(&self.cabi);
        let _ = writeln!(out, "  {s} = alloca {slot_ty}, align {align}");
        ctx.locals.insert(name.to_string(), (s.clone(), nty.clone()));
        ctx.allocated.insert(s.clone());
        ctx.dbg_vars.push(DebugVar {
            name: name.to_string(),
            slot: s.clone(),
            line: ctx.dbg_line,
            ty: nty.debug_type(&self.cabi),
        });
        s
    }

}

#[cfg(test)]
mod tests {
    #[test]
    fn nogc_emits_switch_jump_table_and_bitcasts_and_dispatch_table() {
        let src = concat!(
            "repr(C) union Word:\n",
            "    i: i64\n",
            "    f: f64\n",
            "@nogc\n",
            "fn add1(x: i64) -> i64:\n",
            "    return x + 1\n",
            "@nogc\n",
            "fn sub1(x: i64) -> i64:\n",
            "    return x - 1\n",
            "@nogc\n",
            "fn mul2(x: i64) -> i64:\n",
            "    return x * 2\n",
            "@nogc\n",
            "fn step(op: i64, x: i64) -> i64:\n",
            "    let tbl: [fn(i64) -> i64; 3] = [add1, sub1, mul2]\n",
            "    let w: Word = zeroed()\n",
            "    w.f = 1.5\n",
            "    let _b: u64 = bits.f64_to_u64(w.f)\n",
            "    if likely(op >= 0):\n",
            "        if op == 0:\n",
            "            return tbl[0](x)\n",
            "        elif op == 1:\n",
            "            return tbl[1](x)\n",
            "        elif op == 2:\n",
            "            return tbl[2](x)\n",
            "    return 0\n",
            "fn main():\n",
            "    print(step(2, 5))\n",
        );
        let prog = crate::parse_program(src).expect("parse");
        let ir = crate::llvmgen::LlvmGen::new()
            .generate(&prog)
            .expect("llvmgen");
        assert!(ir.contains("switch i64 "), "{ir}");
        assert!(ir.contains("llvm.expect.i1"), "{ir}");
        assert!(ir.contains("bitcast double "), "{ir}");
        assert!(ir.contains("to i64"), "{ir}");
    }
}
