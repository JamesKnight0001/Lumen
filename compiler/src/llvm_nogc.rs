//! Native unboxed `@nogc` and C-ABI code generation for the LLVM backend.
//!
//! Functions marked `@nogc` (or declared with `extern "C"` / `"system" fn`)
//! bypass NaN-boxing, 48-bit truncation, GC safepoints, and `@lumen_current_line`
//! stores completely. Every variable, pointer, and expression carries its exact
//! machine type (`i8..i64`, `u8..u64`, `f32`, `f64`, `bool`, `ptr`, `repr(C)`).
use crate::ast::*;
use crate::cabi::{CLayout, CType, ResolvedCAccess};
use crate::llvmgen::LlvmGen;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;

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
    fn vec_from_name(name: &str) -> Option<Self> {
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
                    other => Err(format!("@nogc: unsupported native type '{other}'")),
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
    dbg_vars: Vec<(String, String, usize)>,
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
                        Expr::Int(n) => (-n).to_string(),
                        Expr::Float(f) => format!("{:?}", -f),
                        _ => {
                            return Err(format!(
                                "static '{name}': initializer must be constant"
                            ))
                        }
                    },
                    Expr::Float(f) => format!("{f:?}"),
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
                    if machine.is_err()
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
                        let linkage = match (is_external, *mutable) {
                            (true, true) => "global",
                            (true, false) => "constant",
                            (false, true) => "internal global",
                            (false, false) => "internal constant",
                        };
                        let (llty, init) = self.static_const_init(name, &nty, value)?;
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
        let n = bytes.len();
        let _ = writeln!(
            self.globals,
            "{g} = private unnamed_addr constant [{n} x i8] c\"{enc}\", align 1"
        );
        g
    }

    pub(crate) fn add_utf16_global(&mut self, units: &[u16]) -> String {
        let g = format!("@.ustr{}", self.str_count);
        self.str_count += 1;
        let elems: Vec<String> = units.iter().map(|u| format!("i16 {u}")).collect();
        let n = units.len();
        let _ = writeln!(
            self.globals,
            "{g} = private unnamed_addr constant [{n} x i16] [{}], align 2",
            elems.join(", ")
        );
        g
    }

    pub(crate) fn gen_nogc_fn(
        &mut self,
        sym: &str,
        f: &FnDef,
        struct_hint: Option<&str>,
    ) -> Result<String, String> {
        self.tmp = 0;
        self.lbl = 0;
        let ret_ty = if matches!(f.ret, Type::Unknown | Type::Nil) {
            NativeTy::Void
        } else {
            NativeTy::from_ast(&f.ret, &self.cabi)?
        };
        let mut sig_params = Vec::with_capacity(f.params.len());
        let mut param_tys = Vec::with_capacity(f.params.len());
        for p in &f.params {
            let effective_ty = if p.name == "self" && matches!(&p.ty, Type::Named(s) if s == "Self")
            {
                if let Some(sh) = struct_hint {
                    Type::Ptr(Box::new(Type::Named(sh.to_string())))
                } else {
                    p.ty.clone()
                }
            } else {
                p.ty.clone()
            };
            let nty = NativeTy::from_ast(&effective_ty, &self.cabi)?;
            if matches!(nty, NativeTy::Void) {
                return Err(format!(
                    "@nogc fn '{}': parameter '{}' requires a concrete type annotation",
                    f.name, p.name
                ));
            }
            let attr = if p.is_restrict && nty.is_ptr() {
                " noalias".to_string()
            } else {
                String::new()
            };
            sig_params.push((p.name.clone(), effective_ty, nty.clone(), attr));
            param_tys.push(nty);
        }

        let sig = self.ng_signature(f.abi.as_deref(), &ret_ty, &param_tys);
        let mut prologue = String::new();
        let mut ir_params: Vec<String> = Vec::with_capacity(sig_params.len() + 1);
        let sret_slot = if let Some(hidden) = &sig.sret {
            ir_params.push(format!("{} %sret.ptr", hidden.replacen("ptr ", "ptr noalias ", 1)));
            Some(("%sret.ptr".to_string(), ret_ty.clone()))
        } else if sig.ret_regs.is_some() {
            let _ = writeln!(prologue, "  %ret.slot = alloca {}", self.ng_reg_buffer(&ret_ty));
            Some(("%ret.slot".to_string(), ret_ty.clone()))
        } else {
            None
        };
        for (i, (pass, (_, _, _, attr))) in sig.params.iter().zip(&sig_params).enumerate() {
            ir_params.push(format!("{}{attr} %a{i}", pass.llty));
        }
        let sig_str = ir_params.join(", ");
        let ir_ret = sig.ret_llty.as_str();
        let cconv = Self::ll_cconv(f.abi.as_deref());

        let sec_attr = f
            .attr_arg("section")
            .map(|s| format!(" section \"{s}\""))
            .unwrap_or_default();
        let mut inline_attr = String::new();
        if f.has_attr("inline") {
            inline_attr.push_str(" alwaysinline");
        } else if f.has_attr("cold") {
            inline_attr.push_str(" cold noinline");
        }
        if let Some(a) = f.attr_arg("align") {
            if let Ok(n) = a.parse::<usize>() {
                if n.is_power_of_two() {
                    let _ = write!(inline_attr, " align {n}");
                }
            }
        }
        let fn_line = crate::llvmgen::first_src_line(&f.body);
        let dbg_sp = self.dbg.as_mut().map(|d| d.alloc_subprogram(sym, fn_line));
        let dbg_attr = match dbg_sp {
            Some(sp) => format!(" !dbg !{sp}"),
            None => String::new(),
        };
        let mut b = String::new();
        let _ = writeln!(
            b,
            "define {cconv}{}{ir_ret} @{sym}({sig_str}){sec_attr}{inline_attr}{dbg_attr} {{",
            crate::struct_abi::before_result(self.c_extension(&ret_ty)),
        );
        b.push_str("entry:\n");

        let mut ctx = NogcCtx {
            func_name: f.name.clone(),
            ret_ty: ret_ty.clone(),
            sret_slot,
            ret_regs: sig.ret_regs.clone(),
            fastmath: f.has_attr("fastmath"),
            locals: HashMap::new(),
            var_types: self
                .statics
                .iter()
                .map(|(k, (_, ast_ty, _))| (k.clone(), ast_ty.clone()))
                .collect(),
            loops: Vec::new(),
            allocated: HashSet::new(),
            dbg_sp,
            dbg_line: fn_line,
            dbg_vars: Vec::new(),
        };

        for (i, (pname, ast_ty, nty, _)) in sig_params.iter().enumerate() {
            let slot = format!("%p{i}.slot");
            let align = nty.align(&self.cabi);
            if sig.params[i].in_registers {
                let _ = writeln!(prologue, "  {slot} = alloca {}", self.ng_reg_buffer(nty));
                let _ = writeln!(prologue, "  store {} %a{i}, ptr {slot}, align 8", sig.params[i].llty);
            } else if nty.is_aggregate() {
                let sll = nty.slot_llty(&self.cabi);
                let sz = nty.elem_size(&self.cabi);
                let _ = writeln!(prologue, "  {slot} = alloca {sll}, align {align}");
                if sz > 0 {
                    self.need("llvm.memcpy.p0.p0.i64", "void @llvm.memcpy.p0.p0.i64(ptr, ptr, i64, i1)");
                    let _ = writeln!(
                        prologue,
                        "  call void @llvm.memcpy.p0.p0.i64(ptr align {align} {slot}, ptr align {align} %a{i}, i64 {sz}, i1 false)"
                    );
                }
            } else {
                let _ = writeln!(prologue, "  {slot} = alloca {}, align {align}", nty.llty());
                let _ = writeln!(
                    prologue,
                    "  store {} %a{i}, ptr {slot}, align {align}",
                    nty.llty()
                );
            }
            ctx.locals.insert(pname.clone(), (slot.clone(), nty.clone()));
            ctx.var_types.insert(pname.clone(), ast_ty.clone());
            ctx.allocated.insert(slot.clone());
            ctx.dbg_vars.push((pname.clone(), slot, fn_line));
        }

        let mut bodytext = String::new();
        let mut terminated = false;
        for st in &f.body {
            self.ng_stmt(st, &mut ctx, &mut bodytext, &mut terminated)?;
            if terminated {
                break;
            }
        }

        // Hoist allocas into entry block so domination holds across branches.
        let mut hoisted = String::new();
        let mut rest = String::new();
        for line in bodytext.lines() {
            if line.trim_start().contains(" = alloca ") {
                hoisted.push_str(line);
                hoisted.push('\n');
            } else {
                rest.push_str(line);
                rest.push('\n');
            }
        }
        b.push_str(&prologue);
        b.push_str(&hoisted);
        if let Some(sp) = ctx.dbg_sp {
            if !ctx.dbg_vars.is_empty() {
                self.need("llvm.dbg.declare", "void @llvm.dbg.declare(metadata, metadata, metadata)");
                for (vname, slot, vline) in &ctx.dbg_vars {
                    if let Some(dbg) = &mut self.dbg {
                        let var_id = dbg.local_var(vname, *vline, sp);
                        let loc_id = dbg.loc(*vline, sp);
                        let _ = writeln!(
                            b,
                            "  call void @llvm.dbg.declare(metadata ptr {slot}, metadata !{var_id}, metadata !DIExpression()), !dbg !{loc_id}"
                        );
                    }
                }
            }
            if let Some(dbg) = &mut self.dbg {
                rest = dbg.annotate_calls(&rest, fn_line, sp);
            }
        }
        b.push_str(&rest);
        if !terminated {
            if sig.sret.is_some() {
                b.push_str("  ret void\n");
            } else if let Some(ty) = &sig.ret_regs {
                let _ = writeln!(b, "  ret {ty} zeroinitializer");
            } else {
                match ret_ty {
                    NativeTy::Void => b.push_str("  ret void\n"),
                    NativeTy::F16 => b.push_str("  ret half 0.0\n"),
                    NativeTy::Bf16 => b.push_str("  ret bfloat 0.0\n"),
                    NativeTy::F32 => b.push_str("  ret float 0.0\n"),
                    NativeTy::F64 => b.push_str("  ret double 0.0\n"),
                    NativeTy::Ptr(_) | NativeTy::FnPtr => b.push_str("  ret ptr null\n"),
                    NativeTy::Slice(_) | NativeTy::Vec(_, _) => {
                        let _ = writeln!(b, "  ret {} zeroinitializer", ret_ty.llty());
                    }
                    _ => {
                        let _ = writeln!(b, "  ret {} 0", ret_ty.llty());
                    }
                }
            }
        }
        b.push_str("}\n\n");
        Ok(b)
    }

    /// The boxed entry of a `@nogc` function with structs in its signature. The
    /// native side follows the C ABI, so this is a Lumen function that makes a
    /// typed C call. Signatures with no Lumen value for a slice, vector or 128-bit
    /// integer raise instead.
    fn gen_nogc_wrapper_as_call(
        &mut self,
        boxed_sym: &str,
        native_sym: &str,
        f: &FnDef,
        struct_hint: Option<&str>,
    ) -> Result<String, String> {
        let mut native = Self::as_extern(native_sym, f);
        if let (Some(s), Some(p)) = (struct_hint, native.params.first_mut()) {
            if p.name == "self" && matches!(&p.ty, Type::Named(n) if n == "Self") {
                p.ty = Type::Ptr(Box::new(Type::Named(s.to_string())));
            }
        }
        let convertible = |ty: &Type| {
            matches!(ty, Type::Unknown | Type::Nil)
                || NativeTy::from_ast(ty, &self.cabi).is_ok_and(|t| {
                    !matches!(
                        t,
                        NativeTy::Slice(_)
                            | NativeTy::Vec(_, _)
                            | NativeTy::Array(_, _)
                            | NativeTy::I128
                            | NativeTy::U128
                    )
                })
        };
        let c_call = matches!(f.abi.as_deref(), None | Some("C"))
            && convertible(&native.ret)
            && native.params.iter().all(|p| convertible(&p.ty));
        let mut wrapper = f.clone();
        wrapper.attrs.clear();
        wrapper.abi = None;
        wrapper.ret = Type::Unknown;
        wrapper.params.iter_mut().for_each(|p| p.ty = Type::Unknown);
        wrapper.body = if c_call {
            self.externs.insert(native_sym.to_string(), native);
            self.declared.insert(native_sym.to_string());
            vec![Stmt::Return(Some(Expr::Call {
                callee: Box::new(Expr::Ident(native_sym.to_string())),
                args: f.params.iter().map(|p| Expr::Ident(p.name.clone())).collect(),
            }))]
        } else {
            vec![Stmt::Raise(Expr::Str(std::rc::Rc::new(format!(
                "@nogc function '{}' can only be called from @nogc code: a type or calling convention in its signature has no Lumen equivalent",
                crate::imports::source_name(&f.name)
            ))))]
        };
        self.gen_fn(boxed_sym, &wrapper, None, false)
    }

    pub(crate) fn gen_nogc_boxed_wrapper(
        &mut self,
        boxed_sym: &str,
        native_sym: &str,
        f: &FnDef,
        struct_hint: Option<&str>,
    ) -> Result<String, String> {
        let ret_ty = if matches!(f.ret, Type::Unknown | Type::Nil) {
            NativeTy::Void
        } else {
            NativeTy::from_ast(&f.ret, &self.cabi)?
        };
        let mut b = String::new();
        let params: Vec<String> = (0..f.params.len()).map(|i| format!("i64 %a{i}")).collect();
        let _ = writeln!(b, "define i64 @{boxed_sym}({}) {{", params.join(", "));
        b.push_str("entry:\n");
        let has_native_only = matches!(
            ret_ty,
            NativeTy::Slice(_) | NativeTy::Vec(_, _) | NativeTy::I128 | NativeTy::U128
        ) || ret_ty.is_aggregate()
            || f.abi.is_some()
            || f.params.iter().any(|p| {
                matches!(
                    NativeTy::from_ast(&p.ty, &self.cabi),
                    Ok(NativeTy::Slice(_) | NativeTy::Vec(_, _) | NativeTy::I128 | NativeTy::U128)
                ) || matches!(NativeTy::from_ast(&p.ty, &self.cabi), Ok(t) if t.is_aggregate())
            });
        if has_native_only {
            return self.gen_nogc_wrapper_as_call(boxed_sym, native_sym, f, struct_hint);
        }
        let mut call_args = Vec::new();
        let mut decl_tys = Vec::new();
        for (i, p) in f.params.iter().enumerate() {
            let effective_ty = if p.name == "self" && matches!(&p.ty, Type::Named(s) if s == "Self")
            {
                if let Some(sh) = struct_hint {
                    Type::Ptr(Box::new(Type::Named(sh.to_string())))
                } else {
                    p.ty.clone()
                }
            } else {
                p.ty.clone()
            };
            let nty = NativeTy::from_ast(&effective_ty, &self.cabi)?;
            decl_tys.push(nty.llty().to_string());
            let conv = match &nty {
                NativeTy::F16 => {
                    self.need("lumen_ffi_argf32", "i64 @lumen_ffi_argf32(i64)");
                    let r = format!("%u{i}");
                    let t = format!("%t{i}");
                    let fv = format!("%f{i}");
                    let hv = format!("%h{i}");
                    let _ = writeln!(b, "  {r} = call i64 @lumen_ffi_argf32(i64 %a{i})");
                    let _ = writeln!(b, "  {t} = trunc i64 {r} to i32");
                    let _ = writeln!(b, "  {fv} = bitcast i32 {t} to float");
                    let _ = writeln!(b, "  {hv} = fptrunc float {fv} to half");
                    hv
                }
                NativeTy::Bf16 => {
                    self.need("lumen_ffi_argf32", "i64 @lumen_ffi_argf32(i64)");
                    self.need("lumen_raw_f32_to_bf16", "i16 @lumen_raw_f32_to_bf16(float)");
                    let r = format!("%u{i}");
                    let t = format!("%t{i}");
                    let fv = format!("%f{i}");
                    let bu = format!("%bu{i}");
                    let hv = format!("%h{i}");
                    let _ = writeln!(b, "  {r} = call i64 @lumen_ffi_argf32(i64 %a{i})");
                    let _ = writeln!(b, "  {t} = trunc i64 {r} to i32");
                    let _ = writeln!(b, "  {fv} = bitcast i32 {t} to float");
                    let _ = writeln!(b, "  {bu} = call i16 @lumen_raw_f32_to_bf16(float {fv})");
                    let _ = writeln!(b, "  {hv} = bitcast i16 {bu} to bfloat");
                    hv
                }
                NativeTy::F32 => {
                    self.need("lumen_ffi_argf32", "i64 @lumen_ffi_argf32(i64)");
                    let r = format!("%u{i}");
                    let t = format!("%t{i}");
                    let fv = format!("%f{i}");
                    let _ = writeln!(b, "  {r} = call i64 @lumen_ffi_argf32(i64 %a{i})");
                    let _ = writeln!(b, "  {t} = trunc i64 {r} to i32");
                    let _ = writeln!(b, "  {fv} = bitcast i32 {t} to float");
                    fv
                }
                NativeTy::F64 => {
                    self.need("lumen_ffi_argdouble", "i64 @lumen_ffi_argdouble(i64)");
                    let r = format!("%u{i}");
                    let dv = format!("%d{i}");
                    let _ = writeln!(b, "  {r} = call i64 @lumen_ffi_argdouble(i64 %a{i})");
                    let _ = writeln!(b, "  {dv} = bitcast i64 {r} to double");
                    dv
                }
                NativeTy::Ptr(_) => {
                    self.need("lumen_ffi_argint", "i64 @lumen_ffi_argint(i64)");
                    let r = format!("%u{i}");
                    let pv = format!("%p{i}");
                    let _ = writeln!(b, "  {r} = call i64 @lumen_ffi_argint(i64 %a{i})");
                    let _ = writeln!(b, "  {pv} = inttoptr i64 {r} to ptr");
                    pv
                }
                // Managed callers pass a @nogc function's native entry as an
                // integer (see gen_call); anything else is rejected at run
                // time instead of being called as code.
                NativeTy::FnPtr => {
                    self.need("lumen_ffi_argfnptr", "i64 @lumen_ffi_argfnptr(i64)");
                    let r = format!("%u{i}");
                    let pv = format!("%p{i}");
                    let _ = writeln!(b, "  {r} = call i64 @lumen_ffi_argfnptr(i64 %a{i})");
                    let _ = writeln!(b, "  {pv} = inttoptr i64 {r} to ptr");
                    pv
                }
                NativeTy::Bool => {
                    self.need("lumen_truthy", "i32 @lumen_truthy(i64)");
                    let r = format!("%u{i}");
                    let bv = format!("%b{i}");
                    let _ = writeln!(b, "  {r} = call i32 @lumen_truthy(i64 %a{i})");
                    let _ = writeln!(b, "  {bv} = icmp ne i32 {r}, 0");
                    bv
                }
                _ => {
                    self.need("lumen_ffi_argint", "i64 @lumen_ffi_argint(i64)");
                    let r = format!("%u{i}");
                    let _ = writeln!(b, "  {r} = call i64 @lumen_ffi_argint(i64 %a{i})");
                    let w = nty.bit_width();
                    if w > 0 && w < 64 {
                        let tv = format!("%t{i}");
                        let _ = writeln!(b, "  {tv} = trunc i64 {r} to {}", nty.llty());
                        tv
                    } else {
                        r
                    }
                }
            };
            call_args.push(format!("{} {conv}", nty.llty()));
        }
        self.need(
            native_sym,
            &format!("{} @{native_sym}({})", ret_ty.llty(), decl_tys.join(", ")),
        );
        if matches!(ret_ty, NativeTy::Void) {
            let _ = writeln!(b, "  call void @{native_sym}({})", call_args.join(", "));
            self.need("lumen_nil", "i64 @lumen_nil()");
            b.push_str("  %nilv = call i64 @lumen_nil()\n  ret i64 %nilv\n");
        } else {
            let _ = writeln!(
                b,
                "  %rv = call {} @{native_sym}({})",
                ret_ty.llty(),
                call_args.join(", ")
            );
            match &ret_ty {
                NativeTy::F16 | NativeTy::Bf16 => {
                    self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                    let ht = ret_ty.llty();
                    let _ = writeln!(b, "  %ext = fpext {ht} %rv to double");
                    b.push_str("  %out = call i64 @lumen_from_double(double %ext)\n  ret i64 %out\n");
                }
                NativeTy::F32 => {
                    self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                    b.push_str("  %ext = fpext float %rv to double\n");
                    b.push_str("  %out = call i64 @lumen_from_double(double %ext)\n  ret i64 %out\n");
                }
                NativeTy::F64 => {
                    self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                    b.push_str("  %out = call i64 @lumen_from_double(double %rv)\n  ret i64 %out\n");
                }
                NativeTy::Bool => {
                    self.need("lumen_bool", "i64 @lumen_bool(i32)");
                    b.push_str("  %bi = zext i1 %rv to i32\n  %out = call i64 @lumen_bool(i32 %bi)\n  ret i64 %out\n");
                }
                NativeTy::Ptr(_) | NativeTy::FnPtr => {
                    self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                    b.push_str("  %pi = ptrtoint ptr %rv to i64\n  %out = call i64 @lumen_from_int(i64 %pi)\n  ret i64 %out\n");
                }
                _ => {
                    self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                    let w = ret_ty.bit_width();
                    if w > 0 && w < 64 {
                        let op = if ret_ty.is_unsigned() { "zext" } else { "sext" };
                        let _ = writeln!(b, "  %xi = {op} {} %rv to i64", ret_ty.llty());
                        b.push_str("  %out = call i64 @lumen_from_int(i64 %xi)\n  ret i64 %out\n");
                    } else {
                        b.push_str("  %out = call i64 @lumen_from_int(i64 %rv)\n  ret i64 %out\n");
                    }
                }
            }
        }
        b.push_str("}\n\n");
        Ok(b)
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
        ctx.dbg_vars.push((name.to_string(), s.clone(), ctx.dbg_line));
        s
    }

    fn sanitize_id(s: &str) -> String {
        s.chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
            .collect()
    }

    fn ng_stmt(
        &mut self,
        s: &Stmt,
        ctx: &mut NogcCtx,
        out: &mut String,
        term: &mut bool,
    ) -> Result<(), String> {
        match s {
            Stmt::SrcLine(n) => {
                ctx.dbg_line = (*n).max(1) as usize;
                if self.dbg.is_some() {
                    let _ = writeln!(out, "  ; dbg_line: {}", ctx.dbg_line);
                }
                Ok(())
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                for bs in body {
                    self.ng_stmt(bs, ctx, out, term)?;
                    if *term {
                        break;
                    }
                }
                Ok(())
            }
            Stmt::Let {
                name, ty, value, ..
            } => {
                let target_ty = if matches!(ty, Type::Unknown) {
                    self.ng_infer_ty(value, ctx)?
                } else {
                    NativeTy::from_ast(ty, &self.cabi)?
                };
                if matches!(target_ty, NativeTy::Void) {
                    return Err(format!(
                        "@nogc fn '{}': local '{name}' type could not be inferred; add `: T`",
                        ctx.func_name
                    ));
                }
                let slot = self.ng_slot(name, &target_ty, ctx, out);
                let ast_ty = if matches!(ty, Type::Unknown) {
                    target_ty.to_ast()
                } else {
                    ty.clone()
                };
                ctx.var_types.insert(name.clone(), ast_ty);
                self.ng_init_slot(&slot, &target_ty, value, ctx, out)
            }
            Stmt::DerefAssign { ptr, value } => {
                let deref = Expr::Deref(Box::new(ptr.clone()));
                let acc = crate::cabi::resolve_access(&deref, &self.cabi, &ctx.var_types)?
                    .ok_or_else(|| "@nogc: dereference assignment requires typed *T".to_string())?;
                self.ng_caccess_store(&acc, value, ctx, out)
            }
            Stmt::Assign { target, value } => match target {
                Expr::Ident(n) => {
                    if let Some((slot, nty)) = ctx.locals.get(n).cloned() {
                        self.ng_init_slot(&slot, &nty, value, ctx, out)
                    } else if let Some((sym, _, nty)) = self.statics.get(n).cloned() {
                        let ptr_reg = format!("@{sym}");
                        self.ng_init_slot(&ptr_reg, &nty, value, ctx, out)
                    } else {
                        Err(format!("@nogc: assignment to undeclared variable '{n}'"))
                    }
                }
                Expr::Field { .. } | Expr::Index { .. } => {
                    if let Expr::Index { obj, index } = target {
                        if let Ok(NativeTy::Slice(elem)) = self.ng_infer_ty(obj, ctx) {
                            let (sv, _) = self.ng_expr(obj, Some(&NativeTy::Slice(elem.clone())), ctx, out)?;
                            let sp = self.vreg();
                            let _ = writeln!(out, "  {sp} = extractvalue {{ ptr, i64 }} {sv}, 0");
                            let (iv, it) = self.ng_expr(index, Some(&NativeTy::I64), ctx, out)?;
                            let idx = self.ng_coerce(&iv, &it, &NativeTy::I64, out)?;
                            let ep = self.vreg();
                            let _ = writeln!(out, "  {ep} = getelementptr {}, ptr {sp}, i64 {idx}", elem.llty());
                            let (vv, vt) = self.ng_expr(value, Some(&elem), ctx, out)?;
                            let cv = self.ng_coerce(&vv, &vt, &elem, out)?;
                            let align = elem.align(&self.cabi);
                            if matches!(*elem, NativeTy::Bool) {
                                let b = self.vreg();
                                let _ = writeln!(out, "  {b} = zext i1 {cv} to i8");
                                let _ = writeln!(out, "  store i8 {b}, ptr {ep}, align 1");
                            } else {
                                let _ = writeln!(out, "  store {} {cv}, ptr {ep}, align {align}", elem.llty());
                            }
                            return Ok(());
                        }
                    }
                    let acc = crate::cabi::resolve_access(target, &self.cabi, &ctx.var_types)?
                        .ok_or_else(|| "@nogc: field/index target requires typed C struct/pointer".to_string())?;
                    self.ng_caccess_store(&acc, value, ctx, out)
                }
                _ => Err("@nogc: invalid assignment target".into()),
            },
            Stmt::ExprStmt(e) => {
                let _ = self.ng_expr(e, None, ctx, out)?;
                Ok(())
            }
            Stmt::Return(None) => {
                if !matches!(ctx.ret_ty, NativeTy::Void) {
                    return Err(format!(
                        "@nogc fn '{}': bare return in non-void function",
                        ctx.func_name
                    ));
                }
                out.push_str("  ret void\n");
                *term = true;
                Ok(())
            }
            Stmt::Return(Some(e)) => {
                if let Some((sret_ptr, sret_ty)) = ctx.sret_slot.clone() {
                    self.ng_init_slot(&sret_ptr, &sret_ty, e, ctx, out)?;
                    if let Some(ty) = &ctx.ret_regs {
                        let r = self.vreg();
                        let _ = writeln!(out, "  {r} = load {ty}, ptr {sret_ptr}, align 8");
                        let _ = writeln!(out, "  ret {ty} {r}");
                    } else {
                        out.push_str("  ret void\n");
                    }
                } else if matches!(ctx.ret_ty, NativeTy::Void) {
                    let _ = self.ng_expr(e, None, ctx, out)?;
                    out.push_str("  ret void\n");
                } else {
                    let hint = ctx.ret_ty.clone();
                    let (v, vty) = self.ng_expr(e, Some(&hint), ctx, out)?;
                    let cv = self.ng_coerce(&v, &vty, &hint, out)?;
                    let _ = writeln!(out, "  ret {} {cv}", hint.llty());
                }
                *term = true;
                Ok(())
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                let mut arms: Vec<(&Expr, &[Stmt])> = vec![(cond, then.as_slice())];
                for (c, b) in elifs {
                    arms.push((c, b.as_slice()));
                }
                if self.ng_try_switch_if(&arms, els.as_deref(), ctx, out, term)? {
                    return Ok(());
                }
                let end = self.label("ng.if.end");
                let mut all_term = els.is_some();
                for (i, (c, b)) in arms.iter().enumerate() {
                    let (cv, cty) = self.ng_expr(c, Some(&NativeTy::Bool), ctx, out)?;
                    let c1 = self.ng_to_i1(&cv, &cty, out)?;
                    let then_l = self.label("ng.then");
                    let next_l = if i + 1 == arms.len() && els.is_none() {
                        end.clone()
                    } else {
                        self.label("ng.next")
                    };
                    let _ = writeln!(out, "  br i1 {c1}, label %{then_l}, label %{next_l}");
                    let _ = writeln!(out, "{then_l}:");
                    let mut t = false;
                    for st in *b {
                        self.ng_stmt(st, ctx, out, &mut t)?;
                        if t {
                            break;
                        }
                    }
                    if !t {
                        all_term = false;
                        let _ = writeln!(out, "  br label %{end}");
                    }
                    if next_l != end {
                        let _ = writeln!(out, "{next_l}:");
                    }
                }
                if let Some(eb) = els {
                    let mut t = false;
                    for st in eb {
                        self.ng_stmt(st, ctx, out, &mut t)?;
                        if t {
                            break;
                        }
                    }
                    if !t {
                        all_term = false;
                        let _ = writeln!(out, "  br label %{end}");
                    }
                }
                if all_term {
                    *term = true;
                } else {
                    let _ = writeln!(out, "{end}:");
                }
                Ok(())
            }
            Stmt::While { cond, body } => {
                let head = self.label("ng.wh.head");
                let bl = self.label("ng.wh.body");
                let end = self.label("ng.wh.end");
                let _ = writeln!(out, "  br label %{head}");
                let _ = writeln!(out, "{head}:");
                let (cv, cty) = self.ng_expr(cond, Some(&NativeTy::Bool), ctx, out)?;
                let c1 = self.ng_to_i1(&cv, &cty, out)?;
                let _ = writeln!(out, "  br i1 {c1}, label %{bl}, label %{end}");
                let _ = writeln!(out, "{bl}:");
                ctx.loops.push((head.clone(), end.clone()));
                let mut t = false;
                for st in body {
                    self.ng_stmt(st, ctx, out, &mut t)?;
                    if t {
                        break;
                    }
                }
                ctx.loops.pop();
                if !t {
                    let _ = writeln!(out, "  br label %{head}");
                }
                let _ = writeln!(out, "{end}:");
                Ok(())
            }
            Stmt::For { var, iter, body } => {
                if let Expr::Range { lo, hi } = iter {
                    let (lov, loty) = self.ng_expr(lo, Some(&NativeTy::I64), ctx, out)?;
                    let loi = self.ng_coerce(&lov, &loty, &NativeTy::I64, out)?;
                    let (hiv, hity) = self.ng_expr(hi, Some(&NativeTy::I64), ctx, out)?;
                    let hii = self.ng_coerce(&hiv, &hity, &NativeTy::I64, out)?;

                    let vslot = self.ng_slot(var, &NativeTy::I64, ctx, out);
                    ctx.var_types.insert(var.clone(), Type::Named("i64".into()));
                    let _ = writeln!(out, "  store i64 {loi}, ptr {vslot}, align 8");

                    let head = self.label("ng.for.head");
                    let bl = self.label("ng.for.body");
                    let cont = self.label("ng.for.cont");
                    let end = self.label("ng.for.end");
                    let _ = writeln!(out, "  br label %{head}");
                    let _ = writeln!(out, "{head}:");
                    let cur = self.vreg();
                    let _ = writeln!(out, "  {cur} = load i64, ptr {vslot}, align 8");
                    let cmp = self.vreg();
                    let _ = writeln!(out, "  {cmp} = icmp slt i64 {cur}, {hii}");
                    let _ = writeln!(out, "  br i1 {cmp}, label %{bl}, label %{end}");
                    let _ = writeln!(out, "{bl}:");
                    ctx.loops.push((cont.clone(), end.clone()));
                    let mut t = false;
                    for st in body {
                        self.ng_stmt(st, ctx, out, &mut t)?;
                        if t {
                            break;
                        }
                    }
                    ctx.loops.pop();
                    if !t {
                        let _ = writeln!(out, "  br label %{cont}");
                    }
                    let _ = writeln!(out, "{cont}:");
                    let cur2 = self.vreg();
                    let _ = writeln!(out, "  {cur2} = load i64, ptr {vslot}, align 8");
                    let nxt = self.vreg();
                    let _ = writeln!(out, "  {nxt} = add i64 {cur2}, 1");
                    let _ = writeln!(out, "  store i64 {nxt}, ptr {vslot}, align 8");
                    let _ = writeln!(out, "  br label %{head}");
                    let _ = writeln!(out, "{end}:");
                    return Ok(());
                }
                let (it_val, it_ty) = self.ng_expr(iter, None, ctx, out)?;
                let (base_ptr, len_i64, elem_ty) = match it_ty {
                    NativeTy::Array(elem, n) => (it_val, n.to_string(), *elem),
                    NativeTy::Slice(elem) => {
                        let p = self.vreg();
                        let l = self.vreg();
                        let _ = writeln!(out, "  {p} = extractvalue {{ ptr, i64 }} {it_val}, 0");
                        let _ = writeln!(out, "  {l} = extractvalue {{ ptr, i64 }} {it_val}, 1");
                        (p, l, *elem)
                    }
                    _ => {
                        return Err(
                            "@nogc: `for` loop requires a `lo..hi` range, `[T; N]` array, or `[]T` slice".into()
                        );
                    }
                };
                let idx_slot = self.vreg();
                let _ = writeln!(out, "  {idx_slot} = alloca i64, align 8");
                let _ = writeln!(out, "  store i64 0, ptr {idx_slot}, align 8");
                let vslot = self.ng_slot(var, &elem_ty, ctx, out);
                ctx.var_types.insert(var.clone(), elem_ty.to_ast());

                let head = self.label("ng.for.head");
                let bl = self.label("ng.for.body");
                let cont = self.label("ng.for.cont");
                let end = self.label("ng.for.end");
                let _ = writeln!(out, "  br label %{head}");
                let _ = writeln!(out, "{head}:");
                let idx = self.vreg();
                let _ = writeln!(out, "  {idx} = load i64, ptr {idx_slot}, align 8");
                let cmp = self.vreg();
                let _ = writeln!(out, "  {cmp} = icmp slt i64 {idx}, {len_i64}");
                let _ = writeln!(out, "  br i1 {cmp}, label %{bl}, label %{end}");
                let _ = writeln!(out, "{bl}:");
                if elem_ty.is_aggregate() {
                    let esz = elem_ty.elem_size(&self.cabi);
                    let eal = elem_ty.align(&self.cabi);
                    let boff = self.vreg();
                    let ep = self.vreg();
                    let _ = writeln!(out, "  {boff} = mul i64 {idx}, {esz}");
                    let _ = writeln!(out, "  {ep} = getelementptr i8, ptr {base_ptr}, i64 {boff}");
                    if esz > 0 {
                        self.need("llvm.memcpy.p0.p0.i64", "void @llvm.memcpy.p0.p0.i64(ptr, ptr, i64, i1)");
                        let _ = writeln!(
                            out,
                            "  call void @llvm.memcpy.p0.p0.i64(ptr align {eal} {vslot}, ptr align {eal} {ep}, i64 {esz}, i1 false)"
                        );
                    }
                } else {
                    let eal = elem_ty.align(&self.cabi);
                    let ep = self.vreg();
                    let ev = self.vreg();
                    let _ = writeln!(
                        out,
                        "  {ep} = getelementptr {}, ptr {base_ptr}, i64 {idx}",
                        elem_ty.llty()
                    );
                    if matches!(elem_ty, NativeTy::Bool) {
                        let b = self.vreg();
                        let _ = writeln!(out, "  {b} = load i8, ptr {ep}, align 1");
                        let _ = writeln!(out, "  {ev} = icmp ne i8 {b}, 0");
                    } else {
                        let _ = writeln!(out, "  {ev} = load {}, ptr {ep}, align {eal}", elem_ty.llty());
                    }
                    let _ = writeln!(out, "  store {} {ev}, ptr {vslot}, align {eal}", elem_ty.llty());
                }
                ctx.loops.push((cont.clone(), end.clone()));
                let mut t = false;
                for st in body {
                    self.ng_stmt(st, ctx, out, &mut t)?;
                    if t {
                        break;
                    }
                }
                ctx.loops.pop();
                if !t {
                    let _ = writeln!(out, "  br label %{cont}");
                }
                let _ = writeln!(out, "{cont}:");
                let idx2 = self.vreg();
                let nxt = self.vreg();
                let _ = writeln!(out, "  {idx2} = load i64, ptr {idx_slot}, align 8");
                let _ = writeln!(out, "  {nxt} = add i64 {idx2}, 1");
                let _ = writeln!(out, "  store i64 {nxt}, ptr {idx_slot}, align 8");
                let _ = writeln!(out, "  br label %{head}");
                let _ = writeln!(out, "{end}:");
                Ok(())
            }
            Stmt::Break => {
                let (_, brk) = ctx
                    .loops
                    .last()
                    .ok_or_else(|| "@nogc: `break` outside loop".to_string())?
                    .clone();
                let _ = writeln!(out, "  br label %{brk}");
                *term = true;
                Ok(())
            }
            Stmt::Continue => {
                let (cnt, _) = ctx
                    .loops
                    .last()
                    .ok_or_else(|| "@nogc: `continue` outside loop".to_string())?
                    .clone();
                let _ = writeln!(out, "  br label %{cnt}");
                *term = true;
                Ok(())
            }
            Stmt::Try { .. } | Stmt::Raise(_) | Stmt::Yield(_) => {
                Err("@nogc: exceptions/generators are forbidden in @nogc code".into())
            }
        }
    }

    fn ng_init_slot(
        &mut self,
        slot: &str,
        nty: &NativeTy,
        value: &Expr,
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(), String> {
        match (nty, value) {
            (NativeTy::Struct(sname), Expr::Zeroed) => {
                let sz = self.cabi.get(sname).map(|s| s.size).unwrap_or(0);
                if sz > 0 {
                    self.need("llvm.memset.p0.i64", "void @llvm.memset.p0.i64(ptr, i8, i64, i1)");
                    let _ = writeln!(out, "  call void @llvm.memset.p0.i64(ptr {slot}, i8 0, i64 {sz}, i1 false)");
                }
                Ok(())
            }
            (NativeTy::Array(_, _), Expr::Zeroed) => {
                let ct = self.cabi.resolve_type(&nty.to_ast())?;
                let sz = ct.size(&self.cabi);
                if sz > 0 {
                    self.need("llvm.memset.p0.i64", "void @llvm.memset.p0.i64(ptr, i8, i64, i1)");
                    let _ = writeln!(out, "  call void @llvm.memset.p0.i64(ptr {slot}, i8 0, i64 {sz}, i1 false)");
                }
                Ok(())
            }
            (NativeTy::Array(elem, n), Expr::List(items)) => {
                if items.len() != *n {
                    return Err(format!(
                        "@nogc: array literal length mismatch: expected {n}, got {}",
                        items.len()
                    ));
                }
                for (i, item) in items.iter().enumerate() {
                    let eptr = if i == 0 {
                        slot.to_string()
                    } else {
                        let p = self.vreg();
                        let _ = writeln!(out, "  {p} = getelementptr {}, ptr {slot}, i64 {i}", elem.llty());
                        p
                    };
                    if elem.is_aggregate() {
                        self.ng_init_slot(&eptr, elem, item, ctx, out)?;
                    } else {
                        let (rv, rty) = self.ng_expr(item, Some(elem), ctx, out)?;
                        let cv = self.ng_coerce(&rv, &rty, elem, out)?;
                        let align = elem.align(&self.cabi);
                        let _ = writeln!(out, "  store {} {cv}, ptr {eptr}, align {align}", elem.llty());
                    }
                }
                Ok(())
            }
            (NativeTy::Struct(sname), Expr::NamedCall { callee, args })
                if matches!(&**callee, Expr::Ident(n) if n == sname) =>
            {
                let cst = self
                    .cabi
                    .get(sname)
                    .ok_or_else(|| format!("unknown repr(C) struct '{sname}'"))?
                    .clone();
                self.need("llvm.memset.p0.i64", "void @llvm.memset.p0.i64(ptr, i8, i64, i1)");
                let _ = writeln!(
                    out,
                    "  call void @llvm.memset.p0.i64(ptr {slot}, i8 0, i64 {}, i1 false)",
                    cst.size
                );
                for (fname, fval) in args {
                    let cf = cst
                        .field(fname)
                        .ok_or_else(|| format!("repr(C) struct '{sname}' has no field '{fname}'"))?;
                    let fnty = NativeTy::from_ctype(&cf.ty);
                    let fptr = if cf.offset == 0 {
                        slot.to_string()
                    } else {
                        let p = self.vreg();
                        let _ = writeln!(out, "  {p} = getelementptr i8, ptr {slot}, i64 {}", cf.offset);
                        p
                    };
                    if fnty.is_aggregate() {
                        self.ng_init_slot(&fptr, &fnty, fval, ctx, out)?;
                    } else {
                        let (rv, rty) = self.ng_expr(fval, Some(&fnty), ctx, out)?;
                        let cv = self.ng_coerce(&rv, &rty, &fnty, out)?;
                        let align = if cst.packed { 1 } else { fnty.align(&self.cabi) };
                        let _ = writeln!(
                            out,
                            "  store {} {cv}, ptr {fptr}, align {align}",
                            fnty.llty()
                        );
                    }
                }
                Ok(())
            }
            (NativeTy::Struct(sname), Expr::Call { callee, args })
                if matches!(&**callee, Expr::Ident(n) if n == sname) =>
            {
                let cst = self
                    .cabi
                    .get(sname)
                    .ok_or_else(|| format!("unknown repr(C) struct '{sname}'"))?
                    .clone();
                if cst.is_union {
                    if args.len() > 1 {
                        return Err(format!(
                            "repr(C) union '{sname}' positional init takes at most 1 value"
                        ));
                    }
                    self.need("llvm.memset.p0.i64", "void @llvm.memset.p0.i64(ptr, i8, i64, i1)");
                    let _ = writeln!(
                        out,
                        "  call void @llvm.memset.p0.i64(ptr {slot}, i8 0, i64 {}, i1 false)",
                        cst.size
                    );
                    if let (Some(cf), Some(fval)) = (cst.fields.first(), args.first()) {
                        let fnty = NativeTy::from_ctype(&cf.ty);
                        let (rv, rty) = self.ng_expr(fval, Some(&fnty), ctx, out)?;
                        let cv = self.ng_coerce(&rv, &rty, &fnty, out)?;
                        let align = if cst.packed { 1 } else { fnty.align(&self.cabi) };
                        let _ = writeln!(out, "  store {} {cv}, ptr {slot}, align {align}", fnty.llty());
                    }
                    return Ok(());
                }
                if args.len() != cst.fields.len() {
                    return Err(format!(
                        "repr(C) struct '{sname}' expects {} field(s), got {}",
                        cst.fields.len(),
                        args.len()
                    ));
                }
                for (cf, fval) in cst.fields.iter().zip(args.iter()) {
                    let fnty = NativeTy::from_ctype(&cf.ty);
                    let fptr = if cf.offset == 0 {
                        slot.to_string()
                    } else {
                        let p = self.vreg();
                        let _ = writeln!(out, "  {p} = getelementptr i8, ptr {slot}, i64 {}", cf.offset);
                        p
                    };
                    if fnty.is_aggregate() {
                        self.ng_init_slot(&fptr, &fnty, fval, ctx, out)?;
                    } else {
                        let (rv, rty) = self.ng_expr(fval, Some(&fnty), ctx, out)?;
                        let cv = self.ng_coerce(&rv, &rty, &fnty, out)?;
                        let align = if cst.packed { 1 } else { fnty.align(&self.cabi) };
                        let _ = writeln!(
                            out,
                            "  store {} {cv}, ptr {fptr}, align {align}",
                            fnty.llty()
                        );
                    }
                }
                Ok(())
            }
            (NativeTy::Struct(sname), _) => {
                let sz = self.cabi.get(sname).map(|s| s.size).unwrap_or(0);
                let (srcp, _) = self.ng_expr(value, Some(&NativeTy::Ptr(None)), ctx, out)?;
                if sz > 0 && slot != srcp {
                    self.need("llvm.memcpy.p0.p0.i64", "void @llvm.memcpy.p0.p0.i64(ptr, ptr, i64, i1)");
                    let _ = writeln!(
                        out,
                        "  call void @llvm.memcpy.p0.p0.i64(ptr {slot}, ptr {srcp}, i64 {sz}, i1 false)"
                    );
                }
                Ok(())
            }
            (NativeTy::Array(_, _), _) => {
                let sz = nty.elem_size(&self.cabi);
                let (srcp, _) = self.ng_expr(value, Some(nty), ctx, out)?;
                if sz > 0 && slot != srcp {
                    self.need("llvm.memcpy.p0.p0.i64", "void @llvm.memcpy.p0.p0.i64(ptr, ptr, i64, i1)");
                    let _ = writeln!(
                        out,
                        "  call void @llvm.memcpy.p0.p0.i64(ptr {slot}, ptr {srcp}, i64 {sz}, i1 false)"
                    );
                }
                Ok(())
            }
            _ => {
                let (rv, rty) = self.ng_expr(value, Some(nty), ctx, out)?;
                let cv = self.ng_coerce(&rv, &rty, nty, out)?;
                let align = nty.align(&self.cabi);
                let _ = writeln!(out, "  store {} {cv}, ptr {slot}, align {align}", nty.llty());
                Ok(())
            }
        }
    }

    fn ng_infer_ty(&self, e: &Expr, ctx: &NogcCtx) -> Result<NativeTy, String> {
        match e {
            Expr::Int(_) | Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => {
                Ok(NativeTy::I64)
            }
            Expr::Float(_) => Ok(NativeTy::F64),
            Expr::Bool(_) => Ok(NativeTy::Bool),
            Expr::ByteStr(_) => Ok(NativeTy::Ptr(Some(Box::new(NativeTy::U8)))),
            Expr::Utf16Str(_) => Ok(NativeTy::Ptr(Some(Box::new(NativeTy::U16)))),
            Expr::Nil => Ok(NativeTy::Ptr(None)),
            Expr::Cast { ty, .. } => NativeTy::from_ast(ty, &self.cabi),
            Expr::Ident(n) => {
                if let Some((_, ty)) = ctx.locals.get(n) {
                    Ok(ty.clone())
                } else if let Some((_, _, ty)) = self.statics.get(n) {
                    Ok(ty.clone())
                } else if let Some(f) = self.fns.get(n) {
                    let _ = f;
                    Ok(NativeTy::FnPtr)
                } else {
                    Err(format!("@nogc: unknown identifier '{n}'"))
                }
            }
            Expr::AddrOf(inner) => {
                if let Expr::Ident(n) = &**inner {
                    if self.fns.contains_key(n) || self.externs.contains_key(n) {
                        return Ok(NativeTy::FnPtr);
                    }
                    if let Some((_, ty)) = ctx.locals.get(n) {
                        return Ok(NativeTy::Ptr(Some(Box::new(ty.clone()))));
                    }
                    if let Some((_, _, ty)) = self.statics.get(n) {
                        return Ok(NativeTy::Ptr(Some(Box::new(ty.clone()))));
                    }
                }
                if let Ok(Some(acc)) = crate::cabi::resolve_addr(inner, &self.cabi, &ctx.var_types) {
                    return Ok(NativeTy::Ptr(Some(Box::new(NativeTy::from_ctype(&acc.ty)))));
                }
                Ok(NativeTy::Ptr(None))
            }
            Expr::Deref(_) | Expr::Field { .. } | Expr::Index { .. } => {
                if let Expr::Field { obj, name } = e {
                    if let Ok(NativeTy::Slice(elem)) = self.ng_infer_ty(obj, ctx) {
                        if name == "len" {
                            return Ok(NativeTy::I64);
                        }
                        if name == "ptr" {
                            return Ok(NativeTy::Ptr(Some(elem)));
                        }
                    }
                }
                if let Expr::Index { obj, .. } = e {
                    if let Ok(NativeTy::Slice(elem)) = self.ng_infer_ty(obj, ctx) {
                        return Ok(*elem);
                    }
                }
                if let Ok(Some(acc)) = crate::cabi::resolve_access(e, &self.cabi, &ctx.var_types) {
                    Ok(NativeTy::from_ctype(&acc.ty))
                } else {
                    Ok(NativeTy::I64)
                }
            }
            Expr::Unary { op: UnOp::Not, .. } => Ok(NativeTy::Bool),
            Expr::Unary { expr, .. } => self.ng_infer_ty(expr, ctx),
            Expr::Binary { op, lhs, rhs } => {
                if matches!(
                    op,
                    BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge | BinOp::And | BinOp::Or
                ) {
                    return Ok(NativeTy::Bool);
                }
                let lt = self.ng_infer_ty(lhs, ctx)?;
                let rt = self.ng_infer_ty(rhs, ctx)?;
                Ok(Self::ng_promote_ty(&lt, &rt))
            }
            Expr::Call { callee, args } => {
                if let Expr::Ident(n) = &**callee {
                    if n == "slice" && args.len() == 2 {
                        let pt = self.ng_infer_ty(&args[0], ctx)?;
                        let elem = match pt {
                            NativeTy::Ptr(Some(inner)) => *inner,
                            _ => NativeTy::U8,
                        };
                        return Ok(NativeTy::Slice(Box::new(elem)));
                    }
                    if n == "len" && args.len() == 1 {
                        return Ok(NativeTy::I64);
                    }
                    if self.cabi.get(n).is_some() {
                        return Ok(NativeTy::Struct(n.clone()));
                    }
                    if let Some(f) = self.fns.get(n) {
                        return NativeTy::from_ast(&f.ret, &self.cabi);
                    }
                    if let Some(ef) = self.externs.get(n) {
                        return NativeTy::from_ast(&ef.ret, &self.cabi);
                    }
                    if n == "int" {
                        return Ok(NativeTy::I64);
                    }
                    if n == "float" {
                        return Ok(NativeTy::F64);
                    }
                    if n == "likely" || n == "unlikely" {
                        return Ok(NativeTy::Bool);
                    }
                }
                if let Some((_, _, ret)) = Self::ng_resolve_fnptr(callee, &ctx.var_types) {
                    if matches!(&*ret, Type::Unknown | Type::Nil) {
                        return Ok(NativeTy::Void);
                    }
                    return NativeTy::from_ast(&ret, &self.cabi);
                }
                Ok(NativeTy::I64)
            }
            Expr::NamedCall { callee, .. } => {
                if let Expr::Ident(n) = &**callee {
                    if self.cabi.get(n).is_some() {
                        return Ok(NativeTy::Struct(n.clone()));
                    }
                    if let Some(f) = self.fns.get(n) {
                        return NativeTy::from_ast(&f.ret, &self.cabi);
                    }
                    if let Some(ef) = self.externs.get(n) {
                        return NativeTy::from_ast(&ef.ret, &self.cabi);
                    }
                }
                Ok(NativeTy::I64)
            }
            Expr::Method { obj, name, .. } => {
                if let Expr::Ident(m) = &**obj {
                    if m == "mem" {
                        return Ok(match name.as_str() {
                            "alloc" | "realloc" | "alloc_aligned" | "virtual_alloc" | "null" | "read_ptr" | "ptr_add" => NativeTy::Ptr(None),
                            "protect" => NativeTy::Bool,
                            "read_f32" => NativeTy::F32,
                            "read_f64" => NativeTy::F64,
                            "read_i8" => NativeTy::I8,
                            "read_u8" | "vread_u8" => NativeTy::U8,
                            "read_i16" => NativeTy::I16,
                            "read_u16" | "vread_u16" => NativeTy::U16,
                            "read_i32" | "vread_i32" => NativeTy::I32,
                            "read_u32" | "vread_u32" => NativeTy::U32,
                            "read_u64" | "vread_u64" => NativeTy::U64,
                            "mmap_ro" | "mmap_rw" => NativeTy::Ptr(None),
                            "munmap" | "free" | "free_aligned" | "virtual_free" | "copy" | "set"
                            | "zero" | "fence" => NativeTy::Void,
                            _ if name.starts_with("write_") || name.starts_with("vwrite_") => NativeTy::Void,
                            _ => NativeTy::I64,
                        });
                    }
                    if m == "arena" {
                        return Ok(match name.as_str() {
                            "new" | "alloc" => NativeTy::Ptr(None),
                            "reset" | "free" => NativeTy::Void,
                            _ => NativeTy::I64,
                        });
                    }
                    if m == "bits" {
                        return Ok(match name.as_str() {
                            "u64_to_f64" | "f64_from_parts" => NativeTy::F64,
                            "u32_to_f32" | "f16_to_f32" | "bf16_to_f32" => NativeTy::F32,
                            "f64_to_u64" => NativeTy::U64,
                            "f32_to_u32" | "f64_hi32" | "f64_lo32" | "popcount" | "clz32"
                            | "ctz32" | "rotl32" | "rotr32" | "bswap32" => NativeTy::U32,
                            "f32_to_f16" | "f32_to_bf16" => NativeTy::U16,
                            "get" => NativeTy::Bool,
                            _ => NativeTy::I64,
                        });
                    }
                    if m == "atomic" {
                        if name.starts_with("cas_") {
                            return Ok(NativeTy::Bool);
                        }
                        if name.starts_with("store_") || name.starts_with("fence") {
                            return Ok(NativeTy::Void);
                        }
                        return Ok(Self::ng_atomic_width_from_name(name));
                    }
                    if m == "thread" {
                        return Ok(match name.as_str() {
                            "yield" | "sleep_ms" => NativeTy::Void,
                            _ => NativeTy::I64,
                        });
                    }
                    if m == "parallel" {
                        return Ok(match name.as_str() {
                            "for_range" => NativeTy::Void,
                            _ => NativeTy::I64,
                        });
                    }
                    if m == "sync" {
                        return Ok(match name.as_str() {
                            "mutex_new" | "spinlock_new" | "barrier_new" => NativeTy::Ptr(None),
                            "channel_send" => NativeTy::Bool,
                            "mutex_lock" | "mutex_unlock" | "mutex_free" | "spinlock_lock"
                            | "spinlock_unlock" | "spinlock_free" | "barrier_wait"
                            | "barrier_free" | "channel_close" | "channel_free" => NativeTy::Void,
                            _ => NativeTy::I64,
                        });
                    }
                    if m == "math" {
                        return Ok(match name.as_str() {
                            "isfinite" | "isnan" | "isinf" => NativeTy::Bool,
                            _ => NativeTy::F64,
                        });
                    }
                    if m == "simd" {
                        if let Some(vt) = Self::ng_simd_vec_ret(name) {
                            return Ok(vt);
                        }
                        return Ok(match name.as_str() {
                            "dot_f32" | "dot_f64" | "sum_f32" => NativeTy::F64,
                            _ => NativeTy::Void,
                        });
                    }
                    if m == "gpu" {
                        return Ok(match name.as_str() {
                            "available" | "init" | "set_device" | "copy_h2d" | "copy_d2h"
                            | "copy_h2d_async" | "copy_d2h_async" | "copy_d2d_async" | "memset"
                            | "launch" | "sync" | "stream_sync" | "event_record" | "event_sync"
                            | "graph_begin" | "graph_launch" => NativeTy::Bool,
                            "device_count" | "alloc" | "alloc_managed" | "buf_ptr"
                            | "stream_create" | "load_ptx" | "event_create" | "graph_end" => {
                                NativeTy::I64
                            }
                            "event_elapsed_ms" => NativeTy::F64,
                            "device_name" | "alloc_pinned" | "last_error" => NativeTy::Ptr(None),
                            _ => NativeTy::Void,
                        });
                    }
                }
                if let Some(sname) = self.ng_recv_struct(obj, ctx) {
                    if let Some(m) = self.methods.get(&(sname, name.clone())) {
                        return NativeTy::from_ast(&m.ret, &self.cabi);
                    }
                }
                Ok(NativeTy::I64)
            }
            Expr::IfElse { then, .. } => self.ng_infer_ty(then, ctx),
            _ => Ok(NativeTy::I64),
        }
    }

    fn ng_recv_struct(&self, obj: &Expr, ctx: &NogcCtx) -> Option<String> {
        if let Expr::Ident(n) = obj {
            if let Some(t) = ctx.var_types.get(n) {
                match t {
                    Type::Named(s) if self.cabi.get(s).is_some() => return Some(s.clone()),
                    Type::Ptr(inner) => {
                        if let Type::Named(s) = &**inner {
                            if self.cabi.get(s).is_some() {
                                return Some(s.clone());
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        None
    }

    fn ng_promote_ty(a: &NativeTy, b: &NativeTy) -> NativeTy {
        if a == b {
            return a.clone();
        }
        match (a, b) {
            (NativeTy::F64, _) | (_, NativeTy::F64) => NativeTy::F64,
            (NativeTy::F32, _) | (_, NativeTy::F32) => NativeTy::F32,
            (NativeTy::F16, NativeTy::Bf16) | (NativeTy::Bf16, NativeTy::F16) => NativeTy::F32,
            (NativeTy::F16, _) | (_, NativeTy::F16) => NativeTy::F16,
            (NativeTy::Bf16, _) | (_, NativeTy::Bf16) => NativeTy::Bf16,
            (NativeTy::Ptr(_), _) => a.clone(),
            (_, NativeTy::Ptr(_)) => b.clone(),
            (NativeTy::U128, _) | (_, NativeTy::U128) => NativeTy::U128,
            (NativeTy::I128, _) | (_, NativeTy::I128) => NativeTy::I128,
            (NativeTy::U64, _) | (_, NativeTy::U64) => NativeTy::U64,
            (NativeTy::I64, _) | (_, NativeTy::I64) => NativeTy::I64,
            (NativeTy::U32, _) | (_, NativeTy::U32) => NativeTy::U32,
            (NativeTy::I32, _) | (_, NativeTy::I32) => NativeTy::I32,
            (NativeTy::U16, _) | (_, NativeTy::U16) => NativeTy::U16,
            (NativeTy::I16, _) | (_, NativeTy::I16) => NativeTy::I16,
            _ => NativeTy::I64,
        }
    }

    fn ng_to_i1(&mut self, v: &str, ty: &NativeTy, out: &mut String) -> Result<String, String> {
        match ty {
            NativeTy::Bool => Ok(v.to_string()),
            NativeTy::F16 | NativeTy::Bf16 => {
                let f = self.vreg();
                let r = self.vreg();
                let _ = writeln!(out, "  {f} = fpext {} {v} to float", ty.llty());
                let _ = writeln!(out, "  {r} = fcmp one float {f}, 0.0");
                Ok(r)
            }
            NativeTy::F32 | NativeTy::F64 => {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = fcmp one {} {v}, 0.0", ty.llty());
                Ok(r)
            }
            NativeTy::Ptr(_) | NativeTy::FnPtr => {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = icmp ne ptr {v}, null");
                Ok(r)
            }
            _ => {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = icmp ne {} {v}, 0", ty.llty());
                Ok(r)
            }
        }
    }

    fn ng_coerce(
        &mut self,
        v: &str,
        from: &NativeTy,
        to: &NativeTy,
        out: &mut String,
    ) -> Result<String, String> {
        if from == to {
            return Ok(v.to_string());
        }
        if matches!((from, to), (NativeTy::Slice(_), NativeTy::Slice(_))) {
            return Ok(v.to_string());
        }
        if from.is_ptr() && to.is_ptr() {
            return Ok(v.to_string()); // opaque `ptr` in LLVM IR
        }
        if from.is_ptr() && to.is_int() {
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = ptrtoint ptr {v} to {}", to.llty());
            return Ok(r);
        }
        if from.is_int() && to.is_ptr() {
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = inttoptr {} {v} to ptr", from.llty());
            return Ok(r);
        }
        if from.is_int() && to.is_int() {
            let fw = from.bit_width();
            let tw = to.bit_width();
            if fw == tw {
                return Ok(v.to_string());
            }
            let r = self.vreg();
            if fw < tw {
                let op = if from.is_unsigned() { "zext" } else { "sext" };
                let _ = writeln!(out, "  {r} = {op} {} {v} to {}", from.llty(), to.llty());
            } else {
                let _ = writeln!(out, "  {r} = trunc {} {v} to {}", from.llty(), to.llty());
            }
            return Ok(r);
        }
        if matches!(from, NativeTy::Bool) && to.is_int() {
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = zext i1 {v} to {}", to.llty());
            return Ok(r);
        }
        if from.is_int() && matches!(to, NativeTy::Bool) {
            return self.ng_to_i1(v, from, out);
        }
        match (from, to) {
            (NativeTy::F16, NativeTy::F32)
            | (NativeTy::F16, NativeTy::F64)
            | (NativeTy::Bf16, NativeTy::F32)
            | (NativeTy::Bf16, NativeTy::F64)
            | (NativeTy::F32, NativeTy::F64) => {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = fpext {} {v} to {}", from.llty(), to.llty());
                Ok(r)
            }
            (NativeTy::F64, NativeTy::F32)
            | (NativeTy::F64, NativeTy::F16)
            | (NativeTy::F32, NativeTy::F16) => {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = fptrunc {} {v} to {}", from.llty(), to.llty());
                Ok(r)
            }
            (NativeTy::F64, NativeTy::Bf16) => {
                self.need("lumen_raw_f32_to_bf16", "i16 @lumen_raw_f32_to_bf16(float)");
                let f = self.vreg();
                let u = self.vreg();
                let r = self.vreg();
                let _ = writeln!(out, "  {f} = fptrunc double {v} to float");
                let _ = writeln!(out, "  {u} = call i16 @lumen_raw_f32_to_bf16(float {f})");
                let _ = writeln!(out, "  {r} = bitcast i16 {u} to bfloat");
                Ok(r)
            }
            (NativeTy::F32, NativeTy::Bf16) => {
                self.need("lumen_raw_f32_to_bf16", "i16 @lumen_raw_f32_to_bf16(float)");
                let u = self.vreg();
                let r = self.vreg();
                let _ = writeln!(out, "  {u} = call i16 @lumen_raw_f32_to_bf16(float {v})");
                let _ = writeln!(out, "  {r} = bitcast i16 {u} to bfloat");
                Ok(r)
            }
            (NativeTy::F16, NativeTy::Bf16) => {
                self.need("lumen_raw_f32_to_bf16", "i16 @lumen_raw_f32_to_bf16(float)");
                let f = self.vreg();
                let u = self.vreg();
                let r = self.vreg();
                let _ = writeln!(out, "  {f} = fpext half {v} to float");
                let _ = writeln!(out, "  {u} = call i16 @lumen_raw_f32_to_bf16(float {f})");
                let _ = writeln!(out, "  {r} = bitcast i16 {u} to bfloat");
                Ok(r)
            }
            (NativeTy::Bf16, NativeTy::F16) => {
                let f = self.vreg();
                let r = self.vreg();
                let _ = writeln!(out, "  {f} = fpext bfloat {v} to float");
                let _ = writeln!(out, "  {r} = fptrunc float {f} to half");
                Ok(r)
            }
            _ if from.is_int() && to.is_float() => {
                let op = if from.is_unsigned() { "uitofp" } else { "sitofp" };
                if matches!(to, NativeTy::F16) {
                    let f = self.vreg();
                    let r = self.vreg();
                    let _ = writeln!(out, "  {f} = {op} {} {v} to float", from.llty());
                    let _ = writeln!(out, "  {r} = fptrunc float {f} to half");
                    Ok(r)
                } else if matches!(to, NativeTy::Bf16) {
                    self.need("lumen_raw_f32_to_bf16", "i16 @lumen_raw_f32_to_bf16(float)");
                    let f = self.vreg();
                    let u = self.vreg();
                    let r = self.vreg();
                    let _ = writeln!(out, "  {f} = {op} {} {v} to float", from.llty());
                    let _ = writeln!(out, "  {u} = call i16 @lumen_raw_f32_to_bf16(float {f})");
                    let _ = writeln!(out, "  {r} = bitcast i16 {u} to bfloat");
                    Ok(r)
                } else {
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = {op} {} {v} to {}", from.llty(), to.llty());
                    Ok(r)
                }
            }
            _ if from.is_float() && to.is_int() => {
                let op = if to.is_unsigned() { "fptoui" } else { "fptosi" };
                if matches!(from, NativeTy::F16 | NativeTy::Bf16) {
                    let f = self.vreg();
                    let r = self.vreg();
                    let _ = writeln!(out, "  {f} = fpext {} {v} to float", from.llty());
                    let _ = writeln!(out, "  {r} = {op} float {f} to {}", to.llty());
                    Ok(r)
                } else {
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = {op} {} {v} to {}", from.llty(), to.llty());
                    Ok(r)
                }
            }
            _ => Err(format!(
                "@nogc: cannot convert {:?} to {:?}",
                from, to
            )),
        }
    }

    fn ng_caccess_addr(
        &mut self,
        acc: &ResolvedCAccess,
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<String, String> {
        let mut p = if acc.is_stack_val {
            match &acc.base {
                Expr::Ident(n) => {
                    if let Some((slot, _)) = ctx.locals.get(n) {
                        slot.clone()
                    } else if let Some((sym, _, _)) = self.statics.get(n) {
                        format!("@{sym}")
                    } else {
                        return Err(format!("@nogc: unknown struct/array '{n}'"));
                    }
                }
                _ => return Err("@nogc: unsupported aggregate base".into()),
            }
        } else {
            let (bv, bty) = self.ng_expr(&acc.base, Some(&NativeTy::Ptr(None)), ctx, out)?;
            self.ng_coerce(&bv, &bty, &NativeTy::Ptr(None), out)?
        };

        for (idx_expr, stride) in &acc.dyn_terms {
            let (iv, ity) = self.ng_expr(idx_expr, Some(&NativeTy::I64), ctx, out)?;
            let idx = self.ng_coerce(&iv, &ity, &NativeTy::I64, out)?;
            let step = if *stride == 1 {
                idx
            } else {
                let st = self.vreg();
                let _ = writeln!(out, "  {st} = mul i64 {idx}, {}", *stride as i64);
                st
            };
            let next = self.vreg();
            let _ = writeln!(out, "  {next} = getelementptr i8, ptr {p}, i64 {step}");
            p = next;
        }
        if acc.const_offset != 0 {
            let next = self.vreg();
            let _ = writeln!(out, "  {next} = getelementptr i8, ptr {p}, i64 {}", acc.const_offset);
            p = next;
        }
        Ok(p)
    }

    fn ng_caccess_load(
        &mut self,
        acc: &ResolvedCAccess,
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        let nty = NativeTy::from_ctype(&acc.ty);
        let a = self.ng_caccess_addr(acc, ctx, out)?;
        if nty.is_aggregate() {
            return Ok((a, nty));
        }
        let vol = if acc.is_volatile { " volatile" } else { "" };
        let align_str = if acc.is_volatile {
            String::new()
        } else {
            format!(", align {}", acc.align.max(1))
        };
        if let Some((bit_pos, width)) = acc.bit_offset {
            let ubytes = if matches!(nty, NativeTy::Bool) {
                1
            } else {
                acc.ty.int_bytes().max(1)
            };
            let llty = format!("i{}", ubytes * 8);
            let raw = self.vreg();
            let _ = writeln!(out, "  {raw} = load{vol} {llty}, ptr {a}{align_str}");
            let z = if ubytes < 8 {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = zext {llty} {raw} to i64");
                r
            } else {
                raw
            };
            let sh = if bit_pos != 0 {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = lshr i64 {z}, {bit_pos}");
                r
            } else {
                z
            };
            let mask: u64 = if width >= 64 {
                u64::MAX
            } else {
                (1u64 << width) - 1
            };
            let masked = self.vreg();
            let _ = writeln!(out, "  {masked} = and i64 {sh}, {mask}");
            if matches!(nty, NativeTy::Bool) {
                let c = self.vreg();
                let _ = writeln!(out, "  {c} = icmp ne i64 {masked}, 0");
                return Ok((c, NativeTy::Bool));
            }
            let signed_ext = if acc.ty.is_signed() && width > 0 && width < 64 {
                let shift = 64 - width;
                let s1 = self.vreg();
                let _ = writeln!(out, "  {s1} = shl i64 {masked}, {shift}");
                let s2 = self.vreg();
                let _ = writeln!(out, "  {s2} = ashr i64 {s1}, {shift}");
                s2
            } else {
                masked
            };
            let res = if nty.llty() == "i64" {
                signed_ext
            } else {
                let tr = self.vreg();
                let _ = writeln!(out, "  {tr} = trunc i64 {signed_ext} to {}", nty.llty());
                tr
            };
            return Ok((res, nty));
        }
        if matches!(nty, NativeTy::Bool) {
            let b = self.vreg();
            let _ = writeln!(out, "  {b} = load{vol} i8, ptr {a}{align_str}");
            let c = self.vreg();
            let _ = writeln!(out, "  {c} = icmp ne i8 {b}, 0");
            return Ok((c, NativeTy::Bool));
        }
        let r = self.vreg();
        let _ = writeln!(out, "  {r} = load{vol} {}, ptr {a}{align_str}", nty.llty());
        Ok((r, nty))
    }

    fn ng_caccess_store(
        &mut self,
        acc: &ResolvedCAccess,
        value: &Expr,
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(), String> {
        let target_ty = NativeTy::from_ctype(&acc.ty);
        let a = self.ng_caccess_addr(acc, ctx, out)?;
        if target_ty.is_aggregate() {
            return self.ng_init_slot(&a, &target_ty, value, ctx, out);
        }
        let (rv, rty) = self.ng_expr(value, Some(&target_ty), ctx, out)?;
        let cv = self.ng_coerce(&rv, &rty, &target_ty, out)?;
        let vol = if acc.is_volatile { " volatile" } else { "" };
        let align_str = if acc.is_volatile {
            String::new()
        } else {
            format!(", align {}", acc.align.max(1))
        };
        if let Some((bit_pos, width)) = acc.bit_offset {
            let ubytes = if matches!(target_ty, NativeTy::Bool) {
                1
            } else {
                acc.ty.int_bytes().max(1)
            };
            let llty = format!("i{}", ubytes * 8);
            let cv64 = if matches!(target_ty, NativeTy::Bool) {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = zext i1 {cv} to i64");
                r
            } else if target_ty.llty() == "i64" {
                cv
            } else if !target_ty.is_unsigned() {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = sext {} {cv} to i64", target_ty.llty());
                r
            } else {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = zext {} {cv} to i64", target_ty.llty());
                r
            };
            let mask: u64 = if width >= 64 {
                u64::MAX
            } else {
                (1u64 << width) - 1
            };
            let clear_mask = !(mask.wrapping_shl(bit_pos as u32));
            let mval = self.vreg();
            let _ = writeln!(out, "  {mval} = and i64 {cv64}, {mask}");
            let sval = if bit_pos != 0 {
                let s = self.vreg();
                let _ = writeln!(out, "  {s} = shl i64 {mval}, {bit_pos}");
                s
            } else {
                mval
            };
            let cur_raw = self.vreg();
            let _ = writeln!(out, "  {cur_raw} = load{vol} {llty}, ptr {a}{align_str}");
            let cur64 = if ubytes < 8 {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = zext {llty} {cur_raw} to i64");
                r
            } else {
                cur_raw
            };
            let cleared = self.vreg();
            let _ = writeln!(out, "  {cleared} = and i64 {cur64}, {}", clear_mask as i64);
            let combined = self.vreg();
            let _ = writeln!(out, "  {combined} = or i64 {cleared}, {sval}");
            let to_store = if ubytes < 8 {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = trunc i64 {combined} to {llty}");
                r
            } else {
                combined
            };
            let _ = writeln!(out, "  store{vol} {llty} {to_store}, ptr {a}{align_str}");
            return Ok(());
        }
        if matches!(target_ty, NativeTy::Bool) {
            let b = self.vreg();
            let _ = writeln!(out, "  {b} = zext i1 {cv} to i8");
            let _ = writeln!(out, "  store{vol} i8 {b}, ptr {a}{align_str}");
        } else {
            let _ = writeln!(
                out,
                "  store{vol} {} {cv}, ptr {a}{align_str}",
                target_ty.llty()
            );
        }
        Ok(())
    }

    fn ng_expr(
        &mut self,
        e: &Expr,
        hint: Option<&NativeTy>,
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        match e {
            Expr::Int(n) => {
                let ty = match hint {
                    Some(t) if t.is_int() || t.is_ptr() => t.clone(),
                    _ => NativeTy::I64,
                };
                if ty.is_ptr() {
                    if *n == 0 {
                        return Ok(("null".into(), ty));
                    }
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = inttoptr i64 {n} to ptr");
                    return Ok((r, ty));
                }
                Ok((n.to_string(), ty))
            }
            Expr::Float(f) => match hint {
                Some(NativeTy::F32) => {
                    let f32v = *f as f32;
                    let bits = (f32v as f64).to_bits();
                    Ok((format!("0x{bits:016X}"), NativeTy::F32))
                }
                Some(NativeTy::F16) => {
                    let f32v = *f as f32;
                    let bits = (f32v as f64).to_bits();
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = fptrunc float 0x{bits:016X} to half");
                    Ok((r, NativeTy::F16))
                }
                Some(NativeTy::Bf16) => {
                    let u = crate::builtins::f32_to_bf16_bits(*f as f32);
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = bitcast i16 {u} to bfloat");
                    Ok((r, NativeTy::Bf16))
                }
                _ => Ok((format!("0x{:016X}", f.to_bits()), NativeTy::F64)),
            },
            Expr::Bool(b) => Ok((if *b { "1" } else { "0" }.into(), NativeTy::Bool)),
            Expr::Nil => Ok(("null".into(), NativeTy::Ptr(None))),
            Expr::ByteStr(bytes) => {
                let g = self.add_bytes_global(bytes);
                Ok((g, NativeTy::Ptr(Some(Box::new(NativeTy::U8)))))
            }
            Expr::Utf16Str(units) => {
                let g = self.add_utf16_global(units);
                Ok((g, NativeTy::Ptr(Some(Box::new(NativeTy::U16)))))
            }
            Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => {
                let n = crate::cabi::eval_layout_intrinsic(e, &self.cabi, &HashMap::new())?
                    .ok_or_else(|| "@nogc: invalid layout intrinsic".to_string())?;
                let ty = match hint {
                    Some(t) if t.is_int() => t.clone(),
                    _ => NativeTy::I64,
                };
                Ok((n.to_string(), ty))
            }
            Expr::SelfExpr => {
                if let Some((slot, nty)) = ctx.locals.get("self").cloned() {
                    let r = self.vreg();
                    let align = nty.align(&self.cabi);
                    let _ = writeln!(out, "  {r} = load {}, ptr {slot}, align {align}", nty.llty());
                    Ok((r, nty))
                } else {
                    Err("@nogc: `self` outside method".into())
                }
            }
            Expr::Ident(n) => {
                if let Some((slot, nty)) = ctx.locals.get(n).cloned() {
                    if nty.is_aggregate() {
                        return Ok((slot, nty));
                    }
                    let align = nty.align(&self.cabi);
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = load {}, ptr {slot}, align {align}", nty.llty());
                    return Ok((r, nty));
                }
                if let Some((sym, _, nty)) = self.statics.get(n).cloned() {
                    if nty.is_aggregate() {
                        return Ok((format!("@{sym}"), nty));
                    }
                    let align = nty.align(&self.cabi);
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = load {}, ptr @{sym}, align {align}", nty.llty());
                    return Ok((r, nty));
                }
                if let Some(f) = self.fns.get(n).cloned() {
                    let sym = if Self::fn_is_nogc(&f) {
                        Self::nogc_sym(n)
                    } else {
                        Self::sym(n)
                    };
                    return Ok((format!("@{sym}"), NativeTy::FnPtr));
                }
                Err(format!("@nogc: unknown identifier '{n}'"))
            }
            Expr::AddrOf(inner) => {
                if let Expr::Ident(n) = &**inner {
                    if let Some((slot, nty)) = ctx.locals.get(n) {
                        return Ok((
                            slot.clone(),
                            NativeTy::Ptr(Some(Box::new(nty.clone()))),
                        ));
                    }
                    if let Some((sym, _, nty)) = self.statics.get(n) {
                        return Ok((
                            format!("@{sym}"),
                            NativeTy::Ptr(Some(Box::new(nty.clone()))),
                        ));
                    }
                    if let Some(f) = self.fns.get(n).cloned() {
                        let sym = if Self::fn_is_nogc(&f) {
                            Self::nogc_sym(n)
                        } else {
                            Self::sym(n)
                        };
                        return Ok((format!("@{sym}"), NativeTy::FnPtr));
                    }
                    if let Some(ef) = self.externs.get(n).cloned() {
                        self.declare_nogc_extern(&ef)?;
                        return Ok((format!("@{}", ef.name), NativeTy::FnPtr));
                    }
                }
                if let Some(acc) = crate::cabi::resolve_addr(inner, &self.cabi, &ctx.var_types)? {
                    let a = self.ng_caccess_addr(&acc, ctx, out)?;
                    let pt = NativeTy::from_ctype(&acc.ty);
                    return Ok((a, NativeTy::Ptr(Some(Box::new(pt)))));
                }
                Err("@nogc: cannot take address `&` of non-lvalue".into())
            }
            Expr::Cast { expr, ty } => {
                let to_ty = NativeTy::from_ast(ty, &self.cabi)?;
                let (v, fty) = self.ng_expr(expr, Some(&to_ty), ctx, out)?;
                let cv = self.ng_coerce(&v, &fty, &to_ty, out)?;
                Ok((cv, to_ty))
            }
            Expr::Deref(_) | Expr::Field { .. } | Expr::Index { .. } => {
                if let Expr::Field { obj, name } = e {
                    if let Ok(NativeTy::Slice(elem)) = self.ng_infer_ty(obj, ctx) {
                        let (sv, _) =
                            self.ng_expr(obj, Some(&NativeTy::Slice(elem.clone())), ctx, out)?;
                        if name == "len" {
                            let r = self.vreg();
                            let _ = writeln!(out, "  {r} = extractvalue {{ ptr, i64 }} {sv}, 1");
                            return Ok((r, NativeTy::I64));
                        }
                        if name == "ptr" {
                            let r = self.vreg();
                            let _ = writeln!(out, "  {r} = extractvalue {{ ptr, i64 }} {sv}, 0");
                            return Ok((r, NativeTy::Ptr(Some(elem))));
                        }
                    }
                }
                if let Expr::Index { obj, index } = e {
                    if let Ok(NativeTy::Slice(elem)) = self.ng_infer_ty(obj, ctx) {
                        let (sv, _) =
                            self.ng_expr(obj, Some(&NativeTy::Slice(elem.clone())), ctx, out)?;
                        let sp = self.vreg();
                        let _ = writeln!(out, "  {sp} = extractvalue {{ ptr, i64 }} {sv}, 0");
                        let (iv, it) = self.ng_expr(index, Some(&NativeTy::I64), ctx, out)?;
                        let idx = self.ng_coerce(&iv, &it, &NativeTy::I64, out)?;
                        let ep = self.vreg();
                        let _ = writeln!(
                            out,
                            "  {ep} = getelementptr {}, ptr {sp}, i64 {idx}",
                            elem.llty()
                        );
                        let align = elem.align(&self.cabi);
                        if matches!(*elem, NativeTy::Bool) {
                            let b = self.vreg();
                            let _ = writeln!(out, "  {b} = load i8, ptr {ep}, align 1");
                            let c = self.vreg();
                            let _ = writeln!(out, "  {c} = icmp ne i8 {b}, 0");
                            return Ok((c, NativeTy::Bool));
                        }
                        let r = self.vreg();
                        let _ = writeln!(
                            out,
                            "  {r} = load {}, ptr {ep}, align {align}",
                            elem.llty()
                        );
                        return Ok((r, *elem));
                    }
                }
                let acc = crate::cabi::resolve_access(e, &self.cabi, &ctx.var_types)?
                    .ok_or_else(|| "@nogc: field/index/deref requires typed *T or repr(C) struct".to_string())?;
                self.ng_caccess_load(&acc, ctx, out)
            }
            Expr::Unary { op, expr } => {
                let (v, ty) = self.ng_expr(expr, hint, ctx, out)?;
                match op {
                    UnOp::Neg => {
                        let r = self.vreg();
                        let is_fvec = matches!(&ty, NativeTy::Vec(el, _) if el.is_float());
                        if ty.is_float() || is_fvec {
                            let fm = if ctx.fastmath { " fast" } else { "" };
                            let _ = writeln!(out, "  {r} = fneg{fm} {} {v}", ty.llty());
                        } else if ty.is_vec() {
                            let _ = writeln!(
                                out,
                                "  {r} = sub {} zeroinitializer, {v}",
                                ty.llty()
                            );
                        } else {
                            let _ = writeln!(out, "  {r} = sub {} 0, {v}", ty.llty());
                        }
                        Ok((r, ty))
                    }
                    UnOp::BitNot => {
                        let r = self.vreg();
                        let _ = writeln!(out, "  {r} = xor {} {v}, -1", ty.llty());
                        Ok((r, ty))
                    }
                    UnOp::Not => {
                        let c = self.ng_to_i1(&v, &ty, out)?;
                        let r = self.vreg();
                        let _ = writeln!(out, "  {r} = xor i1 {c}, true");
                        Ok((r, NativeTy::Bool))
                    }
                }
            }
            Expr::Binary { op, lhs, rhs } => self.ng_binary(*op, lhs, rhs, hint, ctx, out),
            Expr::IfElse { cond, then, els } => {
                let ty = match hint {
                    Some(t) if !matches!(t, NativeTy::Void) => t.clone(),
                    _ => self.ng_infer_ty(then, ctx)?,
                };
                let (cv, cty) = self.ng_expr(cond, Some(&NativeTy::Bool), ctx, out)?;
                let c1 = self.ng_to_i1(&cv, &cty, out)?;
                let tl = self.label("ng.tern.t");
                let fl = self.label("ng.tern.f");
                let el = self.label("ng.tern.end");
                let slot = self.vreg();
                let _ = writeln!(out, "  {slot} = alloca {}, align {}", ty.llty(), ty.align(&self.cabi));
                let _ = writeln!(out, "  br i1 {c1}, label %{tl}, label %{fl}");
                let _ = writeln!(out, "{tl}:");
                let (tv, tty) = self.ng_expr(then, Some(&ty), ctx, out)?;
                let tv2 = self.ng_coerce(&tv, &tty, &ty, out)?;
                let _ = writeln!(out, "  store {} {tv2}, ptr {slot}", ty.llty());
                let _ = writeln!(out, "  br label %{el}");
                let _ = writeln!(out, "{fl}:");
                let (fv, fty) = self.ng_expr(els, Some(&ty), ctx, out)?;
                let fv2 = self.ng_coerce(&fv, &fty, &ty, out)?;
                let _ = writeln!(out, "  store {} {fv2}, ptr {slot}", ty.llty());
                let _ = writeln!(out, "  br label %{el}");
                let _ = writeln!(out, "{el}:");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = load {}, ptr {slot}", ty.llty());
                Ok((r, ty))
            }
            Expr::InlineAsm {
                template,
                constraints,
                inputs,
                has_output,
            } => {
                let out_count = constraints
                    .split(',')
                    .filter(|c| c.trim_start().starts_with('='))
                    .count();
                if *has_output && out_count > 1 {
                    let extra_outs = out_count - 1;
                    if inputs.len() < extra_outs {
                        return Err(format!(
                            "@nogc: multi-output asm has {out_count} outputs but only {} args (pass trailing *i64 out pointers)",
                            inputs.len()
                        ));
                    }
                    let split_at = inputs.len() - extra_outs;
                    let mut arg_strs = Vec::with_capacity(split_at);
                    for a in &inputs[..split_at] {
                        let (v, ty) = self.ng_expr(a, Some(&NativeTy::I64), ctx, out)?;
                        let v64 = self.ng_coerce(&v, &ty, &NativeTy::I64, out)?;
                        arg_strs.push(format!("i64 {v64}"));
                    }
                    let ret_agg = format!("{{ {} }}", vec!["i64"; out_count].join(", "));
                    let agg = self.vreg();
                    let _ = writeln!(
                        out,
                        "  {agg} = call {ret_agg} asm sideeffect \"{template}\", \"{constraints}\"({})",
                        arg_strs.join(", ")
                    );
                    let r0 = self.vreg();
                    let _ = writeln!(out, "  {r0} = extractvalue {ret_agg} {agg}, 0");
                    for (idx, out_ptr_expr) in inputs[split_at..].iter().enumerate() {
                        let (pv, pt) =
                            self.ng_expr(out_ptr_expr, Some(&NativeTy::Ptr(None)), ctx, out)?;
                        let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                        let rv = self.vreg();
                        let _ = writeln!(out, "  {rv} = extractvalue {ret_agg} {agg}, {}", idx + 1);
                        let _ = writeln!(out, "  store i64 {rv}, ptr {p}, align 8");
                    }
                    Ok((r0, NativeTy::I64))
                } else {
                    let mut arg_strs = Vec::with_capacity(inputs.len());
                    for a in inputs {
                        let (v, ty) = self.ng_expr(a, Some(&NativeTy::I64), ctx, out)?;
                        let v64 = self.ng_coerce(&v, &ty, &NativeTy::I64, out)?;
                        arg_strs.push(format!("i64 {v64}"));
                    }
                    if *has_output {
                        let r = self.vreg();
                        let _ = writeln!(
                            out,
                            "  {r} = call i64 asm sideeffect \"{template}\", \"{constraints}\"({})",
                            arg_strs.join(", ")
                        );
                        Ok((r, NativeTy::I64))
                    } else {
                        let _ = writeln!(
                            out,
                            "  call void asm sideeffect \"{template}\", \"{constraints}\"({})",
                            arg_strs.join(", ")
                        );
                        Ok(("0".into(), NativeTy::Void))
                    }
                }
            }
            Expr::Slice { obj, lo, hi } => {
                let (ov, oty) = self.ng_expr(obj, None, ctx, out)?;
                let (base_p, total_len, elem) = match oty {
                    NativeTy::Array(el, n) => (ov, Some(n.to_string()), *el),
                    NativeTy::Slice(el) => {
                        let p = self.vreg();
                        let l = self.vreg();
                        let _ = writeln!(out, "  {p} = extractvalue {{ ptr, i64 }} {ov}, 0");
                        let _ = writeln!(out, "  {l} = extractvalue {{ ptr, i64 }} {ov}, 1");
                        (p, Some(l), *el)
                    }
                    NativeTy::Ptr(Some(el)) => (ov, None, *el),
                    NativeTy::Ptr(None) => (ov, None, NativeTy::U8),
                    _ => return Err("@nogc: slicing requires array, slice, or typed pointer".into()),
                };
                let lo64 = if let Some(l) = lo {
                    let (lv, lt) = self.ng_expr(l, Some(&NativeTy::I64), ctx, out)?;
                    self.ng_coerce(&lv, &lt, &NativeTy::I64, out)?
                } else {
                    "0".to_string()
                };
                let hi64 = if let Some(h) = hi {
                    let (hv, ht) = self.ng_expr(h, Some(&NativeTy::I64), ctx, out)?;
                    self.ng_coerce(&hv, &ht, &NativeTy::I64, out)?
                } else if let Some(tot) = total_len {
                    tot
                } else {
                    return Err("@nogc: pointer slice requires explicit end index `p[lo..hi]`".into());
                };
                let sub_p = if lo64 == "0" {
                    base_p
                } else if elem.is_aggregate() {
                    let bo = self.vreg();
                    let p = self.vreg();
                    let _ = writeln!(out, "  {bo} = mul i64 {lo64}, {}", elem.elem_size(&self.cabi));
                    let _ = writeln!(out, "  {p} = getelementptr i8, ptr {base_p}, i64 {bo}");
                    p
                } else {
                    let p = self.vreg();
                    let _ = writeln!(
                        out,
                        "  {p} = getelementptr {}, ptr {base_p}, i64 {lo64}",
                        elem.llty()
                    );
                    p
                };
                let slen = self.vreg();
                let _ = writeln!(out, "  {slen} = sub i64 {hi64}, {lo64}");
                let s0 = self.vreg();
                let s1 = self.vreg();
                let _ = writeln!(out, "  {s0} = insertvalue {{ ptr, i64 }} zeroinitializer, ptr {sub_p}, 0");
                let _ = writeln!(out, "  {s1} = insertvalue {{ ptr, i64 }} {s0}, i64 {slen}, 1");
                Ok((s1, NativeTy::Slice(Box::new(elem))))
            }
            Expr::NamedCall { callee, .. } => {
                if let Expr::Ident(sname) = &**callee {
                    if self.cabi.get(sname).is_some() {
                        let nty = NativeTy::Struct(sname.clone());
                        let slot = self.vreg();
                        let _ = writeln!(
                            out,
                            "  {slot} = alloca {}, align {}",
                            nty.slot_llty(&self.cabi),
                            nty.align(&self.cabi)
                        );
                        self.ng_init_slot(&slot, &nty, e, ctx, out)?;
                        return Ok((slot, nty));
                    }
                }
                Err("@nogc: named call requires a repr(C) struct".into())
            }
            Expr::Call { callee, args } => self.ng_call(callee, args, hint, ctx, out),
            Expr::Method { obj, name, args } => self.ng_method(obj, name, args, hint, ctx, out),
            _ => Err(format!("@nogc: unsupported expression {e:?}")),
        }
    }

    fn ng_binary(
        &mut self,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        hint: Option<&NativeTy>,
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        if op == BinOp::Coalesce {
            return Err("@nogc: `??` is not supported on unboxed @nogc values".into());
        }
        if matches!(op, BinOp::And | BinOp::Or) {
            let is_and = op == BinOp::And;
            let (lv, lty) = self.ng_expr(lhs, Some(&NativeTy::Bool), ctx, out)?;
            let l1 = self.ng_to_i1(&lv, &lty, out)?;
            let slot = self.vreg();
            let _ = writeln!(out, "  {slot} = alloca i1");
            let rhs_l = self.label("ng.sc.rhs");
            let short_l = self.label("ng.sc.short");
            let end_l = self.label("ng.sc.end");
            if is_and {
                let _ = writeln!(out, "  br i1 {l1}, label %{rhs_l}, label %{short_l}");
            } else {
                let _ = writeln!(out, "  br i1 {l1}, label %{short_l}, label %{rhs_l}");
            }
            let _ = writeln!(out, "{short_l}:");
            let _ = writeln!(out, "  store i1 {}, ptr {slot}", if is_and { "false" } else { "true" });
            let _ = writeln!(out, "  br label %{end_l}");
            let _ = writeln!(out, "{rhs_l}:");
            let (rv, rty) = self.ng_expr(rhs, Some(&NativeTy::Bool), ctx, out)?;
            let r1 = self.ng_to_i1(&rv, &rty, out)?;
            let _ = writeln!(out, "  store i1 {r1}, ptr {slot}");
            let _ = writeln!(out, "  br label %{end_l}");
            let _ = writeln!(out, "{end_l}:");
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = load i1, ptr {slot}");
            return Ok((r, NativeTy::Bool));
        }

        let lt_guess = self.ng_infer_ty(lhs, ctx)?;
        let rt_guess = self.ng_infer_ty(rhs, ctx)?;
        let common = if matches!(
            op,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        ) {
            Self::ng_promote_ty(&lt_guess, &rt_guess)
        } else if let Some(h) = hint {
            if h.is_float() || h.is_int() {
                Self::ng_promote_ty(h, &Self::ng_promote_ty(&lt_guess, &rt_guess))
            } else {
                Self::ng_promote_ty(&lt_guess, &rt_guess)
            }
        } else {
            Self::ng_promote_ty(&lt_guess, &rt_guess)
        };

        // Pointer + integer offset arithmetic (advances by sizeof(T)).
        if matches!(op, BinOp::Add | BinOp::Sub) && lt_guess.is_ptr() && !rt_guess.is_ptr() {
            let (pv, _) = self.ng_expr(lhs, Some(&lt_guess), ctx, out)?;
            let (iv, ity) = self.ng_expr(rhs, Some(&NativeTy::I64), ctx, out)?;
            let i64v = self.ng_coerce(&iv, &ity, &NativeTy::I64, out)?;
            let stride = if let NativeTy::Ptr(Some(inner)) = &lt_guess {
                self.cabi
                    .resolve_type(&inner.to_ast())
                    .map(|c| c.size(&self.cabi) as i64)
                    .unwrap_or(1)
            } else {
                1
            };
            let delta = if op == BinOp::Sub {
                let neg = self.vreg();
                let _ = writeln!(out, "  {neg} = sub i64 0, {i64v}");
                neg
            } else {
                i64v
            };
            let off = if stride == 1 {
                delta
            } else {
                let s = self.vreg();
                let _ = writeln!(out, "  {s} = mul i64 {delta}, {stride}");
                s
            };
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = getelementptr i8, ptr {pv}, i64 {off}");
            return Ok((r, lt_guess));
        }

        let (lv, lactual) = self.ng_expr(lhs, Some(&common), ctx, out)?;
        let (rv, ractual) = self.ng_expr(rhs, Some(&common), ctx, out)?;
        if let (NativeTy::Vec(le, ln), NativeTy::Vec(re, rn)) = (&lactual, &ractual) {
            if le == re && ln == rn {
                let r = self.vreg();
                if le.is_float() {
                    let fm = if ctx.fastmath { " fast" } else { "" };
                    let inst = match op {
                        BinOp::Add => "fadd",
                        BinOp::Sub => "fsub",
                        BinOp::Mul => "fmul",
                        BinOp::Div => "fdiv",
                        _ => return Err(format!("@nogc: unsupported float-vector operator {op:?}")),
                    };
                    let _ = writeln!(out, "  {r} = {inst}{fm} {} {lv}, {rv}", lactual.llty());
                } else {
                    let uns = le.is_unsigned();
                    let inst = match op {
                        BinOp::Add => "add",
                        BinOp::Sub => "sub",
                        BinOp::Mul => "mul",
                        BinOp::Div if uns => "udiv",
                        BinOp::Div => "sdiv",
                        BinOp::BitAnd => "and",
                        BinOp::BitOr => "or",
                        BinOp::BitXor => "xor",
                        _ => return Err(format!("@nogc: unsupported int-vector operator {op:?}")),
                    };
                    let _ = writeln!(out, "  {r} = {inst} {} {lv}, {rv}", lactual.llty());
                }
                return Ok((r, lactual));
            }
        }
        let work_ty = if lactual.is_ptr() && ractual.is_ptr() {
            NativeTy::Ptr(None)
        } else {
            Self::ng_promote_ty(&lactual, &ractual)
        };
        let a = self.ng_coerce(&lv, &lactual, &work_ty, out)?;
        let b = self.ng_coerce(&rv, &ractual, &work_ty, out)?;

        if matches!(
            op,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        ) {
            let r = self.vreg();
            if work_ty.is_float() {
                let cc = match op {
                    BinOp::Eq => "oeq",
                    BinOp::Ne => "one",
                    BinOp::Lt => "olt",
                    BinOp::Le => "ole",
                    BinOp::Gt => "ogt",
                    BinOp::Ge => "oge",
                    _ => unreachable!(),
                };
                let fm = if ctx.fastmath { " fast" } else { "" };
                let _ = writeln!(out, "  {r} = fcmp{fm} {cc} {} {a}, {b}", work_ty.llty());
            } else if work_ty.is_ptr() {
                let cc = match op {
                    BinOp::Eq => "eq",
                    BinOp::Ne => "ne",
                    BinOp::Lt => "ult",
                    BinOp::Le => "ule",
                    BinOp::Gt => "ugt",
                    BinOp::Ge => "uge",
                    _ => unreachable!(),
                };
                let _ = writeln!(out, "  {r} = icmp {cc} ptr {a}, {b}");
            } else {
                let uns = work_ty.is_unsigned();
                let cc = match op {
                    BinOp::Eq => "eq",
                    BinOp::Ne => "ne",
                    BinOp::Lt if uns => "ult",
                    BinOp::Lt => "slt",
                    BinOp::Le if uns => "ule",
                    BinOp::Le => "sle",
                    BinOp::Gt if uns => "ugt",
                    BinOp::Gt => "sgt",
                    BinOp::Ge if uns => "uge",
                    BinOp::Ge => "sge",
                    _ => unreachable!(),
                };
                let _ = writeln!(out, "  {r} = icmp {cc} {} {a}, {b}", work_ty.llty());
            }
            return Ok((r, NativeTy::Bool));
        }

        let r = self.vreg();
        if work_ty.is_float() {
            let fm = if ctx.fastmath { " fast" } else { "" };
            let inst = match op {
                BinOp::Add => "fadd",
                BinOp::Sub => "fsub",
                BinOp::Mul => "fmul",
                BinOp::Div => "fdiv",
                BinOp::Mod => "frem",
                _ => return Err(format!("@nogc: unsupported float operator {op:?}")),
            };
            let _ = writeln!(out, "  {r} = {inst}{fm} {} {a}, {b}", work_ty.llty());
            return Ok((r, work_ty));
        }

        let uns = work_ty.is_unsigned();
        let inst = match op {
            BinOp::Add => "add",
            BinOp::Sub => "sub",
            BinOp::Mul => "mul",
            BinOp::Div if uns => "udiv",
            BinOp::Div => "sdiv",
            BinOp::Mod if uns => "urem",
            BinOp::Mod => "srem",
            BinOp::BitAnd => "and",
            BinOp::BitOr => "or",
            BinOp::BitXor => "xor",
            BinOp::Shl => "shl",
            BinOp::Shr if uns => "lshr",
            BinOp::Shr => "ashr",
            _ => return Err(format!("@nogc: unsupported integer operator {op:?}")),
        };
        let _ = writeln!(out, "  {r} = {inst} {} {a}, {b}", work_ty.llty());
        Ok((r, work_ty))
    }

    /// The IR signature of a `@nogc` call or definition. Definitions follow the
    /// C ABI too, so C can call them through a function pointer.
    fn ng_signature(&self, abi: Option<&str>, ret: &NativeTy, params: &[NativeTy]) -> NgSignature {
        let target = crate::struct_abi::abi_target(&self.target_triple, abi);
        let c_struct = |ty: &NativeTy| match ty {
            NativeTy::Struct(name) => self.cabi.get(name),
            _ => None,
        };
        let ret_regs = target
            .zip(c_struct(ret))
            .and_then(|(t, st)| crate::struct_abi::return_type(t, st, &self.cabi));
        let sret = (ret.is_aggregate() && ret_regs.is_none())
            .then(|| format!("ptr sret({}) align {}", ret.slot_llty(&self.cabi), ret.align(&self.cabi)));
        let mut placer = crate::struct_abi::ArgPlacer::new(target.unwrap_or_default(), sret.is_some());
        let params = params
            .iter()
            .map(|ty| {
                if !ty.is_aggregate() {
                    placer.scalar(ty.llty());
                    return NgParam { llty: ty.llty().to_string(), in_registers: false };
                }
                let llty = match target.and(c_struct(ty)) {
                    Some(st) => placer.structure(st, &self.cabi),
                    // Arrays, and targets without struct rules here: a stack copy.
                    None => format!("ptr byval({}) align {}", ty.slot_llty(&self.cabi), ty.align(&self.cabi)),
                };
                NgParam { in_registers: !llty.starts_with("ptr"), llty }
            })
            .collect();
        let ret_llty = match (&sret, &ret_regs) {
            (Some(_), _) => "void".to_string(),
            (None, Some(ty)) => ty.clone(),
            (None, None) => ret.llty().to_string(),
        };
        NgSignature { sret, ret_regs, ret_llty, params }
    }

    /// How a C call or result widens a narrow integer.
    fn c_extension(&self, ty: &NativeTy) -> &'static str {
        let name = match ty {
            NativeTy::Bool => "bool",
            NativeTy::I8 => "i8",
            NativeTy::U8 => "u8",
            NativeTy::I16 => "i16",
            NativeTy::U16 => "u16",
            NativeTy::I32 => "i32",
            NativeTy::U32 => "u32",
            _ => "",
        };
        crate::struct_abi::extension(&self.target_triple, name)
    }

    /// Type and alignment of a buffer for `ty` that whole registers can be stored
    /// to or loaded from.
    fn ng_reg_buffer(&self, ty: &NativeTy) -> String {
        let words = ty.elem_size(&self.cabi).div_ceil(8).max(1);
        format!("[{words} x i64], align {}", ty.align(&self.cabi).max(8))
    }

    #[allow(clippy::too_many_arguments)]
    fn ng_finish_abi_call(
        &mut self,
        callee_ref: &str,
        decl_sym: Option<&str>,
        abi: Option<&str>,
        ret_ty: NativeTy,
        args: Vec<(String, NativeTy)>,
        out: &mut String,
    ) -> (String, NativeTy) {
        let cconv = Self::ll_cconv(abi);
        let arg_tys: Vec<NativeTy> = args.iter().map(|(_, t)| t.clone()).collect();
        let sig = self.ng_signature(abi, &ret_ty, &arg_tys);
        let mut call_args = Vec::with_capacity(args.len() + 1);
        let res_slot = sig.sret.as_ref().map(|hidden| {
            let slot = self.vreg();
            let _ = writeln!(
                out,
                "  {slot} = alloca {}, align {}",
                ret_ty.slot_llty(&self.cabi),
                ret_ty.align(&self.cabi)
            );
            call_args.push(format!("{hidden} {slot}"));
            slot
        });
        for ((val, pt), pass) in args.iter().zip(&sig.params) {
            // LLVM makes the copy for `byval`. Everywhere else the callee gets
            // registers, or a pointer to a copy that it may overwrite.
            if !pt.is_aggregate() || pass.llty.contains("byval") {
                call_args.push(format!("{}{} {val}", pass.llty, self.c_extension(pt)));
                continue;
            }
            let copy = self.vreg();
            let _ = writeln!(out, "  {copy} = alloca {}", self.ng_reg_buffer(pt));
            self.need("llvm.memcpy.p0.p0.i64", "void @llvm.memcpy.p0.p0.i64(ptr, ptr, i64, i1)");
            let _ = writeln!(
                out,
                "  call void @llvm.memcpy.p0.p0.i64(ptr align 8 {copy}, ptr align {} {val}, i64 {}, i1 false)",
                pt.align(&self.cabi),
                pt.elem_size(&self.cabi)
            );
            if pass.in_registers {
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = load {}, ptr {copy}, align 8", pass.llty);
                call_args.push(format!("{} {r}", pass.llty));
            } else {
                call_args.push(format!("ptr {copy}"));
            }
        }
        let ir_ret = sig.ret_llty.as_str();
        if let Some(sym) = decl_sym {
            self.need(sym, &format!("{cconv}{ir_ret} @{sym}({})", sig.param_list()));
        }
        if let Some(ty) = &sig.ret_regs {
            let r = self.vreg();
            let slot = self.vreg();
            let _ = writeln!(out, "  {r} = call {cconv}{ty} {callee_ref}({})", call_args.join(", "));
            let _ = writeln!(out, "  {slot} = alloca {}", self.ng_reg_buffer(&ret_ty));
            let _ = writeln!(out, "  store {ty} {r}, ptr {slot}, align 8");
            return (slot, ret_ty);
        }
        if sig.sret.is_some() {
            let _ = writeln!(
                out,
                "  call {cconv}void {callee_ref}({})",
                call_args.join(", ")
            );
            return (res_slot.unwrap(), ret_ty);
        }
        if matches!(ret_ty, NativeTy::Void) {
            let _ = writeln!(
                out,
                "  call {cconv}void {callee_ref}({})",
                call_args.join(", ")
            );
            return ("0".into(), NativeTy::Void);
        }
        let r = self.vreg();
        let _ = writeln!(
            out,
            "  {r} = call {cconv}{ir_ret} {callee_ref}({})",
            call_args.join(", ")
        );
        (r, ret_ty)
    }

    pub(crate) fn declare_nogc_extern(&mut self, ef: &ExternFn) -> Result<(NativeTy, Vec<NativeTy>), String> {
        let ret_ty = if matches!(ef.ret, Type::Unknown | Type::Nil) {
            NativeTy::Void
        } else {
            NativeTy::from_ast(&ef.ret, &self.cabi)?
        };
        let ptys = ef
            .params
            .iter()
            .map(|p| NativeTy::from_ast(&p.ty, &self.cabi))
            .collect::<Result<Vec<_>, _>>()?;
        let abi = self.extern_abis.get(&ef.name).map(|s| s.as_str());
        let cconv = Self::ll_cconv(abi);
        let sig = self.ng_signature(abi, &ret_ty, &ptys);
        self.need(
            &ef.name,
            &format!("{cconv}{} @{}({})", sig.ret_llty, ef.name, sig.param_list()),
        );
        Ok((ret_ty, ptys))
    }

    fn ng_call(
        &mut self,
        callee: &Expr,
        args: &[Expr],
        _hint: Option<&NativeTy>,
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        let name = match callee {
            Expr::Ident(name) => name,
            _ => {
                if let Some((abi, params, ret)) = Self::ng_resolve_fnptr(callee, &ctx.var_types) {
                    return self.ng_call_fnptr(
                        callee,
                        "fn_table",
                        abi.as_deref(),
                        &params,
                        &ret,
                        args,
                        ctx,
                        out,
                    );
                }
                return Err("@nogc: indirect calls require a local function pointer or typed dispatch table".into());
            }
        };
        if (name == "likely" || name == "unlikely") && args.len() == 1 {
            let (v, ty) = self.ng_expr(&args[0], Some(&NativeTy::Bool), ctx, out)?;
            let c1 = self.ng_to_i1(&v, &ty, out)?;
            self.need("llvm.expect.i1", "i1 @llvm.expect.i1(i1, i1)");
            let expected = if name == "likely" { "true" } else { "false" };
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call i1 @llvm.expect.i1(i1 {c1}, i1 {expected})");
            return Ok((r, NativeTy::Bool));
        }
        if name == "slice" && args.len() == 2 {
            let (pv, pt) = self.ng_expr(&args[0], None, ctx, out)?;
            let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
            let (lv, lt) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
            let len64 = self.ng_coerce(&lv, &lt, &NativeTy::I64, out)?;
            let elem = match _hint {
                Some(NativeTy::Slice(el)) => (**el).clone(),
                _ => match pt {
                    NativeTy::Ptr(Some(inner)) => *inner,
                    _ => NativeTy::U8,
                },
            };
            let s0 = self.vreg();
            let s1 = self.vreg();
            let _ = writeln!(out, "  {s0} = insertvalue {{ ptr, i64 }} zeroinitializer, ptr {p}, 0");
            let _ = writeln!(out, "  {s1} = insertvalue {{ ptr, i64 }} {s0}, i64 {len64}, 1");
            return Ok((s1, NativeTy::Slice(Box::new(elem))));
        }
        if name == "len" && args.len() == 1 {
            if let Ok(NativeTy::Slice(_)) = self.ng_infer_ty(&args[0], ctx) {
                let (sv, _) = self.ng_expr(&args[0], None, ctx, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = extractvalue {{ ptr, i64 }} {sv}, 1");
                return Ok((r, NativeTy::I64));
            }
            if let Ok(NativeTy::Array(_, n)) = self.ng_infer_ty(&args[0], ctx) {
                return Ok((n.to_string(), NativeTy::I64));
            }
        }
        if !self.fns.contains_key(name)
            && !self.externs.contains_key(name)
            && self.cabi.get(name).is_none()
            && name != "int"
            && name != "float"
        {
            if let Some(Type::FnPtr {
                abi, params, ret, ..
            }) = ctx.var_types.get(name).cloned()
            {
                return self.ng_call_fnptr(
                    callee,
                    name,
                    abi.as_deref(),
                    &params,
                    &ret,
                    args,
                    ctx,
                    out,
                );
            }
        }
        if name == "int" && args.len() == 1 {
            let (v, fty) = self.ng_expr(&args[0], None, ctx, out)?;
            let cv = self.ng_coerce(&v, &fty, &NativeTy::I64, out)?;
            return Ok((cv, NativeTy::I64));
        }
        if name == "float" && args.len() == 1 {
            let (v, fty) = self.ng_expr(&args[0], None, ctx, out)?;
            let cv = self.ng_coerce(&v, &fty, &NativeTy::F64, out)?;
            return Ok((cv, NativeTy::F64));
        }
        if self.cabi.get(name).is_some() {
            let nty = NativeTy::Struct(name.clone());
            let slot = self.vreg();
            let _ = writeln!(
                out,
                "  {slot} = alloca {}, align {}",
                nty.slot_llty(&self.cabi),
                nty.align(&self.cabi)
            );
            let call_e = Expr::Call {
                callee: Box::new(Expr::Ident(name.clone())),
                args: args.to_vec(),
            };
            self.ng_init_slot(&slot, &nty, &call_e, ctx, out)?;
            return Ok((slot, nty));
        }
        if let Some(f) = self.fns.get(name).cloned() {
            if args.len() != f.params.len() {
                return Err(format!(
                    "@nogc: '{}' expects {} arg(s), got {}",
                    name,
                    f.params.len(),
                    args.len()
                ));
            }
            let sym = Self::nogc_sym(name);
            let ret_ty = if matches!(f.ret, Type::Unknown | Type::Nil) {
                NativeTy::Void
            } else {
                NativeTy::from_ast(&f.ret, &self.cabi)?
            };
            let mut eval_args = Vec::with_capacity(args.len());
            for (a, p) in args.iter().zip(f.params.iter()) {
                let pt = NativeTy::from_ast(&p.ty, &self.cabi)?;
                let (av, aty) = self.ng_expr(a, Some(&pt), ctx, out)?;
                let cv = if pt.is_aggregate() {
                    av
                } else {
                    self.ng_coerce(&av, &aty, &pt, out)?
                };
                eval_args.push((cv, pt));
            }
            return Ok(self.ng_finish_abi_call(
                &format!("@{sym}"),
                Some(&sym),
                f.abi.as_deref(),
                ret_ty,
                eval_args,
                out,
            ));
        }
        if let Some(ef) = self.externs.get(name).cloned() {
            if args.len() != ef.params.len() {
                return Err(format!(
                    "@nogc: extern '{}' expects {} arg(s), got {}",
                    name,
                    ef.params.len(),
                    args.len()
                ));
            }
            let (ret_ty, ptys) = self.declare_nogc_extern(&ef)?;
            let mut eval_args = Vec::with_capacity(args.len());
            for (a, pt) in args.iter().zip(ptys.iter()) {
                let (av, aty) = self.ng_expr(a, Some(pt), ctx, out)?;
                let cv = if pt.is_aggregate() {
                    av
                } else {
                    self.ng_coerce(&av, &aty, pt, out)?
                };
                eval_args.push((cv, pt.clone()));
            }
            let abi = self.extern_abis.get(&ef.name).cloned();
            return Ok(self.ng_finish_abi_call(
                &format!("@{}", ef.name),
                Some(&ef.name),
                abi.as_deref(),
                ret_ty,
                eval_args,
                out,
            ));
        }
        Err(format!("@nogc: unknown function '{name}'"))
    }

    fn ng_method(
        &mut self,
        obj: &Expr,
        name: &str,
        args: &[Expr],
        _hint: Option<&NativeTy>,
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        if let Expr::Ident(m) = obj {
            if m == "mem" {
                return self.ng_mem_call(name, args, ctx, out);
            }
            if m == "atomic" {
                return self.ng_atomic_call(name, args, ctx, out);
            }
            if m == "math" {
                return self.ng_math_call(name, args, ctx, out);
            }
            if m == "simd" {
                return self.ng_simd_call(name, args, ctx, out);
            }
            if m == "bits" {
                return self.ng_bits_call(name, args, ctx, out);
            }
            if m == "arena" {
                return self.ng_arena_call(name, args, ctx, out);
            }
            if m == "sync" {
                return self.ng_sync_call(name, args, ctx, out);
            }
            if m == "parallel" && name == "for_range" {
                if args.len() != 4 {
                    return Err("@nogc: parallel.for_range expects 4 args (start, end, fn_ptr, ctx)".into());
                }
                self.need("lumen_raw_parallel_for", "void @lumen_raw_parallel_for(i64, i64, ptr, ptr)");
                let (s, st) = self.ng_expr(&args[0], Some(&NativeTy::I64), ctx, out)?;
                let s64 = self.ng_coerce(&s, &st, &NativeTy::I64, out)?;
                let (e, et) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let e64 = self.ng_coerce(&e, &et, &NativeTy::I64, out)?;
                let (f, ft) = self.ng_expr(&args[2], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let fp = self.ng_coerce(&f, &ft, &NativeTy::Ptr(None), out)?;
                let (c, ct) = self.ng_expr(&args[3], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let cp = self.ng_coerce(&c, &ct, &NativeTy::Ptr(None), out)?;
                let _ = writeln!(out, "  call void @lumen_raw_parallel_for(i64 {s64}, i64 {e64}, ptr {fp}, ptr {cp})");
                return Ok(("0".into(), NativeTy::Void));
            }
            if m == "thread" {
                return self.ng_thread_call(name, args, ctx, out);
            }
            if crate::builtins::is_module(m)
                && !ctx.locals.contains_key(m)
                && !self.statics.contains_key(m)
            {
                return Err(format!(
                    "@nogc: module call '{m}.{name}' has no unboxed native implementation"
                ));
            }
        }
        if let Some(sname) = self.ng_recv_struct(obj, ctx) {
            if let Some(m) = self.methods.get(&(sname.clone(), name.to_string())).cloned() {
                if args.len() + 1 != m.params.len() {
                    return Err(format!(
                        "@nogc: {sname}.{name} expects {} arg(s), got {}",
                        m.params.len().saturating_sub(1),
                        args.len()
                    ));
                }
                let sym = Self::nogc_msym(&sname, name);
                let ret_ty = if matches!(m.ret, Type::Unknown | Type::Nil) {
                    NativeTy::Void
                } else {
                    NativeTy::from_ast(&m.ret, &self.cabi)?
                };
                let self_ty = NativeTy::Ptr(Some(Box::new(NativeTy::Struct(sname.clone()))));
                let (sv, sty) = if let Expr::Ident(vn) = obj {
                    if let Some((slot, vty)) = ctx.locals.get(vn).cloned() {
                        if vty.is_aggregate() {
                            (slot, self_ty.clone())
                        } else {
                            let r = self.vreg();
                            let _ = writeln!(out, "  {r} = load ptr, ptr {slot}, align 8");
                            (r, self_ty.clone())
                        }
                    } else {
                        self.ng_expr(obj, Some(&self_ty), ctx, out)?
                    }
                } else {
                    self.ng_expr(obj, Some(&self_ty), ctx, out)?
                };
                let sc = self.ng_coerce(&sv, &sty, &self_ty, out)?;
                let mut eval_args = vec![(sc, NativeTy::Ptr(None))];
                for (a, p) in args.iter().zip(m.params.iter().skip(1)) {
                    let pt = NativeTy::from_ast(&p.ty, &self.cabi)?;
                    let (av, aty) = self.ng_expr(a, Some(&pt), ctx, out)?;
                    let cv = if pt.is_aggregate() {
                        av
                    } else {
                        self.ng_coerce(&av, &aty, &pt, out)?
                    };
                    eval_args.push((cv, pt));
                }
                return Ok(self.ng_finish_abi_call(
                    &format!("@{sym}"),
                    Some(&sym),
                    m.abi.as_deref(),
                    ret_ty,
                    eval_args,
                    out,
                ));
            }
        }
        Err(format!("@nogc: unsupported method call '.{name}'"))
    }

    fn ng_mem_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        match name {
            "null" => Ok(("null".into(), NativeTy::Ptr(None))),
            "fence" => {
                out.push_str("  fence seq_cst\n");
                Ok(("0".into(), NativeTy::Void))
            }
            "alloc" => {
                self.need("malloc", "ptr @malloc(i64)");
                let (sz, ty) = self.ng_expr(&args[0], Some(&NativeTy::I64), ctx, out)?;
                let sz64 = self.ng_coerce(&sz, &ty, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr @malloc(i64 {sz64})");
                Ok((r, NativeTy::Ptr(None)))
            }
            "free" => {
                self.need("free", "void @free(ptr)");
                let (pv, pty) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pty, &NativeTy::Ptr(None), out)?;
                let _ = writeln!(out, "  call void @free(ptr {p})");
                Ok(("0".into(), NativeTy::Void))
            }
            "alloc_aligned" if args.len() == 2 => {
                self.need("lumen_raw_mem_alloc_aligned", "ptr @lumen_raw_mem_alloc_aligned(i64, i64)");
                let (sv, st) = self.ng_expr(&args[0], Some(&NativeTy::I64), ctx, out)?;
                let s64 = self.ng_coerce(&sv, &st, &NativeTy::I64, out)?;
                let (av, at) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let a64 = self.ng_coerce(&av, &at, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr @lumen_raw_mem_alloc_aligned(i64 {s64}, i64 {a64})");
                Ok((r, NativeTy::Ptr(None)))
            }
            "free_aligned" if args.len() == 1 => {
                self.need("lumen_raw_mem_free_aligned", "void @lumen_raw_mem_free_aligned(ptr)");
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let _ = writeln!(out, "  call void @lumen_raw_mem_free_aligned(ptr {p})");
                Ok(("0".into(), NativeTy::Void))
            }
            "realloc" if args.len() == 2 => {
                self.need("lumen_raw_mem_realloc", "ptr @lumen_raw_mem_realloc(ptr, i64)");
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let (sv, st) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let s64 = self.ng_coerce(&sv, &st, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr @lumen_raw_mem_realloc(ptr {p}, i64 {s64})");
                Ok((r, NativeTy::Ptr(None)))
            }
            "cmp" if args.len() == 3 => {
                self.need("lumen_raw_mem_cmp", "i64 @lumen_raw_mem_cmp(ptr, ptr, i64)");
                let (av, at) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let ap = self.ng_coerce(&av, &at, &NativeTy::Ptr(None), out)?;
                let (bv, bt) = self.ng_expr(&args[1], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let bp = self.ng_coerce(&bv, &bt, &NativeTy::Ptr(None), out)?;
                let (nv, nt) = self.ng_expr(&args[2], Some(&NativeTy::I64), ctx, out)?;
                let n64 = self.ng_coerce(&nv, &nt, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_raw_mem_cmp(ptr {ap}, ptr {bp}, i64 {n64})");
                Ok((r, NativeTy::I64))
            }
            "virtual_alloc" if args.len() == 2 => {
                self.need("lumen_raw_mem_virtual_alloc", "ptr @lumen_raw_mem_virtual_alloc(i64, i64)");
                let (sv, st) = self.ng_expr(&args[0], Some(&NativeTy::I64), ctx, out)?;
                let s64 = self.ng_coerce(&sv, &st, &NativeTy::I64, out)?;
                let (pv, pt) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let p64 = self.ng_coerce(&pv, &pt, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr @lumen_raw_mem_virtual_alloc(i64 {s64}, i64 {p64})");
                Ok((r, NativeTy::Ptr(None)))
            }
            "virtual_free" if args.len() == 2 => {
                self.need("lumen_raw_mem_virtual_free", "void @lumen_raw_mem_virtual_free(ptr, i64)");
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let (sv, st) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let s64 = self.ng_coerce(&sv, &st, &NativeTy::I64, out)?;
                let _ = writeln!(out, "  call void @lumen_raw_mem_virtual_free(ptr {p}, i64 {s64})");
                Ok(("0".into(), NativeTy::Void))
            }
            "protect" if args.len() == 3 => {
                self.need("lumen_raw_mem_protect", "i32 @lumen_raw_mem_protect(ptr, i64, i64)");
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let (sv, st) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let s64 = self.ng_coerce(&sv, &st, &NativeTy::I64, out)?;
                let (rv, rt) = self.ng_expr(&args[2], Some(&NativeTy::I64), ctx, out)?;
                let r64 = self.ng_coerce(&rv, &rt, &NativeTy::I64, out)?;
                let i = self.vreg();
                let b = self.vreg();
                let _ = writeln!(out, "  {i} = call i32 @lumen_raw_mem_protect(ptr {p}, i64 {s64}, i64 {r64})");
                let _ = writeln!(out, "  {b} = icmp ne i32 {i}, 0");
                Ok((b, NativeTy::Bool))
            }
            "mmap_ro" if args.len() == 1 => {
                self.need("lumen_raw_mem_mmap_ro", "ptr @lumen_raw_mem_mmap_ro(ptr)");
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr @lumen_raw_mem_mmap_ro(ptr {p})");
                Ok((r, NativeTy::Ptr(None)))
            }
            "mmap_rw" if args.len() == 2 => {
                self.need("lumen_raw_mem_mmap_rw", "ptr @lumen_raw_mem_mmap_rw(ptr, i64)");
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let (sv, st) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let s64 = self.ng_coerce(&sv, &st, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr @lumen_raw_mem_mmap_rw(ptr {p}, i64 {s64})");
                Ok((r, NativeTy::Ptr(None)))
            }
            "mmap_size" if args.len() == 1 => {
                self.need("lumen_raw_mem_mmap_size", "i64 @lumen_raw_mem_mmap_size(ptr)");
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_raw_mem_mmap_size(ptr {p})");
                Ok((r, NativeTy::I64))
            }
            "munmap" if args.len() == 1 => {
                self.need("lumen_raw_mem_munmap", "void @lumen_raw_mem_munmap(ptr)");
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let _ = writeln!(out, "  call void @lumen_raw_mem_munmap(ptr {p})");
                Ok(("0".into(), NativeTy::Void))
            }
            "alloc_with" if args.len() == 2 => {
                let (fv, ft) = self.ng_expr(&args[0], Some(&NativeTy::FnPtr), ctx, out)?;
                let fp = self.ng_coerce(&fv, &ft, &NativeTy::Ptr(None), out)?;
                let (sv, st) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let s64 = self.ng_coerce(&sv, &st, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr {fp}(i64 {s64})");
                Ok((r, NativeTy::Ptr(None)))
            }
            "free_with" if args.len() == 2 => {
                let (fv, ft) = self.ng_expr(&args[0], Some(&NativeTy::FnPtr), ctx, out)?;
                let fp = self.ng_coerce(&fv, &ft, &NativeTy::Ptr(None), out)?;
                let (pv, pt) = self.ng_expr(&args[1], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let _ = writeln!(out, "  call void {fp}(ptr {p})");
                Ok(("0".into(), NativeTy::Void))
            }
            "copy" => {
                let (d, dt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let dp = self.ng_coerce(&d, &dt, &NativeTy::Ptr(None), out)?;
                let (s, st) = self.ng_expr(&args[1], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let sp = self.ng_coerce(&s, &st, &NativeTy::Ptr(None), out)?;
                let (n, nt) = self.ng_expr(&args[2], Some(&NativeTy::I64), ctx, out)?;
                let n64 = self.ng_coerce(&n, &nt, &NativeTy::I64, out)?;
                self.need(
                    "llvm.memmove.p0.p0.i64",
                    "void @llvm.memmove.p0.p0.i64(ptr, ptr, i64, i1)",
                );
                let _ = writeln!(
                    out,
                    "  call void @llvm.memmove.p0.p0.i64(ptr {dp}, ptr {sp}, i64 {n64}, i1 false)"
                );
                Ok(("0".into(), NativeTy::Void))
            }
            "set" => {
                let (d, dt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let dp = self.ng_coerce(&d, &dt, &NativeTy::Ptr(None), out)?;
                let (b, bt) = self.ng_expr(&args[1], Some(&NativeTy::U8), ctx, out)?;
                let b8 = self.ng_coerce(&b, &bt, &NativeTy::U8, out)?;
                let (n, nt) = self.ng_expr(&args[2], Some(&NativeTy::I64), ctx, out)?;
                let n64 = self.ng_coerce(&n, &nt, &NativeTy::I64, out)?;
                self.need("llvm.memset.p0.i64", "void @llvm.memset.p0.i64(ptr, i8, i64, i1)");
                let _ = writeln!(
                    out,
                    "  call void @llvm.memset.p0.i64(ptr {dp}, i8 {b8}, i64 {n64}, i1 false)"
                );
                Ok(("0".into(), NativeTy::Void))
            }
            "zero" => {
                let (d, dt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let dp = self.ng_coerce(&d, &dt, &NativeTy::Ptr(None), out)?;
                let (n, nt) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let n64 = self.ng_coerce(&n, &nt, &NativeTy::I64, out)?;
                self.need("llvm.memset.p0.i64", "void @llvm.memset.p0.i64(ptr, i8, i64, i1)");
                let _ = writeln!(
                    out,
                    "  call void @llvm.memset.p0.i64(ptr {dp}, i8 0, i64 {n64}, i1 false)"
                );
                Ok(("0".into(), NativeTy::Void))
            }
            "ptr_add" => {
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let (ov, ot) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let o64 = self.ng_coerce(&ov, &ot, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = getelementptr i8, ptr {p}, i64 {o64}");
                Ok((r, NativeTy::Ptr(None)))
            }
            "ptr_sub" => {
                let (av, at) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let ap = self.ng_coerce(&av, &at, &NativeTy::Ptr(None), out)?;
                let (bv, bt) = self.ng_expr(&args[1], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let bp = self.ng_coerce(&bv, &bt, &NativeTy::Ptr(None), out)?;
                let ai = self.vreg();
                let bi = self.vreg();
                let r = self.vreg();
                let _ = writeln!(out, "  {ai} = ptrtoint ptr {ap} to i64");
                let _ = writeln!(out, "  {bi} = ptrtoint ptr {bp} to i64");
                let _ = writeln!(out, "  {r} = sub i64 {ai}, {bi}");
                Ok((r, NativeTy::I64))
            }
            _ => {
                if let Some(ty_s) = name.strip_prefix("vread_").or_else(|| name.strip_prefix("read_"))
                {
                    let vol = if name.starts_with("vread_") {
                        " volatile"
                    } else {
                        ""
                    };
                    let align = if name.starts_with("vread_") {
                        ""
                    } else {
                        ", align 1"
                    };
                    let (pv, pt) =
                        self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                    let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                    let nty = match ty_s {
                        "i8" => NativeTy::I8,
                        "u8" => NativeTy::U8,
                        "i16" => NativeTy::I16,
                        "u16" => NativeTy::U16,
                        "i32" => NativeTy::I32,
                        "u32" => NativeTy::U32,
                        "i64" => NativeTy::I64,
                        "u64" => NativeTy::U64,
                        "f32" => NativeTy::F32,
                        "f64" => NativeTy::F64,
                        "ptr" => NativeTy::Ptr(None),
                        _ => return Err(format!("@nogc: unknown mem.{name}")),
                    };
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = load{vol} {}, ptr {p}{align}", nty.llty());
                    return Ok((r, nty));
                }
                if let Some(ty_s) = name
                    .strip_prefix("vwrite_")
                    .or_else(|| name.strip_prefix("write_"))
                {
                    let vol = if name.starts_with("vwrite_") {
                        " volatile"
                    } else {
                        ""
                    };
                    let align = if name.starts_with("vwrite_") {
                        ""
                    } else {
                        ", align 1"
                    };
                    let (pv, pt) =
                        self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                    let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                    let nty = match ty_s {
                        "i8" => NativeTy::I8,
                        "u8" => NativeTy::U8,
                        "i16" => NativeTy::I16,
                        "u16" => NativeTy::U16,
                        "i32" => NativeTy::I32,
                        "u32" => NativeTy::U32,
                        "i64" => NativeTy::I64,
                        "u64" => NativeTy::U64,
                        "f32" => NativeTy::F32,
                        "f64" => NativeTy::F64,
                        "ptr" => NativeTy::Ptr(None),
                        _ => return Err(format!("@nogc: unknown mem.{name}")),
                    };
                    let (vv, vt) = self.ng_expr(&args[1], Some(&nty), ctx, out)?;
                    let val = self.ng_coerce(&vv, &vt, &nty, out)?;
                    let _ = writeln!(out, "  store{vol} {} {val}, ptr {p}{align}", nty.llty());
                    return Ok(("0".into(), NativeTy::Void));
                }
                Err(format!("@nogc: unsupported mem.{name}"))
            }
        }
    }

    fn ng_arena_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        match name {
            "new" if args.len() == 1 => {
                self.need("lumen_raw_arena_new", "ptr @lumen_raw_arena_new(i64)");
                let (cv, ct) = self.ng_expr(&args[0], Some(&NativeTy::I64), ctx, out)?;
                let c64 = self.ng_coerce(&cv, &ct, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr @lumen_raw_arena_new(i64 {c64})");
                Ok((r, NativeTy::Ptr(None)))
            }
            "alloc" if args.len() == 2 => {
                self.need("lumen_raw_arena_alloc", "ptr @lumen_raw_arena_alloc(ptr, i64)");
                let (av, at) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let ap = self.ng_coerce(&av, &at, &NativeTy::Ptr(None), out)?;
                let (sv, st) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let s64 = self.ng_coerce(&sv, &st, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr @lumen_raw_arena_alloc(ptr {ap}, i64 {s64})");
                Ok((r, NativeTy::Ptr(None)))
            }
            "reset" if args.len() == 1 => {
                self.need("lumen_raw_arena_reset", "void @lumen_raw_arena_reset(ptr)");
                let (av, at) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let ap = self.ng_coerce(&av, &at, &NativeTy::Ptr(None), out)?;
                let _ = writeln!(out, "  call void @lumen_raw_arena_reset(ptr {ap})");
                Ok(("0".into(), NativeTy::Void))
            }
            "used" if args.len() == 1 => {
                self.need("lumen_raw_arena_used", "i64 @lumen_raw_arena_used(ptr)");
                let (av, at) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let ap = self.ng_coerce(&av, &at, &NativeTy::Ptr(None), out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_raw_arena_used(ptr {ap})");
                Ok((r, NativeTy::I64))
            }
            "free" if args.len() == 1 => {
                self.need("lumen_raw_arena_free", "void @lumen_raw_arena_free(ptr)");
                let (av, at) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let ap = self.ng_coerce(&av, &at, &NativeTy::Ptr(None), out)?;
                let _ = writeln!(out, "  call void @lumen_raw_arena_free(ptr {ap})");
                Ok(("0".into(), NativeTy::Void))
            }
            _ => Err(format!("@nogc: unknown or arity-mismatched arena.{name}")),
        }
    }

    fn ng_thread_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        match name {
            "spawn" if args.len() == 2 => {
                self.need("lumen_raw_thread_spawn", "i64 @lumen_raw_thread_spawn(ptr, i64)");
                let (f, ft) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let fp = self.ng_coerce(&f, &ft, &NativeTy::Ptr(None), out)?;
                let (a, at) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let a64 = self.ng_coerce(&a, &at, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_raw_thread_spawn(ptr {fp}, i64 {a64})");
                Ok((r, NativeTy::I64))
            }
            "join" if args.len() == 1 => {
                self.need("lumen_raw_thread_join", "i64 @lumen_raw_thread_join(i64)");
                let (h, ht) = self.ng_expr(&args[0], Some(&NativeTy::I64), ctx, out)?;
                let h64 = self.ng_coerce(&h, &ht, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_raw_thread_join(i64 {h64})");
                Ok((r, NativeTy::I64))
            }
            "cpu_count" if args.is_empty() => {
                self.need("lumen_hw_cpu_count", "i64 @lumen_hw_cpu_count()");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_hw_cpu_count()");
                Ok((r, NativeTy::I64))
            }
            "current_id" if args.is_empty() => {
                self.need("lumen_raw_thread_current_id", "i64 @lumen_raw_thread_current_id()");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_raw_thread_current_id()");
                Ok((r, NativeTy::I64))
            }
            "yield" if args.is_empty() => {
                self.need("lumen_raw_thread_yield", "void @lumen_raw_thread_yield()");
                out.push_str("  call void @lumen_raw_thread_yield()\n");
                Ok(("0".into(), NativeTy::Void))
            }
            "sleep_ms" if args.len() == 1 => {
                self.need("lumen_raw_thread_sleep_ms", "void @lumen_raw_thread_sleep_ms(i64)");
                let (mv, mt) = self.ng_expr(&args[0], Some(&NativeTy::I64), ctx, out)?;
                let m64 = self.ng_coerce(&mv, &mt, &NativeTy::I64, out)?;
                let _ = writeln!(out, "  call void @lumen_raw_thread_sleep_ms(i64 {m64})");
                Ok(("0".into(), NativeTy::Void))
            }
            _ => Err(format!("@nogc: unsupported thread.{name}")),
        }
    }

    fn ng_sync_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        match name {
            "mutex_new" if args.is_empty() => {
                self.need("lumen_raw_sync_mutex_new", "ptr @lumen_raw_sync_mutex_new()");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr @lumen_raw_sync_mutex_new()");
                Ok((r, NativeTy::Ptr(None)))
            }
            "spinlock_new" if args.is_empty() => {
                self.need("lumen_raw_sync_spinlock_new", "ptr @lumen_raw_sync_spinlock_new()");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr @lumen_raw_sync_spinlock_new()");
                Ok((r, NativeTy::Ptr(None)))
            }
            "barrier_new" if args.len() == 1 => {
                self.need("lumen_raw_sync_barrier_new", "ptr @lumen_raw_sync_barrier_new(i64)");
                let (cv, ct) = self.ng_expr(&args[0], Some(&NativeTy::I64), ctx, out)?;
                let c64 = self.ng_coerce(&cv, &ct, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call ptr @lumen_raw_sync_barrier_new(i64 {c64})");
                Ok((r, NativeTy::Ptr(None)))
            }
            "mutex_lock" | "mutex_unlock" | "mutex_free" | "spinlock_lock"
            | "spinlock_unlock" | "spinlock_free" | "barrier_wait" | "barrier_free"
                if args.len() == 1 =>
            {
                let sym = format!("lumen_raw_sync_{name}");
                self.need(&sym, &format!("void @{sym}(ptr)"));
                let (hv, ht) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let hp = self.ng_coerce(&hv, &ht, &NativeTy::Ptr(None), out)?;
                let _ = writeln!(out, "  call void @{sym}(ptr {hp})");
                Ok(("0".into(), NativeTy::Void))
            }
            _ => Err(format!("@nogc: unsupported sync.{name} (unboxed @nogc supports mutex/spinlock/barrier)")),
        }
    }

    fn ng_atomic_width_from_name(name: &str) -> NativeTy {
        let base = Self::ng_atomic_split_order(name).0;
        if base.ends_with("_i8") {
            NativeTy::I8
        } else if base.ends_with("_u8") {
            NativeTy::U8
        } else if base.ends_with("_i16") {
            NativeTy::I16
        } else if base.ends_with("_u16") {
            NativeTy::U16
        } else if base.ends_with("_i32") {
            NativeTy::I32
        } else if base.ends_with("_u32") {
            NativeTy::U32
        } else if base.ends_with("_u64") {
            NativeTy::U64
        } else if base.ends_with("_i128") {
            NativeTy::I128
        } else if base.ends_with("_u128") {
            NativeTy::U128
        } else {
            NativeTy::I64
        }
    }

    fn ng_atomic_split_order(name: &str) -> (&str, Option<&'static str>) {
        if let Some(b) = name.strip_suffix("_relaxed") {
            (b, Some("monotonic"))
        } else if let Some(b) = name.strip_suffix("_acquire") {
            (b, Some("acquire"))
        } else if let Some(b) = name.strip_suffix("_release") {
            (b, Some("release"))
        } else if let Some(b) = name.strip_suffix("_acq_rel") {
            (b, Some("acq_rel"))
        } else if let Some(b) = name.strip_suffix("_seq_cst") {
            (b, Some("seq_cst"))
        } else {
            (name, None)
        }
    }

    fn ng_atomic_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        match name {
            "fence_relaxed" => {
                // compiler_fence-equivalent or monotonic fence (no LLVM fence instruction for monotonic)
                out.push_str("  fence acquire\n");
                return Ok(("0".into(), NativeTy::Void));
            }
            "fence_acquire" => {
                out.push_str("  fence acquire\n");
                return Ok(("0".into(), NativeTy::Void));
            }
            "fence_release" => {
                out.push_str("  fence release\n");
                return Ok(("0".into(), NativeTy::Void));
            }
            "fence_acq_rel" => {
                out.push_str("  fence acq_rel\n");
                return Ok(("0".into(), NativeTy::Void));
            }
            "fence_seq_cst" | "fence" => {
                out.push_str("  fence seq_cst\n");
                return Ok(("0".into(), NativeTy::Void));
            }
            _ => {}
        }
        let (base, explicit_ord) = Self::ng_atomic_split_order(name);
        let wty = Self::ng_atomic_width_from_name(name);
        let align = wty.align(&self.cabi);
        let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
        let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;

        // 128-bit atomics route through `lumen_raw_atomic_*_128` using split (lo, hi)
        // so Windows x64 GNU never fails to link missing `__atomic_*_16`.
        if matches!(wty, NativeTy::I128 | NativeTy::U128) {
            let split_128 = |v: &str, out: &mut String, s: &mut LlvmGen| -> (String, String) {
                let lo = s.vreg();
                let sh = s.vreg();
                let hi = s.vreg();
                let _ = writeln!(out, "  {lo} = trunc i128 {v} to i64");
                let _ = writeln!(out, "  {sh} = lshr i128 {v}, 64");
                let _ = writeln!(out, "  {hi} = trunc i128 {sh} to i64");
                (lo, hi)
            };
            let join_128 = |lo_p: &str, hi_p: &str, out: &mut String, s: &mut LlvmGen| -> String {
                let lo = s.vreg();
                let hi = s.vreg();
                let lo128 = s.vreg();
                let hi128 = s.vreg();
                let hi_sh = s.vreg();
                let joined = s.vreg();
                let _ = writeln!(out, "  {lo} = load i64, ptr {lo_p}, align 8");
                let _ = writeln!(out, "  {hi} = load i64, ptr {hi_p}, align 8");
                let _ = writeln!(out, "  {lo128} = zext i64 {lo} to i128");
                let _ = writeln!(out, "  {hi128} = zext i64 {hi} to i128");
                let _ = writeln!(out, "  {hi_sh} = shl i128 {hi128}, 64");
                let _ = writeln!(out, "  {joined} = or i128 {hi_sh}, {lo128}");
                joined
            };
            if base.starts_with("load_") {
                self.need("lumen_raw_atomic_load_128", "void @lumen_raw_atomic_load_128(ptr, ptr, ptr)");
                let lop = self.vreg();
                let hip = self.vreg();
                let _ = writeln!(out, "  {lop} = alloca i64, align 8");
                let _ = writeln!(out, "  {hip} = alloca i64, align 8");
                let _ = writeln!(out, "  call void @lumen_raw_atomic_load_128(ptr {p}, ptr {lop}, ptr {hip})");
                return Ok((join_128(&lop, &hip, out, self), wty));
            }
            if base.starts_with("store_") {
                self.need("lumen_raw_atomic_store_128", "void @lumen_raw_atomic_store_128(ptr, i64, i64)");
                let (vv, vt) = self.ng_expr(&args[1], Some(&wty), ctx, out)?;
                let val = self.ng_coerce(&vv, &vt, &wty, out)?;
                let (vlo, vhi) = split_128(&val, out, self);
                let _ = writeln!(out, "  call void @lumen_raw_atomic_store_128(ptr {p}, i64 {vlo}, i64 {vhi})");
                return Ok(("0".into(), NativeTy::Void));
            }
            if base.starts_with("cas_") {
                self.need("lumen_raw_atomic_cas_128", "i32 @lumen_raw_atomic_cas_128(ptr, i64, i64, i64, i64)");
                let (ev, et) = self.ng_expr(&args[1], Some(&wty), ctx, out)?;
                let exp = self.ng_coerce(&ev, &et, &wty, out)?;
                let (dv, dt) = self.ng_expr(&args[2], Some(&wty), ctx, out)?;
                let des = self.ng_coerce(&dv, &dt, &wty, out)?;
                let (elo, ehi) = split_128(&exp, out, self);
                let (dlo, dhi) = split_128(&des, out, self);
                let i = self.vreg();
                let b = self.vreg();
                let _ = writeln!(out, "  {i} = call i32 @lumen_raw_atomic_cas_128(ptr {p}, i64 {elo}, i64 {ehi}, i64 {dlo}, i64 {dhi})");
                let _ = writeln!(out, "  {b} = icmp ne i32 {i}, 0");
                return Ok((b, NativeTy::Bool));
            }
            let op_id = if base.starts_with("xchg_") {
                0
            } else if base.starts_with("fetch_add_") || base.starts_with("add_") {
                1
            } else if base.starts_with("fetch_sub_") || base.starts_with("sub_") {
                2
            } else if base.starts_with("fetch_and_") {
                3
            } else if base.starts_with("fetch_or_") {
                4
            } else if base.starts_with("fetch_xor_") {
                5
            } else {
                return Err(format!("@nogc: unknown atomic.{name}"));
            };
            self.need("lumen_raw_atomic_rmw_128", "void @lumen_raw_atomic_rmw_128(ptr, i32, i64, i64, ptr, ptr)");
            let (vv, vt) = self.ng_expr(&args[1], Some(&wty), ctx, out)?;
            let val = self.ng_coerce(&vv, &vt, &wty, out)?;
            let (vlo, vhi) = split_128(&val, out, self);
            let lop = self.vreg();
            let hip = self.vreg();
            let _ = writeln!(out, "  {lop} = alloca i64, align 8");
            let _ = writeln!(out, "  {hip} = alloca i64, align 8");
            let _ = writeln!(out, "  call void @lumen_raw_atomic_rmw_128(ptr {p}, i32 {op_id}, i64 {vlo}, i64 {vhi}, ptr {lop}, ptr {hip})");
            return Ok((join_128(&lop, &hip, out, self), wty));
        }

        if base.starts_with("load_") {
            let ord = match explicit_ord {
                Some("release") | Some("acq_rel") => return Err(format!("@nogc: invalid load ordering in atomic.{name}")),
                Some(o) => o,
                None => "acquire",
            };
            let r = self.vreg();
            let _ = writeln!(
                out,
                "  {r} = load atomic {}, ptr {p} {ord}, align {align}",
                wty.llty()
            );
            return Ok((r, wty));
        }
        if base.starts_with("store_") {
            let ord = match explicit_ord {
                Some("acquire") | Some("acq_rel") => return Err(format!("@nogc: invalid store ordering in atomic.{name}")),
                Some(o) => o,
                None => "release",
            };
            let (vv, vt) = self.ng_expr(&args[1], Some(&wty), ctx, out)?;
            let val = self.ng_coerce(&vv, &vt, &wty, out)?;
            let _ = writeln!(
                out,
                "  store atomic {} {val}, ptr {p} {ord}, align {align}",
                wty.llty()
            );
            return Ok(("0".into(), NativeTy::Void));
        }
        if base.starts_with("cas_") {
            let succ_ord = match explicit_ord {
                Some("release") => "release",
                Some("acquire") => "acquire",
                Some("monotonic") => "monotonic",
                Some("seq_cst") => "seq_cst",
                _ => "acq_rel",
            };
            let fail_ord = match succ_ord {
                "monotonic" | "release" => "monotonic",
                "seq_cst" => "seq_cst",
                _ => "acquire",
            };
            let (ev, et) = self.ng_expr(&args[1], Some(&wty), ctx, out)?;
            let exp = self.ng_coerce(&ev, &et, &wty, out)?;
            let (dv, dt) = self.ng_expr(&args[2], Some(&wty), ctx, out)?;
            let des = self.ng_coerce(&dv, &dt, &wty, out)?;
            let pair = self.vreg();
            let _ = writeln!(
                out,
                "  {pair} = cmpxchg ptr {p}, {} {exp}, {} {des} {succ_ord} {fail_ord}, align {align}",
                wty.llty(),
                wty.llty()
            );
            let ok = self.vreg();
            let _ = writeln!(out, "  {ok} = extractvalue {{ {}, i1 }} {pair}, 1", wty.llty());
            return Ok((ok, NativeTy::Bool));
        }
        let op = if base.starts_with("xchg_") {
            "xchg"
        } else if base.starts_with("fetch_add_") || base.starts_with("add_") {
            "add"
        } else if base.starts_with("fetch_sub_") || base.starts_with("sub_") {
            "sub"
        } else if base.starts_with("fetch_and_") {
            "and"
        } else if base.starts_with("fetch_or_") {
            "or"
        } else if base.starts_with("fetch_xor_") {
            "xor"
        } else {
            return Err(format!("@nogc: unknown atomic.{name}"));
        };
        let ord = explicit_ord.unwrap_or("seq_cst");
        let (vv, vt) = self.ng_expr(&args[1], Some(&wty), ctx, out)?;
        let val = self.ng_coerce(&vv, &vt, &wty, out)?;
        let r = self.vreg();
        let _ = writeln!(
            out,
            "  {r} = atomicrmw {op} ptr {p}, {} {val} {ord}, align {align}",
            wty.llty()
        );
        Ok((r, wty))
    }

    fn ng_vec_desc(suffix: &str) -> Option<(NativeTy, usize, &'static str, &'static str)> {
        match suffix {
            "f32x4" => Some((NativeTy::F32, 4, "v4f32", "<4 x float>")),
            "f32x8" => Some((NativeTy::F32, 8, "v8f32", "<8 x float>")),
            "f32x16" => Some((NativeTy::F32, 16, "v16f32", "<16 x float>")),
            "f64x2" => Some((NativeTy::F64, 2, "v2f64", "<2 x double>")),
            "f64x4" => Some((NativeTy::F64, 4, "v4f64", "<4 x double>")),
            "f64x8" => Some((NativeTy::F64, 8, "v8f64", "<8 x double>")),
            "i8x16" => Some((NativeTy::I8, 16, "v16i8", "<16 x i8>")),
            "u8x16" => Some((NativeTy::U8, 16, "v16i8", "<16 x i8>")),
            "i16x8" => Some((NativeTy::I16, 8, "v8i16", "<8 x i16>")),
            "i32x4" => Some((NativeTy::I32, 4, "v4i32", "<4 x i32>")),
            "i32x8" => Some((NativeTy::I32, 8, "v8i32", "<8 x i32>")),
            "i64x4" => Some((NativeTy::I64, 4, "v4i64", "<4 x i64>")),
            "f16x8" => Some((NativeTy::F16, 8, "v8f16", "<8 x half>")),
            "bf16x8" => Some((NativeTy::Bf16, 8, "v8bf16", "<8 x bfloat>")),
            _ => None,
        }
    }

    fn ng_vec_mask_el(el: &NativeTy) -> NativeTy {
        match el {
            NativeTy::F64 | NativeTy::I64 | NativeTy::U64 => NativeTy::I64,
            NativeTy::F16 | NativeTy::Bf16 | NativeTy::I16 | NativeTy::U16 => NativeTy::I16,
            NativeTy::I8 | NativeTy::U8 => NativeTy::I8,
            _ => NativeTy::I32,
        }
    }

    fn ng_simd_vec_ret(name: &str) -> Option<NativeTy> {
        for pfx in [
            "splat_", "load_", "fma_", "min_", "max_", "abs_", "sqrt_", "select_", "shuffle_",
            "insert_", "gather_",
        ] {
            if let Some(s) = name.strip_prefix(pfx) {
                if let Some((el, lanes, _, _)) = Self::ng_vec_desc(s) {
                    return Some(NativeTy::Vec(Box::new(el), lanes));
                }
            }
        }
        for pfx in ["cmp_eq_", "cmp_ne_", "cmp_lt_", "cmp_le_", "cmp_gt_", "cmp_ge_"] {
            if let Some(s) = name.strip_prefix(pfx) {
                if let Some((el, lanes, _, _)) = Self::ng_vec_desc(s) {
                    return Some(NativeTy::Vec(Box::new(Self::ng_vec_mask_el(&el)), lanes));
                }
            }
        }
        if let Some(s) = name
            .strip_prefix("hsum_")
            .or_else(|| name.strip_prefix("extract_"))
        {
            if let Some((el, _, _, _)) = Self::ng_vec_desc(s) {
                return Some(el);
            }
        }
        if let Some(s) = name
            .strip_prefix("store_")
            .or_else(|| name.strip_prefix("scatter_"))
        {
            if Self::ng_vec_desc(s).is_some() {
                return Some(NativeTy::Void);
            }
        }
        None
    }

    fn ng_simd_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        if let Some(suffix) = name.strip_prefix("splat_") {
            if let Some((el, lanes, _, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 1 {
                    return Err(format!("@nogc: simd.{name} expects 1 arg"));
                }
                let (v, vt) = self.ng_expr(&args[0], Some(&el), ctx, out)?;
                let cv = self.ng_coerce(&v, &vt, &el, out)?;
                let ins = self.vreg();
                let res = self.vreg();
                let _ = writeln!(
                    out,
                    "  {ins} = insertelement {vll} poison, {} {cv}, i32 0",
                    el.llty()
                );
                let _ = writeln!(
                    out,
                    "  {res} = shufflevector {vll} {ins}, {vll} poison, <{lanes} x i32> zeroinitializer"
                );
                return Ok((res, NativeTy::Vec(Box::new(el), lanes)));
            }
        }
        if let Some(suffix) = name.strip_prefix("load_") {
            if let Some((el, lanes, _, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 1 {
                    return Err(format!("@nogc: simd.{name} expects 1 ptr arg"));
                }
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let res = self.vreg();
                let _ = writeln!(out, "  {res} = load {vll}, ptr {p}, align 1");
                return Ok((res, NativeTy::Vec(Box::new(el), lanes)));
            }
        }
        if let Some(suffix) = name.strip_prefix("store_") {
            if let Some((el, lanes, _, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 2 {
                    return Err(format!("@nogc: simd.{name} expects 2 args (ptr, vec)"));
                }
                let vty = NativeTy::Vec(Box::new(el), lanes);
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let (vv, vt) = self.ng_expr(&args[1], Some(&vty), ctx, out)?;
                if vt != vty {
                    return Err(format!("@nogc: simd.{name} expected {suffix} vector"));
                }
                let _ = writeln!(out, "  store {vll} {vv}, ptr {p}, align 1");
                return Ok(("0".into(), NativeTy::Void));
            }
        }
        if let Some(suffix) = name.strip_prefix("fma_") {
            if let Some((el, lanes, ll_suf, vll)) = Self::ng_vec_desc(suffix) {
                if !el.is_float() {
                    return Err(format!("@nogc: simd.{name} requires float vector"));
                }
                if args.len() != 3 {
                    return Err(format!("@nogc: simd.{name} expects 3 vector args"));
                }
                let vty = NativeTy::Vec(Box::new(el.clone()), lanes);
                let (a, at) = self.ng_expr(&args[0], Some(&vty), ctx, out)?;
                let (b, bt) = self.ng_expr(&args[1], Some(&vty), ctx, out)?;
                let (c, ct) = self.ng_expr(&args[2], Some(&vty), ctx, out)?;
                if at != vty || bt != vty || ct != vty {
                    return Err(format!("@nogc: simd.{name} requires three {suffix} vectors"));
                }
                let fm = if ctx.fastmath { " fast" } else { "" };
                if matches!(el, NativeTy::Bf16) {
                    let fll = format!("<{lanes} x float>");
                    let fsuf = format!("v{lanes}f32");
                    let ae = self.vreg();
                    let be = self.vreg();
                    let ce = self.vreg();
                    let _ = writeln!(out, "  {ae} = fpext {vll} {a} to {fll}");
                    let _ = writeln!(out, "  {be} = fpext {vll} {b} to {fll}");
                    let _ = writeln!(out, "  {ce} = fpext {vll} {c} to {fll}");
                    let sym = format!("llvm.fma.{fsuf}");
                    self.need(&sym, &format!("{fll} @{sym}({fll}, {fll}, {fll})"));
                    let r0 = self.vreg();
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r0} = call{fm} {fll} @{sym}({fll} {ae}, {fll} {be}, {fll} {ce})");
                    let _ = writeln!(out, "  {r} = fptrunc {fll} {r0} to {vll}");
                    return Ok((r, vty));
                }
                let sym = format!("llvm.fma.{ll_suf}");
                self.need(&sym, &format!("{vll} @{sym}({vll}, {vll}, {vll})"));
                let r = self.vreg();
                let _ = writeln!(
                    out,
                    "  {r} = call{fm} {vll} @{sym}({vll} {a}, {vll} {b}, {vll} {c})"
                );
                return Ok((r, vty));
            }
        }
        if let Some(suffix) = name.strip_prefix("hsum_") {
            if let Some((el, lanes, ll_suf, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 1 {
                    return Err(format!("@nogc: simd.{name} expects 1 vector arg"));
                }
                let vty = NativeTy::Vec(Box::new(el.clone()), lanes);
                let (vv, vt) = self.ng_expr(&args[0], Some(&vty), ctx, out)?;
                if vt != vty {
                    return Err(format!("@nogc: simd.{name} requires {suffix} vector"));
                }
                let r = self.vreg();
                let ell = el.llty();
                let fm = if ctx.fastmath { " fast" } else { "" };
                if matches!(el, NativeTy::Bf16) {
                    let fll = format!("<{lanes} x float>");
                    let fsuf = format!("v{lanes}f32");
                    let ve = self.vreg();
                    let _ = writeln!(out, "  {ve} = fpext {vll} {vv} to {fll}");
                    let sym = format!("llvm.vector.reduce.fadd.{fsuf}");
                    self.need(&sym, &format!("float @{sym}(float, {fll})"));
                    let rf = self.vreg();
                    let _ = writeln!(out, "  {rf} = call{fm} float @{sym}(float -0.0, {fll} {ve})");
                    let _ = writeln!(out, "  {r} = fptrunc float {rf} to bfloat");
                } else if el.is_float() {
                    let sym = format!("llvm.vector.reduce.fadd.{ll_suf}");
                    self.need(&sym, &format!("{ell} @{sym}({ell}, {vll})"));
                    let _ = writeln!(
                        out,
                        "  {r} = call{fm} {ell} @{sym}({ell} -0.0, {vll} {vv})"
                    );
                } else {
                    let sym = format!("llvm.vector.reduce.add.{ll_suf}");
                    self.need(&sym, &format!("{ell} @{sym}({vll})"));
                    let _ = writeln!(out, "  {r} = call {ell} @{sym}({vll} {vv})");
                }
                return Ok((r, el));
            }
        }
        if let Some((op_kind, suffix)) = name
            .strip_prefix("min_")
            .map(|s| ("min", s))
            .or_else(|| name.strip_prefix("max_").map(|s| ("max", s)))
        {
            if let Some((el, lanes, ll_suf, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 2 {
                    return Err(format!("@nogc: simd.{name} expects 2 vector args"));
                }
                let vty = NativeTy::Vec(Box::new(el.clone()), lanes);
                let (a, at) = self.ng_expr(&args[0], Some(&vty), ctx, out)?;
                let (b, bt) = self.ng_expr(&args[1], Some(&vty), ctx, out)?;
                if at != vty || bt != vty {
                    return Err(format!("@nogc: simd.{name} requires two {suffix} vectors"));
                }
                let fm = if ctx.fastmath { " fast" } else { "" };
                if matches!(el, NativeTy::Bf16) {
                    let fll = format!("<{lanes} x float>");
                    let fsuf = format!("v{lanes}f32");
                    let ae = self.vreg();
                    let be = self.vreg();
                    let _ = writeln!(out, "  {ae} = fpext {vll} {a} to {fll}");
                    let _ = writeln!(out, "  {be} = fpext {vll} {b} to {fll}");
                    let sym = format!("llvm.{op_kind}num.{fsuf}");
                    self.need(&sym, &format!("{fll} @{sym}({fll}, {fll})"));
                    let r0 = self.vreg();
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r0} = call{fm} {fll} @{sym}({fll} {ae}, {fll} {be})");
                    let _ = writeln!(out, "  {r} = fptrunc {fll} {r0} to {vll}");
                    return Ok((r, vty));
                }
                let intr = if el.is_float() {
                    format!("llvm.{op_kind}num.{ll_suf}")
                } else if el.is_unsigned() {
                    format!("llvm.u{op_kind}.{ll_suf}")
                } else {
                    format!("llvm.s{op_kind}.{ll_suf}")
                };
                self.need(&intr, &format!("{vll} @{intr}({vll}, {vll})"));
                let r = self.vreg();
                let _ = writeln!(
                    out,
                    "  {r} = call{} {vll} @{intr}({vll} {a}, {vll} {b})",
                    if el.is_float() { fm } else { "" }
                );
                return Ok((r, vty));
            }
        }
        if let Some(suffix) = name.strip_prefix("abs_") {
            if let Some((el, lanes, ll_suf, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 1 {
                    return Err(format!("@nogc: simd.{name} expects 1 vector arg"));
                }
                let vty = NativeTy::Vec(Box::new(el.clone()), lanes);
                let (v, vt) = self.ng_expr(&args[0], Some(&vty), ctx, out)?;
                if vt != vty {
                    return Err(format!("@nogc: simd.{name} requires {suffix} vector"));
                }
                if el.is_unsigned() {
                    return Ok((v, vty));
                }
                if matches!(el, NativeTy::Bf16) {
                    let fll = format!("<{lanes} x float>");
                    let fsuf = format!("v{lanes}f32");
                    let ve = self.vreg();
                    let _ = writeln!(out, "  {ve} = fpext {vll} {v} to {fll}");
                    let sym = format!("llvm.fabs.{fsuf}");
                    self.need(&sym, &format!("{fll} @{sym}({fll})"));
                    let r0 = self.vreg();
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r0} = call {fll} @{sym}({fll} {ve})");
                    let _ = writeln!(out, "  {r} = fptrunc {fll} {r0} to {vll}");
                    return Ok((r, vty));
                }
                let r = self.vreg();
                if el.is_float() {
                    let sym = format!("llvm.fabs.{ll_suf}");
                    self.need(&sym, &format!("{vll} @{sym}({vll})"));
                    let _ = writeln!(out, "  {r} = call {vll} @{sym}({vll} {v})");
                } else {
                    let sym = format!("llvm.abs.{ll_suf}");
                    self.need(&sym, &format!("{vll} @{sym}({vll}, i1)"));
                    let _ = writeln!(out, "  {r} = call {vll} @{sym}({vll} {v}, i1 false)");
                }
                return Ok((r, vty));
            }
        }
        if let Some(suffix) = name.strip_prefix("sqrt_") {
            if let Some((el, lanes, ll_suf, vll)) = Self::ng_vec_desc(suffix) {
                if !el.is_float() {
                    return Err(format!("@nogc: simd.{name} requires float vector"));
                }
                if args.len() != 1 {
                    return Err(format!("@nogc: simd.{name} expects 1 vector arg"));
                }
                let vty = NativeTy::Vec(Box::new(el.clone()), lanes);
                let (v, vt) = self.ng_expr(&args[0], Some(&vty), ctx, out)?;
                if vt != vty {
                    return Err(format!("@nogc: simd.{name} requires {suffix} vector"));
                }
                let fm = if ctx.fastmath { " fast" } else { "" };
                if matches!(el, NativeTy::Bf16) {
                    let fll = format!("<{lanes} x float>");
                    let fsuf = format!("v{lanes}f32");
                    let ve = self.vreg();
                    let _ = writeln!(out, "  {ve} = fpext {vll} {v} to {fll}");
                    let sym = format!("llvm.sqrt.{fsuf}");
                    self.need(&sym, &format!("{fll} @{sym}({fll})"));
                    let r0 = self.vreg();
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r0} = call{fm} {fll} @{sym}({fll} {ve})");
                    let _ = writeln!(out, "  {r} = fptrunc {fll} {r0} to {vll}");
                    return Ok((r, vty));
                }
                let sym = format!("llvm.sqrt.{ll_suf}");
                self.need(&sym, &format!("{vll} @{sym}({vll})"));
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call{fm} {vll} @{sym}({vll} {v})");
                return Ok((r, vty));
            }
        }
        if let Some((cc_key, suffix)) = [
            ("cmp_eq_", "eq"),
            ("cmp_ne_", "ne"),
            ("cmp_lt_", "lt"),
            ("cmp_le_", "le"),
            ("cmp_gt_", "gt"),
            ("cmp_ge_", "ge"),
        ]
        .iter()
        .find_map(|(pfx, k)| name.strip_prefix(pfx).map(|s| (*k, s)))
        {
            if let Some((el, lanes, _, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 2 {
                    return Err(format!("@nogc: simd.{name} expects 2 vector args"));
                }
                let vty = NativeTy::Vec(Box::new(el.clone()), lanes);
                let (a, at) = self.ng_expr(&args[0], Some(&vty), ctx, out)?;
                let (b, bt) = self.ng_expr(&args[1], Some(&vty), ctx, out)?;
                if at != vty || bt != vty {
                    return Err(format!("@nogc: simd.{name} requires two {suffix} vectors"));
                }
                let cmp1 = self.vreg();
                if matches!(el, NativeTy::Bf16) {
                    let fll = format!("<{lanes} x float>");
                    let ae = self.vreg();
                    let be = self.vreg();
                    let _ = writeln!(out, "  {ae} = fpext {vll} {a} to {fll}");
                    let _ = writeln!(out, "  {be} = fpext {vll} {b} to {fll}");
                    let fcc = match cc_key {
                        "eq" => "oeq",
                        "ne" => "one",
                        "lt" => "olt",
                        "le" => "ole",
                        "gt" => "ogt",
                        _ => "oge",
                    };
                    let _ = writeln!(out, "  {cmp1} = fcmp {fcc} {fll} {ae}, {be}");
                } else if el.is_float() {
                    let fcc = match cc_key {
                        "eq" => "oeq",
                        "ne" => "one",
                        "lt" => "olt",
                        "le" => "ole",
                        "gt" => "ogt",
                        _ => "oge",
                    };
                    let _ = writeln!(out, "  {cmp1} = fcmp {fcc} {vll} {a}, {b}");
                } else {
                    let uns = el.is_unsigned();
                    let icc = match cc_key {
                        "eq" => "eq",
                        "ne" => "ne",
                        "lt" if uns => "ult",
                        "lt" => "slt",
                        "le" if uns => "ule",
                        "le" => "sle",
                        "gt" if uns => "ugt",
                        "gt" => "sgt",
                        _ if uns => "uge",
                        _ => "sge",
                    };
                    let _ = writeln!(out, "  {cmp1} = icmp {icc} {vll} {a}, {b}");
                }
                let mask_el = Self::ng_vec_mask_el(&el);
                let mask_vty = NativeTy::Vec(Box::new(mask_el), lanes);
                let res = self.vreg();
                let _ = writeln!(
                    out,
                    "  {res} = sext <{lanes} x i1> {cmp1} to {}",
                    mask_vty.llty()
                );
                return Ok((res, mask_vty));
            }
        }
        if let Some(suffix) = name.strip_prefix("select_") {
            if let Some((el, lanes, _, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 3 {
                    return Err(format!("@nogc: simd.{name} expects 3 args (mask, a, b)"));
                }
                let vty = NativeTy::Vec(Box::new(el.clone()), lanes);
                let (mv, mt) = self.ng_expr(&args[0], None, ctx, out)?;
                let (a, at) = self.ng_expr(&args[1], Some(&vty), ctx, out)?;
                let (b, bt) = self.ng_expr(&args[2], Some(&vty), ctx, out)?;
                if at != vty || bt != vty {
                    return Err(format!("@nogc: simd.{name} expects two {suffix} vectors"));
                }
                let m1 = self.vreg();
                let _ = writeln!(out, "  {m1} = icmp ne {} {mv}, zeroinitializer", mt.llty());
                let res = self.vreg();
                let _ = writeln!(
                    out,
                    "  {res} = select <{lanes} x i1> {m1}, {vll} {a}, {vll} {b}"
                );
                return Ok((res, vty));
            }
        }
        if let Some(suffix) = name.strip_prefix("extract_") {
            if let Some((el, lanes, _, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 2 {
                    return Err(format!("@nogc: simd.{name} expects 2 args (vec, idx)"));
                }
                let vty = NativeTy::Vec(Box::new(el.clone()), lanes);
                let (v, vt) = self.ng_expr(&args[0], Some(&vty), ctx, out)?;
                if vt != vty {
                    return Err(format!("@nogc: simd.{name} requires {suffix} vector"));
                }
                let (iv, it) = self.ng_expr(&args[1], Some(&NativeTy::I32), ctx, out)?;
                let i32v = self.ng_coerce(&iv, &it, &NativeTy::I32, out)?;
                let res = self.vreg();
                let _ = writeln!(out, "  {res} = extractelement {vll} {v}, i32 {i32v}");
                return Ok((res, el));
            }
        }
        if let Some(suffix) = name.strip_prefix("insert_") {
            if let Some((el, lanes, _, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 3 {
                    return Err(format!("@nogc: simd.{name} expects 3 args (vec, idx, val)"));
                }
                let vty = NativeTy::Vec(Box::new(el.clone()), lanes);
                let (v, vt) = self.ng_expr(&args[0], Some(&vty), ctx, out)?;
                if vt != vty {
                    return Err(format!("@nogc: simd.{name} requires {suffix} vector"));
                }
                let (iv, it) = self.ng_expr(&args[1], Some(&NativeTy::I32), ctx, out)?;
                let i32v = self.ng_coerce(&iv, &it, &NativeTy::I32, out)?;
                let (sv, st) = self.ng_expr(&args[2], Some(&el), ctx, out)?;
                let cv = self.ng_coerce(&sv, &st, &el, out)?;
                let res = self.vreg();
                let _ = writeln!(
                    out,
                    "  {res} = insertelement {vll} {v}, {} {cv}, i32 {i32v}",
                    el.llty()
                );
                return Ok((res, vty));
            }
        }
        if let Some(suffix) = name.strip_prefix("shuffle_") {
            if let Some((el, lanes, _, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 2 + lanes {
                    return Err(format!(
                        "@nogc: simd.{name} expects (a, b, {lanes} constant lane indices)"
                    ));
                }
                let vty = NativeTy::Vec(Box::new(el), lanes);
                let (a, at) = self.ng_expr(&args[0], Some(&vty), ctx, out)?;
                let (b, bt) = self.ng_expr(&args[1], Some(&vty), ctx, out)?;
                if at != vty || bt != vty {
                    return Err(format!("@nogc: simd.{name} requires two {suffix} vectors"));
                }
                let mut idx_elems = Vec::with_capacity(lanes);
                for arg in &args[2..] {
                    match arg {
                        Expr::Int(k) => idx_elems.push(format!("i32 {k}")),
                        Expr::Unary {
                            op: UnOp::Neg,
                            expr,
                        } if matches!(&**expr, Expr::Int(1)) => idx_elems.push("i32 poison".into()),
                        _ => {
                            return Err(format!(
                                "@nogc: simd.{name} lane indices must be integer constants"
                            ))
                        }
                    }
                }
                let res = self.vreg();
                let _ = writeln!(
                    out,
                    "  {res} = shufflevector {vll} {a}, {vll} {b}, <{lanes} x i32> <{}>",
                    idx_elems.join(", ")
                );
                return Ok((res, vty));
            }
        }
        if let Some(suffix) = name.strip_prefix("gather_") {
            if let Some((el, lanes, _, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 2 {
                    return Err(format!("@nogc: simd.{name} expects 2 args (base_ptr, idx_vec)"));
                }
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let (iv, it) = self.ng_expr(&args[1], None, ctx, out)?;
                let (i_ell, i_vll) = match &it {
                    NativeTy::Vec(iel, n) if *n == lanes && iel.is_int() => (iel.llty(), it.llty()),
                    _ => {
                        return Err(format!(
                            "@nogc: simd.{name} expects {lanes}-lane integer index vector"
                        ))
                    }
                };
                let mut acc = "poison".to_string();
                let eal = el.align(&self.cabi);
                for lane in 0..lanes {
                    let idx_s = self.vreg();
                    let gp = self.vreg();
                    let lv = self.vreg();
                    let nxt = self.vreg();
                    let _ = writeln!(out, "  {idx_s} = extractelement {i_vll} {iv}, i32 {lane}");
                    let _ = writeln!(out, "  {gp} = getelementptr {}, ptr {p}, {i_ell} {idx_s}", el.llty());
                    let _ = writeln!(out, "  {lv} = load {}, ptr {gp}, align {eal}", el.llty());
                    let _ = writeln!(
                        out,
                        "  {nxt} = insertelement {vll} {acc}, {} {lv}, i32 {lane}",
                        el.llty()
                    );
                    acc = nxt;
                }
                return Ok((acc, NativeTy::Vec(Box::new(el), lanes)));
            }
        }
        if let Some(suffix) = name.strip_prefix("scatter_") {
            if let Some((el, lanes, _, vll)) = Self::ng_vec_desc(suffix) {
                if args.len() != 3 {
                    return Err(format!(
                        "@nogc: simd.{name} expects 3 args (base_ptr, idx_vec, val_vec)"
                    ));
                }
                let vty = NativeTy::Vec(Box::new(el.clone()), lanes);
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                let (iv, it) = self.ng_expr(&args[1], None, ctx, out)?;
                let (i_ell, i_vll) = match &it {
                    NativeTy::Vec(iel, n) if *n == lanes && iel.is_int() => (iel.llty(), it.llty()),
                    _ => {
                        return Err(format!(
                            "@nogc: simd.{name} expects {lanes}-lane integer index vector"
                        ))
                    }
                };
                let (vv, vt) = self.ng_expr(&args[2], Some(&vty), ctx, out)?;
                if vt != vty {
                    return Err(format!("@nogc: simd.{name} requires {suffix} value vector"));
                }
                let eal = el.align(&self.cabi);
                for lane in 0..lanes {
                    let idx_s = self.vreg();
                    let val_s = self.vreg();
                    let gp = self.vreg();
                    let _ = writeln!(out, "  {idx_s} = extractelement {i_vll} {iv}, i32 {lane}");
                    let _ = writeln!(out, "  {val_s} = extractelement {vll} {vv}, i32 {lane}");
                    let _ = writeln!(out, "  {gp} = getelementptr {}, ptr {p}, {i_ell} {idx_s}", el.llty());
                    let _ = writeln!(out, "  store {} {val_s}, ptr {gp}, align {eal}", el.llty());
                }
                return Ok(("0".into(), NativeTy::Void));
            }
        }
        let sig: Option<(&str, &[NativeTy], NativeTy)> = match name {
            "dot_f32" => Some((
                "lumen_raw_simd_dot_f32",
                &[NativeTy::Ptr(None), NativeTy::Ptr(None), NativeTy::I64],
                NativeTy::F64,
            )),
            "dot_f64" => Some((
                "lumen_raw_simd_dot_f64",
                &[NativeTy::Ptr(None), NativeTy::Ptr(None), NativeTy::I64],
                NativeTy::F64,
            )),
            "sum_f32" => Some((
                "lumen_raw_simd_sum_f32",
                &[NativeTy::Ptr(None), NativeTy::I64],
                NativeTy::F64,
            )),
            "axpy_f32" => Some((
                "lumen_raw_simd_axpy_f32",
                &[NativeTy::F64, NativeTy::Ptr(None), NativeTy::Ptr(None), NativeTy::I64],
                NativeTy::Void,
            )),
            "add_f32" => Some((
                "lumen_raw_simd_add_f32",
                &[NativeTy::Ptr(None), NativeTy::Ptr(None), NativeTy::Ptr(None), NativeTy::I64],
                NativeTy::Void,
            )),
            "mul_f32" => Some((
                "lumen_raw_simd_mul_f32",
                &[NativeTy::Ptr(None), NativeTy::Ptr(None), NativeTy::Ptr(None), NativeTy::I64],
                NativeTy::Void,
            )),
            "relu_f32" => Some((
                "lumen_raw_simd_relu_f32",
                &[NativeTy::Ptr(None), NativeTy::Ptr(None), NativeTy::I64],
                NativeTy::Void,
            )),
            "gemm_f32" => Some((
                "lumen_raw_simd_gemm_f32",
                &[
                    NativeTy::I64,
                    NativeTy::I64,
                    NativeTy::I64,
                    NativeTy::Ptr(None),
                    NativeTy::Ptr(None),
                    NativeTy::Ptr(None),
                ],
                NativeTy::Void,
            )),
            _ => None,
        };
        if let Some((sym, param_tys, ret_ty)) = sig {
            if args.len() != param_tys.len() {
                return Err(format!(
                    "@nogc: simd.{name} expects {} arg(s), got {}",
                    param_tys.len(),
                    args.len()
                ));
            }
            let ll_params: Vec<&'static str> = param_tys.iter().map(|t| t.llty()).collect();
            self.need(
                sym,
                &format!("{} @{sym}({})", ret_ty.llty(), ll_params.join(", ")),
            );
            let mut call_args = Vec::with_capacity(args.len());
            for (expr, pty) in args.iter().zip(param_tys.iter()) {
                let (v, ty) = self.ng_expr(expr, Some(pty), ctx, out)?;
                let cv = self.ng_coerce(&v, &ty, pty, out)?;
                call_args.push(format!("{} {cv}", pty.llty()));
            }
            if matches!(ret_ty, NativeTy::Void) {
                let _ = writeln!(out, "  call void @{sym}({})", call_args.join(", "));
                return Ok(("0".into(), NativeTy::Void));
            }
            let r = self.vreg();
            let _ = writeln!(
                out,
                "  {r} = call {} @{sym}({})",
                ret_ty.llty(),
                call_args.join(", ")
            );
            return Ok((r, ret_ty));
        }
        Err(format!("@nogc: unknown or arity-mismatched simd.{name}"))
    }

    fn ng_math_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        let fm = if ctx.fastmath { " fast" } else { "" };
        if args.is_empty() {
            let bits = match name {
                "pi" => std::f64::consts::PI.to_bits(),
                "e" => std::f64::consts::E.to_bits(),
                "tau" => std::f64::consts::TAU.to_bits(),
                "inf" => f64::INFINITY.to_bits(),
                _ => return Err(format!("@nogc: unknown math constant '{name}'")),
            };
            return Ok((format!("0x{bits:016X}"), NativeTy::F64));
        }
        if args.len() == 1 {
            if matches!(name, "isfinite" | "isnan" | "isinf") {
                let (v, ty) = self.ng_expr(&args[0], Some(&NativeTy::F64), ctx, out)?;
                let fty = if matches!(ty, NativeTy::F32) {
                    NativeTy::F32
                } else {
                    NativeTy::F64
                };
                let fv = self.ng_coerce(&v, &ty, &fty, out)?;
                let lt = fty.llty();
                let r = self.vreg();
                if name == "isnan" {
                    let _ = writeln!(out, "  {r} = fcmp uno {lt} {fv}, 0.0");
                } else {
                    let fabs_sym = if matches!(fty, NativeTy::F32) {
                        "llvm.fabs.f32"
                    } else {
                        "llvm.fabs.f64"
                    };
                    self.need(fabs_sym, &format!("{lt} @{fabs_sym}({lt})"));
                    let av = self.vreg();
                    let _ = writeln!(out, "  {av} = call {lt} @{fabs_sym}({lt} {fv})");
                    let inf_lit = format!("0x{:016X}", f64::INFINITY.to_bits());
                    if name == "isinf" {
                        let _ = writeln!(out, "  {r} = fcmp oeq {lt} {av}, {inf_lit}");
                    } else {
                        let _ = writeln!(out, "  {r} = fcmp olt {lt} {av}, {inf_lit}");
                    }
                }
                return Ok((r, NativeTy::Bool));
            }
            if name == "abs" {
                let (v, ty) = self.ng_expr(&args[0], None, ctx, out)?;
                if ty.is_int() && !ty.is_unsigned() {
                    let lt = ty.llty();
                    let sym = format!("llvm.abs.i{}", ty.bit_width());
                    self.need(&sym, &format!("{lt} @{sym}({lt}, i1)"));
                    let r = self.vreg();
                    let _ = writeln!(out, "  {r} = call {lt} @{sym}({lt} {v}, i1 false)");
                    return Ok((r, ty));
                }
            }
            let llvm_unary = match name {
                "sqrt" => Some("sqrt"),
                "sin" => Some("sin"),
                "cos" => Some("cos"),
                "exp" => Some("exp"),
                "exp2" => Some("exp2"),
                "log" => Some("log"),
                "log2" => Some("log2"),
                "log10" => Some("log10"),
                "floor" => Some("floor"),
                "ceil" => Some("ceil"),
                "round" => Some("round"),
                "trunc" => Some("trunc"),
                "abs" => Some("fabs"),
                _ => None,
            };
            if let Some(base) = llvm_unary {
                let (v, ty) = self.ng_expr(&args[0], None, ctx, out)?;
                let fty = if matches!(ty, NativeTy::F32) {
                    NativeTy::F32
                } else {
                    NativeTy::F64
                };
                let fv = self.ng_coerce(&v, &ty, &fty, out)?;
                let lt = fty.llty();
                let sym = if matches!(fty, NativeTy::F32) {
                    format!("llvm.{base}.f32")
                } else {
                    format!("llvm.{base}.f64")
                };
                self.need(&sym, &format!("{lt} @{sym}({lt})"));
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call{fm} {lt} @{sym}({lt} {fv})");
                return Ok((r, fty));
            }
            let libm_unary = match name {
                "tan" | "asin" | "acos" | "atan" | "cbrt" | "sinh" | "cosh" | "tanh"
                | "expm1" | "log1p" => Some(name),
                _ => None,
            };
            if let Some(cname) = libm_unary {
                let (v, ty) = self.ng_expr(&args[0], None, ctx, out)?;
                let fty = if matches!(ty, NativeTy::F32) {
                    NativeTy::F32
                } else {
                    NativeTy::F64
                };
                let fv = self.ng_coerce(&v, &ty, &fty, out)?;
                let lt = fty.llty();
                let sym = if matches!(fty, NativeTy::F32) {
                    format!("{cname}f")
                } else {
                    cname.to_string()
                };
                self.need(&sym, &format!("{lt} @{sym}({lt})"));
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call{fm} {lt} @{sym}({lt} {fv})");
                return Ok((r, fty));
            }
        }
        if args.len() == 2 {
            let (a, at) = self.ng_expr(&args[0], None, ctx, out)?;
            let (b, bt) = self.ng_expr(&args[1], Some(&at), ctx, out)?;
            if matches!(name, "min" | "max") && at.is_int() && bt.is_int() {
                let wty = Self::ng_promote_ty(&at, &bt);
                let ac = self.ng_coerce(&a, &at, &wty, out)?;
                let bc = self.ng_coerce(&b, &bt, &wty, out)?;
                let lt = wty.llty();
                let op = match (name, wty.is_unsigned()) {
                    ("min", true) => "umin",
                    ("min", false) => "smin",
                    (_, true) => "umax",
                    (_, false) => "smax",
                };
                let sym = format!("llvm.{op}.i{}", wty.bit_width());
                self.need(&sym, &format!("{lt} @{sym}({lt}, {lt})"));
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call {lt} @{sym}({lt} {ac}, {lt} {bc})");
                return Ok((r, wty));
            }
            let fty = if matches!(at, NativeTy::F32) && matches!(bt, NativeTy::F32) {
                NativeTy::F32
            } else {
                NativeTy::F64
            };
            let ac = self.ng_coerce(&a, &at, &fty, out)?;
            let bc = self.ng_coerce(&b, &bt, &fty, out)?;
            let lt = fty.llty();
            let sym = match (name, &fty) {
                ("pow", NativeTy::F32) => "llvm.pow.f32",
                ("pow", _) => "llvm.pow.f64",
                ("min", NativeTy::F32) => "llvm.minnum.f32",
                ("min", _) => "llvm.minnum.f64",
                ("max", NativeTy::F32) => "llvm.maxnum.f32",
                ("max", _) => "llvm.maxnum.f64",
                ("copysign", NativeTy::F32) => "llvm.copysign.f32",
                ("copysign", _) => "llvm.copysign.f64",
                ("atan2", NativeTy::F32) => "atan2f",
                ("atan2", _) => "atan2",
                ("hypot", NativeTy::F32) => "hypotf",
                ("hypot", _) => "hypot",
                _ => return Err(format!("@nogc: unknown math.{name}")),
            };
            self.need(sym, &format!("{lt} @{sym}({lt}, {lt})"));
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call{fm} {lt} @{sym}({lt} {ac}, {lt} {bc})");
            return Ok((r, fty));
        }
        if name == "fma" && args.len() == 3 {
            let (a, at) = self.ng_expr(&args[0], None, ctx, out)?;
            let (b, bt) = self.ng_expr(&args[1], Some(&at), ctx, out)?;
            let (c, ct) = self.ng_expr(&args[2], Some(&at), ctx, out)?;
            let fty = if matches!(at, NativeTy::F32)
                && matches!(bt, NativeTy::F32)
                && matches!(ct, NativeTy::F32)
            {
                NativeTy::F32
            } else {
                NativeTy::F64
            };
            let ac = self.ng_coerce(&a, &at, &fty, out)?;
            let bc = self.ng_coerce(&b, &bt, &fty, out)?;
            let cc = self.ng_coerce(&c, &ct, &fty, out)?;
            let sym = if matches!(fty, NativeTy::F32) {
                "llvm.fma.f32"
            } else {
                "llvm.fma.f64"
            };
            let lt = fty.llty();
            self.need(sym, &format!("{lt} @{sym}({lt}, {lt}, {lt})"));
            let r = self.vreg();
            let _ = writeln!(
                out,
                "  {r} = call{fm} {lt} @{sym}({lt} {ac}, {lt} {bc}, {lt} {cc})"
            );
            return Ok((r, fty));
        }
        Err(format!("@nogc: unknown or arity-mismatched math.{name}"))
    }

    fn extract_int_eq_arm(cond: &Expr) -> Option<(&str, i64)> {
        fn int_lit(e: &Expr) -> Option<i64> {
            match e {
                Expr::Int(k) => Some(*k),
                Expr::Unary { op: UnOp::Neg, expr } => match &**expr {
                    Expr::Int(k) => Some(k.wrapping_neg()),
                    _ => None,
                },
                _ => None,
            }
        }
        let Expr::Binary {
            op: BinOp::Eq,
            lhs,
            rhs,
        } = cond
        else {
            return None;
        };
        if let (Expr::Ident(v), Some(k)) = (&**lhs, int_lit(rhs)) {
            return Some((v.as_str(), k));
        }
        if let (Some(k), Expr::Ident(v)) = (int_lit(lhs), &**rhs) {
            return Some((v.as_str(), k));
        }
        None
    }

    fn ng_try_switch_if(
        &mut self,
        arms: &[(&Expr, &[Stmt])],
        els: Option<&[Stmt]>,
        ctx: &mut NogcCtx,
        out: &mut String,
        term: &mut bool,
    ) -> Result<bool, String> {
        if arms.len() < 3 {
            return Ok(false);
        }
        let mut target_var: Option<&str> = None;
        let mut seen = HashSet::new();
        let mut cases: Vec<(i64, &[Stmt])> = Vec::with_capacity(arms.len());
        for (cond, body) in arms {
            let Some((v, k)) = Self::extract_int_eq_arm(cond) else {
                return Ok(false);
            };
            if let Some(prev) = target_var {
                if prev != v {
                    return Ok(false);
                }
            } else {
                target_var = Some(v);
            }
            if !seen.insert(k) {
                return Ok(false);
            }
            cases.push((k, *body));
        }
        let Some(var_name) = target_var else {
            return Ok(false);
        };
        let var_expr = Expr::Ident(var_name.to_string());
        let Ok(int_ty) = self.ng_infer_ty(&var_expr, ctx) else {
            return Ok(false);
        };
        if !int_ty.is_int() {
            return Ok(false);
        }
        let (sv, _) = self.ng_expr(&var_expr, Some(&int_ty), ctx, out)?;
        let llty = int_ty.llty();
        let end = self.label("ng.sw.end");
        let default_l = if els.is_some() {
            self.label("ng.sw.def")
        } else {
            end.clone()
        };
        let mut arm_labels = Vec::with_capacity(cases.len());
        let _ = writeln!(out, "  switch {llty} {sv}, label %{default_l} [");
        for (k, _) in &cases {
            let lbl = self.label("ng.sw.case");
            let _ = writeln!(out, "    {llty} {k}, label %{lbl}");
            arm_labels.push(lbl);
        }
        out.push_str("  ]\n");

        let mut all_term = els.is_some();
        for (lbl, (_, body)) in arm_labels.into_iter().zip(cases) {
            let _ = writeln!(out, "{lbl}:");
            let mut t = false;
            for st in body {
                self.ng_stmt(st, ctx, out, &mut t)?;
                if t {
                    break;
                }
            }
            if !t {
                all_term = false;
                let _ = writeln!(out, "  br label %{end}");
            }
        }
        if let Some(eb) = els {
            let _ = writeln!(out, "{default_l}:");
            let mut t = false;
            for st in eb {
                self.ng_stmt(st, ctx, out, &mut t)?;
                if t {
                    break;
                }
            }
            if !t {
                all_term = false;
                let _ = writeln!(out, "  br label %{end}");
            }
        }
        if all_term {
            *term = true;
        } else {
            let _ = writeln!(out, "{end}:");
        }
        Ok(true)
    }

    fn ng_resolve_fnptr(
        expr: &Expr,
        var_types: &HashMap<String, Type>,
    ) -> Option<(Option<String>, Vec<Type>, Box<Type>)> {
        match expr {
            Expr::Ident(n) => match var_types.get(n) {
                Some(Type::FnPtr {
                    abi, params, ret, ..
                }) => Some((abi.clone(), params.clone(), ret.clone())),
                _ => None,
            },
            Expr::Index { obj, .. } => match &**obj {
                Expr::Ident(n) => match var_types.get(n) {
                    Some(Type::Array(inner, _)) | Some(Type::Ptr(inner)) => {
                        if let Type::FnPtr {
                            abi, params, ret, ..
                        } = &**inner
                        {
                            Some((abi.clone(), params.clone(), ret.clone()))
                        } else {
                            None
                        }
                    }
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn ng_call_fnptr(
        &mut self,
        callee: &Expr,
        label: &str,
        abi: Option<&str>,
        params: &[Type],
        ret: &Type,
        args: &[Expr],
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        if args.len() != params.len() {
            return Err(format!(
                "@nogc: fn pointer '{label}' expects {} arg(s), got {}",
                params.len(),
                args.len()
            ));
        }
        let (fn_val, fn_ty) = self.ng_expr(callee, Some(&NativeTy::FnPtr), ctx, out)?;
        if !matches!(fn_ty, NativeTy::FnPtr | NativeTy::Ptr(_)) {
            return Err(format!("@nogc: '{label}' is not a function pointer"));
        }
        let ret_ty = if matches!(ret, Type::Unknown | Type::Nil) {
            NativeTy::Void
        } else {
            NativeTy::from_ast(ret, &self.cabi)?
        };
        let mut eval_args = Vec::with_capacity(args.len());
        for (a, pty) in args.iter().zip(params.iter()) {
            let pt = NativeTy::from_ast(pty, &self.cabi)?;
            let (av, aty) = self.ng_expr(a, Some(&pt), ctx, out)?;
            let cv = if pt.is_aggregate() {
                av
            } else {
                self.ng_coerce(&av, &aty, &pt, out)?
            };
            eval_args.push((cv, pt));
        }
        Ok(self.ng_finish_abi_call(&fn_val, None, abi, ret_ty, eval_args, out))
    }

    fn ng_bits_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        match name {
            "f64_to_u64" if args.len() == 1 => {
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::F64), ctx, out)?;
                let dv = self.ng_coerce(&v, &t, &NativeTy::F64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = bitcast double {dv} to i64");
                Ok((r, NativeTy::U64))
            }
            "u64_to_f64" if args.len() == 1 => {
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::U64), ctx, out)?;
                let uv = self.ng_coerce(&v, &t, &NativeTy::U64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = bitcast i64 {uv} to double");
                Ok((r, NativeTy::F64))
            }
            "f32_to_u32" if args.len() == 1 => {
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::F32), ctx, out)?;
                let fv = self.ng_coerce(&v, &t, &NativeTy::F32, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = bitcast float {fv} to i32");
                Ok((r, NativeTy::U32))
            }
            "u32_to_f32" if args.len() == 1 => {
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::U32), ctx, out)?;
                let uv = self.ng_coerce(&v, &t, &NativeTy::U32, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = bitcast i32 {uv} to float");
                Ok((r, NativeTy::F32))
            }
            "f64_hi32" if args.len() == 1 => {
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::F64), ctx, out)?;
                let dv = self.ng_coerce(&v, &t, &NativeTy::F64, out)?;
                let b = self.vreg();
                let s = self.vreg();
                let r = self.vreg();
                let _ = writeln!(out, "  {b} = bitcast double {dv} to i64");
                let _ = writeln!(out, "  {s} = lshr i64 {b}, 32");
                let _ = writeln!(out, "  {r} = trunc i64 {s} to i32");
                Ok((r, NativeTy::U32))
            }
            "f64_lo32" if args.len() == 1 => {
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::F64), ctx, out)?;
                let dv = self.ng_coerce(&v, &t, &NativeTy::F64, out)?;
                let b = self.vreg();
                let r = self.vreg();
                let _ = writeln!(out, "  {b} = bitcast double {dv} to i64");
                let _ = writeln!(out, "  {r} = trunc i64 {b} to i32");
                Ok((r, NativeTy::U32))
            }
            "f64_from_parts" if args.len() == 2 => {
                let (hv, ht) = self.ng_expr(&args[0], Some(&NativeTy::U32), ctx, out)?;
                let hi32 = self.ng_coerce(&hv, &ht, &NativeTy::U32, out)?;
                let (lv, lt) = self.ng_expr(&args[1], Some(&NativeTy::U32), ctx, out)?;
                let lo32 = self.ng_coerce(&lv, &lt, &NativeTy::U32, out)?;
                let hi64 = self.vreg();
                let lo64 = self.vreg();
                let sh = self.vreg();
                let bits = self.vreg();
                let d = self.vreg();
                let _ = writeln!(out, "  {hi64} = zext i32 {hi32} to i64");
                let _ = writeln!(out, "  {lo64} = zext i32 {lo32} to i64");
                let _ = writeln!(out, "  {sh} = shl i64 {hi64}, 32");
                let _ = writeln!(out, "  {bits} = or i64 {sh}, {lo64}");
                let _ = writeln!(out, "  {d} = bitcast i64 {bits} to double");
                Ok((d, NativeTy::F64))
            }
            "bf16_to_f32" if args.len() == 1 => {
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::U16), ctx, out)?;
                let hv = self.ng_coerce(&v, &t, &NativeTy::U16, out)?;
                let z = self.vreg();
                let sh = self.vreg();
                let f = self.vreg();
                let _ = writeln!(out, "  {z} = zext i16 {hv} to i32");
                let _ = writeln!(out, "  {sh} = shl i32 {z}, 16");
                let _ = writeln!(out, "  {f} = bitcast i32 {sh} to float");
                Ok((f, NativeTy::F32))
            }
            "f32_to_f16" if args.len() == 1 => {
                self.need("lumen_raw_f32_to_f16", "i16 @lumen_raw_f32_to_f16(float)");
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::F32), ctx, out)?;
                let fv = self.ng_coerce(&v, &t, &NativeTy::F32, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i16 @lumen_raw_f32_to_f16(float {fv})");
                Ok((r, NativeTy::U16))
            }
            "f16_to_f32" if args.len() == 1 => {
                self.need("lumen_raw_f16_to_f32", "float @lumen_raw_f16_to_f32(i16)");
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::U16), ctx, out)?;
                let hv = self.ng_coerce(&v, &t, &NativeTy::U16, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call float @lumen_raw_f16_to_f32(i16 {hv})");
                Ok((r, NativeTy::F32))
            }
            "f32_to_bf16" if args.len() == 1 => {
                self.need("lumen_raw_f32_to_bf16", "i16 @lumen_raw_f32_to_bf16(float)");
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::F32), ctx, out)?;
                let fv = self.ng_coerce(&v, &t, &NativeTy::F32, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i16 @lumen_raw_f32_to_bf16(float {fv})");
                Ok((r, NativeTy::U16))
            }
            "popcount" if args.len() == 1 => {
                self.need("llvm.ctpop.i64", "i64 @llvm.ctpop.i64(i64)");
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::I64), ctx, out)?;
                let v64 = self.ng_coerce(&v, &t, &NativeTy::I64, out)?;
                let r = self.vreg();
                let r32 = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @llvm.ctpop.i64(i64 {v64})");
                let _ = writeln!(out, "  {r32} = trunc i64 {r} to i32");
                Ok((r32, NativeTy::U32))
            }
            "clz32" if args.len() == 1 => {
                self.need("llvm.ctlz.i32", "i32 @llvm.ctlz.i32(i32, i1)");
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::U32), ctx, out)?;
                let u = self.ng_coerce(&v, &t, &NativeTy::U32, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i32 @llvm.ctlz.i32(i32 {u}, i1 false)");
                Ok((r, NativeTy::U32))
            }
            "ctz32" if args.len() == 1 => {
                self.need("llvm.cttz.i32", "i32 @llvm.cttz.i32(i32, i1)");
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::U32), ctx, out)?;
                let u = self.ng_coerce(&v, &t, &NativeTy::U32, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i32 @llvm.cttz.i32(i32 {u}, i1 false)");
                Ok((r, NativeTy::U32))
            }
            "rotl32" if args.len() == 2 => {
                self.need("llvm.fshl.i32", "i32 @llvm.fshl.i32(i32, i32, i32)");
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::U32), ctx, out)?;
                let u = self.ng_coerce(&v, &t, &NativeTy::U32, out)?;
                let (sv, st) = self.ng_expr(&args[1], Some(&NativeTy::U32), ctx, out)?;
                let s = self.ng_coerce(&sv, &st, &NativeTy::U32, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i32 @llvm.fshl.i32(i32 {u}, i32 {u}, i32 {s})");
                Ok((r, NativeTy::U32))
            }
            "rotr32" if args.len() == 2 => {
                self.need("llvm.fshr.i32", "i32 @llvm.fshr.i32(i32, i32, i32)");
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::U32), ctx, out)?;
                let u = self.ng_coerce(&v, &t, &NativeTy::U32, out)?;
                let (sv, st) = self.ng_expr(&args[1], Some(&NativeTy::U32), ctx, out)?;
                let s = self.ng_coerce(&sv, &st, &NativeTy::U32, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i32 @llvm.fshr.i32(i32 {u}, i32 {u}, i32 {s})");
                Ok((r, NativeTy::U32))
            }
            "bswap32" if args.len() == 1 => {
                self.need("llvm.bswap.i32", "i32 @llvm.bswap.i32(i32)");
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::U32), ctx, out)?;
                let u = self.ng_coerce(&v, &t, &NativeTy::U32, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i32 @llvm.bswap.i32(i32 {u})");
                Ok((r, NativeTy::U32))
            }
            "bit_len" if args.len() == 1 => {
                self.need("llvm.ctlz.i64", "i64 @llvm.ctlz.i64(i64, i1)");
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::U64), ctx, out)?;
                let u = self.ng_coerce(&v, &t, &NativeTy::U64, out)?;
                let lz = self.vreg();
                let r = self.vreg();
                let _ = writeln!(out, "  {lz} = call i64 @llvm.ctlz.i64(i64 {u}, i1 false)");
                let _ = writeln!(out, "  {r} = sub i64 64, {lz}");
                Ok((r, NativeTy::I64))
            }
            "get" if args.len() == 2 => {
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::U64), ctx, out)?;
                let u = self.ng_coerce(&v, &t, &NativeTy::U64, out)?;
                let (kv, kt) = self.ng_expr(&args[1], Some(&NativeTy::U64), ctx, out)?;
                let k = self.ng_coerce(&kv, &kt, &NativeTy::U64, out)?;
                let sh = self.vreg();
                let m = self.vreg();
                let b = self.vreg();
                let _ = writeln!(out, "  {sh} = lshr i64 {u}, {k}");
                let _ = writeln!(out, "  {m} = and i64 {sh}, 1");
                let _ = writeln!(out, "  {b} = icmp ne i64 {m}, 0");
                Ok((b, NativeTy::Bool))
            }
            "set" | "clear" | "toggle" if args.len() == 2 => {
                let (v, t) = self.ng_expr(&args[0], Some(&NativeTy::I64), ctx, out)?;
                let u = self.ng_coerce(&v, &t, &NativeTy::I64, out)?;
                let (kv, kt) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let k = self.ng_coerce(&kv, &kt, &NativeTy::I64, out)?;
                let bit = self.vreg();
                let _ = writeln!(out, "  {bit} = shl i64 1, {k}");
                let r = self.vreg();
                match name {
                    "set" => {
                        let _ = writeln!(out, "  {r} = or i64 {u}, {bit}");
                    }
                    "clear" => {
                        let inv = self.vreg();
                        let _ = writeln!(out, "  {inv} = xor i64 {bit}, -1");
                        let _ = writeln!(out, "  {r} = and i64 {u}, {inv}");
                    }
                    _ => {
                        let _ = writeln!(out, "  {r} = xor i64 {u}, {bit}");
                    }
                }
                Ok((r, NativeTy::I64))
            }
            _ => Err(format!("@nogc: unknown or arity-mismatched bits.{name}")),
        }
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
