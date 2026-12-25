//! Trait conformance checking and monomorphization of generic functions,
//! structs, and impl blocks (`fn f[T]`, `struct S[T]`, `trait Tr`, `impl Tr for S`).
//!
//! Runs right after `imports::resolve_program` and before `consts`/`cabi`/`desugar`,
//! stripping all `Item::Trait` and uninstantiated generic templates so every
//! downstream compiler pass and backend sees only plain concrete items.

use crate::ast::*;
use std::collections::{HashMap, HashSet, VecDeque};

const MAX_INSTANTIATIONS: usize = 256;

#[derive(Debug, Clone)]
enum WorkItem {
    Struct(String),
    Enum(String),
    Fn(String),
    Method(String, String),
}

struct MonoCtx {
    traits: HashMap<String, TraitDef>,
    generic_structs: HashMap<String, StructDef>,
    generic_enums: HashMap<String, EnumDef>,
    generic_impls: Vec<StructDef>,
    generic_methods: HashMap<(String, String), FnDef>,
    generic_fns: HashMap<String, FnDef>,
    concrete_struct_names: HashSet<String>,
    concrete_enum_names: HashSet<String>,
    concrete_methods: HashMap<String, HashSet<String>>,
    impl_traits: HashSet<(String, String)>,
    inst_structs: HashMap<String, StructDef>,
    inst_enums: HashMap<String, EnumDef>,
    /// The variables outside functions that have a type in the source.
    top_types: HashMap<String, Type>,
    inst_fns: HashMap<String, FnDef>,
    inst_methods: HashMap<(String, String), FnDef>,
    order_structs: Vec<String>,
    order_enums: Vec<String>,
    order_fns: Vec<String>,
    order_methods: Vec<(String, String)>,
    worklist: VecDeque<WorkItem>,
    total_insts: usize,
}

pub fn monomorphize_program(prog: &mut Program) -> Result<(), String> {
    monomorphize_submission(prog, &HashMap::new())
}

/// `variables` has the types of those of earlier inputs of a session.
pub(crate) fn monomorphize_submission(prog: &mut Program, variables: &HashMap<String, Type>) -> Result<(), String> {
    // Collect traits, generic definitions, concrete structs/enums/methods, and non-generic impls.
    let mut traits: HashMap<String, TraitDef> = HashMap::new();
    let mut generic_structs: HashMap<String, StructDef> = HashMap::new();
    let mut generic_enums: HashMap<String, EnumDef> = HashMap::new();
    let mut generic_impls: Vec<StructDef> = Vec::new();
    let mut generic_methods: HashMap<(String, String), FnDef> = HashMap::new();
    let mut generic_fns: HashMap<String, FnDef> = HashMap::new();
    let mut concrete_struct_names: HashSet<String> = HashSet::new();
    let mut concrete_enum_names: HashSet<String> = HashSet::new();
    let mut concrete_methods: HashMap<String, HashSet<String>> = HashMap::new();

    for it in prog.iter() {
        match it {
            Item::Trait(t) => {
                if traits.insert(t.name.clone(), t.clone()).is_some() {
                    return Err(format!("trait '{}' declared twice", t.name));
                }
            }
            Item::Struct(s) => {
                if !s.fields.is_empty() {
                    if s.type_params.is_empty() {
                        concrete_struct_names.insert(s.name.clone());
                    } else {
                        generic_structs.insert(s.name.clone(), s.clone());
                    }
                }
            }
            Item::Enum(e) => {
                if e.type_params.is_empty() {
                    concrete_enum_names.insert(e.name.clone());
                } else {
                    generic_enums.insert(e.name.clone(), e.clone());
                }
            }
            Item::Fn(f) if !f.type_params.is_empty() => {
                generic_fns.insert(f.name.clone(), f.clone());
            }
            _ => {}
        }
    }

    for it in prog.iter() {
        if let Item::Struct(s) = it {
            if s.fields.is_empty() {
                if !s.type_params.is_empty()
                    || !s.target_type_args.is_empty()
                    || generic_structs.contains_key(&s.name)
                {
                    generic_impls.push(s.clone());
                } else {
                    let set = concrete_methods.entry(s.name.clone()).or_default();
                    for m in &s.methods {
                        if m.type_params.is_empty() {
                            set.insert(m.name.clone());
                        } else {
                            generic_methods.insert((s.name.clone(), m.name.clone()), m.clone());
                        }
                    }
                }
            } else if !s.methods.is_empty() && s.type_params.is_empty() {
                let set = concrete_methods.entry(s.name.clone()).or_default();
                for m in &s.methods {
                    if m.type_params.is_empty() {
                        set.insert(m.name.clone());
                    } else {
                        generic_methods.insert((s.name.clone(), m.name.clone()), m.clone());
                    }
                }
            }
        }
    }

    let mut impl_traits: HashSet<(String, String)> = HashSet::new();

    // Validate non-generic `impl Trait for ConcreteStruct` blocks and inject default methods.
    for it in prog.iter_mut() {
        if let Item::Struct(s) = it {
            if s.fields.is_empty()
                && s.type_params.is_empty()
                && s.target_type_args.is_empty()
                && !generic_structs.contains_key(&s.name)
            {
                if let Some(tname) = s.trait_name.clone() {
                    let tdef = traits
                        .get(&tname)
                        .ok_or_else(|| format!("unknown trait '{}' in impl for '{}'", tname, s.name))?;
                    validate_and_fill_trait_impl(
                        &s.name,
                        tdef,
                        &mut s.methods,
                        concrete_methods.entry(s.name.clone()).or_default(),
                    )?;
                    impl_traits.insert((s.name.clone(), tname));
                }
            }
        }
    }

    // Fast exit when there are no traits, generics, generic types, or type applications.
    let has_generics = !traits.is_empty()
        || !generic_structs.is_empty()
        || !generic_enums.is_empty()
        || !generic_methods.is_empty()
        || !generic_fns.is_empty();
    if !has_generics {
        return Ok(());
    }

    if !generic_methods.is_empty() {
        for it in prog.iter_mut() {
            if let Item::Struct(s) = it {
                if s.type_params.is_empty()
                    && s.target_type_args.is_empty()
                    && !generic_structs.contains_key(&s.name)
                {
                    s.methods.retain(|m| m.type_params.is_empty());
                }
            }
        }
    }

    let mut ctx = MonoCtx {
        traits,
        generic_structs,
        generic_enums,
        generic_impls,
        generic_methods,
        generic_fns,
        concrete_struct_names,
        concrete_enum_names,
        concrete_methods,
        impl_traits,
        inst_structs: HashMap::new(),
        inst_enums: HashMap::new(),
        top_types: variables.clone(),
        inst_fns: HashMap::new(),
        inst_methods: HashMap::new(),
        order_structs: Vec::new(),
        order_enums: Vec::new(),
        order_fns: Vec::new(),
        order_methods: Vec::new(),
        worklist: VecDeque::new(),
        total_insts: 0,
    };

    // Rewrite concrete program items, queuing any discovered instantiations.
    let mut concrete_items: Vec<Item> = Vec::with_capacity(prog.len());
    for mut it in prog.drain(..) {
        match &mut it {
            Item::Trait(_) => continue,
            Item::Fn(f) if !f.type_params.is_empty() => continue,
            Item::Enum(e) if !e.type_params.is_empty() => continue,
            Item::Struct(s)
                if !s.type_params.is_empty()
                    || !s.target_type_args.is_empty()
                    || ctx.generic_structs.contains_key(&s.name) =>
            {
                continue;
            }
            _ => {}
        }
        ctx.rewrite_item(&mut it)?;
        concrete_items.push(it);
    }

    // Drain instantiation worklist to fixpoint.
    while let Some(wi) = ctx.worklist.pop_front() {
        match wi {
            WorkItem::Struct(mangled) => {
                let mut sd = ctx
                    .inst_structs
                    .get(&mangled)
                    .expect("instantiated struct")
                    .clone();
                let mut new_methods = Vec::with_capacity(sd.methods.len());
                for mut m in std::mem::take(&mut sd.methods) {
                    for p in &mut m.params {
                        ctx.rewrite_type(&mut p.ty)?;
                    }
                    let mut vtypes = seed_fn_types(&m, Some(&mangled));
                    for p in &mut m.params {
                        if let Some(d) = &mut p.default {
                            ctx.rewrite_expr(d, &mut vtypes)?;
                        }
                    }
                    ctx.rewrite_type(&mut m.ret)?;
                    ctx.rewrite_block(&mut m.body, &mut vtypes)?;
                    new_methods.push(m);
                }
                sd.methods = new_methods;
                for f in &mut sd.fields {
                    ctx.rewrite_type(&mut f.ty)?;
                }
                ctx.inst_structs.insert(mangled, sd);
            }
            WorkItem::Fn(mangled) => {
                let mut f = ctx
                    .inst_fns
                    .get(&mangled)
                    .expect("instantiated fn")
                    .clone();
                for p in &mut f.params {
                    ctx.rewrite_type(&mut p.ty)?;
                }
                let mut vtypes = seed_fn_types(&f, None);
                for p in &mut f.params {
                    if let Some(d) = &mut p.default {
                        ctx.rewrite_expr(d, &mut vtypes)?;
                    }
                }
                ctx.rewrite_type(&mut f.ret)?;
                ctx.rewrite_block(&mut f.body, &mut vtypes)?;
                ctx.inst_fns.insert(mangled, f);
            }
            WorkItem::Enum(mangled) => {
                let mut ed = ctx
                    .inst_enums
                    .get(&mangled)
                    .expect("instantiated enum")
                    .clone();
                for v in &mut ed.variants {
                    for f in &mut v.fields {
                        ctx.rewrite_type(&mut f.ty)?;
                    }
                }
                ctx.inst_enums.insert(mangled, ed);
            }
            WorkItem::Method(sname, mangled) => {
                let mut m = ctx
                    .inst_methods
                    .get(&(sname.clone(), mangled.clone()))
                    .expect("instantiated method")
                    .clone();
                for p in &mut m.params {
                    ctx.rewrite_type(&mut p.ty)?;
                }
                let mut vtypes = seed_fn_types(&m, Some(&sname));
                for p in &mut m.params {
                    if let Some(d) = &mut p.default {
                        ctx.rewrite_expr(d, &mut vtypes)?;
                    }
                }
                ctx.rewrite_type(&mut m.ret)?;
                ctx.rewrite_block(&mut m.body, &mut vtypes)?;
                ctx.inst_methods.insert((sname, mangled), m);
            }
        }
    }

    for key in &ctx.order_methods {
        if let Some(m) = ctx.inst_methods.remove(key) {
            if let Some(sd) = ctx.inst_structs.get_mut(&key.0) {
                sd.methods.push(m);
            } else {
                concrete_items.push(Item::Struct(StructDef {
                    name: key.0.clone(),
                    type_params: Vec::new(),
                    trait_name: None,
                    target_type_args: Vec::new(),
                    fields: Vec::new(),
                    methods: vec![m],
                    is_pub: false,
                    repr_c: false,
                    packed: false,
                    align: None,
                    is_union: false,
                    attrs: Vec::new(),
                }));
            }
        }
    }

    for ename in &ctx.order_enums {
        if let Some(ed) = ctx.inst_enums.remove(ename) {
            concrete_items.push(Item::Enum(ed));
        }
    }
    for sname in &ctx.order_structs {
        if let Some(sd) = ctx.inst_structs.remove(sname) {
            concrete_items.push(Item::Struct(sd));
        }
    }
    for fname in &ctx.order_fns {
        if let Some(f) = ctx.inst_fns.remove(fname) {
            concrete_items.push(Item::Fn(f));
        }
    }

    *prog = concrete_items;
    Ok(())
}

fn validate_and_fill_trait_impl(
    struct_name: &str,
    tdef: &TraitDef,
    impl_methods: &mut Vec<FnDef>,
    existing: &mut HashSet<String>,
) -> Result<(), String> {
    let mut self_env = HashMap::new();
    self_env.insert("Self".to_string(), Type::Named(struct_name.to_string()));
    let local_sigs: HashMap<String, (usize, Type)> = impl_methods
        .iter()
        .map(|m| (m.name.clone(), (m.params.len(), m.ret.clone())))
        .collect();
    for tm in &tdef.methods {
        if existing.contains(&tm.name) {
            if let Some((got_len, got_ret)) = local_sigs.get(&tm.name) {
                if *got_len != tm.params.len() {
                    return Err(format!(
                        "{struct_name}.{} has {got_len} param(s), but trait '{}' expects {}",
                        tm.name,
                        tdef.name,
                        tm.params.len()
                    ));
                }
                let exp_ret = subst_type(&tm.ret, &self_env);
                if !matches!(exp_ret, Type::Unknown)
                    && !matches!(got_ret, Type::Unknown)
                    && got_ret != &exp_ret
                {
                    return Err(format!(
                        "{struct_name}.{} returns {:?}, but trait '{}' expects {:?}",
                        tm.name, got_ret, tdef.name, exp_ret
                    ));
                }
            }
            continue;
        }
        if let Some(def_body) = &tm.default_body {
            let mut env = HashMap::new();
            env.insert("Self".to_string(), Type::Named(struct_name.to_string()));
            let params: Vec<Param> = tm
                .params
                .iter()
                .map(|p| Param {
                    name: p.name.clone(),
                    ty: subst_type(&p.ty, &env),
                    default: p.default.as_ref().map(|d| subst_expr(d, &env)),
                    is_restrict: p.is_restrict,
                    is_rest: p.is_rest,
                })
                .collect();
            let ret = subst_type(&tm.ret, &env);
            let body = subst_block(def_body, &env);
            impl_methods.push(FnDef {
                name: tm.name.clone(),
                type_params: Vec::new(),
                params,
                ret,
                body,
                exported: false,
                is_pub: false,
                is_method: tm.is_method,
                is_unsafe: false,
                fallible: false,
                attrs: tm.attrs.clone(),
                abi: None,
                is_async: false,
                line: 0,
            });
            existing.insert(tm.name.clone());
        } else {
            return Err(format!(
                "struct '{struct_name}' missing required method '{}' from trait '{}'",
                tm.name, tdef.name
            ));
        }
    }
    Ok(())
}

fn seed_fn_types(f: &FnDef, self_struct: Option<&str>) -> HashMap<String, Type> {
    let mut map = HashMap::new();
    for p in &f.params {
        if p.name == "self" {
            if let Some(sn) = self_struct {
                map.insert("self".to_string(), Type::Named(sn.to_string()));
                continue;
            }
        }
        if !matches!(p.ty, Type::Unknown) {
            map.insert(p.name.clone(), p.ty.clone());
        }
    }
    map
}

fn mangle_ty_part(t: &Type) -> String {
    match t {
        Type::Named(n) => n
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
            .collect(),
        Type::Ptr(inner) => format!("ptr_{}", mangle_ty_part(inner)),
        Type::Slice(inner) => format!("slice_{}", mangle_ty_part(inner)),
        Type::Array(inner, ArrayLen::Lit(n)) => format!("arr{n}_{}", mangle_ty_part(inner)),
        Type::Array(inner, ArrayLen::Const(c)) => format!("arr_{c}_{}", mangle_ty_part(inner)),
        Type::Generic(n, args) => mangle_name(n, args),
        Type::Optional(inner) => format!("opt_{}", mangle_ty_part(inner)),
        Type::Tuple(elems) => {
            let parts: Vec<String> = elems.iter().map(mangle_ty_part).collect();
            format!("tup_{}", parts.join("_"))
        }
        Type::FnPtr { params, ret, .. } => {
            let ps: Vec<String> = params.iter().map(mangle_ty_part).collect();
            format!("fnptr_{}_r_{}", ps.join("_"), mangle_ty_part(ret))
        }
        Type::Dynamic => "dyn".to_string(),
        Type::Nil => "nil".to_string(),
        Type::Unknown => "unk".to_string(),
    }
}

/// Functions keep a plain name, which tools see as a symbol. The name of a type
/// must also lead back to the source, since `type` and `print` show it.
fn instance_fn_name(base: &str, args: &[Type]) -> String {
    let parts: Vec<String> = args.iter().map(mangle_ty_part).collect();
    [&[base.to_string()], &parts[..]].concat().join("__")
}

fn mangle_name(base: &str, args: &[Type]) -> String {
    if args.is_empty() {
        return base.to_string();
    }
    let parts: Vec<String> = args.iter().map(mangle_ty_part).collect();
    crate::imports::instance_name(base, &parts)
}

impl MonoCtx {
    fn check_bounds(&self, tparams: &[TypeParam], args: &[Type], who: &str) -> Result<(), String> {
        if tparams.len() != args.len() {
            return Err(format!(
                "{who} expects {} type argument(s), got {}",
                tparams.len(),
                args.len()
            ));
        }
        for (tp, arg) in tparams.iter().zip(args.iter()) {
            for bound in &tp.bounds {
                if !self.traits.contains_key(bound) {
                    return Err(format!(
                        "{who}: unknown trait bound '{bound}' on type parameter '{}'",
                        tp.name
                    ));
                }
                let cname = match arg {
                    Type::Named(n) => n.clone(),
                    Type::Generic(n, xs) => mangle_name(n, xs),
                    Type::Optional(inner) => format!("opt_{}", mangle_ty_part(inner)),
                    Type::Tuple(elems) => {
                        let parts: Vec<String> = elems.iter().map(mangle_ty_part).collect();
                        format!("tup_{}", parts.join("_"))
                    }
                    _ => {
                        return Err(format!(
                            "{who}: type `{arg:?}` does not implement trait '{bound}' for '{}'",
                            tp.name
                        ));
                    }
                };
                if !self.impl_traits.contains(&(cname.clone(), bound.clone())) {
                    return Err(format!(
                        "{who}: type '{cname}' does not implement trait '{bound}' (required by '{}')",
                        tp.name
                    ));
                }
            }
        }
        Ok(())
    }

    fn resolve_concrete_type(&mut self, ty: &Type) -> Result<Type, String> {
        let mut t = ty.clone();
        self.rewrite_type(&mut t)?;
        Ok(t)
    }

    fn instantiate_struct(&mut self, name: &str, raw_args: &[Type]) -> Result<String, String> {
        let mut args = Vec::with_capacity(raw_args.len());
        for a in raw_args {
            args.push(self.resolve_concrete_type(a)?);
        }
        let template = self
            .generic_structs
            .get(name)
            .ok_or_else(|| format!("unknown generic struct '{name}'"))?
            .clone();
        let mangled = mangle_name(name, &args);
        if self.inst_structs.contains_key(&mangled) {
            return Ok(mangled);
        }
        if self.total_insts >= MAX_INSTANTIATIONS {
            return Err(format!(
                "monomorphization limit ({MAX_INSTANTIATIONS}) exceeded near {name}"
            ));
        }
        self.check_bounds(&template.type_params, &args, &format!("struct '{name}'"))?;
        self.total_insts += 1;

        let mut env: HashMap<String, Type> = template
            .type_params
            .iter()
            .zip(args.iter())
            .map(|(tp, a)| (tp.name.clone(), a.clone()))
            .collect();
        env.insert("Self".to_string(), Type::Named(mangled.clone()));

        let fields: Vec<Field> = template
            .fields
            .iter()
            .map(|f| Field {
                name: f.name.clone(),
                ty: subst_type(&f.ty, &env),
                is_volatile: f.is_volatile,
                bit_width: f.bit_width,
                default: f.default.clone(),
            })
            .collect();

        let mut methods: Vec<FnDef> = template
            .methods
            .iter()
            .map(|m| subst_fn(m, m.name.clone(), &env, true))
            .collect();

        let mut method_names: HashSet<String> = methods.iter().map(|m| m.name.clone()).collect();
        let mut pending_traits: Vec<String> = Vec::new();
        let impls = self.generic_impls.clone();
        for imp in impls {
            if imp.name != name {
                continue;
            }
            let impl_tparams = if !imp.type_params.is_empty() {
                imp.type_params.clone()
            } else {
                template.type_params.clone()
            };
            let mut ienv: HashMap<String, Type> = if !imp.target_type_args.is_empty() {
                if imp.target_type_args.len() != args.len() {
                    continue;
                }
                let mut matched = HashMap::new();
                let mut ok = true;
                for (pat, conc) in imp.target_type_args.iter().zip(args.iter()) {
                    if !unify_type(pat, conc, &impl_tparams, &mut matched) {
                        ok = false;
                        break;
                    }
                }
                if !ok {
                    continue;
                }
                matched
            } else {
                if impl_tparams.len() != args.len() {
                    continue;
                }
                impl_tparams
                    .iter()
                    .zip(args.iter())
                    .map(|(tp, a)| (tp.name.clone(), a.clone()))
                    .collect()
            };
            let mut bound_args = Vec::with_capacity(impl_tparams.len());
            for tp in &impl_tparams {
                if let Some(t) = ienv.get(&tp.name) {
                    bound_args.push(t.clone());
                }
            }
            if bound_args.len() == impl_tparams.len() {
                self.check_bounds(
                    &impl_tparams,
                    &bound_args,
                    &format!("impl for '{}'", imp.name),
                )?;
            }
            ienv.insert("Self".to_string(), Type::Named(mangled.clone()));
            for m in &imp.methods {
                if m.type_params.is_empty() {
                    method_names.insert(m.name.clone());
                    methods.push(subst_fn(m, m.name.clone(), &ienv, true));
                } else {
                    self.generic_methods.insert(
                        (mangled.clone(), m.name.clone()),
                        subst_fn(m, m.name.clone(), &ienv, true),
                    );
                }
            }
            if let Some(tname) = &imp.trait_name {
                pending_traits.push(tname.clone());
            }
        }

        for tname in pending_traits {
            let tdef = self
                .traits
                .get(&tname)
                .ok_or_else(|| format!("unknown trait '{tname}' in impl for '{name}'"))?
                .clone();
            validate_and_fill_trait_impl(&mangled, &tdef, &mut methods, &mut method_names)?;
            self.impl_traits.insert((mangled.clone(), tname));
        }

        let concrete = StructDef {
            name: mangled.clone(),
            type_params: Vec::new(),
            trait_name: None,
            target_type_args: Vec::new(),
            fields,
            methods,
            is_pub: template.is_pub,
            repr_c: template.repr_c,
            packed: template.packed,
            align: template.align,
            is_union: template.is_union,
            attrs: template.attrs.clone(),
        };
        self.concrete_struct_names.insert(mangled.clone());
        self.concrete_methods.insert(mangled.clone(), method_names);
        self.inst_structs.insert(mangled.clone(), concrete);
        self.order_structs.push(mangled.clone());
        self.worklist.push_back(WorkItem::Struct(mangled.clone()));
        Ok(mangled)
    }

    fn instantiate_enum(&mut self, name: &str, raw_args: &[Type]) -> Result<String, String> {
        let mut args = Vec::with_capacity(raw_args.len());
        for a in raw_args {
            args.push(self.resolve_concrete_type(a)?);
        }
        let template = self
            .generic_enums
            .get(name)
            .ok_or_else(|| format!("unknown generic enum '{name}'"))?
            .clone();
        self.check_bounds(&template.type_params, &args, &format!("enum '{name}'"))?;
        let mangled = mangle_name(name, &args);
        if self.inst_enums.contains_key(&mangled) {
            return Ok(mangled);
        }
        if self.total_insts >= MAX_INSTANTIATIONS {
            return Err(format!(
                "monomorphization limit ({MAX_INSTANTIATIONS}) exceeded near {name}"
            ));
        }
        self.total_insts += 1;
        let env: HashMap<String, Type> = template
            .type_params
            .iter()
            .zip(args.iter())
            .map(|(tp, a)| (tp.name.clone(), a.clone()))
            .collect();
        let variants: Vec<EnumVariant> = template
            .variants
            .iter()
            .map(|v| EnumVariant {
                name: v.name.clone(),
                fields: v
                    .fields
                    .iter()
                    .map(|f| Field {
                        name: f.name.clone(),
                        ty: subst_type(&f.ty, &env),
                        is_volatile: f.is_volatile,
                        bit_width: f.bit_width,
                        default: f.default.clone(),
                    })
                    .collect(),
            })
            .collect();
        let concrete = EnumDef {
            name: mangled.clone(),
            type_params: Vec::new(),
            variants,
            is_pub: template.is_pub,
        };
        self.concrete_enum_names.insert(mangled.clone());
        self.inst_enums.insert(mangled.clone(), concrete);
        self.order_enums.push(mangled.clone());
        self.worklist.push_back(WorkItem::Enum(mangled.clone()));
        Ok(mangled)
    }

    fn instantiate_method(
        &mut self,
        sname: &str,
        mname: &str,
        raw_args: &[Type],
    ) -> Result<String, String> {
        let mut args = Vec::with_capacity(raw_args.len());
        for a in raw_args {
            args.push(self.resolve_concrete_type(a)?);
        }
        let template = self
            .generic_methods
            .get(&(sname.to_string(), mname.to_string()))
            .ok_or_else(|| format!("unknown generic method '{sname}.{mname}'"))?
            .clone();
        let mangled = instance_fn_name(mname, &args);
        if self
            .inst_methods
            .contains_key(&(sname.to_string(), mangled.clone()))
        {
            return Ok(mangled);
        }
        if self.total_insts >= MAX_INSTANTIATIONS {
            return Err(format!(
                "monomorphization limit ({MAX_INSTANTIATIONS}) exceeded near {sname}.{mname}"
            ));
        }
        self.check_bounds(
            &template.type_params,
            &args,
            &format!("method '{sname}.{mname}'"),
        )?;
        self.total_insts += 1;
        let mut env: HashMap<String, Type> = template
            .type_params
            .iter()
            .zip(args.iter())
            .map(|(tp, a)| (tp.name.clone(), a.clone()))
            .collect();
        env.insert("Self".to_string(), Type::Named(sname.to_string()));
        let mut conc = subst_fn(&template, mangled.clone(), &env, true);
        conc.type_params.clear();
        let key = (sname.to_string(), mangled.clone());
        self.inst_methods.insert(key.clone(), conc);
        self.order_methods.push(key);
        self.worklist
            .push_back(WorkItem::Method(sname.to_string(), mangled.clone()));
        Ok(mangled)
    }

    fn instantiate_fn(&mut self, name: &str, raw_args: &[Type]) -> Result<String, String> {
        let mut args = Vec::with_capacity(raw_args.len());
        for a in raw_args {
            args.push(self.resolve_concrete_type(a)?);
        }
        let template = self
            .generic_fns
            .get(name)
            .ok_or_else(|| format!("unknown generic function '{name}'"))?
            .clone();
        let mangled = instance_fn_name(name, &args);
        if self.inst_fns.contains_key(&mangled) {
            return Ok(mangled);
        }
        if self.total_insts >= MAX_INSTANTIATIONS {
            return Err(format!(
                "monomorphization limit ({MAX_INSTANTIATIONS}) exceeded near {name}"
            ));
        }
        self.check_bounds(&template.type_params, &args, &format!("fn '{name}'"))?;
        self.total_insts += 1;

        let env: HashMap<String, Type> = template
            .type_params
            .iter()
            .zip(args.iter())
            .map(|(tp, a)| (tp.name.clone(), a.clone()))
            .collect();
        let concrete = subst_fn(&template, mangled.clone(), &env, false);
        self.inst_fns.insert(mangled.clone(), concrete);
        self.order_fns.push(mangled.clone());
        self.worklist.push_back(WorkItem::Fn(mangled.clone()));
        Ok(mangled)
    }

    fn rewrite_type(&mut self, ty: &mut Type) -> Result<(), String> {
        match ty {
            Type::Generic(name, args) => {
                for a in args.iter_mut() {
                    self.rewrite_type(a)?;
                }
                if self.generic_structs.contains_key(name) {
                    let mangled = self.instantiate_struct(name, args)?;
                    *ty = Type::Named(mangled);
                    Ok(())
                } else if self.generic_enums.contains_key(name) {
                    let mangled = self.instantiate_enum(name, args)?;
                    *ty = Type::Named(mangled);
                    Ok(())
                } else if matches!(name.as_str(), "list" | "map") {
                    Ok(())
                } else {
                    Err(format!("unknown generic type '{name}'"))
                }
            }
            Type::Ptr(inner)
            | Type::Array(inner, _)
            | Type::Slice(inner)
            | Type::Optional(inner) => self.rewrite_type(inner),
            Type::Tuple(elems) => {
                for el in elems {
                    self.rewrite_type(el)?;
                }
                Ok(())
            }
            Type::FnPtr { params, ret, .. } => {
                for p in params {
                    self.rewrite_type(p)?;
                }
                self.rewrite_type(ret)
            }
            Type::Named(_) | Type::Dynamic | Type::Nil | Type::Unknown => Ok(()),
        }
    }

    fn rewrite_item(&mut self, it: &mut Item) -> Result<(), String> {
        match it {
            Item::Fn(f) => {
                for p in &mut f.params {
                    self.rewrite_type(&mut p.ty)?;
                }
                let mut vtypes = seed_fn_types(f, None);
                for p in &mut f.params {
                    if let Some(d) = &mut p.default {
                        self.rewrite_expr(d, &mut vtypes)?;
                    }
                }
                self.rewrite_type(&mut f.ret)?;
                self.rewrite_block(&mut f.body, &mut vtypes)
            }
            Item::Struct(s) => {
                let sname = s.name.clone();
                for f in &mut s.fields {
                    self.rewrite_type(&mut f.ty)?;
                }
                for m in &mut s.methods {
                    for p in &mut m.params {
                        self.rewrite_type(&mut p.ty)?;
                    }
                    let mut vtypes = seed_fn_types(m, Some(&sname));
                    for p in &mut m.params {
                        if let Some(d) = &mut p.default {
                            self.rewrite_expr(d, &mut vtypes)?;
                        }
                    }
                    self.rewrite_type(&mut m.ret)?;
                    self.rewrite_block(&mut m.body, &mut vtypes)?;
                }
                Ok(())
            }
            Item::Const { ty, value, .. } | Item::Static { ty, value, .. } => {
                self.rewrite_type(ty)?;
                let mut vtypes = HashMap::new();
                self.rewrite_expr(value, &mut vtypes)
            }
            Item::Stmt(s) => {
                let mut vtypes = self.top_types.clone();
                self.rewrite_stmt(s, &mut vtypes)?;
                if let Stmt::Let { name, ty, .. } = s {
                    match ty {
                        Type::Unknown => self.top_types.remove(name),
                        _ => self.top_types.insert(name.clone(), ty.clone()),
                    };
                }
                Ok(())
            }
            Item::Enum(e) => {
                for v in &mut e.variants {
                    for f in &mut v.fields {
                        self.rewrite_type(&mut f.ty)?;
                    }
                }
                Ok(())
            }
            Item::TypeAlias { ty, .. } => self.rewrite_type(ty),
            Item::Trait(_) | Item::ExternBlock(_) | Item::Import(_) => Ok(()),
        }
    }

    fn rewrite_block(
        &mut self,
        body: &mut [Stmt],
        vtypes: &mut HashMap<String, Type>,
    ) -> Result<(), String> {
        for s in body.iter_mut() {
            self.rewrite_stmt(s, vtypes)?;
        }
        Ok(())
    }

    fn rewrite_stmt(
        &mut self,
        s: &mut Stmt,
        vtypes: &mut HashMap<String, Type>,
    ) -> Result<(), String> {
        match s {
            Stmt::Let {
                name, ty, value, ..
            } => {
                self.rewrite_type(ty)?;
                if let (
                    Type::Named(conc_ty),
                    Expr::Field {
                        obj,
                        name: _vn,
                    },
                ) = (ty.clone(), &mut *value)
                {
                    if let Expr::Ident(en) = obj.as_ref() {
                        if self.generic_enums.contains_key(en)
                            && conc_ty.starts_with(&format!("{en}__"))
                        {
                            **obj = Expr::Ident(conc_ty);
                        }
                    }
                }
                self.rewrite_expr(value, vtypes)?;
                let effective = if !matches!(ty, Type::Unknown) {
                    ty.clone()
                } else {
                    self.infer_expr_type(value, vtypes).unwrap_or(Type::Unknown)
                };
                if !matches!(effective, Type::Unknown) {
                    vtypes.insert(name.clone(), effective);
                }
            }
            Stmt::Assign { target, value } => {
                self.rewrite_expr(target, vtypes)?;
                self.rewrite_expr(value, vtypes)?;
            }
            Stmt::DerefAssign { ptr, value } => {
                self.rewrite_expr(ptr, vtypes)?;
                self.rewrite_expr(value, vtypes)?;
            }
            Stmt::ExprStmt(e) | Stmt::Raise(e) | Stmt::Yield(Some(e)) => {
                self.rewrite_expr(e, vtypes)?
            }
            Stmt::Return(opt) => {
                if let Some(e) = opt {
                    self.rewrite_expr(e, vtypes)?;
                }
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                self.rewrite_expr(cond, vtypes)?;
                self.rewrite_block(then, vtypes)?;
                for (c, b) in elifs.iter_mut() {
                    self.rewrite_expr(c, vtypes)?;
                    self.rewrite_block(b, vtypes)?;
                }
                if let Some(b) = els {
                    self.rewrite_block(b, vtypes)?;
                }
            }
            Stmt::While { cond, body } => {
                self.rewrite_expr(cond, vtypes)?;
                self.rewrite_block(body, vtypes)?;
            }
            Stmt::For { iter, body, .. } => {
                self.rewrite_expr(iter, vtypes)?;
                self.rewrite_block(body, vtypes)?;
            }
            Stmt::Try {
                body, catch_body, ..
            } => {
                self.rewrite_block(body, vtypes)?;
                self.rewrite_block(catch_body, vtypes)?;
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                self.rewrite_block(body, vtypes)?;
            }
            Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) | Stmt::Yield(None) => {}
        }
        Ok(())
    }

    fn rewrite_expr(
        &mut self,
        e: &mut Expr,
        vtypes: &mut HashMap<String, Type>,
    ) -> Result<(), String> {
        match e {
            Expr::TypeApp { callee, type_args } => {
                for ta in type_args.iter_mut() {
                    self.rewrite_type(ta)?;
                }
                if let Expr::Ident(name) = callee.as_ref() {
                    if self.generic_structs.contains_key(name) {
                        let mangled = self.instantiate_struct(name, type_args)?;
                        *e = Expr::Ident(mangled);
                        return Ok(());
                    }
                    if self.generic_enums.contains_key(name) {
                        let mangled = self.instantiate_enum(name, type_args)?;
                        *e = Expr::Ident(mangled);
                        return Ok(());
                    }
                    if self.generic_fns.contains_key(name) {
                        let mangled = self.instantiate_fn(name, type_args)?;
                        *e = Expr::Ident(mangled);
                        return Ok(());
                    }
                    return Err(format!("'{name}' does not take type arguments"));
                }
                return Err("type arguments can only be applied to a generic function or type".into());
            }
            Expr::Index { obj, index } => {
                if let Expr::Ident(name) = obj.as_ref() {
                    if self.generic_structs.contains_key(name)
                        || self.generic_enums.contains_key(name)
                        || self.generic_fns.contains_key(name)
                    {
                        let mut ta = expr_to_type(index)?;
                        self.rewrite_type(&mut ta)?;
                        let mangled = if self.generic_structs.contains_key(name) {
                            self.instantiate_struct(name, &[ta])?
                        } else if self.generic_enums.contains_key(name) {
                            self.instantiate_enum(name, &[ta])?
                        } else {
                            self.instantiate_fn(name, &[ta])?
                        };
                        *e = Expr::Ident(mangled);
                        return Ok(());
                    }
                }
                self.rewrite_expr(obj, vtypes)?;
                self.rewrite_expr(index, vtypes)?;
            }
            Expr::Cast { expr, ty } => {
                self.rewrite_expr(expr, vtypes)?;
                self.rewrite_type(ty)?;
            }
            Expr::Await(expr) => {
                self.rewrite_expr(expr, vtypes)?;
            }
            Expr::SizeOf(ty) | Expr::AlignOf(ty) => {
                self.rewrite_type(ty)?;
            }
            Expr::Call { callee, args } => {
                let is_enum_is = matches!(callee.as_ref(), Expr::Ident(s) if s == "#enum_is")
                    && args.len() == 3;
                if is_enum_is {
                    self.rewrite_expr(&mut args[0], vtypes)?;
                    let subj_ty = self.infer_expr_type(&args[0], vtypes);
                    let mut rewritten_target = false;
                    if let (Expr::Ident(en), Some(Type::Named(conc))) = (&args[1], &subj_ty) {
                        if self.generic_enums.contains_key(en)
                            && conc.starts_with(&format!("{en}__"))
                        {
                            args[1] = Expr::Ident(conc.clone());
                            rewritten_target = true;
                        }
                    }
                    if !rewritten_target {
                        self.rewrite_expr(&mut args[1], vtypes)?;
                    }
                    return Ok(());
                }
                if matches!(callee.as_ref(), Expr::Ident(s) if s == "#opt_method") && args.len() >= 2
                {
                    for a in args.iter_mut() {
                        self.rewrite_expr(a, vtypes)?;
                    }
                    let mname_opt = match &args[1] {
                        Expr::Str(s) => Some(s.as_ref().clone()),
                        _ => None,
                    };
                    if let Some(mname) = mname_opt {
                        if let Some(mangled) = self.try_monomorphize_generic_method(
                            &args[0],
                            &mname.text(),
                            &args[2..],
                            vtypes,
                        )? {
                            args[1] = Expr::Str(std::sync::Arc::new(mangled.into()));
                        }
                    }
                    return Ok(());
                }
                if !is_enum_is {
                    for a in args.iter_mut() {
                        self.rewrite_expr(a, vtypes)?;
                    }
                }
                let _ = is_enum_is;
                if let Expr::Ident(name) = callee.as_ref() {
                    if let Some(gf) = self.generic_fns.get(name).cloned() {
                        let inferred_args: Vec<Option<Type>> = args
                            .iter()
                            .map(|a| self.infer_expr_type(a, vtypes))
                            .collect();
                        let mut resolved: HashMap<String, Type> = HashMap::new();
                        for (p, it) in gf.params.iter().zip(inferred_args.iter()) {
                            if let Some(actual) = it {
                                unify_type(&p.ty, actual, &gf.type_params, &mut resolved);
                            }
                        }
                        let mut targs = Vec::with_capacity(gf.type_params.len());
                        for tp in &gf.type_params {
                            let Some(t) = resolved.get(&tp.name) else {
                                return Err(format!(
                                    "cannot infer type parameter '{}' for generic function '{name}'; specify explicitly like {name}[Type](...)",
                                    tp.name
                                ));
                            };
                            targs.push(t.clone());
                        }
                        let mangled = self.instantiate_fn(name, &targs)?;
                        **callee = Expr::Ident(mangled);
                        return Ok(());
                    }
                    if let Some(gs) = self.generic_structs.get(name).cloned() {
                        let inferred_args: Vec<Option<Type>> = args
                            .iter()
                            .map(|a| self.infer_expr_type(a, vtypes))
                            .collect();
                        let mut resolved: HashMap<String, Type> = HashMap::new();
                        for (f, it) in gs.fields.iter().zip(inferred_args.iter()) {
                            if let Some(actual) = it {
                                unify_type(&f.ty, actual, &gs.type_params, &mut resolved);
                            }
                        }
                        let mut targs = Vec::with_capacity(gs.type_params.len());
                        for tp in &gs.type_params {
                            let Some(t) = resolved.get(&tp.name) else {
                                return Err(format!(
                                    "cannot infer type parameter '{}' for generic struct '{name}'; specify explicitly like {name}[Type](...)",
                                    tp.name
                                ));
                            };
                            targs.push(t.clone());
                        }
                        let mangled = self.instantiate_struct(name, &targs)?;
                        **callee = Expr::Ident(mangled);
                        return Ok(());
                    }
                }
                if let Expr::TypeApp { callee: tapp_callee, type_args } = callee.as_ref().clone() {
                    if let Expr::Field { obj, name: mname } = *tapp_callee {
                        let mut obj_expr = *obj;
                        self.rewrite_expr(&mut obj_expr, vtypes)?;
                        let mut conc_targs = type_args;
                        for ta in conc_targs.iter_mut() {
                            self.rewrite_type(ta)?;
                        }
                        if let Some(Type::Named(sname)) = self.infer_expr_type(&obj_expr, vtypes) {
                            if self.generic_methods.contains_key(&(sname.clone(), mname.clone())) {
                                let mangled = self.instantiate_method(&sname, &mname, &conc_targs)?;
                                *e = Expr::Method {
                                    obj: Box::new(obj_expr),
                                    name: mangled,
                                    args: std::mem::take(args),
                                };
                                return Ok(());
                            }
                        }
                    }
                }
                if let Expr::Index { obj: idx_obj, index } = callee.as_ref().clone() {
                    if let Expr::Field { obj, name: mname } = *idx_obj {
                        let mut obj_expr = *obj;
                        self.rewrite_expr(&mut obj_expr, vtypes)?;
                        if let Ok(mut ta) = expr_to_type(&index) {
                            self.rewrite_type(&mut ta)?;
                            if let Some(Type::Named(sname)) = self.infer_expr_type(&obj_expr, vtypes) {
                                if self.generic_methods.contains_key(&(sname.clone(), mname.clone())) {
                                    let mangled = self.instantiate_method(&sname, &mname, &[ta])?;
                                    *e = Expr::Method {
                                        obj: Box::new(obj_expr),
                                        name: mangled,
                                        args: std::mem::take(args),
                                    };
                                    return Ok(());
                                }
                            }
                        }
                    }
                }
                self.rewrite_expr(callee, vtypes)?;
            }
            Expr::NamedCall { callee, args } => {
                for (_, a) in args.iter_mut() {
                    self.rewrite_expr(a, vtypes)?;
                }
                if let Expr::Ident(name) = callee.as_ref() {
                    if let Some(gs) = self.generic_structs.get(name).cloned() {
                        let mut resolved: HashMap<String, Type> = HashMap::new();
                        for (fname, a) in args.iter() {
                            if let Some(f) = gs.fields.iter().find(|f| &f.name == fname) {
                                if let Some(actual) = self.infer_expr_type(a, vtypes) {
                                    unify_type(&f.ty, &actual, &gs.type_params, &mut resolved);
                                }
                            }
                        }
                        let mut targs = Vec::with_capacity(gs.type_params.len());
                        for tp in &gs.type_params {
                            let Some(t) = resolved.get(&tp.name) else {
                                return Err(format!(
                                    "cannot infer type parameter '{}' for generic struct '{name}'; specify explicitly like {name}[Type](...)",
                                    tp.name
                                ));
                            };
                            targs.push(t.clone());
                        }
                        let mangled = self.instantiate_struct(name, &targs)?;
                        **callee = Expr::Ident(mangled);
                        return Ok(());
                    }
                }
                self.rewrite_expr(callee, vtypes)?;
            }
            Expr::Unary { expr, .. } | Expr::Deref(expr) | Expr::AddrOf(expr) => {
                self.rewrite_expr(expr, vtypes)?;
            }
            Expr::InlineAsm { inputs, .. } => {
                for a in inputs.iter_mut() {
                    self.rewrite_expr(a, vtypes)?;
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                self.rewrite_expr(lhs, vtypes)?;
                self.rewrite_expr(rhs, vtypes)?;
            }
            Expr::Field { obj, .. } => self.rewrite_expr(obj, vtypes)?,
            Expr::Method { obj, name, args } => {
                self.rewrite_expr(obj, vtypes)?;
                for a in args.iter_mut() {
                    self.rewrite_expr(a, vtypes)?;
                }
                if let Some(mangled) =
                    self.try_monomorphize_generic_method(obj, name, args, vtypes)?
                {
                    *name = mangled;
                    return Ok(());
                }
                if let Expr::Ident(en) = obj.as_ref() {
                    if let Some(ge) = self.generic_enums.get(en).cloned() {
                        if let Some(variant) = ge.variants.iter().find(|v| v.name == *name) {
                            let inferred_args: Vec<Option<Type>> = args
                                .iter()
                                .map(|a| self.infer_expr_type(a, vtypes))
                                .collect();
                            let mut resolved: HashMap<String, Type> = HashMap::new();
                            for (f, it) in variant.fields.iter().zip(inferred_args.iter()) {
                                if let Some(actual) = it {
                                    unify_type(&f.ty, actual, &ge.type_params, &mut resolved);
                                }
                            }
                            let mut targs = Vec::with_capacity(ge.type_params.len());
                            for tp in &ge.type_params {
                                let Some(t) = resolved.get(&tp.name) else {
                                    return Err(format!(
                                        "cannot infer type parameter '{}' for generic enum '{en}'; specify explicitly like {en}[Type].{name}(...)",
                                        tp.name
                                    ));
                                };
                                targs.push(t.clone());
                            }
                            let mangled = self.instantiate_enum(en, &targs)?;
                            **obj = Expr::Ident(mangled);
                        }
                    }
                }
            }
            Expr::List(xs) => {
                for x in xs.iter_mut() {
                    self.rewrite_expr(x, vtypes)?;
                }
            }
            Expr::Map(kvs) => {
                for (k, v) in kvs.iter_mut() {
                    self.rewrite_expr(k, vtypes)?;
                    self.rewrite_expr(v, vtypes)?;
                }
            }
            Expr::Range { lo, hi } => {
                self.rewrite_expr(lo, vtypes)?;
                self.rewrite_expr(hi, vtypes)?;
            }
            Expr::IfElse { cond, then, els } => {
                self.rewrite_expr(cond, vtypes)?;
                self.rewrite_expr(then, vtypes)?;
                self.rewrite_expr(els, vtypes)?;
            }
            Expr::ListComp {
                elem, iter, cond, ..
            } => {
                self.rewrite_expr(elem, vtypes)?;
                self.rewrite_expr(iter, vtypes)?;
                if let Some(c) = cond {
                    self.rewrite_expr(c, vtypes)?;
                }
            }
            Expr::Slice { obj, lo, hi } => {
                self.rewrite_expr(obj, vtypes)?;
                if let Some(l) = lo {
                    self.rewrite_expr(l, vtypes)?;
                }
                if let Some(h) = hi {
                    self.rewrite_expr(h, vtypes)?;
                }
            }
            Expr::Lambda { params, body } => {
                let mut inner = vtypes.clone();
                for p in params.iter() {
                    inner.remove(p);
                }
                self.rewrite_block(body, &mut inner)?;
            }
            Expr::Closure { captures, .. } => {
                for c in captures.iter_mut() {
                    self.rewrite_expr(c, vtypes)?;
                }
            }
            Expr::FStr(parts) => {
                for p in parts.iter_mut() {
                    if let FStrPart::Expr(pe) = p {
                        self.rewrite_expr(pe, vtypes)?;
                    }
                }
            }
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
            | Expr::OffsetOf { .. } => {}
        }
        Ok(())
    }

    fn try_monomorphize_generic_method(
        &mut self,
        obj: &Expr,
        name: &str,
        args: &[Expr],
        vtypes: &HashMap<String, Type>,
    ) -> Result<Option<String>, String> {
        let Some(Type::Named(sname)) = self.infer_expr_type(obj, vtypes) else {
            return Ok(None);
        };
        let Some(gm) = self
            .generic_methods
            .get(&(sname.clone(), name.to_string()))
            .cloned()
        else {
            return Ok(None);
        };
        let inferred_args: Vec<Option<Type>> =
            args.iter().map(|a| self.infer_expr_type(a, vtypes)).collect();
        let mut resolved: HashMap<String, Type> = HashMap::new();
        let method_params: Vec<&Param> = gm.params.iter().filter(|p| p.name != "self").collect();
        for (p, it) in method_params.iter().zip(inferred_args.iter()) {
            if let Some(actual) = it {
                unify_type(&p.ty, actual, &gm.type_params, &mut resolved);
            }
        }
        let mut targs = Vec::with_capacity(gm.type_params.len());
        for tp in &gm.type_params {
            let Some(t) = resolved.get(&tp.name) else {
                return Err(format!(
                    "cannot infer type parameter '{}' for generic method '{sname}.{name}'; specify explicitly",
                    tp.name
                ));
            };
            targs.push(t.clone());
        }
        Ok(Some(self.instantiate_method(&sname, name, &targs)?))
    }

    fn infer_expr_type(&self, e: &Expr, vtypes: &HashMap<String, Type>) -> Option<Type> {
        match e {
            Expr::Int(_) => Some(Type::Named("i64".into())),
            Expr::Float(_) => Some(Type::Named("f64".into())),
            Expr::Bool(_) => Some(Type::Named("bool".into())),
            Expr::Str(_) => Some(Type::Named("str".into())),
            Expr::Cast { ty, .. } => Some(ty.clone()),
            Expr::Ident(n) => vtypes.get(n).cloned(),
            Expr::Method { obj, .. } | Expr::Field { obj, .. } => {
                if let Expr::Ident(en) = obj.as_ref() {
                    if self.concrete_enum_names.contains(en) || self.inst_enums.contains_key(en) {
                        return Some(Type::Named(en.clone()));
                    }
                }
                None
            }
            Expr::Call { callee, .. } | Expr::NamedCall { callee, .. } => {
                if let Expr::Ident(s) = callee.as_ref() {
                    if self.concrete_struct_names.contains(s) || self.inst_structs.contains_key(s) {
                        return Some(Type::Named(s.clone()));
                    }
                }
                None
            }
            _ => None,
        }
    }
}

fn expr_to_type(e: &Expr) -> Result<Type, String> {
    match e {
        Expr::Ident(s) => Ok(Type::Named(s.clone())),
        Expr::Nil => Ok(Type::Nil),
        Expr::Deref(inner) => Ok(Type::Ptr(Box::new(expr_to_type(inner)?))),
        Expr::Index { obj, index } => {
            if let Expr::Ident(n) = obj.as_ref() {
                Ok(Type::Generic(n.clone(), vec![expr_to_type(index)?]))
            } else {
                Err("invalid generic type argument".into())
            }
        }
        Expr::TypeApp { callee, type_args } => {
            if let Expr::Ident(n) = callee.as_ref() {
                Ok(Type::Generic(n.clone(), type_args.clone()))
            } else {
                Err("invalid generic type argument".into())
            }
        }
        Expr::List(xs) if xs.len() == 1 => Ok(Type::Slice(Box::new(expr_to_type(&xs[0])?))),
        _ => Err("expected type argument in `[...]`".into()),
    }
}

fn unify_type(
    pattern: &Type,
    actual: &Type,
    tparams: &[TypeParam],
    resolved: &mut HashMap<String, Type>,
) -> bool {
    match pattern {
        Type::Named(n) if tparams.iter().any(|tp| &tp.name == n) => {
            if let Some(prev) = resolved.get(n) {
                prev == actual
            } else {
                resolved.insert(n.clone(), actual.clone());
                true
            }
        }
        Type::Ptr(p) => {
            if let Type::Ptr(a) = actual {
                unify_type(p, a, tparams, resolved)
            } else {
                false
            }
        }
        Type::Slice(p) => {
            if let Type::Slice(a) = actual {
                unify_type(p, a, tparams, resolved)
            } else {
                false
            }
        }
        Type::Optional(p) => {
            if let Type::Optional(a) = actual {
                unify_type(p, a, tparams, resolved)
            } else {
                false
            }
        }
        Type::Tuple(ps) => {
            if let Type::Tuple(as_) = actual {
                ps.len() == as_.len()
                    && ps
                        .iter()
                        .zip(as_.iter())
                        .all(|(p, a)| unify_type(p, a, tparams, resolved))
            } else {
                false
            }
        }
        Type::Generic(pn, pargs) => {
            if let Type::Generic(an, aargs) = actual {
                pn == an
                    && pargs.len() == aargs.len()
                    && pargs
                        .iter()
                        .zip(aargs.iter())
                        .all(|(p, a)| unify_type(p, a, tparams, resolved))
            } else {
                false
            }
        }
        Type::Array(p, pl) => {
            if let Type::Array(a, al) = actual {
                pl == al && unify_type(p, a, tparams, resolved)
            } else {
                false
            }
        }
        Type::FnPtr { abi: pa, params: pp, ret: pr } => {
            if let Type::FnPtr { abi: aa, params: ap, ret: ar } = actual {
                pa == aa
                    && pp.len() == ap.len()
                    && pp
                        .iter()
                        .zip(ap.iter())
                        .all(|(p, a)| unify_type(p, a, tparams, resolved))
                    && unify_type(pr, ar, tparams, resolved)
            } else {
                false
            }
        }
        _ => pattern == actual,
    }
}

fn subst_type(ty: &Type, env: &HashMap<String, Type>) -> Type {
    match ty {
        Type::Named(n) => env.get(n).cloned().unwrap_or_else(|| ty.clone()),
        Type::Generic(n, args) => Type::Generic(
            n.clone(),
            args.iter().map(|a| subst_type(a, env)).collect(),
        ),
        Type::Ptr(inner) => Type::Ptr(Box::new(subst_type(inner, env))),
        Type::Array(inner, len) => Type::Array(Box::new(subst_type(inner, env)), len.clone()),
        Type::Slice(inner) => Type::Slice(Box::new(subst_type(inner, env))),
        Type::Optional(inner) => Type::Optional(Box::new(subst_type(inner, env))),
        Type::Tuple(elems) => Type::Tuple(elems.iter().map(|e| subst_type(e, env)).collect()),
        Type::FnPtr { abi, params, ret } => Type::FnPtr {
            abi: abi.clone(),
            params: params.iter().map(|p| subst_type(p, env)).collect(),
            ret: Box::new(subst_type(ret, env)),
        },
        Type::Dynamic | Type::Nil | Type::Unknown => ty.clone(),
    }
}

fn subst_fn(f: &FnDef, new_name: String, env: &HashMap<String, Type>, is_method: bool) -> FnDef {
    FnDef {
        name: new_name,
        type_params: Vec::new(),
        params: f
            .params
            .iter()
            .map(|p| Param {
                name: p.name.clone(),
                ty: subst_type(&p.ty, env),
                default: p.default.as_ref().map(|d| subst_expr(d, env)),
                is_restrict: p.is_restrict,
                is_rest: p.is_rest,
            })
            .collect(),
        ret: subst_type(&f.ret, env),
        body: subst_block(&f.body, env),
        exported: f.exported,
        is_pub: f.is_pub,
        is_method: is_method || f.is_method,
        is_unsafe: f.is_unsafe,
        fallible: f.fallible,
        attrs: f.attrs.clone(),
        abi: f.abi.clone(),
        is_async: f.is_async,
        line: f.line,
    }
}

fn subst_block(body: &[Stmt], env: &HashMap<String, Type>) -> Vec<Stmt> {
    body.iter().map(|s| subst_stmt(s, env)).collect()
}

fn subst_stmt(s: &Stmt, env: &HashMap<String, Type>) -> Stmt {
    match s {
        Stmt::Let {
            name,
            mutable,
            ty,
            value,
        } => Stmt::Let {
            name: name.clone(),
            mutable: *mutable,
            ty: subst_type(ty, env),
            value: subst_expr(value, env),
        },
        Stmt::Assign { target, value } => Stmt::Assign {
            target: subst_expr(target, env),
            value: subst_expr(value, env),
        },
        Stmt::DerefAssign { ptr, value } => Stmt::DerefAssign {
            ptr: subst_expr(ptr, env),
            value: subst_expr(value, env),
        },
        Stmt::ExprStmt(e) => Stmt::ExprStmt(subst_expr(e, env)),
        Stmt::Return(opt) => Stmt::Return(opt.as_ref().map(|e| subst_expr(e, env))),
        Stmt::Yield(opt) => Stmt::Yield(opt.as_ref().map(|e| subst_expr(e, env))),
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => Stmt::If {
            cond: subst_expr(cond, env),
            then: subst_block(then, env),
            elifs: elifs
                .iter()
                .map(|(c, b)| (subst_expr(c, env), subst_block(b, env)))
                .collect(),
            els: els.as_ref().map(|b| subst_block(b, env)),
        },
        Stmt::While { cond, body } => Stmt::While {
            cond: subst_expr(cond, env),
            body: subst_block(body, env),
        },
        Stmt::For { var, iter, body } => Stmt::For {
            var: var.clone(),
            iter: subst_expr(iter, env),
            body: subst_block(body, env),
        },
        Stmt::Try {
            body,
            catch_var,
            catch_body,
        } => Stmt::Try {
            body: subst_block(body, env),
            catch_var: catch_var.clone(),
            catch_body: subst_block(catch_body, env),
        },
        Stmt::Unsafe(b) => Stmt::Unsafe(subst_block(b, env)),
        Stmt::Defer(b) => Stmt::Defer(subst_block(b, env)),
        Stmt::ErrDefer(b) => Stmt::ErrDefer(subst_block(b, env)),
        Stmt::Raise(e) => Stmt::Raise(subst_expr(e, env)),
        Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => s.clone(),
    }
}

fn names_parameter(obj: &Expr, index: &Expr, env: &HashMap<String, Type>) -> bool {
    matches!(obj, Expr::Ident(_)) && expr_to_type(index).is_ok_and(|ty| subst_type(&ty, env) != ty)
}

fn subst_expr(e: &Expr, env: &HashMap<String, Type>) -> Expr {
    match e {
        Expr::Unary { op, expr } => Expr::Unary {
            op: *op,
            expr: Box::new(subst_expr(expr, env)),
        },
        Expr::Deref(expr) => Expr::Deref(Box::new(subst_expr(expr, env))),
        Expr::AddrOf(expr) => Expr::AddrOf(Box::new(subst_expr(expr, env))),
        Expr::Cast { expr, ty } => Expr::Cast {
            expr: Box::new(subst_expr(expr, env)),
            ty: subst_type(ty, env),
        },
        Expr::InlineAsm {
            template,
            constraints,
            inputs,
            has_output,
        } => Expr::InlineAsm {
            template: template.clone(),
            constraints: constraints.clone(),
            inputs: inputs.iter().map(|i| subst_expr(i, env)).collect(),
            has_output: *has_output,
        },
        Expr::SizeOf(ty) => Expr::SizeOf(subst_type(ty, env)),
        Expr::AlignOf(ty) => Expr::AlignOf(subst_type(ty, env)),
        Expr::OffsetOf { ty, field } => {
            let new_ty = match env.get(ty) {
                Some(Type::Named(n)) => n.clone(),
                _ => ty.clone(),
            };
            Expr::OffsetOf {
                ty: new_ty,
                field: field.clone(),
            }
        }
        Expr::Binary { op, lhs, rhs } => Expr::Binary {
            op: *op,
            lhs: Box::new(subst_expr(lhs, env)),
            rhs: Box::new(subst_expr(rhs, env)),
        },
        Expr::Call { callee, args } => Expr::Call {
            callee: Box::new(subst_expr(callee, env)),
            args: args.iter().map(|a| subst_expr(a, env)).collect(),
        },
        Expr::NamedCall { callee, args } => Expr::NamedCall {
            callee: Box::new(subst_expr(callee, env)),
            args: args
                .iter()
                .map(|(k, a)| (k.clone(), subst_expr(a, env)))
                .collect(),
        },
        Expr::TypeApp { callee, type_args } => Expr::TypeApp {
            callee: Box::new(subst_expr(callee, env)),
            type_args: type_args.iter().map(|t| subst_type(t, env)).collect(),
        },
        Expr::Field { obj, name } => Expr::Field {
            obj: Box::new(subst_expr(obj, env)),
            name: name.clone(),
        },
        Expr::Method { obj, name, args } => Expr::Method {
            obj: Box::new(subst_expr(obj, env)),
            name: name.clone(),
            args: args.iter().map(|a| subst_expr(a, env)).collect(),
        },
        Expr::List(xs) => Expr::List(xs.iter().map(|x| subst_expr(x, env)).collect()),
        Expr::Map(kvs) => Expr::Map(
            kvs.iter()
                .map(|(k, v)| (subst_expr(k, env), subst_expr(v, env)))
                .collect(),
        ),
        Expr::Range { lo, hi } => Expr::Range {
            lo: Box::new(subst_expr(lo, env)),
            hi: Box::new(subst_expr(hi, env)),
        },
        Expr::IfElse { cond, then, els } => Expr::IfElse {
            cond: Box::new(subst_expr(cond, env)),
            then: Box::new(subst_expr(then, env)),
            els: Box::new(subst_expr(els, env)),
        },
        Expr::ListComp {
            elem,
            var,
            iter,
            cond,
        } => Expr::ListComp {
            elem: Box::new(subst_expr(elem, env)),
            var: var.clone(),
            iter: Box::new(subst_expr(iter, env)),
            cond: cond.as_ref().map(|c| Box::new(subst_expr(c, env))),
        },
        // `Box[T](v)`, where `T` stands for a type.
        Expr::Index { obj, index } if names_parameter(obj, index, env) => Expr::TypeApp {
            callee: obj.clone(),
            type_args: expr_to_type(index).iter().map(|t| subst_type(t, env)).collect(),
        },
        Expr::Index { obj, index } => Expr::Index {
            obj: Box::new(subst_expr(obj, env)),
            index: Box::new(subst_expr(index, env)),
        },
        Expr::Slice { obj, lo, hi } => Expr::Slice {
            obj: Box::new(subst_expr(obj, env)),
            lo: lo.as_ref().map(|l| Box::new(subst_expr(l, env))),
            hi: hi.as_ref().map(|h| Box::new(subst_expr(h, env))),
        },
        Expr::Lambda { params, body } => Expr::Lambda {
            params: params.clone(),
            body: subst_block(body, env),
        },
        Expr::Closure { fn_name, captures } => Expr::Closure {
            fn_name: fn_name.clone(),
            captures: captures.iter().map(|c| subst_expr(c, env)).collect(),
        },
        Expr::FStr(parts) => Expr::FStr(
            parts
                .iter()
                .map(|p| match p {
                    FStrPart::Lit(l) => FStrPart::Lit(l.clone()),
                    FStrPart::Expr(pe) => FStrPart::Expr(subst_expr(pe, env)),
                })
                .collect(),
        ),
        _ => e.clone(),
    }
}
