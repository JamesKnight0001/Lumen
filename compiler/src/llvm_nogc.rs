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
    U8,
    U16,
    U32,
    U64,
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
            "f64x4" => Some(NativeTy::Vec(Box::new(NativeTy::F64), 4)),
            "i32x4" => Some(NativeTy::Vec(Box::new(NativeTy::I32), 4)),
            "i32x8" => Some(NativeTy::Vec(Box::new(NativeTy::I32), 8)),
            "i64x4" => Some(NativeTy::Vec(Box::new(NativeTy::I64), 4)),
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
                    "i64" | "int" => Ok(NativeTy::I64),
                    "u8" => Ok(NativeTy::U8),
                    "u16" => Ok(NativeTy::U16),
                    "u32" => Ok(NativeTy::U32),
                    "u64" => Ok(NativeTy::U64),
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
            NativeTy::U8 => Type::Named("u8".into()),
            NativeTy::U16 => Type::Named("u16".into()),
            NativeTy::U32 => Type::Named("u32".into()),
            NativeTy::U64 => Type::Named("u64".into()),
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
                    (NativeTy::F64, 4) => "f64x4",
                    (NativeTy::I32, 4) => "i32x4",
                    (NativeTy::I32, 8) => "i32x8",
                    (NativeTy::I64, 4) => "i64x4",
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
                (NativeTy::F64, 4) => "<4 x double>",
                (NativeTy::I32, 4) => "<4 x i32>",
                (NativeTy::I32, 8) => "<8 x i32>",
                (NativeTy::I64, 4) => "<4 x i64>",
                _ => "<4 x float>",
            },
        }
    }

    pub(crate) fn is_vec(&self) -> bool {
        matches!(self, NativeTy::Vec(_, _))
    }

    pub(crate) fn slot_llty(&self, cabi: &CLayout) -> String {
        match self {
            NativeTy::Struct(s) => {
                let sz = cabi.get(s).map(|st| st.size.max(1)).unwrap_or(1);
                format!("[{sz} x i8]")
            }
            NativeTy::Array(elem, n) => {
                let ct = cabi.resolve_type(&self.to_ast()).ok();
                let sz = ct.map(|c| c.size(cabi)).unwrap_or(*n * 8).max(1);
                let _ = elem;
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
            NativeTy::Struct(s) => cabi.get(s).map(|st| st.align.max(1)).unwrap_or(8),
            NativeTy::Array(_, _) => cabi
                .resolve_type(&self.to_ast())
                .map(|c| c.align(cabi).max(1))
                .unwrap_or(8),
            NativeTy::Slice(_) => 8,
            NativeTy::Vec(elem, n) => (elem.align(cabi) * *n).clamp(16, 32),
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
                | NativeTy::U8
                | NativeTy::U16
                | NativeTy::U32
                | NativeTy::U64
        )
    }

    pub(crate) fn is_unsigned(&self) -> bool {
        matches!(
            self,
            NativeTy::U8 | NativeTy::U16 | NativeTy::U32 | NativeTy::U64 | NativeTy::Bool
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
            _ => 0,
        }
    }
}

struct NogcCtx {
    func_name: String,
    ret_ty: NativeTy,
    fastmath: bool,
    locals: HashMap<String, (String, NativeTy)>, // name -> (slot ptr reg, NativeTy)
    var_types: HashMap<String, Type>,
    loops: Vec<(String, String)>, // (continue, break)
    allocated: HashSet<String>,   // allocas already emitted in entry/body
}

impl LlvmGen {
    pub(crate) fn static_sym(name: &str, attrs: &[Attr]) -> String {
        if attrs.iter().any(|a| a.name == "no_mangle") {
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

    pub(crate) fn emit_statics(&mut self, prog: &Program) -> Result<(), String> {
        for item in prog {
            if let Item::Static {
                name,
                mutable,
                ty,
                value,
                attrs,
                ..
            } = item
            {
                let sym = Self::static_sym(name, attrs);
                let nty = NativeTy::from_ast(ty, &self.cabi)?;
                let align = nty.align(&self.cabi);
                let linkage = if *mutable { "internal global" } else { "internal constant" };
                let sec = attrs
                    .iter()
                    .find(|a| a.name == "section")
                    .and_then(|a| a.arg.as_deref())
                    .map(|s| format!(", section \"{s}\""))
                    .unwrap_or_default();
                let (llty, init) = match &nty {
                    NativeTy::Struct(_) | NativeTy::Array(_, _) => {
                        let s = nty.slot_llty(&self.cabi);
                        (s, "zeroinitializer".to_string())
                    }
                    _ => {
                        let init = match value {
                            Expr::Int(n) => n.to_string(),
                            Expr::Float(f) => format!("{f:?}"),
                            Expr::Bool(b) => if *b { "1" } else { "0" }.to_string(),
                            Expr::Zeroed | Expr::Nil => {
                                if nty.is_ptr() {
                                    "null".into()
                                } else if nty.is_float() {
                                    "0.0".into()
                                } else {
                                    "0".into()
                                }
                            }
                            _ => {
                                return Err(format!(
                                    "static '{name}': initializer must be a constant scalar or zeroed()"
                                ))
                            }
                        };
                        (nty.llty().to_string(), init)
                    }
                };
                let _ = writeln!(
                    self.globals,
                    "@{sym} = {linkage} {llty} {init}, align {align}{sec}"
                );
                self.statics.insert(name.clone(), (sym, ty.clone(), nty));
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
        if ret_ty.is_aggregate() {
            return Err(format!(
                "@nogc fn '{}': returning aggregate struct/array by value is not supported yet; pass a *T out pointer",
                f.name
            ));
        }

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
                " noalias"
            } else {
                ""
            };
            sig_params.push((p.name.clone(), effective_ty, nty.clone(), attr));
            param_tys.push(nty);
        }

        let sig_str = sig_params
            .iter()
            .enumerate()
            .map(|(i, (_, _, nty, attr))| format!("{}{attr} %a{i}", nty.llty()))
            .collect::<Vec<_>>()
            .join(", ");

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
        let mut b = String::new();
        let _ = writeln!(
            b,
            "define {} @{sym}({sig_str}){sec_attr}{inline_attr} {{",
            ret_ty.llty()
        );
        b.push_str("entry:\n");

        let mut ctx = NogcCtx {
            func_name: f.name.clone(),
            ret_ty: ret_ty.clone(),
            fastmath: f.has_attr("fastmath"),
            locals: HashMap::new(),
            var_types: HashMap::new(),
            loops: Vec::new(),
            allocated: HashSet::new(),
        };

        let mut prologue = String::new();
        for (i, (pname, ast_ty, nty, _)) in sig_params.iter().enumerate() {
            let slot = format!("%p{i}.slot");
            let align = nty.align(&self.cabi);
            let _ = writeln!(prologue, "  {slot} = alloca {}, align {align}", nty.llty());
            let _ = writeln!(
                prologue,
                "  store {} %a{i}, ptr {slot}, align {align}",
                nty.llty()
            );
            ctx.locals.insert(pname.clone(), (slot.clone(), nty.clone()));
            ctx.var_types.insert(pname.clone(), ast_ty.clone());
            ctx.allocated.insert(slot);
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
        b.push_str(&rest);
        if !terminated {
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
        b.push_str("}\n\n");
        Ok(b)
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
        let has_native_only = matches!(ret_ty, NativeTy::Slice(_) | NativeTy::Vec(_, _))
            || f.params.iter().any(|p| {
                matches!(
                    NativeTy::from_ast(&p.ty, &self.cabi),
                    Ok(NativeTy::Slice(_) | NativeTy::Vec(_, _))
                )
            });
        if has_native_only {
            self.need("lumen_nil", "i64 @lumen_nil()");
            b.push_str("  %nilv = call i64 @lumen_nil()\n  ret i64 %nilv\n}\n\n");
            return Ok(b);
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
                NativeTy::Ptr(_) | NativeTy::FnPtr => {
                    self.need("lumen_ffi_argint", "i64 @lumen_ffi_argint(i64)");
                    let r = format!("%u{i}");
                    let pv = format!("%p{i}");
                    let _ = writeln!(b, "  {r} = call i64 @lumen_ffi_argint(i64 %a{i})");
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
            Stmt::SrcLine(_) => Ok(()), // zero SrcLine overhead in @nogc!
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
                if matches!(ctx.ret_ty, NativeTy::Void) {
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
                let Expr::Range { lo, hi } = iter else {
                    return Err("@nogc: `for` requires a `lo..hi` range".into());
                };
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
                    let (rv, rty) = self.ng_expr(fval, Some(&fnty), ctx, out)?;
                    let cv = self.ng_coerce(&rv, &rty, &fnty, out)?;
                    let align = if cst.packed { 1 } else { fnty.align(&self.cabi) };
                    let _ = writeln!(
                        out,
                        "  store {} {cv}, ptr {fptr}, align {align}",
                        fnty.llty()
                    );
                }
                Ok(())
            }
            (NativeTy::Struct(sname), _) => {
                let sz = self.cabi.get(sname).map(|s| s.size).unwrap_or(0);
                let (srcp, _) = self.ng_expr(value, Some(&NativeTy::Ptr(None)), ctx, out)?;
                if sz > 0 {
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
                if let Some((_, ret)) = Self::ng_resolve_fnptr(callee, &ctx.var_types) {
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
                            "f32_to_u32" | "f64_hi32" | "f64_lo32" => NativeTy::U32,
                            "f32_to_f16" | "f32_to_bf16" => NativeTy::U16,
                            "get" => NativeTy::Bool,
                            _ => NativeTy::I64,
                        });
                    }
                    if m == "atomic" {
                        if name.starts_with("cas_") {
                            return Ok(NativeTy::Bool);
                        }
                        return Ok(if name.ends_with("_i32") {
                            NativeTy::I32
                        } else if name.ends_with("_u32") {
                            NativeTy::U32
                        } else if name.starts_with("store_") || name.starts_with("fence") {
                            NativeTy::Void
                        } else if name.ends_with("_u64") {
                            NativeTy::U64
                        } else {
                            NativeTy::I64
                        });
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
                            "channel_send" => NativeTy::Bool,
                            "mutex_lock" | "mutex_unlock" | "mutex_free" | "spinlock_lock"
                            | "spinlock_unlock" | "spinlock_free" | "barrier_wait"
                            | "barrier_free" | "channel_close" | "channel_free" => NativeTy::Void,
                            _ => NativeTy::I64,
                        });
                    }
                    if m == "math" {
                        return Ok(NativeTy::F64);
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
                            "available" | "init" | "copy_h2d" | "copy_d2h" | "copy_h2d_async"
                            | "copy_d2h_async" | "memset" | "launch" | "sync"
                            | "stream_sync" => NativeTy::Bool,
                            "device_count" | "alloc" | "stream_create" | "load_ptx" => {
                                NativeTy::I64
                            }
                            "device_name" | "alloc_pinned" => NativeTy::Ptr(None),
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

    pub(crate) fn declare_nogc_extern(&mut self, ef: &ExternFn) -> Result<(NativeTy, Vec<NativeTy>), String> {
        let ret_ty = if matches!(ef.ret, Type::Unknown | Type::Nil) {
            NativeTy::Void
        } else {
            NativeTy::from_ast(&ef.ret, &self.cabi)?
        };
        let mut ptys = Vec::with_capacity(ef.params.len());
        let mut lltys = Vec::with_capacity(ef.params.len());
        for p in &ef.params {
            let nty = NativeTy::from_ast(&p.ty, &self.cabi)?;
            lltys.push(nty.llty().to_string());
            ptys.push(nty);
        }
        self.need(
            &ef.name,
            &format!("{} @{}({})", ret_ty.llty(), ef.name, lltys.join(", ")),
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
                if let Some((params, ret)) = Self::ng_resolve_fnptr(callee, &ctx.var_types) {
                    return self.ng_call_fnptr(callee, "fn_table", &params, &ret, args, ctx, out);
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
        }
        if !self.fns.contains_key(name) && !self.externs.contains_key(name) && name != "int" && name != "float" {
            if let Some(Type::FnPtr { params, ret, .. }) = ctx.var_types.get(name).cloned() {
                return self.ng_call_fnptr(callee, name, &params, &ret, args, ctx, out);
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
            let mut call_args = Vec::new();
            let mut decl_tys = Vec::new();
            for (a, p) in args.iter().zip(f.params.iter()) {
                let pt = NativeTy::from_ast(&p.ty, &self.cabi)?;
                let (av, aty) = self.ng_expr(a, Some(&pt), ctx, out)?;
                let cv = self.ng_coerce(&av, &aty, &pt, out)?;
                call_args.push(format!("{} {cv}", pt.llty()));
                decl_tys.push(pt.llty().to_string());
            }
            self.need(
                &sym,
                &format!("{} @{sym}({})", ret_ty.llty(), decl_tys.join(", ")),
            );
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
            let mut call_args = Vec::new();
            for (a, pt) in args.iter().zip(ptys.iter()) {
                let (av, aty) = self.ng_expr(a, Some(pt), ctx, out)?;
                let cv = self.ng_coerce(&av, &aty, pt, out)?;
                call_args.push(format!("{} {cv}", pt.llty()));
            }
            if matches!(ret_ty, NativeTy::Void) {
                let _ = writeln!(out, "  call void @{}({})", ef.name, call_args.join(", "));
                return Ok(("0".into(), NativeTy::Void));
            }
            let r = self.vreg();
            let _ = writeln!(
                out,
                "  {r} = call {} @{}({})",
                ret_ty.llty(),
                ef.name,
                call_args.join(", ")
            );
            return Ok((r, ret_ty));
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
            if m == "thread" && name == "spawn" {
                if args.len() != 2 {
                    return Err("@nogc: thread.spawn expects 2 args (fn_ptr, arg)".into());
                }
                self.need("lumen_raw_thread_spawn", "i64 @lumen_raw_thread_spawn(ptr, i64)");
                let (f, ft) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let fp = self.ng_coerce(&f, &ft, &NativeTy::Ptr(None), out)?;
                let (a, at) = self.ng_expr(&args[1], Some(&NativeTy::I64), ctx, out)?;
                let a64 = self.ng_coerce(&a, &at, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_raw_thread_spawn(ptr {fp}, i64 {a64})");
                return Ok((r, NativeTy::I64));
            }
            if m == "thread" && name == "join" {
                if args.len() != 1 {
                    return Err("@nogc: thread.join expects 1 arg (handle)".into());
                }
                self.need("lumen_raw_thread_join", "i64 @lumen_raw_thread_join(i64)");
                let (h, ht) = self.ng_expr(&args[0], Some(&NativeTy::I64), ctx, out)?;
                let h64 = self.ng_coerce(&h, &ht, &NativeTy::I64, out)?;
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_raw_thread_join(i64 {h64})");
                return Ok((r, NativeTy::I64));
            }
            if crate::builtins::is_module(m)
                && !ctx.locals.contains_key(m)
                && !self.statics.contains_key(m)
            {
                return self.ng_boxed_module_call(m, name, args, ctx, out);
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
                let mut call_args = vec![format!("ptr {sc}")];
                let mut decl_tys = vec!["ptr".to_string()];
                for (a, p) in args.iter().zip(m.params.iter().skip(1)) {
                    let pt = NativeTy::from_ast(&p.ty, &self.cabi)?;
                    let (av, aty) = self.ng_expr(a, Some(&pt), ctx, out)?;
                    let cv = self.ng_coerce(&av, &aty, &pt, out)?;
                    call_args.push(format!("{} {cv}", pt.llty()));
                    decl_tys.push(pt.llty().to_string());
                }
                self.need(
                    &sym,
                    &format!("{} @{sym}({})", ret_ty.llty(), decl_tys.join(", ")),
                );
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
            "alloc_aligned" | "free_aligned" | "virtual_alloc" | "virtual_free" | "protect"
            | "realloc" | "cmp" | "mmap_ro" | "mmap_rw" | "mmap_size" | "munmap" => {
                self.ng_boxed_module_call("mem", name, args, ctx, out)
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

    fn ng_atomic_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        match name {
            "fence_acquire" => {
                out.push_str("  fence acquire\n");
                Ok(("0".into(), NativeTy::Void))
            }
            "fence_release" => {
                out.push_str("  fence release\n");
                Ok(("0".into(), NativeTy::Void))
            }
            "fence_seq_cst" | "fence" => {
                out.push_str("  fence seq_cst\n");
                Ok(("0".into(), NativeTy::Void))
            }
            _ => {
                let (wty, align) = if name.ends_with("_i32") {
                    (NativeTy::I32, 4)
                } else if name.ends_with("_u32") {
                    (NativeTy::U32, 4)
                } else if name.ends_with("_u64") {
                    (NativeTy::U64, 8)
                } else {
                    (NativeTy::I64, 8)
                };
                let (pv, pt) = self.ng_expr(&args[0], Some(&NativeTy::Ptr(None)), ctx, out)?;
                let p = self.ng_coerce(&pv, &pt, &NativeTy::Ptr(None), out)?;
                if name.starts_with("load_") {
                    let r = self.vreg();
                    let _ = writeln!(
                        out,
                        "  {r} = load atomic {}, ptr {p} acquire, align {align}",
                        wty.llty()
                    );
                    return Ok((r, wty));
                }
                if name.starts_with("store_") {
                    let (vv, vt) = self.ng_expr(&args[1], Some(&wty), ctx, out)?;
                    let val = self.ng_coerce(&vv, &vt, &wty, out)?;
                    let _ = writeln!(
                        out,
                        "  store atomic {} {val}, ptr {p} release, align {align}",
                        wty.llty()
                    );
                    return Ok(("0".into(), NativeTy::Void));
                }
                if name.starts_with("cas_") {
                    let (ev, et) = self.ng_expr(&args[1], Some(&wty), ctx, out)?;
                    let exp = self.ng_coerce(&ev, &et, &wty, out)?;
                    let (dv, dt) = self.ng_expr(&args[2], Some(&wty), ctx, out)?;
                    let des = self.ng_coerce(&dv, &dt, &wty, out)?;
                    let pair = self.vreg();
                    let _ = writeln!(
                        out,
                        "  {pair} = cmpxchg ptr {p}, {} {exp}, {} {des} acq_rel acquire, align {align}",
                        wty.llty(),
                        wty.llty()
                    );
                    let ok = self.vreg();
                    let _ = writeln!(out, "  {ok} = extractvalue {{ {}, i1 }} {pair}, 1", wty.llty());
                    return Ok((ok, NativeTy::Bool));
                }
                let op = if name.starts_with("xchg_") {
                    "xchg"
                } else if name.starts_with("fetch_add_") || name.starts_with("add_") {
                    "add"
                } else if name.starts_with("fetch_sub_") || name.starts_with("sub_") {
                    "sub"
                } else if name.starts_with("fetch_and_") {
                    "and"
                } else if name.starts_with("fetch_or_") {
                    "or"
                } else if name.starts_with("fetch_xor_") {
                    "xor"
                } else {
                    return Err(format!("@nogc: unknown atomic.{name}"));
                };
                let (vv, vt) = self.ng_expr(&args[1], Some(&wty), ctx, out)?;
                let val = self.ng_coerce(&vv, &vt, &wty, out)?;
                let r = self.vreg();
                let _ = writeln!(
                    out,
                    "  {r} = atomicrmw {op} ptr {p}, {} {val} seq_cst, align {align}",
                    wty.llty()
                );
                Ok((r, wty))
            }
        }
    }

    fn ng_vec_desc(suffix: &str) -> Option<(NativeTy, usize, &'static str, &'static str)> {
        match suffix {
            "f32x4" => Some((NativeTy::F32, 4, "v4f32", "<4 x float>")),
            "f32x8" => Some((NativeTy::F32, 8, "v8f32", "<8 x float>")),
            "f64x4" => Some((NativeTy::F64, 4, "v4f64", "<4 x double>")),
            "i32x4" => Some((NativeTy::I32, 4, "v4i32", "<4 x i32>")),
            "i32x8" => Some((NativeTy::I32, 8, "v8i32", "<8 x i32>")),
            "i64x4" => Some((NativeTy::I64, 4, "v4i64", "<4 x i64>")),
            _ => None,
        }
    }

    fn ng_simd_vec_ret(name: &str) -> Option<NativeTy> {
        if let Some(s) = name
            .strip_prefix("splat_")
            .or_else(|| name.strip_prefix("load_"))
            .or_else(|| name.strip_prefix("fma_"))
        {
            if let Some((el, lanes, _, _)) = Self::ng_vec_desc(s) {
                return Some(NativeTy::Vec(Box::new(el), lanes));
            }
        }
        if let Some(s) = name.strip_prefix("hsum_") {
            if let Some((el, _, _, _)) = Self::ng_vec_desc(s) {
                return Some(el);
            }
        }
        if name.starts_with("store_") {
            if let Some(s) = name.strip_prefix("store_") {
                if Self::ng_vec_desc(s).is_some() {
                    return Some(NativeTy::Void);
                }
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
                let vty = NativeTy::Vec(Box::new(el), lanes);
                let (a, at) = self.ng_expr(&args[0], Some(&vty), ctx, out)?;
                let (b, bt) = self.ng_expr(&args[1], Some(&vty), ctx, out)?;
                let (c, ct) = self.ng_expr(&args[2], Some(&vty), ctx, out)?;
                if at != vty || bt != vty || ct != vty {
                    return Err(format!("@nogc: simd.{name} requires three {suffix} vectors"));
                }
                let sym = format!("llvm.fma.{ll_suf}");
                self.need(&sym, &format!("{vll} @{sym}({vll}, {vll}, {vll})"));
                let fm = if ctx.fastmath { " fast" } else { "" };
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
                if el.is_float() {
                    let sym = format!("llvm.vector.reduce.fadd.{ll_suf}");
                    self.need(&sym, &format!("{ell} @{sym}({ell}, {vll})"));
                    let fm = if ctx.fastmath { " fast" } else { "" };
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
        self.ng_boxed_module_call("simd", name, args, ctx, out)
    }

    fn ng_math_call(
        &mut self,
        name: &str,
        args: &[Expr],
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        let fm = if ctx.fastmath { " fast" } else { "" };
        if name == "sqrt" && args.len() == 1 {
            let (v, ty) = self.ng_expr(&args[0], None, ctx, out)?;
            let fty = if matches!(ty, NativeTy::F32) {
                NativeTy::F32
            } else {
                NativeTy::F64
            };
            let fv = self.ng_coerce(&v, &ty, &fty, out)?;
            let sym = if matches!(fty, NativeTy::F32) {
                "llvm.sqrt.f32"
            } else {
                "llvm.sqrt.f64"
            };
            self.need(sym, &format!("{} @{sym}({})", fty.llty(), fty.llty()));
            let r = self.vreg();
            let _ = writeln!(out, "  {r} = call{fm} {} @{sym}({} {fv})", fty.llty(), fty.llty());
            return Ok((r, fty));
        }
        if name == "fma" && args.len() == 3 {
            let (a, at) = self.ng_expr(&args[0], None, ctx, out)?;
            let (b, bt) = self.ng_expr(&args[1], Some(&at), ctx, out)?;
            let (c, ct) = self.ng_expr(&args[2], Some(&at), ctx, out)?;
            let fty = if matches!(at, NativeTy::F32) && matches!(bt, NativeTy::F32) && matches!(ct, NativeTy::F32) {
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
            let _ = writeln!(out, "  {r} = call{fm} {lt} @{sym}({lt} {ac}, {lt} {bc}, {lt} {cc})");
            return Ok((r, fty));
        }
        self.ng_boxed_module_call("math", name, args, ctx, out)
    }

    fn ng_boxed_module_call(
        &mut self,
        module: &str,
        name: &str,
        args: &[Expr],
        ctx: &mut NogcCtx,
        out: &mut String,
    ) -> Result<(String, NativeTy), String> {
        let bf = crate::builtins::lookup(module, name)
            .ok_or_else(|| format!("@nogc: unknown builtin {module}.{name}"))?;
        if args.len() != bf.arity as usize {
            return Err(format!(
                "@nogc: {module}.{name} expects {} arg(s), got {}",
                bf.arity,
                args.len()
            ));
        }
        let mut boxed_args = Vec::with_capacity(args.len());
        for a in args {
            let (v, ty) = self.ng_expr(a, None, ctx, out)?;
            let bv = match ty {
                NativeTy::Ptr(_) | NativeTy::FnPtr => {
                    self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                    let pi = self.vreg();
                    let b = self.vreg();
                    let _ = writeln!(out, "  {pi} = ptrtoint ptr {v} to i64");
                    let _ = writeln!(out, "  {b} = call i64 @lumen_from_int(i64 {pi})");
                    b
                }
                NativeTy::F16 | NativeTy::Bf16 => {
                    self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                    let ht = ty.llty();
                    let d = self.vreg();
                    let b = self.vreg();
                    let _ = writeln!(out, "  {d} = fpext {ht} {v} to double");
                    let _ = writeln!(out, "  {b} = call i64 @lumen_from_double(double {d})");
                    b
                }
                NativeTy::F32 => {
                    self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                    let d = self.vreg();
                    let b = self.vreg();
                    let _ = writeln!(out, "  {d} = fpext float {v} to double");
                    let _ = writeln!(out, "  {b} = call i64 @lumen_from_double(double {d})");
                    b
                }
                NativeTy::F64 => {
                    self.need("lumen_from_double", "i64 @lumen_from_double(double)");
                    let b = self.vreg();
                    let _ = writeln!(out, "  {b} = call i64 @lumen_from_double(double {v})");
                    b
                }
                NativeTy::Bool => {
                    self.need("lumen_bool", "i64 @lumen_bool(i32)");
                    let z = self.vreg();
                    let b = self.vreg();
                    let _ = writeln!(out, "  {z} = zext i1 {v} to i32");
                    let _ = writeln!(out, "  {b} = call i64 @lumen_bool(i32 {z})");
                    b
                }
                _ => {
                    self.need("lumen_from_int", "i64 @lumen_from_int(i64)");
                    let v64 = self.ng_coerce(&v, &ty, &NativeTy::I64, out)?;
                    let b = self.vreg();
                    let _ = writeln!(out, "  {b} = call i64 @lumen_from_int(i64 {v64})");
                    b
                }
            };
            boxed_args.push(format!("i64 {bv}"));
        }
        self.need_call_public(bf.symbol, boxed_args.len());
        let res = self.vreg();
        let _ = writeln!(out, "  {res} = call i64 @{}({})", bf.symbol, boxed_args.join(", "));
        let ret_ty = self.ng_infer_ty(
            &Expr::Method {
                obj: Box::new(Expr::Ident(module.into())),
                name: name.into(),
                args: Vec::new(),
            },
            ctx,
        )?;
        match &ret_ty {
            NativeTy::Void => Ok(("0".into(), NativeTy::Void)),
            NativeTy::F64 => {
                self.need("lumen_export_f64", "double @lumen_export_f64(i64)");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call double @lumen_export_f64(i64 {res})");
                Ok((r, NativeTy::F64))
            }
            NativeTy::Ptr(_) => {
                self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                let i = self.vreg();
                let m = self.vreg();
                let p = self.vreg();
                let _ = writeln!(out, "  {i} = call i64 @lumen_to_int(i64 {res})");
                let _ = writeln!(out, "  {m} = and i64 {i}, 281474976710655");
                let _ = writeln!(out, "  {p} = inttoptr i64 {m} to ptr");
                Ok((p, ret_ty))
            }
            NativeTy::Bool => {
                self.need("lumen_truthy", "i32 @lumen_truthy(i64)");
                let t = self.vreg();
                let b = self.vreg();
                let _ = writeln!(out, "  {t} = call i32 @lumen_truthy(i64 {res})");
                let _ = writeln!(out, "  {b} = icmp ne i32 {t}, 0");
                Ok((b, NativeTy::Bool))
            }
            _ => {
                self.need("lumen_to_int", "i64 @lumen_to_int(i64)");
                let r = self.vreg();
                let _ = writeln!(out, "  {r} = call i64 @lumen_to_int(i64 {res})");
                Ok((r, NativeTy::I64))
            }
        }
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
    ) -> Option<(Vec<Type>, Box<Type>)> {
        match expr {
            Expr::Ident(n) => match var_types.get(n) {
                Some(Type::FnPtr { params, ret, .. }) => Some((params.clone(), ret.clone())),
                _ => None,
            },
            Expr::Index { obj, .. } => match &**obj {
                Expr::Ident(n) => match var_types.get(n) {
                    Some(Type::Array(inner, _)) | Some(Type::Ptr(inner)) => {
                        if let Type::FnPtr { params, ret, .. } = &**inner {
                            Some((params.clone(), ret.clone()))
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
        let mut call_args = Vec::new();
        for (a, pty) in args.iter().zip(params.iter()) {
            let pt = NativeTy::from_ast(pty, &self.cabi)?;
            let (av, aty) = self.ng_expr(a, Some(&pt), ctx, out)?;
            let cv = self.ng_coerce(&av, &aty, &pt, out)?;
            call_args.push(format!("{} {cv}", pt.llty()));
        }
        if matches!(ret_ty, NativeTy::Void) {
            let _ = writeln!(out, "  call void {fn_val}({})", call_args.join(", "));
            return Ok(("0".into(), NativeTy::Void));
        }
        let r = self.vreg();
        let _ = writeln!(
            out,
            "  {r} = call {} {fn_val}({})",
            ret_ty.llty(),
            call_args.join(", ")
        );
        Ok((r, ret_ty))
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
            _ => self.ng_boxed_module_call("bits", name, args, ctx, out),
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
