//! Abstract syntax tree for Lumen. Mostly plain data: the node definitions
//! the parser builds and every later pass walks. `wrap48` lives here because
//! both backends need the exact same 48-bit integer wrapping.
#![allow(dead_code)]

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attr {
    pub name: String,
    pub arg: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArrayLen {
    Lit(usize),
    Const(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Type {
    Named(String),
    Generic(String, Vec<Type>),
    /// Typed pointer used at the C boundary (`*Vec2`). Also supports `*i32`,
    /// `*u8`, `*f32`, `*bool`, `*[T; N]`, etc.; raw address inside Lumen.
    Ptr(Box<Type>),
    Array(Box<Type>, ArrayLen),
    Slice(Box<Type>),
    FnPtr {
        abi: Option<String>,
        params: Vec<Type>,
        ret: Box<Type>,
    },
    Optional(Box<Type>),
    Tuple(Vec<Type>),
    Dynamic,
    Nil,
    Unknown,
}

#[derive(Debug, Clone)]
pub struct Param {
    pub name: String,
    pub ty: Type,
    // Default value for an omitted trailing arg (e.g. `fn f(a, b=10)`).
    pub default: Option<Expr>,
    pub is_restrict: bool,
    /// `*name`: a list of the arguments that no other parameter takes.
    pub is_rest: bool,
}

#[derive(Debug, Clone)]
pub struct Field {
    pub name: String,
    pub ty: Type,
    /// `volatile name: T` in a `repr(C)` struct: every read/write from Lumen
    /// is a volatile access (MMIO). Layout is unchanged.
    pub is_volatile: bool,
    /// Optional C bitfield width from `@bits(N)` on a `repr(C)` field.
    pub bit_width: Option<u8>,
    /// `name: T = value`, for a struct that is made without this field.
    pub default: Option<Expr>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeParam {
    pub name: String,
    pub bounds: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct TraitMethodSig {
    pub name: String,
    pub params: Vec<Param>,
    pub ret: Type,
    pub is_method: bool,
    pub default_body: Option<Vec<Stmt>>,
    pub attrs: Vec<Attr>,
}

#[derive(Debug, Clone)]
pub struct TraitDef {
    pub name: String,
    pub type_params: Vec<TypeParam>,
    pub methods: Vec<TraitMethodSig>,
    pub is_pub: bool,
}

#[derive(Debug, Clone)]
pub struct EnumVariant {
    pub name: String,
    pub fields: Vec<Field>,
}

#[derive(Debug, Clone)]
pub struct EnumDef {
    pub name: String,
    pub type_params: Vec<TypeParam>,
    pub variants: Vec<EnumVariant>,
    pub is_pub: bool,
}

#[derive(Debug, Clone)]
pub enum Item {
    Fn(FnDef),
    Struct(StructDef),
    Enum(EnumDef),
    TypeAlias {
        name: String,
        type_params: Vec<TypeParam>,
        ty: Type,
        is_pub: bool,
    },
    Trait(TraitDef),
    Const {
        name: String,
        ty: Type,
        value: Expr,
        is_pub: bool,
        line: usize,
    },
    Static {
        name: String,
        mutable: bool,
        ty: Type,
        value: Expr,
        attrs: Vec<Attr>,
        is_pub: bool,
    },
    ExternBlock(ExternBlock),
    Import(ImportDef),
    Stmt(Stmt),
}

#[derive(Debug, Clone)]
pub struct FnDef {
    pub name: String,
    pub type_params: Vec<TypeParam>,
    pub params: Vec<Param>,
    pub ret: Type,
    pub body: Vec<Stmt>,
    pub exported: bool,
    pub is_pub: bool,
    pub is_method: bool,
    /// `unsafe fn`: required for exports that take/return raw pointers.
    pub is_unsafe: bool,
    /// `export fallible fn`: the C signature becomes a status code plus an
    /// out-parameter for the Lumen return value.
    pub fallible: bool,
    pub attrs: Vec<Attr>,
    pub abi: Option<String>,
    pub is_async: bool,
    /// The line of the name in the source, 0 for a function of the compiler.
    pub line: u32,
}

impl FnDef {
    pub fn has_attr(&self, name: &str) -> bool {
        self.attrs.iter().any(|a| a.name == name)
    }

    pub fn attr_arg(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|a| a.name == name)
            .and_then(|a| a.arg.as_deref())
    }

    /// The line where the function starts to do something, 0 if unknown. A
    /// closure of one expression has no `SrcLine`, so `lift.rs` notes its line.
    pub fn start_line(&self) -> u32 {
        let noted = self.attr_arg(CLOSURE_LINE).and_then(|n| n.parse().ok());
        noted.unwrap_or(match self.body.first() {
            Some(Stmt::SrcLine(n)) => *n,
            _ => 0,
        })
    }
}

/// The attribute that holds the line of a lifted closure.
pub const CLOSURE_LINE: &str = "closure line";

#[derive(Debug, Clone)]
pub struct StructDef {
    pub name: String,
    pub type_params: Vec<TypeParam>,
    pub trait_name: Option<String>,
    pub target_type_args: Vec<Type>,
    pub fields: Vec<Field>,
    pub methods: Vec<FnDef>,
    pub is_pub: bool,
    /// `repr(C)` struct: C memory layout, reachable through `*T`, never boxed.
    pub repr_c: bool,
    /// `repr(C, packed)` struct: alignment 1, zero padding.
    pub packed: bool,
    pub align: Option<usize>,
    pub is_union: bool,
    pub attrs: Vec<Attr>,
}

#[derive(Debug, Clone)]
pub struct ExternFn {
    /// The C symbol.
    pub name: String,
    /// The name that Lumen code uses, internal if `name` is also the name of a
    /// builtin function or if an imported module declares it.
    pub local: String,
    pub params: Vec<Param>,
    pub ret: Type,
    pub is_variadic: bool,
}

#[derive(Debug, Clone)]
pub struct ExternStatic {
    pub name: String,
    pub mutable: bool,
    pub ty: Type,
}

#[derive(Debug, Clone)]
pub struct ExternBlock {
    pub abi: String,
    pub lib: String,
    pub fns: Vec<ExternFn>,
    pub statics: Vec<ExternStatic>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImportDef {
    pub module: String,
    pub alias: Option<String>,
    pub names: Vec<String>,
    pub name_aliases: Vec<(String, String)>,
    pub wildcard: bool,
    // Leading-dot count for relative imports: 0 = absolute (sibling/package),
    // 1 = `.mod` (same dir), 2 = `..mod` (parent), n = (n-1) dirs up.
    pub level: u8,
    pub is_pub: bool,
    /// Source line, encoded with its file (`srcmap`).
    pub line: usize,
}

#[derive(Debug, Clone)]
pub enum Stmt {
    Let {
        name: String,
        mutable: bool,
        ty: Type,
        value: Expr,
    },
    Assign {
        target: Expr,
        value: Expr,
    },
    DerefAssign {
        ptr: Expr,
        value: Expr,
    },
    ExprStmt(Expr),
    Return(Option<Expr>),
    If {
        cond: Expr,
        then: Vec<Stmt>,
        elifs: Vec<(Expr, Vec<Stmt>)>,
        els: Option<Vec<Stmt>>,
    },
    While {
        cond: Expr,
        body: Vec<Stmt>,
    },
    For {
        var: String,
        iter: Expr,
        body: Vec<Stmt>,
    },
    Break,
    Continue,

    Try {
        body: Vec<Stmt>,
        catch_var: String,
        catch_body: Vec<Stmt>,
    },

    Unsafe(Vec<Stmt>),
    Defer(Vec<Stmt>),
    ErrDefer(Vec<Stmt>),
    Raise(Expr),
    Yield(Option<Expr>),

    SrcLine(u32),
}

/// The line of the condition of an `elif`, and the statements to run. The
/// parser puts that line in front of the block, because an `If` has no place
/// for it: an error in the condition must not name the line of the `if`.
pub fn elif_line(body: &[Stmt]) -> (Option<u32>, &[Stmt]) {
    match body {
        [Stmt::SrcLine(line), rest @ ..] if matches!(rest, [Stmt::SrcLine(_), ..]) => (Some(*line), rest),
        [Stmt::SrcLine(line), ..] => (Some(*line), body),
        _ => (None, body),
    }
}

#[derive(Debug, Clone)]
pub enum Expr {
    Int(i64),
    Float(f64),
    Str(std::sync::Arc<crate::lstr::LStr>),
    ByteStr(Vec<u8>),
    Utf16Str(Vec<u16>),
    FStr(Vec<FStrPart>),
    Bool(bool),
    Nil,
    Zeroed,
    Ident(String),
    SelfExpr,
    Unary {
        op: UnOp,
        expr: Box<Expr>,
    },
    Deref(Box<Expr>),
    AddrOf(Box<Expr>),
    Cast {
        expr: Box<Expr>,
        ty: Type,
    },
    InlineAsm {
        template: String,
        constraints: String,
        inputs: Vec<Expr>,
        has_output: bool,
    },
    SizeOf(Type),
    AlignOf(Type),
    OffsetOf {
        ty: String,
        field: String,
    },
    Binary {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
    },
    TypeApp {
        callee: Box<Expr>,
        type_args: Vec<Type>,
    },
    NamedCall {
        callee: Box<Expr>,
        args: Vec<(String, Expr)>,
    },
    Field {
        obj: Box<Expr>,
        name: String,
    },
    Method {
        obj: Box<Expr>,
        name: String,
        args: Vec<Expr>,
    },
    List(Vec<Expr>),
    Map(Vec<(Expr, Expr)>),
    Range {
        lo: Box<Expr>,
        hi: Box<Expr>,
    },

    IfElse {
        cond: Box<Expr>,
        then: Box<Expr>,
        els: Box<Expr>,
    },

    ListComp {
        elem: Box<Expr>,
        var: String,
        iter: Box<Expr>,
        cond: Option<Box<Expr>>,
    },
    Index {
        obj: Box<Expr>,
        index: Box<Expr>,
    },

    Slice {
        obj: Box<Expr>,
        lo: Option<Box<Expr>>,
        hi: Option<Box<Expr>>,
    },

    Lambda {
        params: Vec<String>,
        body: Vec<Stmt>,
    },

    Closure {
        fn_name: String,
        captures: Vec<Expr>,
    },
    Await(Box<Expr>),
}

impl Expr {
    /// Calls `f` for every expression directly inside this one, in the order
    /// of evaluation. The statements of a lambda are not included. There is no
    /// catch-all arm, so that an analysis cannot overlook a new kind.
    pub fn for_each_child<'a>(&'a self, f: &mut dyn FnMut(&'a Expr)) {
        match self {
            Expr::Int(_)
            | Expr::Float(_)
            | Expr::Str(_)
            | Expr::ByteStr(_)
            | Expr::Utf16Str(_)
            | Expr::Bool(_)
            | Expr::Nil
            | Expr::Zeroed
            | Expr::Ident(_)
            | Expr::SelfExpr
            | Expr::SizeOf(_)
            | Expr::AlignOf(_)
            | Expr::OffsetOf { .. }
            | Expr::Lambda { .. } => {}
            Expr::Unary { expr, .. }
            | Expr::Deref(expr)
            | Expr::AddrOf(expr)
            | Expr::Cast { expr, .. }
            | Expr::Await(expr)
            | Expr::TypeApp { callee: expr, .. }
            | Expr::Field { obj: expr, .. } => f(expr),
            Expr::InlineAsm { inputs: xs, .. }
            | Expr::List(xs)
            | Expr::Closure { captures: xs, .. } => xs.iter().for_each(f),
            Expr::Binary { lhs: a, rhs: b, .. }
            | Expr::Range { lo: a, hi: b }
            | Expr::Index { obj: a, index: b } => {
                f(a);
                f(b);
            }
            Expr::Call { callee: first, args } | Expr::Method { obj: first, args, .. } => {
                f(first);
                args.iter().for_each(f);
            }
            Expr::NamedCall { callee, args } => {
                f(callee);
                args.iter().for_each(|(_, x)| f(x));
            }
            Expr::Map(pairs) => {
                for (k, v) in pairs {
                    f(k);
                    f(v);
                }
            }
            Expr::FStr(parts) => {
                for part in parts {
                    if let FStrPart::Expr(x) = part {
                        f(x);
                    }
                }
            }
            Expr::IfElse { cond, then, els } => {
                f(cond);
                f(then);
                f(els);
            }
            Expr::ListComp { elem, iter, cond, .. } => {
                f(iter);
                cond.iter().for_each(|x| f(x));
                f(elem);
            }
            Expr::Slice { obj, lo, hi } => {
                f(obj);
                lo.iter().chain(hi).for_each(|x| f(x));
            }
        }
    }
}

#[derive(Debug, Clone)]
pub enum FStrPart {
    Lit(String),
    Expr(Expr),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum UnOp {
    Neg,
    Not,
    BitNot,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BinOp {
    Add,
    /// The addition of `a += b`: it adds the items of a list `b` to the list
    /// `a` itself, and otherwise is `Add`.
    AddAssign,
    Sub,
    Mul,
    MatMul,
    Pow,
    Div,
    FloorDiv,
    Mod,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
    Coalesce,
    In,
    NotIn,
}

pub type Program = Vec<Item>;

// Kind of a named declaration, for span side-tables (tooling only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclKind {
    Fn,
    Method,
    Struct,
    Const,
    Static,
    Field,
    Param,
    Import,
}

// Source span of a declaration NAME. Built only by `parse_spanned`
// (used by tooling/LSP); the compile path never produces these, so codegen
// and runtime are unaffected. Positions are 1-based; end col is exclusive.
#[derive(Debug, Clone)]
pub struct DeclSpan {
    pub name: String,
    pub kind: DeclKind,
    pub line: usize,
    pub col: usize,
    pub end_col: usize,
    // Container decl name (struct for fields/methods, fn for params), if any.
    pub parent: Option<String>,
}

pub const LUMEN_INT_BITS: u32 = 48;
// Other quiet NaNs can overlap boxed values, including pointers, in the runtime ABI.
pub(crate) const LUMEN_CANON_NAN_BITS: u64 = 0x7FF8_0000_0000_0000;

// Sign-extend an i64 into Lumen's 48-bit integer range: mask to 48 bits, then
// shift up and arithmetic-shift back down to recover the sign. Every int op
// funnels through this so the interpreter and codegen overflow identically.
pub fn wrap48(n: i64) -> i64 {
    let masked = (n as u64) & ((1u64 << LUMEN_INT_BITS) - 1);
    let shift = 64 - LUMEN_INT_BITS;
    ((masked << shift) as i64) >> shift
}

/// Maps a struct dunder method name to `(LUMEN_OP_* id, expected_param_count)`.
/// `None` for `expected_param_count` means variable arity >= 1 (`__call__`, incl. `self`).
pub(crate) fn dunder_op_id(method_name: &str) -> Option<(i32, Option<usize>)> {
    match method_name {
        "__add__" => Some((0, Some(2))),
        "__sub__" => Some((1, Some(2))),
        "__mul__" => Some((2, Some(2))),
        "__div__" => Some((3, Some(2))),
        "__mod__" => Some((4, Some(2))),
        "__matmul__" => Some((5, Some(2))),
        "__eq__" => Some((6, Some(2))),
        "__lt__" => Some((7, Some(2))),
        "__neg__" => Some((8, Some(1))),
        "__len__" => Some((9, Some(1))),
        "__str__" => Some((10, Some(1))),
        "__getitem__" => Some((11, Some(2))),
        "__setitem__" => Some((12, Some(3))),
        "__call__" => Some((13, None)),
        "__ne__" => Some((14, Some(2))),
        "__le__" => Some((15, Some(2))),
        "__gt__" => Some((16, Some(2))),
        "__ge__" => Some((17, Some(2))),
        "__pow__" => Some((18, Some(2))),
        "__floordiv__" => Some((19, Some(2))),
        "__bitand__" => Some((20, Some(2))),
        "__bitor__" => Some((21, Some(2))),
        "__bitxor__" => Some((22, Some(2))),
        "__shl__" => Some((23, Some(2))),
        "__shr__" => Some((24, Some(2))),
        "__bitnot__" => Some((25, Some(1))),
        "__contains__" => Some((26, Some(2))),
        "__bool__" => Some((27, Some(1))),
        "__repr__" => Some((28, Some(1))),
        "__hash__" => Some((29, Some(1))),
        "__drop__" => Some((30, Some(1))),
        "__iter__" => Some((31, Some(1))),
        "__next__" => Some((32, Some(1))),
        "__lm_step" => Some((33, Some(1))),
        _ => None,
    }
}
