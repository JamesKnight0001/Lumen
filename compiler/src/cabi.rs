//! C layout for `repr(C)` and `repr(C, packed)` structs and typed pointers.
//!
//! `repr(C)` structs describe C-compatible memory reached via typed pointers
//! (`*T`) or C-allocated buffers (`mem.alloc`). Field reads/writes, pointer
//! indexing (`p[i]`), array indexing (`p.arr[j]`), and dereferences (`*p`)
//! compile directly to byte-offset memory accesses with zero GC boxing.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::ast::{wrap48, ArrayLen, Expr, FStrPart, Item, Program, Stmt, StructDef, Type};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CType {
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
    Bool,
    /// `ptr` (untyped `void *`) or `*T`.
    Ptr(Option<Box<CType>>),
    /// `[T; N]` inline fixed-size array.
    Array(Box<CType>, usize),
    /// `[]T` fat slice `{ ptr, len }`.
    Slice(Box<CType>),
    /// `fn(T1, T2) -> R` C function pointer.
    FnPtr,
    /// Nested `repr(C)` struct or union stored inline.
    Struct(String),
}

impl CType {
    pub fn size(&self, layout: &CLayout) -> usize {
        match self {
            CType::I8 | CType::U8 | CType::Bool => 1,
            CType::I16 | CType::U16 | CType::F16 | CType::Bf16 => 2,
            CType::I32 | CType::U32 | CType::F32 => 4,
            CType::I64 | CType::U64 | CType::F64 => 8,
            CType::Ptr(_) | CType::FnPtr => layout.ptr_size,
            CType::Slice(_) => layout.ptr_size * 2,
            CType::Array(elem, n) => elem
                .size(layout)
                .checked_mul(*n)
                .expect("cabi: array size overflow"),
            CType::Struct(name) => layout
                .structs
                .get(name)
                .map(|s| s.size)
                .unwrap_or_else(|| panic!("cabi: unresolved struct {name}")),
        }
    }

    pub fn align(&self, layout: &CLayout) -> usize {
        match self {
            CType::I8 | CType::U8 | CType::Bool => 1,
            CType::I16 | CType::U16 | CType::F16 | CType::Bf16 => 2,
            CType::I32 | CType::U32 | CType::F32 => 4,
            CType::I64 | CType::U64 | CType::F64 => 8,
            CType::Ptr(_) | CType::FnPtr | CType::Slice(_) => layout.ptr_size,
            CType::Array(elem, _) => elem.align(layout),
            CType::Struct(name) => layout
                .structs
                .get(name)
                .map(|s| s.align)
                .unwrap_or_else(|| panic!("cabi: unresolved struct {name}")),
        }
    }

    pub fn c_name(&self) -> String {
        match self {
            CType::I8 => "int8_t".into(),
            CType::I16 => "int16_t".into(),
            CType::I32 => "int32_t".into(),
            CType::I64 => "int64_t".into(),
            CType::U8 => "uint8_t".into(),
            CType::U16 => "uint16_t".into(),
            CType::U32 => "uint32_t".into(),
            CType::U64 | CType::F16 | CType::Bf16 => if matches!(self, CType::U64) { "uint64_t".into() } else { "uint16_t".into() },
            CType::F32 => "float".into(),
            CType::F64 => "double".into(),
            CType::Bool => "bool".into(),
            CType::Ptr(None) | CType::FnPtr => "void *".into(),
            CType::Ptr(Some(inner)) => match &**inner {
                CType::Ptr(_) => format!("{}*", inner.c_name()),
                _ => format!("{} *", inner.c_name()),
            },
            CType::Slice(elem) => format!("struct {{ {} *ptr; size_t len; }}", elem.c_name()),
            CType::Array(elem, _) => elem.c_name(),
            CType::Struct(s) => s.clone(),
        }
    }

    /// Render a field declaration `type name[dim0][dim1]` in C syntax.
    pub fn c_field_decl(&self, name: &str, is_volatile: bool) -> String {
        self.c_field_decl_full(name, is_volatile, None, false)
    }

    pub fn c_field_decl_full(
        &self,
        name: &str,
        is_volatile: bool,
        bit_offset: Option<(u8, u8)>,
        is_flexible: bool,
    ) -> String {
        let mut dims = Vec::new();
        let mut cur = self;
        while let CType::Array(elem, n) = cur {
            dims.push(*n);
            cur = elem;
        }
        let base = if is_volatile {
            format!("volatile {}", cur.c_name())
        } else {
            cur.c_name()
        };
        let mut decl = if base.ends_with('*') {
            format!("{base}{name}")
        } else {
            format!("{base} {name}")
        };
        for (i, d) in dims.iter().enumerate() {
            if is_flexible && i == 0 && *d == 0 {
                decl.push_str("[]");
            } else {
                decl.push_str(&format!("[{d}]"));
            }
        }
        if let Some((_, bw)) = bit_offset {
            decl.push_str(&format!(" : {bw}"));
        }
        decl
    }

    /// The C integer type as a load width in bytes (0 for non-integers).
    pub fn int_bytes(&self) -> usize {
        match self {
            CType::I8 | CType::U8 => 1,
            CType::I16 | CType::U16 | CType::F16 | CType::Bf16 => 2,
            CType::I32 | CType::U32 => 4,
            CType::I64 | CType::U64 => 8,
            _ => 0,
        }
    }

    pub fn is_signed(&self) -> bool {
        matches!(self, CType::I8 | CType::I16 | CType::I32 | CType::I64)
    }

    pub fn contains_bool(&self) -> bool {
        match self {
            CType::Bool => true,
            CType::Ptr(Some(inner)) => inner.contains_bool(),
            CType::Array(elem, _) => elem.contains_bool(),
            _ => false,
        }
    }

    pub fn innermost_struct(&self) -> Option<&str> {
        match self {
            CType::Struct(s) => Some(s.as_str()),
            CType::Array(elem, _) => elem.innermost_struct(),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DataModel {
    #[default]
    Llp64,
    Lp64,
}

impl DataModel {
    pub fn host_default() -> Self {
        if cfg!(windows) {
            Self::Llp64
        } else {
            Self::Lp64
        }
    }
}

/// The fixed-width spelling of a C scalar type name (`c_int` is `i32`), or the
/// name itself. Every engine resolves extern and layout types through this
/// table, so a C alias means the same width everywhere.
pub fn canonical_scalar(name: &str, model: DataModel) -> &str {
    match name {
        "c_char" | "c_schar" => "i8",
        "c_uchar" => "u8",
        "c_short" => "i16",
        "c_ushort" => "u16",
        "c_int" => "i32",
        "c_uint" => "u32",
        "c_long" if matches!(model, DataModel::Lp64) => "i64",
        "c_long" => "i32",
        "c_ulong" if matches!(model, DataModel::Lp64) => "u64",
        "c_ulong" => "u32",
        "int" => "i64",
        "size_t" | "c_size_t" => "usize",
        "ssize_t" | "c_ssize_t" => "isize",
        "c_float" => "f32",
        "c_double" | "float" => "f64",
        other => other,
    }
}

/// An extern declaration with its C scalar aliases resolved for code
/// generation. The backends pick registers and extensions by exact name.
pub fn canonical_extern(ef: &crate::ast::ExternFn, model: DataModel) -> crate::ast::ExternFn {
    let fix = |ty: &mut Type| {
        if let Type::Named(n) = ty {
            let canon = canonical_scalar(n, model);
            if canon != n {
                *n = canon.to_string();
            }
        }
    };
    let mut out = ef.clone();
    out.params.iter_mut().for_each(|p| fix(&mut p.ty));
    fix(&mut out.ret);
    out
}

/// Whether an extern returns C text: `Some(false)` for `str`, where NULL is an
/// error, and `Some(true)` for `str?`, where NULL is `nil`.
pub fn extern_str_return(ret: &Type) -> Option<bool> {
    let is_str = |t: &Type| matches!(t, Type::Named(n) if n == "str");
    match ret {
        Type::Optional(inner) if is_str(inner) => Some(true),
        t if is_str(t) => Some(false),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct CField {
    pub name: String,
    pub ty: CType,
    /// The type as the program declares it, with what a function pointer takes.
    pub declared: Type,
    pub offset: usize,
    /// Reads/writes through this field must be volatile (MMIO).
    pub is_volatile: bool,
    /// Optional bitfield `(bit_offset_in_unit, bit_width)`.
    pub bit_offset: Option<(u8, u8)>,
}

#[derive(Debug, Clone)]
pub struct CStruct {
    pub name: String,
    pub fields: Vec<CField>,
    /// Fields promoted from anonymous nested `_anon*` struct/union members.
    pub promoted_fields: Vec<CField>,
    pub size: usize,
    pub align: usize,
    pub packed: bool,
    pub is_union: bool,
}

/// Kind code of a field that an extern call can fill from a plain Lumen
/// value, or None. `lumen_ffi_struct_arg` in `lumen_rt.c` and
/// `ffi::pack_struct_value` use the same numbers.
pub fn pack_kind(t: &CType) -> Option<u8> {
    Some(match t {
        CType::I8 => 1,
        CType::U8 => 2,
        CType::I16 => 3,
        CType::U16 => 4,
        CType::I32 => 5,
        CType::U32 => 6,
        CType::I64 => 7,
        CType::U64 => 8,
        CType::F32 => 9,
        CType::F64 => 10,
        CType::Bool => 11,
        CType::Ptr(_) | CType::FnPtr => 12,
        _ => return None,
    })
}

impl CStruct {
    /// `(name, offset, kind)` of every field, for passing a Lumen struct value
    /// where C takes this struct by value. None when a field has no plain
    /// Lumen value (a nested struct, array, slice, bitfield or half float) or
    /// the type is a union: such a value must be passed as a `cffi.cbuf`.
    pub fn pack_fields(&self) -> Option<Vec<(&str, usize, u8)>> {
        if self.is_union || !self.promoted_fields.is_empty() {
            return None;
        }
        self.fields
            .iter()
            .map(|f| {
                if f.bit_offset.is_some() {
                    return None;
                }
                Some((f.name.as_str(), f.offset, pack_kind(&f.ty)?))
            })
            .collect()
    }

    pub fn field(&self, name: &str) -> Option<&CField> {
        self.fields
            .iter()
            .find(|f| f.name == name)
            .or_else(|| self.promoted_fields.iter().find(|f| f.name == name))
    }
}

#[derive(Debug, Clone)]
pub struct CLayout {
    pub structs: BTreeMap<String, CStruct>,
    pub ptr_size: usize,
    pub data_model: DataModel,
}

impl Default for CLayout {
    fn default() -> Self {
        Self {
            structs: BTreeMap::new(),
            ptr_size: 8,
            data_model: DataModel::Llp64,
        }
    }
}

impl CLayout {
    pub fn from_program(prog: &Program) -> Result<Self, String> {
        Self::from_program_with_consts_and_ptr_size(prog, &HashMap::new(), 8)
    }

    pub fn from_program_with_ptr_size(prog: &Program, ptr_size: usize) -> Result<Self, String> {
        Self::from_program_with_consts_and_ptr_size(prog, &HashMap::new(), ptr_size)
    }

    pub fn from_program_with_consts(
        prog: &Program,
        const_ints: &HashMap<String, i64>,
    ) -> Result<Self, String> {
        Self::from_program_with_consts_and_ptr_size(prog, const_ints, 8)
    }

    pub fn from_program_with_consts_and_ptr_size(
        prog: &Program,
        const_ints: &HashMap<String, i64>,
        ptr_size: usize,
    ) -> Result<Self, String> {
        Self::from_program_full(prog, const_ints, ptr_size, DataModel::Llp64)
    }

    pub fn from_program_full(
        prog: &Program,
        const_ints: &HashMap<String, i64>,
        ptr_size: usize,
        data_model: DataModel,
    ) -> Result<Self, String> {
        let defs: Vec<&StructDef> = prog
            .iter()
            .filter_map(|item| match item {
                Item::Struct(s) if s.repr_c => Some(s),
                _ => None,
            })
            .collect();

        let mut layout = CLayout {
            structs: BTreeMap::new(),
            ptr_size,
            data_model,
        };
        for def in &defs {
            if !valid_c_name(&def.name) {
                return Err(format!(
                    "repr(C) struct '{}' is not a valid C type name",
                    def.name
                ));
            }
            if def.name == "main" {
                return Err("repr(C) struct cannot be named 'main'".into());
            }
            let mut seen = HashSet::new();
            for f in &def.fields {
                if !valid_c_name(&f.name) {
                    return Err(format!(
                        "repr(C) struct '{}': field '{}' is not a valid C identifier",
                        def.name, f.name
                    ));
                }
                if !seen.insert(f.name.as_str()) {
                    return Err(format!(
                        "repr(C) struct '{}': duplicate field '{}'",
                        def.name, f.name
                    ));
                }
            }
        }
        // Resolve every struct deterministically; recursion detects cycles.
        for def in &defs {
            resolve_struct(
                def.name.as_str(),
                &defs,
                const_ints,
                &mut layout,
                &mut Vec::new(),
            )?;
        }
        Ok(layout)
    }

    pub fn get(&self, name: &str) -> Option<&CStruct> {
        self.structs.get(name)
    }

    /// Resolve an arbitrary C type using the structs defined in `self`.
    pub fn resolve_type(&self, ty: &Type) -> Result<CType, String> {
        let names: HashSet<&str> = self.structs.keys().map(|s| s.as_str()).collect();
        resolve_c_type_with_model(ty, &names, &HashMap::new(), self.data_model)
    }

    pub fn resolve_type_with_consts(
        &self,
        ty: &Type,
        const_ints: &HashMap<String, i64>,
    ) -> Result<CType, String> {
        let names: HashSet<&str> = self.structs.keys().map(|s| s.as_str()).collect();
        resolve_c_type_with_model(ty, &names, const_ints, self.data_model)
    }

    /// Structs ordered so that an inline nested struct is emitted first.
    pub fn ordered(&self) -> Vec<&CStruct> {
        let mut out: Vec<&CStruct> = Vec::new();
        let mut seen = HashSet::new();
        for name in self.structs.keys() {
            self.push_ordered(name, &mut out, &mut seen);
        }
        out
    }

    fn push_ordered<'a>(
        &'a self,
        name: &str,
        out: &mut Vec<&'a CStruct>,
        seen: &mut HashSet<String>,
    ) {
        if !seen.insert(name.to_string()) {
            return;
        }
        if let Some(s) = self.structs.get(name) {
            for f in &s.fields {
                if let Some(n) = f.ty.innermost_struct() {
                    self.push_ordered(n, out, seen);
                }
            }
            out.push(s);
        }
    }
}

fn resolve_struct(
    name: &str,
    defs: &[&StructDef],
    const_ints: &HashMap<String, i64>,
    layout: &mut CLayout,
    stack: &mut Vec<String>,
) -> Result<(), String> {
    if layout.structs.contains_key(name) {
        return Ok(());
    }
    if stack.iter().any(|n| n == name) {
        return Err(format!(
            "repr(C) struct '{}' contains itself by value (cycle: {})",
            name,
            stack.join(" -> ")
        ));
    }
    let def = defs
        .iter()
        .find(|d| d.name == name)
        .ok_or_else(|| format!("repr(C) struct '{name}' is not defined"))?;
    stack.push(name.to_string());

    let names: HashSet<&str> = defs.iter().map(|d| d.name.as_str()).collect();
    let mut offset = 0usize;
    let mut max_size = 0usize;
    let mut align = 1usize;
    let mut fields = Vec::new();
    let mut promoted_fields: Vec<CField> = Vec::new();
    let mut bf_state: Option<(usize, usize, u8)> = None;
    for f in &def.fields {
        let ty = resolve_c_type_with_model(&f.ty, &names, const_ints, layout.data_model).map_err(|e| {
            format!("repr(C) struct '{name}': field '{}': {e}", f.name)
        })?;
        if f.is_volatile && ty.innermost_struct().is_some() {
            return Err(format!(
                "repr(C) struct '{}': volatile field '{}' must be a scalar, not a nested struct",
                def.name, f.name
            ));
        }
        if let Some(n) = ty.innermost_struct() {
            resolve_struct(n, defs, const_ints, layout, stack)?;
        }
        let a = if def.packed { 1 } else { ty.align(layout) };
        if let Some(bw) = f.bit_width {
            let is_int_bf = matches!(
                ty,
                CType::I8
                    | CType::U8
                    | CType::I16
                    | CType::U16
                    | CType::I32
                    | CType::U32
                    | CType::I64
                    | CType::U64
                    | CType::Bool
            );
            if !is_int_bf {
                return Err(format!(
                    "repr(C) struct '{}': bitfield '{}' must have an integer or bool type",
                    def.name, f.name
                ));
            }
            let unit_bytes = if matches!(ty, CType::Bool) { 1 } else { ty.int_bytes() };
            let unit_bits = (unit_bytes * 8) as u8;
            if bw > unit_bits {
                return Err(format!(
                    "repr(C) struct '{}': bitfield '{}' width {} exceeds type width {}",
                    def.name, f.name, bw, unit_bits
                ));
            }
            if bw == 0 {
                bf_state = None;
                if !def.is_union {
                    offset = align_up(offset, a);
                }
                align = align.max(a);
                continue;
            }
            if def.is_union {
                fields.push(CField {
                    name: f.name.clone(),
                    ty,
                    declared: f.ty.clone(),
                    offset: 0,
                    is_volatile: f.is_volatile,
                    bit_offset: Some((0, bw)),
                });
                max_size = max_size.max(unit_bytes);
                align = align.max(a);
            } else {
                let packed_into = match bf_state {
                    Some((u_off, u_bytes, next_bit))
                        if u_bytes == unit_bytes
                            && (next_bit as u16 + bw as u16) <= (unit_bits as u16) =>
                    {
                        Some((u_off, u_bytes, next_bit))
                    }
                    _ => None,
                };
                if let Some((u_off, u_bytes, bit_pos)) = packed_into {
                    bf_state = Some((u_off, u_bytes, next_bit_end(bit_pos, bw)));
                    fields.push(CField {
                        name: f.name.clone(),
                        ty,
                        declared: f.ty.clone(),
                        offset: u_off,
                        is_volatile: f.is_volatile,
                        bit_offset: Some((bit_pos, bw)),
                    });
                } else {
                    offset = align_up(offset, a);
                    let u_off = offset;
                    offset = offset
                        .checked_add(unit_bytes)
                        .ok_or_else(|| format!("repr(C) struct '{}' layout overflow", def.name))?;
                    bf_state = Some((u_off, unit_bytes, bw));
                    fields.push(CField {
                        name: f.name.clone(),
                        ty,
                        declared: f.ty.clone(),
                        offset: u_off,
                        is_volatile: f.is_volatile,
                        bit_offset: Some((0, bw)),
                    });
                }
                align = align.max(a);
            }
            continue;
        }
        bf_state = None;
        let s = ty.size(layout);
        let field_offset = if def.is_union {
            fields.push(CField {
                name: f.name.clone(),
                ty: ty.clone(),
                declared: f.ty.clone(),
                offset: 0,
                is_volatile: f.is_volatile,
                bit_offset: None,
            });
            max_size = max_size.max(s);
            align = align.max(a);
            0usize
        } else {
            offset = align_up(offset, a);
            let fo = offset;
            fields.push(CField {
                name: f.name.clone(),
                ty: ty.clone(),
                declared: f.ty.clone(),
                offset: fo,
                is_volatile: f.is_volatile,
                bit_offset: None,
            });
            offset = offset
                .checked_add(s)
                .ok_or_else(|| format!("repr(C) struct '{}' layout overflow", def.name))?;
            align = align.max(a);
            fo
        };
        if f.name.starts_with("_anon") {
            if let CType::Struct(sub_name) = &ty {
                if let Some(sub) = layout.structs.get(sub_name) {
                    for sf in sub.fields.iter().chain(sub.promoted_fields.iter()) {
                        if !fields.iter().any(|x| x.name == sf.name)
                            && !promoted_fields.iter().any(|x| x.name == sf.name)
                        {
                            promoted_fields.push(CField {
                                name: sf.name.clone(),
                                ty: sf.ty.clone(),
                                declared: sf.declared.clone(),
                                offset: field_offset + sf.offset,
                                is_volatile: f.is_volatile || sf.is_volatile,
                                bit_offset: sf.bit_offset,
                            });
                        }
                    }
                }
            }
        }
    }
    if let Some(ea) = def.align {
        align = align.max(ea);
    }
    let raw_size = if def.is_union { max_size } else { offset };
    let size = if def.packed {
        if let Some(ea) = def.align {
            align_up(raw_size, ea)
        } else {
            align = 1;
            raw_size
        }
    } else {
        align_up(raw_size, align)
    };
    stack.pop();
    layout.structs.insert(
        name.to_string(),
        CStruct {
            name: name.to_string(),
            fields,
            promoted_fields,
            size,
            align,
            packed: def.packed,
            is_union: def.is_union,
        },
    );
    Ok(())
}

#[inline]
fn next_bit_end(bit_pos: u8, bw: u8) -> u8 {
    bit_pos + bw
}

pub fn resolve_c_type_with_set(
    ty: &Type,
    repr_names: &HashSet<&str>,
    const_ints: &HashMap<String, i64>,
) -> Result<CType, String> {
    resolve_c_type_with_model(ty, repr_names, const_ints, DataModel::Llp64)
}

pub fn resolve_c_type_with_model(
    ty: &Type,
    repr_names: &HashSet<&str>,
    const_ints: &HashMap<String, i64>,
    model: DataModel,
) -> Result<CType, String> {
    match ty {
        Type::Named(n) => match canonical_scalar(n, model) {
            "i8" => Ok(CType::I8),
            "i16" => Ok(CType::I16),
            "i32" => Ok(CType::I32),
            "i64" => Ok(CType::I64),
            "u8" => Ok(CType::U8),
            "u16" => Ok(CType::U16),
            "u32" => Ok(CType::U32),
            "u64" => Ok(CType::U64),
            "f16" => Ok(CType::F16),
            "bf16" => Ok(CType::Bf16),
            "f32" => Ok(CType::F32),
            "f64" => Ok(CType::F64),
            "bool" => Ok(CType::Bool),
            "usize" => Ok(CType::U64),
            "isize" => Ok(CType::I64),
            "ptr" => Ok(CType::Ptr(None)),
            other if repr_names.contains(other) => Ok(CType::Struct(other.to_string())),
            other => Err(format!(
                "type '{other}' has no C layout (use a fixed-width integer, f32, f64, bool, ptr, [T; N], or a repr(C) struct)"
            )),
        },
        Type::Ptr(inner) => match &**inner {
            Type::Named(n) if n == "ptr" => Ok(CType::Ptr(None)),
            other => {
                let pt = resolve_c_type_with_model(other, repr_names, const_ints, model)?;
                Ok(CType::Ptr(Some(Box::new(pt))))
            }
        },
        Type::Array(elem, len) => {
            let n = match len {
                ArrayLen::Lit(n) => *n,
                ArrayLen::Const(c) => {
                    let v = const_ints
                        .get(c)
                        .copied()
                        .ok_or_else(|| format!("unresolved const array length '{c}'"))?;
                    if v < 0 {
                        return Err(format!("negative array length '{c}' = {v}"));
                    }
                    v as usize
                }
            };
            let el = resolve_c_type_with_model(elem, repr_names, const_ints, model)?;
            Ok(CType::Array(Box::new(el), n))
        }
        Type::Slice(elem) => {
            let el = resolve_c_type_with_model(elem, repr_names, const_ints, model)?;
            Ok(CType::Slice(Box::new(el)))
        }
        Type::FnPtr { .. } => Ok(CType::FnPtr),
        _ => Err("type has no C layout".into()),
    }
}

/// Evaluate a single `sizeof`/`alignof`/`offsetof` expression against `layout`.
pub fn eval_layout_intrinsic(
    e: &Expr,
    layout: &CLayout,
    const_ints: &HashMap<String, i64>,
) -> Result<Option<i64>, String> {
    match e {
        Expr::SizeOf(ty) => {
            let ct = layout.resolve_type_with_consts(ty, const_ints)?;
            Ok(Some(wrap48(ct.size(layout) as i64)))
        }
        Expr::AlignOf(ty) => {
            let ct = layout.resolve_type_with_consts(ty, const_ints)?;
            Ok(Some(wrap48(ct.align(layout) as i64)))
        }
        Expr::OffsetOf { ty, field } => {
            let st = layout
                .get(ty)
                .ok_or_else(|| format!("offsetof: '{ty}' is not a repr(C) struct"))?;
            let f = st
                .field(field)
                .ok_or_else(|| format!("offsetof: struct '{ty}' has no field '{field}'"))?;
            Ok(Some(wrap48(f.offset as i64)))
        }
        _ => Ok(None),
    }
}

/// Replace every `sizeof`, `alignof`, and `offsetof` in `prog` with its integer constant.
pub fn expand_layout_intrinsics(prog: &mut Program) -> Result<(), String> {
    expand_layout_intrinsics_with_ptr_size(prog, 8)
}

pub fn expand_layout_intrinsics_with_ptr_size(
    prog: &mut Program,
    ptr_size: usize,
) -> Result<(), String> {
    let layout = CLayout::from_program_with_ptr_size(prog, ptr_size)?;
    let mut const_ints = HashMap::new();
    for item in prog.iter() {
        if let Item::Const {
            name,
            value: Expr::Int(v),
            ..
        } = item
        {
            const_ints.insert(name.clone(), *v);
        }
    }
    for item in prog.iter_mut() {
        match item {
            Item::Fn(f) => {
                for p in f.params.iter_mut() {
                    if let Some(d) = &mut p.default {
                        expand_expr_intrinsics(d, &layout, &const_ints)?;
                    }
                }
                expand_block_intrinsics(&mut f.body, &layout, &const_ints)?;
            }
            Item::Struct(s) => {
                for m in s.methods.iter_mut() {
                    for p in m.params.iter_mut() {
                        if let Some(d) = &mut p.default {
                            expand_expr_intrinsics(d, &layout, &const_ints)?;
                        }
                    }
                    expand_block_intrinsics(&mut m.body, &layout, &const_ints)?;
                }
            }
            Item::Stmt(s) => expand_stmt_intrinsics(s, &layout, &const_ints)?,
            Item::Const { value, .. } | Item::Static { value, .. } => {
                expand_expr_intrinsics(value, &layout, &const_ints)?;
            }
            Item::Trait(_)
            | Item::Enum(_)
            | Item::TypeAlias { .. }
            | Item::ExternBlock(_)
            | Item::Import(_) => {}
        }
    }
    Ok(())
}

fn expand_block_intrinsics(
    body: &mut [Stmt],
    layout: &CLayout,
    const_ints: &HashMap<String, i64>,
) -> Result<(), String> {
    for s in body.iter_mut() {
        expand_stmt_intrinsics(s, layout, const_ints)?;
    }
    Ok(())
}

fn expand_stmt_intrinsics(
    s: &mut Stmt,
    layout: &CLayout,
    const_ints: &HashMap<String, i64>,
) -> Result<(), String> {
    match s {
        Stmt::Let { value, .. } => expand_expr_intrinsics(value, layout, const_ints),
        Stmt::Assign { target, value } => {
            expand_expr_intrinsics(target, layout, const_ints)?;
            expand_expr_intrinsics(value, layout, const_ints)
        }
        Stmt::DerefAssign { ptr, value } => {
            expand_expr_intrinsics(ptr, layout, const_ints)?;
            expand_expr_intrinsics(value, layout, const_ints)
        }
        Stmt::ExprStmt(e) | Stmt::Return(Some(e)) | Stmt::Raise(e) | Stmt::Yield(Some(e)) => {
            expand_expr_intrinsics(e, layout, const_ints)
        }
        Stmt::Return(None) | Stmt::Yield(None) | Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => Ok(()),
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            expand_expr_intrinsics(cond, layout, const_ints)?;
            expand_block_intrinsics(then, layout, const_ints)?;
            for (c, b) in elifs.iter_mut() {
                expand_expr_intrinsics(c, layout, const_ints)?;
                expand_block_intrinsics(b, layout, const_ints)?;
            }
            if let Some(b) = els {
                expand_block_intrinsics(b, layout, const_ints)?;
            }
            Ok(())
        }
        Stmt::While { cond, body } => {
            expand_expr_intrinsics(cond, layout, const_ints)?;
            expand_block_intrinsics(body, layout, const_ints)
        }
        Stmt::For { iter, body, .. } => {
            expand_expr_intrinsics(iter, layout, const_ints)?;
            expand_block_intrinsics(body, layout, const_ints)
        }
        Stmt::Try {
            body, catch_body, ..
        } => {
            expand_block_intrinsics(body, layout, const_ints)?;
            expand_block_intrinsics(catch_body, layout, const_ints)
        }
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
            expand_block_intrinsics(body, layout, const_ints)
        }
    }
}

fn expand_expr_intrinsics(
    e: &mut Expr,
    layout: &CLayout,
    const_ints: &HashMap<String, i64>,
) -> Result<(), String> {
    if let Some(v) = eval_layout_intrinsic(e, layout, const_ints)? {
        *e = Expr::Int(v);
        return Ok(());
    }
    match e {
        Expr::Unary { expr, .. }
        | Expr::Deref(expr)
        | Expr::AddrOf(expr)
        | Expr::Cast { expr, .. } => expand_expr_intrinsics(expr, layout, const_ints),
        Expr::InlineAsm { inputs, .. } => {
            for a in inputs.iter_mut() {
                expand_expr_intrinsics(a, layout, const_ints)?;
            }
            Ok(())
        }
        Expr::Binary { lhs, rhs, .. } => {
            expand_expr_intrinsics(lhs, layout, const_ints)?;
            expand_expr_intrinsics(rhs, layout, const_ints)
        }
        Expr::Call { callee, args } => {
            expand_expr_intrinsics(callee, layout, const_ints)?;
            for a in args.iter_mut() {
                expand_expr_intrinsics(a, layout, const_ints)?;
            }
            Ok(())
        }
        Expr::NamedCall { callee, args } => {
            expand_expr_intrinsics(callee, layout, const_ints)?;
            for (_, a) in args.iter_mut() {
                expand_expr_intrinsics(a, layout, const_ints)?;
            }
            Ok(())
        }
        Expr::Field { obj, .. } => expand_expr_intrinsics(obj, layout, const_ints),
        Expr::Method { obj, args, .. } => {
            expand_expr_intrinsics(obj, layout, const_ints)?;
            for a in args.iter_mut() {
                expand_expr_intrinsics(a, layout, const_ints)?;
            }
            Ok(())
        }
        Expr::List(xs) => {
            for x in xs.iter_mut() {
                expand_expr_intrinsics(x, layout, const_ints)?;
            }
            Ok(())
        }
        Expr::Map(pairs) => {
            for (k, v) in pairs.iter_mut() {
                expand_expr_intrinsics(k, layout, const_ints)?;
                expand_expr_intrinsics(v, layout, const_ints)?;
            }
            Ok(())
        }
        Expr::Range { lo, hi } => {
            expand_expr_intrinsics(lo, layout, const_ints)?;
            expand_expr_intrinsics(hi, layout, const_ints)
        }
        Expr::IfElse { cond, then, els } => {
            expand_expr_intrinsics(cond, layout, const_ints)?;
            expand_expr_intrinsics(then, layout, const_ints)?;
            expand_expr_intrinsics(els, layout, const_ints)
        }
        Expr::ListComp {
            elem, iter, cond, ..
        } => {
            expand_expr_intrinsics(elem, layout, const_ints)?;
            expand_expr_intrinsics(iter, layout, const_ints)?;
            if let Some(c) = cond {
                expand_expr_intrinsics(c, layout, const_ints)?;
            }
            Ok(())
        }
        Expr::Index { obj, index } => {
            expand_expr_intrinsics(obj, layout, const_ints)?;
            expand_expr_intrinsics(index, layout, const_ints)
        }
        Expr::Slice { obj, lo, hi } => {
            expand_expr_intrinsics(obj, layout, const_ints)?;
            if let Some(l) = lo {
                expand_expr_intrinsics(l, layout, const_ints)?;
            }
            if let Some(h) = hi {
                expand_expr_intrinsics(h, layout, const_ints)?;
            }
            Ok(())
        }
        Expr::Lambda { body, .. } => expand_block_intrinsics(body, layout, const_ints),
        Expr::Closure { captures, .. } => {
            for c in captures.iter_mut() {
                expand_expr_intrinsics(c, layout, const_ints)?;
            }
            Ok(())
        }
        Expr::FStr(parts) => {
            for p in parts.iter_mut() {
                if let FStrPart::Expr(ex) = p {
                    expand_expr_intrinsics(ex, layout, const_ints)?;
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Resolved C memory access (`*p`, `p[i]`, `p.field`, `p[i].field`, `p.arr[j]`, ...).
#[derive(Debug, Clone)]
pub struct ResolvedCAccess {
    pub base: Expr,
    pub const_offset: usize,
    pub dyn_terms: Vec<(Expr, usize)>,
    pub ty: CType,
    pub is_volatile: bool,
    pub align: usize,
    /// True when `base` is an inline stack/static repr(C) struct or [T; N] value
    /// (whose alloca/global pointer IS the base address rather than holding an integer address).
    pub is_stack_val: bool,
    pub bit_offset: Option<(u8, u8)>,
}

impl ResolvedCAccess {
    /// The variable this access goes through when its annotation is a struct
    /// or array by value, as in `p: V`. Such a variable holds either C memory
    /// (an address or a cbuf) or an ordinary Lumen value like `V(x: 1)`. Each
    /// engine asks at run time, and reads a Lumen value as if the variable had
    /// no annotation. A typed pointer (`*V`) always holds an address.
    pub fn by_value_root(&self) -> Option<&str> {
        match &self.base {
            Expr::Ident(n) if self.is_stack_val => Some(n),
            Expr::SelfExpr if self.is_stack_val => Some("self"),
            _ => None,
        }
    }
}

/// The variable that a chain of fields and indexes starts from.
pub fn access_root(e: &Expr) -> Option<&str> {
    match e {
        Expr::Ident(n) => Some(n),
        Expr::SelfExpr => Some("self"),
        Expr::Field { obj, .. } | Expr::Index { obj, .. } => access_root(obj),
        _ => None,
    }
}

/// Whether a by-value C variable holds C memory rather than a Lumen value.
pub fn is_c_memory(v: &crate::interp::Value) -> bool {
    use crate::interp::Value;
    matches!(v, Value::Int(_) | Value::CBuf(_))
}

/// Address of a typed C access whose base evaluated to `base` and whose
/// dynamic index terms evaluated to `idx` (one per `acc.dyn_terms` entry).
/// An integer base is the address; a cbuf (a repr(C) struct held by value)
/// yields its storage, as `lumen_caddr` does in native code.
pub fn access_addr(base: &crate::interp::Value, acc: &ResolvedCAccess, idx: &[i64]) -> Result<usize, String> {
    use crate::interp::Value;
    let addr = match base {
        Value::Int(n) => ((*n as u64) & 0x0000_FFFF_FFFF_FFFF) as usize,
        Value::CBuf(b) => b.borrow_mut().as_mut_ptr() as usize,
        _ => return Err("typed pointer must hold an integer address".into()),
    };
    if addr == 0 {
        return Err("null pointer dereference".into());
    }
    let mut total_off: isize = acc.const_offset as isize;
    for (i, (_, stride)) in idx.iter().zip(&acc.dyn_terms) {
        total_off = total_off.wrapping_add((*i as isize).wrapping_mul(*stride as isize));
    }
    Ok(((addr as isize).wrapping_add(total_off)) as usize)
}

/// Read the scalar that `acc` describes at `addr`.
///
/// # Safety
/// `addr` must point to readable memory holding a value of `acc.ty`.
pub unsafe fn read_resolved(addr: usize, acc: &ResolvedCAccess) -> Result<crate::interp::Value, String> {
    use crate::interp::Value;
    macro_rules! rd {
        ($t:ty) => {
            if acc.is_volatile {
                std::ptr::read_volatile(addr as *const $t)
            } else {
                std::ptr::read_unaligned(addr as *const $t)
            }
        };
    }
    if let Some((bit_pos, width)) = acc.bit_offset {
        let unit_bytes = if matches!(acc.ty, CType::Bool) {
            1
        } else {
            acc.ty.int_bytes()
        };
        let raw: u64 = match unit_bytes {
            1 => rd!(u8) as u64,
            2 => rd!(u16) as u64,
            4 => rd!(u32) as u64,
            _ => rd!(u64),
        };
        let mask = if width >= 64 {
            u64::MAX
        } else {
            (1u64 << width) - 1
        };
        let extracted = (raw >> bit_pos) & mask;
        if matches!(acc.ty, CType::Bool) {
            return Ok(Value::Bool(extracted != 0));
        }
        let signed_v = if acc.ty.is_signed() && width > 0 && width < 64 {
            let shift = 64 - width;
            ((extracted << shift) as i64) >> shift
        } else {
            extracted as i64
        };
        return Ok(Value::Int(signed_v));
    }
    Ok(match &acc.ty {
        CType::I8 => Value::Int(rd!(i8) as i64),
        CType::I16 => Value::Int(rd!(i16) as i64),
        CType::I32 => Value::Int(rd!(i32) as i64),
        CType::I64 => Value::Int(rd!(i64)),
        CType::U8 => Value::Int(rd!(u8) as i64),
        CType::U16 => Value::Int(rd!(u16) as i64),
        CType::U32 => Value::Int(rd!(u32) as i64),
        CType::U64 => Value::Int(rd!(u64) as i64),
        CType::F16 => Value::Float(crate::builtins::f16_bits_to_f32(rd!(u16)) as f64),
        CType::Bf16 => Value::Float(crate::builtins::bf16_bits_to_f32(rd!(u16)) as f64),
        CType::F32 => Value::Float(rd!(f32) as f64),
        CType::F64 => Value::Float(rd!(f64)),
        CType::Bool => Value::Bool(rd!(u8) != 0),
        CType::Ptr(_) | CType::FnPtr => {
            let p = rd!(usize) as u64;
            Value::Int(p as i64)
        }
        CType::Struct(_) | CType::Array(_, _) | CType::Slice(_) => {
            return Err("cannot read C aggregate as scalar".into())
        }
    })
}

/// Write `val` as the scalar that `acc` describes at `addr`.
///
/// # Safety
/// `addr` must point to writable memory for a value of `acc.ty`.
pub unsafe fn write_resolved(addr: usize, acc: &ResolvedCAccess, val: crate::interp::Value) -> Result<(), String> {
    use crate::interp::Value;
    macro_rules! wr {
        ($t:ty, $v:expr) => {
            if acc.is_volatile {
                std::ptr::write_volatile(addr as *mut $t, $v);
            } else {
                std::ptr::write_unaligned(addr as *mut $t, $v);
            }
        };
    }
    if let Some((bit_pos, width)) = acc.bit_offset {
        let unit_bytes = if matches!(acc.ty, CType::Bool) {
            1
        } else {
            acc.ty.int_bytes()
        };
        let new_bits = if matches!(acc.ty, CType::Bool) {
            if val.truthy()? { 1u64 } else { 0u64 }
        } else {
            match &val {
                Value::Int(n) => *n as u64,
                Value::Bool(b) => *b as u64,
                _ => return Err("expected int for C bitfield store".to_string()),
            }
        };
        let cur: u64 = match unit_bytes {
            1 => {
                if acc.is_volatile {
                    std::ptr::read_volatile(addr as *const u8) as u64
                } else {
                    std::ptr::read_unaligned(addr as *const u8) as u64
                }
            }
            2 => {
                if acc.is_volatile {
                    std::ptr::read_volatile(addr as *const u16) as u64
                } else {
                    std::ptr::read_unaligned(addr as *const u16) as u64
                }
            }
            4 => {
                if acc.is_volatile {
                    std::ptr::read_volatile(addr as *const u32) as u64
                } else {
                    std::ptr::read_unaligned(addr as *const u32) as u64
                }
            }
            _ => {
                if acc.is_volatile {
                    std::ptr::read_volatile(addr as *const u64)
                } else {
                    std::ptr::read_unaligned(addr as *const u64)
                }
            }
        };
        let mask = if width >= 64 {
            u64::MAX
        } else {
            (1u64 << width) - 1
        };
        let shifted_mask = mask.wrapping_shl(bit_pos as u32);
        let updated = (cur & !shifted_mask) | ((new_bits & mask).wrapping_shl(bit_pos as u32));
        match unit_bytes {
            1 => wr!(u8, updated as u8),
            2 => wr!(u16, updated as u16),
            4 => wr!(u32, updated as u32),
            _ => wr!(u64, updated),
        }
        return Ok(());
    }
    let int_v = || match &val {
        Value::Int(n) => Ok(*n),
        _ => Err("expected int for C field/pointer store".to_string()),
    };
    let float_v = || match &val {
        Value::Float(f) => Ok(*f),
        Value::Int(n) => Ok(*n as f64),
        _ => Err("expected number for C float store".to_string()),
    };
    match &acc.ty {
        CType::I8 => wr!(i8, int_v()? as i8),
        CType::I16 => wr!(i16, int_v()? as i16),
        CType::I32 => wr!(i32, int_v()? as i32),
        CType::I64 => wr!(i64, int_v()?),
        CType::U8 => wr!(u8, int_v()? as u8),
        CType::U16 => wr!(u16, int_v()? as u16),
        CType::U32 => wr!(u32, int_v()? as u32),
        CType::U64 => wr!(u64, int_v()? as u64),
        CType::F16 => wr!(u16, crate::builtins::f32_to_f16_bits(float_v()? as f32)),
        CType::Bf16 => wr!(u16, crate::builtins::f32_to_bf16_bits(float_v()? as f32)),
        CType::F32 => wr!(f32, float_v()? as f32),
        CType::F64 => wr!(f64, float_v()?),
        CType::Bool => wr!(u8, if val.truthy()? { 1 } else { 0 }),
        CType::Ptr(_) | CType::FnPtr => {
            let p = ((int_v()? as u64) & 0x0000_FFFF_FFFF_FFFF) as usize;
            wr!(usize, p);
        }
        CType::Struct(_) | CType::Array(_, _) | CType::Slice(_) => {
            return Err("cannot write C aggregate as scalar".into())
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct ChainState {
    base: Expr,
    const_offset: usize,
    dyn_terms: Vec<(Expr, usize)>,
    ty: CType,
    is_volatile: bool,
    step_done: bool,
    packed_ctx: bool,
    is_stack_val: bool,
    bit_offset: Option<(u8, u8)>,
}

/// The entry of `var_types` that types a call of `function`, for a generator
/// that can evaluate a call as the base of an access.
pub fn call_result(function: &str) -> String {
    format!("{function}()")
}

/// The first struct of a slice of structs, for `ps[i].x`.
fn slice_start(obj: &Expr, layout: &CLayout, var_types: &HashMap<String, Type>) -> Option<ChainState> {
    let Expr::Ident(name) = obj else { return None };
    let Some(Type::Slice(item)) = var_types.get(name) else { return None };
    let ty = layout.resolve_type(item).ok().filter(|t| matches!(t, CType::Struct(_)))?;
    Some(ChainState {
        base: Expr::Field { obj: Box::new(obj.clone()), name: "ptr".into() },
        const_offset: 0,
        dyn_terms: Vec::new(),
        packed_ctx: matches!(&ty, CType::Struct(n) if layout.get(n).is_some_and(|s| s.packed)),
        ty,
        is_volatile: false,
        step_done: false,
        is_stack_val: false,
        bit_offset: None,
    })
}

fn resolve_chain(
    expr: &Expr,
    layout: &CLayout,
    var_types: &HashMap<String, Type>,
) -> Result<Option<ChainState>, String> {
    match expr {
        Expr::Ident(_) | Expr::SelfExpr | Expr::Call { .. } => {
            let found = match expr {
                Expr::Ident(n) => var_types.get(n),
                Expr::Call { callee, .. } => match &**callee {
                    Expr::Ident(f) => var_types.get(&call_result(f)),
                    _ => None,
                },
                _ => var_types.get("self"),
            };
            let Some(ty) = found else {
                return Ok(None);
            };
            match ty {
                Type::Ptr(inner) => match layout.resolve_type(inner) {
                    Ok(pointee) => Ok(Some(ChainState {
                        base: expr.clone(),
                        const_offset: 0,
                        dyn_terms: Vec::new(),
                        ty: pointee,
                        is_volatile: false,
                        step_done: false,
                        packed_ctx: false,
                        is_stack_val: false,
                        bit_offset: None,
                    })),
                    Err(_) => Ok(None),
                },
                Type::Named(n) if n == "ptr" => Ok(Some(ChainState {
                    base: expr.clone(),
                    const_offset: 0,
                    dyn_terms: Vec::new(),
                    ty: CType::Ptr(None),
                    is_volatile: false,
                    step_done: false,
                    packed_ctx: false,
                    is_stack_val: false,
                    bit_offset: None,
                })),
                Type::Named(n) if layout.get(n).is_some() => Ok(Some(ChainState {
                    base: expr.clone(),
                    const_offset: 0,
                    dyn_terms: Vec::new(),
                    ty: CType::Struct(n.clone()),
                    is_volatile: false,
                    step_done: true,
                    packed_ctx: layout.get(n).is_some_and(|s| s.packed),
                    is_stack_val: true,
                    bit_offset: None,
                })),
                Type::Array(_, _) => match layout.resolve_type(ty) {
                    Ok(ct) => Ok(Some(ChainState {
                        base: expr.clone(),
                        const_offset: 0,
                        dyn_terms: Vec::new(),
                        ty: ct,
                        is_volatile: false,
                        step_done: true,
                        packed_ctx: false,
                        is_stack_val: true,
                        bit_offset: None,
                    })),
                    Err(_) => Ok(None),
                },
                _ => Ok(None),
            }
        }
        Expr::Cast { expr: inner, ty } => match ty {
            Type::Ptr(pointee_ty) => match layout.resolve_type(pointee_ty) {
                Ok(pointee) => Ok(Some(ChainState {
                    base: expr.clone(),
                    const_offset: 0,
                    dyn_terms: Vec::new(),
                    ty: pointee,
                    is_volatile: false,
                    step_done: false,
                    packed_ctx: false,
                    is_stack_val: false,
                    bit_offset: None,
                })),
                Err(_) => Ok(None),
            },
            Type::Named(n) if n == "ptr" => {
                let _ = inner;
                Ok(Some(ChainState {
                    base: expr.clone(),
                    const_offset: 0,
                    dyn_terms: Vec::new(),
                    ty: CType::Ptr(None),
                    is_volatile: false,
                    step_done: false,
                    packed_ctx: false,
                    is_stack_val: false,
                    bit_offset: None,
                }))
            }
            _ => Ok(None),
        },
        Expr::Deref(inner) => {
            let Some(mut st) = resolve_chain(inner, layout, var_types)? else {
                return Err(
                    "dereference '*' requires a typed pointer (*T); use mem.read_*/write_* for untyped ptr, and `f(*xs)` passes the items of a list only where `f` has a `*rest` parameter"
                        .into(),
                );
            };
            if !st.step_done {
                if matches!(st.ty, CType::Ptr(None)) {
                    return Err(
                        "cannot dereference untyped 'ptr'; use '*T' or mem.read_*/write_*".into(),
                    );
                }
                st.step_done = true;
                return Ok(Some(st));
            }
            match st.ty {
                CType::Ptr(Some(pointee)) => Ok(Some(ChainState {
                    base: (**inner).clone(),
                    const_offset: 0,
                    dyn_terms: Vec::new(),
                    ty: *pointee,
                    is_volatile: false,
                    step_done: true,
                    packed_ctx: false,
                    is_stack_val: false,
                    bit_offset: None,
                })),
                CType::Ptr(None) => Err(
                    "cannot dereference untyped 'ptr'; use '*T' or mem.read_*/write_*".into(),
                ),
                other => Err(format!("cannot dereference non-pointer C value '{other:?}'")),
            }
        }
        Expr::Field { obj, name } => {
            let Some(mut st) = resolve_chain(obj, layout, var_types)? else {
                return Ok(None);
            };
            if !st.step_done && matches!(st.ty, CType::Ptr(None)) {
                return Err(format!(
                    "cannot access field '{name}' on untyped 'ptr'"
                ));
            }
            if st.step_done {
                if let CType::Ptr(Some(pointee)) = st.ty {
                    st = ChainState {
                        base: (**obj).clone(),
                        const_offset: 0,
                        dyn_terms: Vec::new(),
                        ty: *pointee,
                        is_volatile: false,
                        step_done: true,
                        packed_ctx: false,
                        is_stack_val: false,
                        bit_offset: None,
                    };
                }
            }
            let sname = match &st.ty {
                CType::Struct(s) => s.clone(),
                other => {
                    return Err(format!(
                        "cannot access field '{name}' on non-struct C type '{}'",
                        other.c_name()
                    ));
                }
            };
            let cst = layout
                .get(&sname)
                .ok_or_else(|| format!("repr(C) struct '{sname}' is not defined"))?;
            let f = cst
                .field(name)
                .ok_or_else(|| format!("repr(C) struct '{sname}' has no field '{name}'"))?;
            st.const_offset += f.offset;
            st.ty = f.ty.clone();
            st.is_volatile |= f.is_volatile;
            st.packed_ctx |= cst.packed;
            st.bit_offset = f.bit_offset;
            st.step_done = true;
            Ok(Some(st))
        }
        Expr::Index { obj, index } => {
            let found = match slice_start(obj, layout, var_types) {
                Some(start) => Some(start),
                None => resolve_chain(obj, layout, var_types)?,
            };
            let Some(mut st) = found else {
                return Ok(None);
            };
            if !st.step_done {
                if matches!(st.ty, CType::Ptr(None)) {
                    return Err("cannot index untyped 'ptr'; use '*T' or mem.read_*".into());
                }
                let stride = st.ty.size(layout);
                st.dyn_terms.push(((**index).clone(), stride));
                st.step_done = true;
                return Ok(Some(st));
            }
            match st.ty {
                CType::Array(elem, _) => {
                    let stride = elem.size(layout);
                    st.dyn_terms.push(((**index).clone(), stride));
                    st.ty = *elem;
                    Ok(Some(st))
                }
                CType::Ptr(Some(pointee)) => {
                    let stride = pointee.size(layout);
                    Ok(Some(ChainState {
                        base: (**obj).clone(),
                        const_offset: 0,
                        dyn_terms: vec![((**index).clone(), stride)],
                        ty: *pointee,
                        is_volatile: false,
                        step_done: true,
                        packed_ctx: false,
                        is_stack_val: false,
                        bit_offset: None,
                    }))
                }
                CType::Ptr(None) => Err("cannot index untyped 'ptr'; use '*T' or mem.read_*".into()),
                other => Err(format!(
                    "cannot index non-array C type '{}'",
                    other.c_name()
                )),
            }
        }
        _ => Ok(None),
    }
}

/// Resolve the byte address of a C lvalue (for `&x`, `&p.field`, `&arr[i]`).
/// Unlike `resolve_access`, this allows aggregate types like `Struct` or `Array`.
pub fn resolve_addr(
    expr: &Expr,
    layout: &CLayout,
    var_types: &HashMap<String, Type>,
) -> Result<Option<ResolvedCAccess>, String> {
    let Some(st) = resolve_chain(expr, layout, var_types)? else {
        return Ok(None);
    };
    if !st.step_done {
        return Ok(None);
    }
    if st.bit_offset.is_some() {
        return Err("cannot take address of a C bitfield".into());
    }
    let align = if st.packed_ctx { 1 } else { st.ty.align(layout) };
    Ok(Some(ResolvedCAccess {
        base: st.base,
        const_offset: st.const_offset,
        dyn_terms: st.dyn_terms,
        ty: st.ty,
        is_volatile: st.is_volatile,
        align,
        is_stack_val: st.is_stack_val,
        bit_offset: None,
    }))
}

/// The type an unannotated `let` takes from a call to an extern C function
/// that returns a repr(C) struct by value. Native backends hold that result
/// as raw C storage, so field reads need the static struct type (COMPAT-10).
pub fn extern_struct_return(
    value: &Expr,
    externs: &HashMap<String, crate::ast::ExternFn>,
    layout: &CLayout,
) -> Option<Type> {
    let Expr::Call { callee, .. } = value else {
        return None;
    };
    let Expr::Ident(name) = callee.as_ref() else {
        return None;
    };
    match &externs.get(name)?.ret {
        Type::Named(n) if layout.get(n).is_some() => Some(Type::Named(n.clone())),
        _ => None,
    }
}

/// An error for reading a field straight off such a call (`mk(1).x`), which
/// has no variable to carry the struct type.
pub fn field_on_extern_struct_call(
    expr: &Expr,
    externs: &HashMap<String, crate::ast::ExternFn>,
    layout: &CLayout,
) -> Option<String> {
    let Expr::Field { obj, name } = expr else {
        return None;
    };
    let ty = extern_struct_return(obj, externs, layout)?;
    let Expr::Call { callee, .. } = obj.as_ref() else {
        return None;
    };
    let Expr::Ident(f) = callee.as_ref() else {
        return None;
    };
    let Type::Named(sn) = ty else {
        return None;
    };
    Some(format!(
        "cannot read field '{name}' directly from the {sn} that '{f}' returns; bind it first, as in `let v = {f}(...)`, then read `v.{name}`"
    ))
}

/// Like `resolve_access`, and also for a whole struct, which low-level code
/// copies.
pub fn resolve_value(
    expr: &Expr,
    layout: &CLayout,
    var_types: &HashMap<String, Type>,
) -> Result<Option<ResolvedCAccess>, String> {
    match resolve_addr(expr, layout, var_types) {
        Ok(Some(acc)) if matches!(acc.ty, CType::Struct(_)) => Ok(Some(acc)),
        _ => resolve_access(expr, layout, var_types),
    }
}

/// Resolve a C pointer/field/array access rooted in `var_types`.
/// Returns `Ok(None)` when `expr` is not rooted at a typed C pointer (normal managed dispatch applies).
pub fn resolve_access(
    expr: &Expr,
    layout: &CLayout,
    var_types: &HashMap<String, Type>,
) -> Result<Option<ResolvedCAccess>, String> {
    let Some(st) = resolve_chain(expr, layout, var_types)? else {
        return Ok(None);
    };
    if !st.step_done {
        return Ok(None);
    }
    match &st.ty {
        CType::Struct(n) => {
            return Err(format!(
                "repr(C) struct '{n}' is not directly assignable/readable as a scalar; access its scalar fields"
            ));
        }
        CType::Array(_, _) => {
            return Err(
                "fixed C array is not directly assignable/readable as a scalar; index its elements"
                    .into(),
            );
        }
        _ => {}
    }
    let align = if st.packed_ctx { 1 } else { st.ty.align(layout) };
    Ok(Some(ResolvedCAccess {
        base: st.base,
        const_offset: st.const_offset,
        dyn_terms: st.dyn_terms,
        ty: st.ty,
        is_volatile: st.is_volatile,
        align,
        is_stack_val: st.is_stack_val,
        bit_offset: st.bit_offset,
    }))
}

pub fn align_up(n: usize, align: usize) -> usize {
    debug_assert!(align.is_power_of_two());
    (n + align - 1) & !(align - 1)
}

pub fn valid_c_name(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_') && !c_keyword(s)
}

pub fn c_keyword(s: &str) -> bool {
    matches!(
        s,
        "auto"
            | "break"
            | "case"
            | "char"
            | "const"
            | "continue"
            | "default"
            | "do"
            | "double"
            | "else"
            | "enum"
            | "extern"
            | "float"
            | "for"
            | "goto"
            | "if"
            | "inline"
            | "int"
            | "long"
            | "register"
            | "restrict"
            | "return"
            | "short"
            | "signed"
            | "sizeof"
            | "static"
            | "struct"
            | "switch"
            | "typedef"
            | "union"
            | "unsigned"
            | "void"
            | "volatile"
            | "while"
            | "_Alignas"
            | "_Alignof"
            | "_Atomic"
            | "_Bool"
            | "_Complex"
            | "_Generic"
            | "_Imaginary"
            | "_Noreturn"
            | "_Static_assert"
            | "_Thread_local"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(src: &str) -> Result<CLayout, String> {
        let mut prog = crate::parse_program(src).expect("parse");
        let consts = crate::consts::eval_const_ints(&prog).unwrap_or_default();
        crate::consts::expand_program(&mut prog)?;
        CLayout::from_program_with_consts(&prog, &consts)
    }

    #[test]
    fn scalar_layout_matches_c() {
        let l = layout(
            "repr(C) struct S:\n    a: i8\n    b: i32\n    c: f64\n    d: u16\n",
        )
        .unwrap();
        let s = l.get("S").unwrap();
        assert_eq!(s.align, 8);
        assert_eq!(s.field("a").unwrap().offset, 0);
        assert_eq!(s.field("b").unwrap().offset, 4);
        assert_eq!(s.field("c").unwrap().offset, 8);
        assert_eq!(s.field("d").unwrap().offset, 16);
        assert_eq!(s.size, 24);
    }

    #[test]
    fn nested_layout_is_inline() {
        let l = layout(
            "repr(C) struct V:\n    x: f64\n    y: f64\n\
             repr(C) struct R:\n    lo: V\n    hi: V\n    tag: i32\n    id: u64\n",
        )
        .unwrap();
        let r = l.get("R").unwrap();
        assert_eq!(r.field("lo").unwrap().offset, 0);
        assert_eq!(r.field("hi").unwrap().offset, 16);
        assert_eq!(r.field("tag").unwrap().offset, 32);
        assert_eq!(r.field("id").unwrap().offset, 40);
        assert_eq!(r.size, 48);
        assert_eq!(r.align, 8);
    }

    #[test]
    fn pointer_fields_are_pointer_sized() {
        let l = layout("repr(C) struct N:\n    next: *N\n    value: i64\n").unwrap();
        let n = l.get("N").unwrap();
        assert_eq!(n.field("next").unwrap().offset, 0);
        assert_eq!(n.field("value").unwrap().offset, 8);
        assert_eq!(n.size, 16);
    }

    #[test]
    fn rejects_cycles_and_managed_fields() {
        assert!(layout("repr(C) struct A:\n    b: B\nrepr(C) struct B:\n    a: A\n")
            .unwrap_err()
            .contains("contains itself"));
        assert!(layout("repr(C) struct A:\n    s: str\n")
            .unwrap_err()
            .contains("no C layout"));
    }

    #[test]
    fn allows_repr_c_methods_and_rejects_bad_names() {
        let l = layout("repr(C) struct A:\n    x: i64\nimpl A:\n    fn f(self: *A) -> i64:\n        return self.x\n")
            .unwrap();
        assert_eq!(l.get("A").unwrap().size, 8);
        assert!(layout("repr(C) struct A:\n    int: i64\n")
            .unwrap_err()
            .contains("not a valid C identifier"));

        let ul = layout("repr(C, align(64)) union U:\n    a: u8\n    b: u64\n").unwrap();
        let u = ul.get("U").unwrap();
        assert!(u.is_union);
        assert_eq!(u.align, 64);
        assert_eq!(u.size, 64);
        assert_eq!(u.field("a").unwrap().offset, 0);
        assert_eq!(u.field("b").unwrap().offset, 0);
    }

    #[test]
    fn ordinary_structs_are_not_part_of_the_c_layout() {
        let l = layout("struct P:\n    x: f64\n").unwrap();
        assert!(l.get("P").is_none());
    }

    #[test]
    fn volatile_fields_keep_c_layout_and_are_marked() {
        let l = layout(
            "repr(C) struct R:\n    volatile status: u32\n    data: u32\n",
        )
        .unwrap();
        let r = l.get("R").unwrap();
        assert!(r.field("status").unwrap().is_volatile);
        assert!(!r.field("data").unwrap().is_volatile);
        assert_eq!(r.field("status").unwrap().offset, 0);
        assert_eq!(r.field("data").unwrap().offset, 4);
        assert_eq!(r.size, 8);

        let err = crate::parse_program("struct S:\n    volatile x: i64\n").unwrap_err();
        assert!(err.to_string().contains("repr(C)"), "{err}");

        let err = layout(
            "repr(C) struct N:\n    volatile v: V\nrepr(C) struct V:\n    x: i64\n",
        )
        .unwrap_err();
        assert!(err.contains("must be a scalar"), "{err}");
    }

    #[test]
    fn packed_f32_bool_arrays_and_resolve_access() {
        let src = "\
const LEN = 4
repr(C, packed) struct Pkt:
    flag: bool
    val: u32
    f: f32
    arr: [u16; LEN]
";
        let l = layout(src).unwrap();
        let pkt = l.get("Pkt").unwrap();
        assert!(pkt.packed);
        assert_eq!(pkt.align, 1);
        assert_eq!(pkt.field("flag").unwrap().offset, 0);
        assert_eq!(pkt.field("val").unwrap().offset, 1);
        assert_eq!(pkt.field("f").unwrap().offset, 5);
        assert_eq!(pkt.field("arr").unwrap().offset, 9);
        assert_eq!(pkt.size, 1 + 4 + 4 + 2 * 4);

        let mut vars = HashMap::new();
        vars.insert(
            "p".to_string(),
            Type::Ptr(Box::new(Type::Named("Pkt".to_string()))),
        );
        vars.insert(
            "ip".to_string(),
            Type::Ptr(Box::new(Type::Named("i32".to_string()))),
        );
        // p[i].arr[j]
        let expr = Expr::Index {
            obj: Box::new(Expr::Field {
                obj: Box::new(Expr::Index {
                    obj: Box::new(Expr::Ident("p".into())),
                    index: Box::new(Expr::Int(2)),
                }),
                name: "arr".into(),
            }),
            index: Box::new(Expr::Int(3)),
        };
        let acc = resolve_access(&expr, &l, &vars).unwrap().unwrap();
        assert_eq!(acc.const_offset, 9);
        assert_eq!(acc.dyn_terms.len(), 2);
        assert_eq!(acc.dyn_terms[0].1, 17);
        assert_eq!(acc.dyn_terms[1].1, 2);
        assert_eq!(acc.ty, CType::U16);

        // *ip
        let deref = Expr::Deref(Box::new(Expr::Ident("ip".into())));
        let dacc = resolve_access(&deref, &l, &vars).unwrap().unwrap();
        assert_eq!(dacc.const_offset, 0);
        assert!(dacc.dyn_terms.is_empty());
        assert_eq!(dacc.ty, CType::I32);
    }
}
