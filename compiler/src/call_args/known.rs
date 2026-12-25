//! What is known about the functions, structs and variables that a call can
//! mean: their parameters, in order, with defaults.

use crate::ast::*;
use crate::builtin_names::{parts, Part};
use crate::imports::source_name;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Kind {
    Function,
    Struct,
    /// A function of a module that is not written in Lumen. Whether an argument
    /// can be left out is only known when it is called.
    Builtin,
    /// `xs.sort(key=f)`.
    Sort,
    /// A function inside a function. No other pass adds its defaults.
    Local,
}

#[derive(Clone, Debug)]
pub(super) struct Slot {
    /// The name as the source writes it.
    pub name: String,
    pub default: Option<Expr>,
    pub rest: bool,
    /// The program does not know this name, so no error shows it.
    pub hidden: bool,
    /// A field that a call may leave out: it is nil, or 0 in C memory.
    pub optional: bool,
}

#[derive(Clone, Debug)]
pub(super) struct Signature {
    pub name: String,
    pub kind: Kind,
    pub params: Vec<Slot>,
    /// `...` of a C function.
    pub variadic: bool,
    pub attrs: Vec<Attr>,
}

/// A name as the source writes it: without the prefixes that `imports`,
/// `shadow` and the prelude give it.
pub(super) fn shown(name: &str) -> &str {
    let name = match name.strip_prefix("#arg").or_else(|| name.strip_prefix("#rest")) {
        Some(rest) => rest.split_once('_').map_or(rest, |(_, name)| name),
        None => name,
    };
    let name = source_name(name);
    name.strip_prefix("__").unwrap_or(name)
}

/// The variable that holds the default value of a parameter of the function
/// `function` inside another function.
pub(crate) fn default_holder(function: &str, param: &str) -> String {
    format!("{}#default_{param}", source_name(function))
}

impl Signature {
    fn of(name: &str, params: &[Param]) -> Signature {
        let helper = source_name(name).starts_with("__");
        let slot = |p: &Param| Slot {
            name: match shown(&p.name) {
                name if helper => name.trim_end_matches('_').to_string(),
                name => name.to_string(),
            },
            default: p.default.clone(),
            rest: p.is_rest,
            hidden: helper && (p.name.starts_with('_') || ["items", "values"].contains(&shown(&p.name))),
            optional: false,
        };
        Signature {
            name: name.to_string(),
            kind: Kind::Function,
            params: params.iter().filter(|p| p.name != "self").map(slot).collect(),
            variadic: false,
            attrs: Vec::new(),
        }
    }

    pub fn of_names<S: AsRef<str>>(name: &str, names: impl IntoIterator<Item = S>) -> Signature {
        let params = names.into_iter().map(|n| Slot {
            name: shown(n.as_ref()).to_string(),
            default: None,
            rest: false,
            hidden: false,
            optional: false,
        });
        Signature {
            params: params.collect(),
            ..Signature::of(name, &[])
        }
    }

    pub fn shown(&self) -> String {
        shown(&self.name).to_string()
    }

    pub fn rest(&self) -> Option<usize> {
        self.params.iter().position(|p| p.rest)
    }

    /// Whether a call with `count` arguments, none of them named, is not
    /// complete as it is written. Other passes add the defaults of functions.
    pub fn has_defaults(&self) -> bool {
        self.rest().is_some() || self.params.iter().any(|p| p.default.is_some())
    }

    pub fn needs_binding(&self, count: usize) -> bool {
        self.rest().is_some() || self.kind == Kind::Struct && count < self.params.len()
    }

    /// Whether arguments go to the same places in both.
    pub fn same_as(&self, other: &Signature) -> bool {
        let same = |(a, b): (&Slot, &Slot)| {
            a.name == b.name && a.rest == b.rest && format!("{:?}", a.default) == format!("{:?}", b.default)
        };
        self.params.len() == other.params.len() && self.params.iter().zip(&other.params).all(same)
    }
}

/// The functions, structs and enums of a program by their names after imports.
#[derive(Default, Clone)]
pub struct Signatures {
    pub(super) functions: HashMap<String, Signature>,
    /// The structs with a method of a name, and its parameters without `self`.
    pub(super) methods: HashMap<String, Vec<(String, Signature)>>,
    /// The functions of an `impl` block that have no `self`, by struct and name.
    pub(super) statics: HashMap<(String, String), String>,
    variants: HashMap<(String, String), Signature>,
    /// The names of the variants of an enum, as declared.
    pub(super) enums: HashMap<String, Vec<String>>,
    /// The methods that a trait only names.
    abstract_methods: HashMap<(String, String), Signature>,
    /// The structs that implement a trait.
    implementors: HashMap<String, Vec<String>>,
}

impl Signatures {
    pub(super) fn add_program(&mut self, prog: &Program, hosted: bool) -> Result<(), String> {
        for item in prog {
            match item {
                Item::Fn(f) => {
                    check_rest(f)?;
                    let mut sig = Signature::of(&f.name, &f.params);
                    sig.attrs = f.attrs.iter().filter(|a| a.name == "nogc").cloned().collect();
                    self.functions.insert(f.name.clone(), sig);
                }
                Item::Struct(s) => self.add_struct(s, hosted)?,
                Item::Trait(t) => {
                    for m in &t.methods {
                        if m.params.iter().any(|p| p.is_rest) {
                            return Err(format!(
                                "`{}` of trait `{}` cannot have a `*` parameter; take a list",
                                m.name,
                                shown(&t.name)
                            ));
                        }
                        let sig = Signature::of(&m.name, &m.params);
                        if m.default_body.is_some() {
                            self.add_method(&m.name, &t.name, sig);
                        } else {
                            self.abstract_methods.insert((t.name.clone(), m.name.clone()), sig);
                        }
                    }
                }
                Item::Enum(e) => {
                    self.enums.insert(e.name.clone(), e.variants.iter().map(|v| v.name.clone()).collect());
                    // An `impl` block before it.
                    if self.functions.get(&e.name).is_some_and(|s| s.kind == Kind::Struct) {
                        self.functions.remove(&e.name);
                    }
                    for v in &e.variants {
                        let sig = Signature::of_names(&v.name, v.fields.iter().map(|f| &f.name));
                        self.variants.insert((e.name.clone(), v.name.clone()), sig);
                    }
                }
                Item::ExternBlock(b) => {
                    for f in &b.fns {
                        let mut sig = Signature::of(&f.name, &f.params);
                        sig.variadic = f.is_variadic;
                        self.functions.insert(f.local.clone(), sig);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Whether `name` is a struct or an enum.
    pub(super) fn is_type(&self, name: &str) -> bool {
        self.enums.contains_key(name) || self.functions.get(name).is_some_and(|s| s.kind == Kind::Struct)
    }

    fn add_struct(&mut self, s: &StructDef, hosted: bool) -> Result<(), String> {
        // An `impl` block is a struct without fields of the same name.
        let of_enum = self.enums.contains_key(&s.name);
        if !of_enum && (!s.fields.is_empty() || !self.functions.contains_key(&s.name)) {
            let mut sig = Signature::of(&s.name, &[]);
            sig.kind = Kind::Struct;
            sig.params = s
                .fields
                .iter()
                .map(|f| Slot {
                    name: f.name.clone(),
                    default: f.default.clone(),
                    rest: false,
                    hidden: false,
                    optional: s.is_union || s.repr_c && !hosted || matches!(f.ty, Type::Optional(_) | Type::Dynamic | Type::Nil),
                })
                .collect();
            self.functions.insert(s.name.clone(), sig);
        }
        if let Some(name) = &s.trait_name {
            self.implementors.entry(name.clone()).or_default().push(s.name.clone());
        }
        for m in &s.methods {
            check_rest(m)?;
            self.add_method(&m.name, &s.name, Signature::of(&m.name, &m.params));
        }
        Ok(())
    }

    fn add_method(&mut self, name: &str, owner: &str, sig: Signature) {
        let all = self.methods.entry(name.to_string()).or_default();
        all.retain(|(s, _)| s != owner);
        all.push((owner.to_string(), sig));
    }

    /// The method `name` of the struct or trait `owner`.
    pub(super) fn method_of(&self, owner: &str, name: &str) -> Option<Signature> {
        let own = |owner: &str| {
            let all = self.methods.get(name)?;
            all.iter().find(|(s, _)| s == owner).map(|(_, sig)| sig.clone())
        };
        let inherited = || {
            let traits = self.implementors.iter().filter(|(_, structs)| structs.iter().any(|s| s == owner));
            traits.into_iter().find_map(|(t, _)| own(t))
        };
        let named = self.abstract_methods.get(&(owner.to_string(), name.to_string()));
        own(owner).or_else(|| named.cloned()).or_else(inherited)
    }

    /// `candidates` with the structs that take a method from a trait in place
    /// of the trait.
    pub(super) fn with_implementors(&self, candidates: &[(String, Signature)]) -> Vec<(String, Signature)> {
        let mut out: Vec<(String, Signature)> = Vec::new();
        for (owner, sig) in candidates {
            let is_trait = !self.functions.contains_key(owner);
            if !is_trait {
                out.push((owner.clone(), sig.clone()));
                continue;
            }
            for s in self.implementors.get(owner).into_iter().flatten() {
                if !candidates.iter().any(|(c, _)| c == s) && !out.iter().any(|(c, _)| c == s) {
                    out.push((s.clone(), sig.clone()));
                }
            }
        }
        out
    }

    pub(super) fn variant(&self, owner: &str, name: &str) -> Option<Signature> {
        self.variants.get(&(owner.to_string(), name.to_string())).cloned()
    }

    /// The internal name of a function of the prelude.
    pub(super) fn helper(&self, name: &str) -> Option<String> {
        self.functions.keys().find(|k| source_name(k) == name && *k != name).cloned()
    }
}

/// A `*rest` parameter needs callers that this pass can see.
fn check_rest(f: &FnDef) -> Result<(), String> {
    let Some(rest) = f.params.iter().find(|p| p.is_rest) else {
        return Ok(());
    };
    let (name, rest) = (shown(&f.name), shown(&rest.name));
    if f.exported || f.abi.is_some() {
        return Err(format!(
            "line {}: `{name}` is called from C, so it cannot have the parameter `*{rest}`; take a pointer and a count",
            f.line
        ));
    }
    Ok(())
}

/// What a scope binds a name to, if that is known.
#[derive(Clone, Default)]
pub(super) struct Binding {
    /// The parameters of a function that never changes.
    pub function: Option<Vec<String>>,
    /// The value, if it is a literal.
    pub literal: Option<Expr>,
    pub of_struct: Option<String>,
}

impl Binding {
    /// What is known of a name that is bound twice. The parser writes the block
    /// of a `finally` several times, with the functions in it.
    fn and(&self, other: &Binding) -> Binding {
        let same = |a: &Expr, b: &Expr| format!("{a:?}") == format!("{b:?}");
        Binding {
            function: self.function.clone().filter(|f| other.function.as_ref() == Some(f)),
            literal: self.literal.clone().filter(|l| other.literal.as_ref().is_some_and(|o| same(l, o))),
            of_struct: None,
        }
    }

    pub fn of_type(ty: &Type) -> Binding {
        Binding {
            function: None,
            literal: None,
            of_struct: match ty {
                Type::Named(name) | Type::Generic(name, _) => Some(name.clone()),
                _ => None,
            },
        }
    }

    fn of_value(ty: &Type, value: &Expr) -> Binding {
        let of_struct = match value {
            Expr::Call { callee, .. } | Expr::NamedCall { callee, .. } if *ty == Type::Unknown => match &**callee {
                Expr::Ident(name) => Some(name.clone()),
                _ => None,
            },
            _ => Binding::of_type(ty).of_struct,
        };
        let function = match value {
            Expr::Lambda { params, .. } => Some(params.clone()),
            _ => None,
        };
        let literal = match value {
            Expr::Int(_) | Expr::Float(_) | Expr::Str(_) | Expr::Bool(_) | Expr::Nil => Some(value.clone()),
            _ => None,
        };
        Binding { function, literal, of_struct }
    }
}

/// Add what `block` binds, without the bindings of nested functions. Nothing
/// is known about a name that is bound twice to different values.
pub(super) fn collect(block: &mut [Stmt], out: &mut HashMap<String, Binding>) {
    let mut add = |name: &str, binding: Binding| {
        out.entry(name.to_string())
            .and_modify(|b| *b = b.and(&binding))
            .or_insert(binding);
    };
    for s in block.iter() {
        match s {
            Stmt::Let { name, ty, value, .. } => add(name, Binding::of_value(ty, value)),
            Stmt::Assign {
                target: Expr::Ident(name),
                value,
            } => add(name, Binding::of_value(&Type::Unknown, value)),
            Stmt::For { var: name, .. } | Stmt::Try { catch_var: name, .. } => add(name, Binding::default()),
            _ => {}
        }
    }
    for s in block {
        for part in parts(s) {
            if let Part::Block(b) = part {
                collect(b, out);
            }
        }
    }
}

/// `module.name` of a module that is built in, with the names of its row in
/// the library reference.
pub(super) fn module_function(module: &str, name: &str) -> Option<Signature> {
    let entry = crate::library_docs::entry(module, name)?;
    let (_, params) = entry.signature.split_once('(')?;
    let params = params.strip_suffix(')')?;
    let names = params.split(',').map(str::trim).filter(|p| !p.is_empty());
    let mut sig = Signature::of_names(&format!("{module}.{name}"), names);
    sig.kind = Kind::Builtin;
    Some(sig)
}

/// A function without a module whose arguments have names in Python as well.
pub(super) fn builtin(name: &str) -> Option<Signature> {
    let names: &[&str] = match name {
        "round" => &["number", "ndigits"],
        _ => return None,
    };
    let mut sig = Signature::of_names(name, names);
    sig.kind = Kind::Builtin;
    Some(sig)
}

/// The same for a method, when no struct of the program has one of its name.
pub(super) fn builtin_method(name: &str) -> Option<Signature> {
    let (names, kind): (&[&str], Kind) = match name {
        "sort" => (&["key", "reverse"], Kind::Sort),
        "split" => (&["sep", "maxsplit"], Kind::Builtin),
        _ => return None,
    };
    let mut sig = Signature::of_names(name, names);
    sig.kind = kind;
    Some(sig)
}
