//! Functions, structs, enums, traits, imports and types.

use super::*;

/// The attributes that mean something. Another one would do nothing without a
/// word, as a decorator of Python.
const ATTRIBUTES: &[&str] = &[
    "align",
    "bench",
    "bits",
    "cold",
    "export",
    "extern",
    "fastmath",
    "global_allocator",
    "global_free",
    "gpu",
    "gpu_device",
    "ignore",
    "inline",
    "interrupt",
    "kernel",
    "naked",
    "no_mangle",
    "nogc",
    "panic_handler",
    "section",
    "should_panic",
    "test",
];

impl Parser {
    pub(super) fn parse_attrs(&mut self) -> PResult<Vec<Attr>> {
        let mut attrs = Vec::new();
        while self.eat(&Tok::At) {
            let at = self.place(self.pos.saturating_sub(1));
            let name = self.ident()?;
            if !ATTRIBUTES.contains(&name.as_str()) {
                return Err(format!(
                    "{at}: Lumen has no attribute `@{name}`; delete it, and to wrap a function in another one write `let g = {name}(f)`"
                ));
            }
            let arg = if self.eat(&Tok::LParen) {
                let a = match self.advance() {
                    Tok::Str(s) => s,
                    Tok::Ident(s) => s,
                    Tok::Int(n) => n.to_string(),
                    other => {
                        return Err(format!(
                            "{}: expected attribute argument, found {}",
                            self.place(self.pos),
                            other
                        ))
                    }
                };
                self.expect(&Tok::RParen)?;
                Some(a)
            } else {
                None
            };
            attrs.push(Attr { name, arg });
            self.skip_newlines();
        }
        Ok(attrs)
    }

    pub(super) fn is_type_alias_at(&self, offset: usize) -> bool {
        matches!(
            (
                self.toks.get(offset).map(|t| &t.tok),
                self.toks.get(offset + 1).map(|t| &t.tok),
                self.toks.get(offset + 2).map(|t| &t.tok),
            ),
            (
                Some(Tok::Ident(kw)),
                Some(Tok::Ident(_)),
                Some(Tok::Assign | Tok::LBracket),
            ) if kw == "type"
        )
    }

    pub(super) fn is_async_fn_at(&self, idx: usize) -> bool {
        matches!(
            self.toks.get(idx).map(|t| &t.tok),
            Some(Tok::Ident(s)) if s == "async"
        ) && matches!(
            self.toks.get(idx + 1).map(|t| &t.tok),
            Some(Tok::Fn | Tok::Export | Tok::Unsafe | Tok::Extern)
        )
    }

    pub(super) fn eat_async_kw(&mut self) -> bool {
        if matches!(self.peek(), Tok::Ident(s) if s == "async")
            && matches!(
                self.toks.get(self.pos + 1).map(|t| &t.tok),
                Some(Tok::Fn | Tok::Export | Tok::Unsafe | Tok::Extern)
            )
        {
            self.advance();
            true
        } else {
            false
        }
    }

    pub(super) fn eat_pub(&mut self) -> bool {
        let is_pub_tok = matches!(&self.peek(), Tok::Ident(s) if s == "pub");
        if !is_pub_tok {
            return false;
        }
        let next_is_decl = matches!(
            self.toks.get(self.pos + 1).map(|t| &t.tok),
            Some(
                Tok::Fn
                    | Tok::Export
                    | Tok::Unsafe
                    | Tok::Extern
                    | Tok::Repr
                    | Tok::Struct
                    | Tok::Union
                    | Tok::Trait
                    | Tok::Const
                    | Tok::Static
                    | Tok::At
                    | Tok::Enum
                    | Tok::Import
                    | Tok::From
            )
        ) || self.is_type_alias_at(self.pos + 1)
            || self.is_async_fn_at(self.pos + 1);
        if next_is_decl {
            self.advance();
            true
        } else {
            false
        }
    }

    pub(super) fn parse_item(&mut self) -> PResult<Item> {
        let mut attrs = self.parse_attrs()?;
        let is_pub = self.eat_pub();
        if is_pub && attrs.is_empty() {
            attrs = self.parse_attrs()?;
        }
        let is_async = self.eat_async_kw();
        if !attrs.is_empty()
            && !is_async
            && !matches!(
                self.peek(),
                Tok::Fn
                    | Tok::Export
                    | Tok::Unsafe
                    | Tok::Extern
                    | Tok::Repr
                    | Tok::Struct
                    | Tok::Union
                    | Tok::Static
            )
        {
            return Err(format!(
                "{}: attribute '@{}' cannot be applied to {}",
                self.place(self.pos),
                attrs[0].name,
                self.peek()
            ));
        }
        if attrs.is_empty() && !is_async && self.is_type_alias_at(self.pos) {
            return self.parse_type_alias(is_pub);
        }
        match self.peek() {
            Tok::Const => {
                let line = self.line();
                self.advance();
                let name_idx = self.pos;
                let name = self.ident()?;
                self.rec(&name, DeclKind::Const, name_idx, None);
                let ty = if self.eat(&Tok::Colon) {
                    self.parse_type()?
                } else {
                    Type::Unknown
                };
                self.expect(&Tok::Assign)?;
                let value = self.parse_expr()?;
                self.end_stmt()?;
                Ok(Item::Const {
                    name,
                    ty,
                    value,
                    is_pub,
                    line,
                })
            }
            Tok::Static => {
                self.advance();
                let mutable = self.eat(&Tok::Mut);
                let name_idx = self.pos;
                let name = self.ident()?;
                self.rec(&name, DeclKind::Static, name_idx, None);
                self.expect(&Tok::Colon)?;
                let ty = self.parse_type()?;
                let value = if self.eat(&Tok::Assign) {
                    self.parse_expr()?
                } else if attrs.iter().any(|a| a.name == "extern") {
                    Expr::Zeroed
                } else {
                    return Err(format!(
                        "{}: static declaration requires '= initializer' (or '@extern')",
                        self.place(name_idx)
                    ));
                };
                self.end_stmt()?;
                Ok(Item::Static {
                    name,
                    mutable,
                    ty,
                    value,
                    attrs,
                    is_pub,
                })
            }
            Tok::Unsafe
                if matches!(
                    self.toks.get(self.pos + 1).map(|t| &t.tok),
                    Some(Tok::Colon)
                ) =>
            {
                Ok(Item::Stmt(self.parse_stmt()?))
            }
            Tok::Export | Tok::Unsafe => {
                // `export [unsafe] [fallible] [extern "ABI"] fn` / `unsafe [export] [extern "ABI"] fn`.
                let mut exported = false;
                let mut is_unsafe = false;
                let mut fallible = false;
                let mut abi = None;
                loop {
                    match self.peek() {
                        Tok::Export => {
                            self.advance();
                            exported = true;
                        }
                        Tok::Unsafe => {
                            self.advance();
                            is_unsafe = true;
                        }
                        Tok::Ident(s) if s == "fallible" && exported => {
                            self.advance();
                            fallible = true;
                        }
                        Tok::Extern => {
                            self.advance();
                            match self.advance() {
                                Tok::Str(s) => abi = Some(s),
                                other => {
                                    return Err(format!(
                                        "{}: expected ABI string after extern, found {}",
                                        self.place(self.pos),
                                        other
                                    ))
                                }
                            }
                        }
                        _ => break,
                    }
                }
                self.expect(&Tok::Fn)?;
                Ok(Item::Fn(self.parse_fn(
                    exported, is_pub, false, is_unsafe, fallible, attrs, abi, is_async,
                )?))
            }
            Tok::Extern => {
                if matches!(self.toks.get(self.pos + 1).map(|t| &t.tok), Some(Tok::Static)) {
                    self.advance();
                    self.advance();
                    let mutable = self.eat(&Tok::Mut);
                    let name_idx = self.pos;
                    let name = self.ident()?;
                    self.rec(&name, DeclKind::Static, name_idx, None);
                    self.expect(&Tok::Colon)?;
                    let ty = self.parse_type()?;
                    self.end_stmt()?;
                    let mut all_attrs = attrs;
                    if !all_attrs.iter().any(|a| a.name == "extern") {
                        all_attrs.push(Attr {
                            name: "extern".into(),
                            arg: None,
                        });
                    }
                    Ok(Item::Static {
                        name,
                        mutable,
                        ty,
                        value: Expr::Zeroed,
                        attrs: all_attrs,
                        is_pub,
                    })
                } else if matches!(self.toks.get(self.pos + 1).map(|t| &t.tok), Some(Tok::Str(_)))
                    && matches!(self.toks.get(self.pos + 2).map(|t| &t.tok), Some(Tok::Fn))
                {
                    self.advance();
                    let Tok::Str(abi) = self.advance() else {
                        unreachable!()
                    };
                    self.expect(&Tok::Fn)?;
                    Ok(Item::Fn(self.parse_fn(
                        false,
                        is_pub,
                        false,
                        false,
                        false,
                        attrs,
                        Some(abi),
                        is_async,
                    )?))
                } else {
                    Ok(Item::ExternBlock(self.parse_extern()?))
                }
            }
            Tok::Fn if self.toks.get(self.pos + 1).map(|t| &t.tok) != Some(&Tok::LParen) => {
                self.advance();
                Ok(Item::Fn(self.parse_fn(
                    false, is_pub, false, false, false, attrs, None, is_async,
                )?))
            }
            Tok::Repr => {
                self.advance();
                self.expect(&Tok::LParen)?;
                let tag = self.ident()?;
                if tag != "C" {
                    return Err(format!(
                        "{}: unsupported repr '{tag}' (only repr(C), repr(C, packed), and repr(C, align(N)) are defined)",
                        self.place(self.pos)
                    ));
                }
                let mut packed = false;
                let mut align = None;
                while self.eat(&Tok::Comma) {
                    let modifier = self.ident()?;
                    if modifier == "packed" {
                        packed = true;
                    } else if modifier == "align" {
                        self.expect(&Tok::LParen)?;
                        match self.advance() {
                            Tok::Int(n) if n > 0 && (n as usize).is_power_of_two() => {
                                align = Some(n as usize);
                            }
                            other => {
                                return Err(format!(
                                    "{}: align(N) requires a positive power-of-two integer, found {}",
                                    self.place(self.pos),
                                    other
                                ))
                            }
                        }
                        self.expect(&Tok::RParen)?;
                    } else {
                        return Err(format!(
                            "{}: unsupported repr(C, {modifier}) (expected `packed` or `align(N)`)",
                            self.place(self.pos)
                        ));
                    }
                }
                self.expect(&Tok::RParen)?;
                let is_union = self.check(&Tok::Union);
                Ok(Item::Struct(
                    self.parse_struct(is_pub, true, packed, align, is_union, attrs)?,
                ))
            }
            Tok::Struct => Ok(Item::Struct(
                self.parse_struct(is_pub, false, false, None, false, attrs)?,
            )),
            Tok::Union => Ok(Item::Struct(
                self.parse_struct(is_pub, true, false, None, true, attrs)?,
            )),
            Tok::Import | Tok::From => {
                let mut imports = self.parse_import(is_pub)?;
                self.end_stmt()?;
                let first = imports.remove(0);
                self.more_items.extend(imports.into_iter().map(Item::Import));
                Ok(Item::Import(first))
            }
            Tok::Trait => Ok(Item::Trait(self.parse_trait(is_pub)?)),
            Tok::Impl => self.parse_impl(),
            _ => Ok(Item::Stmt(self.parse_stmt()?)),
        }
    }

    pub(super) fn parse_type_alias(&mut self, is_pub: bool) -> PResult<Item> {
        self.advance(); // consume `type`
        let (name, nidx) = self.ident_idx()?;
        self.rec(&name, DeclKind::Struct, nidx, None);
        let type_params = self.parse_type_params()?;
        self.expect(&Tok::Assign)?;
        let ty = self.parse_type()?;
        self.end_stmt()?;
        Ok(Item::TypeAlias {
            name,
            type_params,
            ty,
            is_pub,
        })
    }

    pub(super) fn parse_type(&mut self) -> PResult<Type> {
        let mut ty = self.parse_type_primary()?;
        while self.eat(&Tok::Question) {
            ty = Type::Optional(Box::new(ty));
        }
        Ok(ty)
    }

    pub(super) fn parse_type_primary(&mut self) -> PResult<Type> {
        self.refuse_foreign_type()?;
        match self.advance() {
            Tok::Ident(word) if word == "dynamic" => Ok(Type::Dynamic),
            Tok::Ident(mut s) => {
                self.type_names.push(self.pos - 1);
                while self.eat(&Tok::Dot) {
                    let seg = self.ident()?;
                    s.push('.');
                    s.push_str(&seg);
                }
                if self.eat(&Tok::LBracket) {
                    let mut args = Vec::new();
                    if !self.check(&Tok::RBracket) {
                        loop {
                            args.push(self.parse_type()?);
                            if !self.comma_continues(&Tok::RBracket) {
                                break;
                            }
                        }
                    }
                    self.expect(&Tok::RBracket)?;
                    Ok(Type::Generic(s, args))
                } else if s == "any" {
                    // `any` is the familiar spelling of `dynamic` (LANG-04).
                    Ok(Type::Dynamic)
                } else {
                    Ok(Type::Named(s))
                }
            }
            Tok::Star => {
                let inner = self.parse_type()?;
                Ok(Type::Ptr(Box::new(inner)))
            }
            Tok::StarStar => {
                let inner = self.parse_type()?;
                Ok(Type::Ptr(Box::new(Type::Ptr(Box::new(inner)))))
            }
            Tok::LBracket => {
                if self.eat(&Tok::RBracket) {
                    let elem = self.parse_type()?;
                    return Ok(Type::Slice(Box::new(elem)));
                }
                let elem = self.parse_type()?;
                if self.eat(&Tok::RBracket) {
                    return Ok(Type::Slice(Box::new(elem)));
                }
                self.expect(&Tok::Semi)?;
                let len = match self.advance() {
                    Tok::Int(n) => {
                        if n < 0 {
                            return Err(format!(
                                "{}: array length must be >= 0",
                                self.place(self.pos)
                            ));
                        }
                        crate::ast::ArrayLen::Lit(n as usize)
                    }
                    Tok::Ident(c) => crate::ast::ArrayLen::Const(c),
                    other => {
                        return Err(format!(
                            "{}: expected integer or const identifier for array length, found {}",
                            self.place(self.pos),
                            other
                        ));
                    }
                };
                self.expect(&Tok::RBracket)?;
                Ok(Type::Array(Box::new(elem), len))
            }
            Tok::Fn => {
                self.expect(&Tok::LParen)?;
                let mut params = Vec::new();
                if !self.check(&Tok::RParen) {
                    loop {
                        params.push(self.parse_type()?);
                        if !self.comma_continues(&Tok::RParen) {
                            break;
                        }
                    }
                }
                self.expect(&Tok::RParen)?;
                let ret = if self.eat(&Tok::Arrow) {
                    self.parse_type()?
                } else {
                    Type::Nil
                };
                Ok(Type::FnPtr {
                    abi: None,
                    params,
                    ret: Box::new(ret),
                })
            }
            Tok::LParen => {
                if self.eat(&Tok::RParen) {
                    return Ok(Type::Nil);
                }
                let first = self.parse_type()?;
                if self.eat(&Tok::Comma) {
                    let mut elems = vec![first];
                    if !self.check(&Tok::RParen) {
                        loop {
                            elems.push(self.parse_type()?);
                            if !self.comma_continues(&Tok::RParen) {
                                break;
                            }
                        }
                    }
                    self.expect(&Tok::RParen)?;
                    Ok(Type::Tuple(elems))
                } else {
                    self.expect(&Tok::RParen)?;
                    Ok(first)
                }
            }
            Tok::Nil => Ok(Type::Nil),
            Tok::SelfKw => Ok(Type::Named("Self".into())),
            other => Err(format!(
                "{}: expected type, found {}",
                self.place_of(&other),
                other
            )),
        }
    }

    pub(super) fn parse_extern_params(&mut self) -> PResult<(Vec<Param>, bool)> {
        self.expect(&Tok::LParen)?;
        let mut params = Vec::new();
        let mut is_variadic = false;
        if !self.check(&Tok::RParen) {
            loop {
                if self.eat(&Tok::Ellipsis) {
                    is_variadic = true;
                    // C requires '...' to be the last parameter.
                    self.eat(&Tok::Comma);
                    break;
                }
                let (name, nidx) = self.ident_idx()?;
                let parent = self.cur_parent.clone();
                self.rec(&name, DeclKind::Param, nidx, parent);
                let mut is_restrict = false;
                let ty = if self.eat(&Tok::Colon) {
                    if matches!(self.peek(), Tok::Ident(s) if s == "restrict") {
                        self.advance();
                        is_restrict = true;
                    }
                    self.parse_type()?
                } else {
                    Type::Unknown
                };
                params.push(Param {
                    name,
                    ty,
                    default: None,
                    is_restrict,
                    is_rest: false,
                });
                if !self.comma_continues(&Tok::RParen) {
                    break;
                }
            }
        }
        self.expect(&Tok::RParen)?;
        Ok((params, is_variadic))
    }

    pub(super) fn parse_params(&mut self) -> PResult<(Vec<Param>, bool)> {
        self.expect(&Tok::LParen)?;
        let mut params = Vec::new();
        let mut is_method = false;
        if !self.check(&Tok::RParen) {
            loop {
                if self.check(&Tok::SelfKw) {
                    if is_method {
                        return Err(self.declared_twice(self.pos, "parameter", "self"));
                    }
                    self.advance();
                    is_method = true;
                    let ty = if self.eat(&Tok::Colon) {
                        self.parse_type()?
                    } else {
                        Type::Named("Self".into())
                    };
                    params.push(Param {
                        name: "self".into(),
                        ty,
                        default: None,
                        is_restrict: false,
                        is_rest: false,
                    });
                } else {
                    let is_rest = self.at_rest_param(&params)?;
                    let (name, nidx) = self.ident_idx()?;
                    if name != "_" && params.iter().any(|p: &Param| p.name == name) {
                        return Err(self.declared_twice(nidx, "parameter", &name));
                    }
                    let parent = self.cur_parent.clone();
                    self.rec(&name, DeclKind::Param, nidx, parent);
                    let mut is_restrict = false;
                    let ty = if self.eat(&Tok::Colon) {
                        if matches!(self.peek(), Tok::Ident(s) if s == "restrict") {
                            self.advance();
                            is_restrict = true;
                        }
                        self.parse_type()?
                    } else {
                        Type::Unknown
                    };
                    // Optional default value: `name = expr`. Makes the arg
                    // omittable at call sites (defaults pad trailing args).
                    let default = if self.check(&Tok::Assign) {
                        if is_rest {
                            return Err(format!(
                                "{}: `*{name}` has no default; it is an empty list when nothing is left for it",
                                self.place(self.pos)
                            ));
                        }
                        self.advance();
                        Some(self.parse_expr()?)
                    } else {
                        None
                    };
                    let earlier = params.iter().rev().find(|p| p.default.is_some());
                    if let (None, false, Some(earlier)) = (&default, is_rest || params.iter().any(|p| p.is_rest), earlier) {
                        return Err(format!(
                            "{}: `{name}` needs a default too: a parameter without a default cannot follow one with a default, as `{}` is; or move it before it",
                            self.place(nidx),
                            earlier.name
                        ));
                    }
                    let ty = if is_rest && ty != Type::Unknown {
                        Type::Generic("list".into(), vec![ty])
                    } else {
                        ty
                    };
                    params.push(Param {
                        name,
                        ty,
                        default,
                        is_restrict,
                        is_rest,
                    });
                }
                if !self.comma_continues(&Tok::RParen) {
                    break;
                }
            }
        }
        self.expect(&Tok::RParen)?;
        Ok((params, is_method))
    }

    /// Note the top-level `name` at token `at`. Two things of different kinds
    /// cannot share one: a call could mean either.
    fn define(&mut self, at: usize, what: &'static str, name: &str) -> PResult<()> {
        if let Some((_, before)) = self.named.iter().find(|(n, _)| n == name) {
            if *before != what {
                let of = |kind: &str| format!("{} {kind}", if kind == "enum" { "an" } else { "a" });
                return Err(format!(
                    "{}: '{name}' is the name of {} and of {}; give one of them another name",
                    self.place(at),
                    of(before),
                    of(what)
                ));
            }
            if what == "struct" {
                return Err(self.declared_twice(at, what, name));
            }
        }
        self.named.push((name.to_string(), what));
        Ok(())
    }

    /// The error for the name at token `at`, which stands there already.
    pub(super) fn declared_twice(&self, at: usize, what: &str, name: &str) -> String {
        format!(
            "{}: {what} {name} declared twice; give one of them another name",
            self.place(at)
        )
    }

    /// Eats the `*` of a parameter `*rest`.
    fn at_rest_param(&mut self, before: &[Param]) -> PResult<bool> {
        if self.check(&Tok::StarStar) {
            return Err(format!(
                "{}: Lumen has no `**` parameters; take a map, as in `fn f(options)`, and call `f({{\"key\": 1}})`",
                self.place(self.pos)
            ));
        }
        if !self.check(&Tok::Star) {
            return Ok(false);
        }
        if before.iter().any(|p| p.is_rest) {
            return Err(format!("{}: a function can have one `*` parameter", self.place(self.pos)));
        }
        if matches!(self.toks.get(self.pos + 1).map(|t| &t.tok), Some(Tok::Comma | Tok::RParen)) {
            return Err(format!(
                "{}: a `*` needs a name, as in `*rest`; without one, delete it: every argument can be passed by its name",
                self.place(self.pos)
            ));
        }
        self.advance();
        Ok(true)
    }

    pub(super) fn parse_type_params(&mut self) -> PResult<Vec<TypeParam>> {
        if !self.eat(&Tok::LBracket) {
            return Ok(Vec::new());
        }
        let mut tparams = Vec::new();
        if !self.check(&Tok::RBracket) {
            loop {
                let name = self.ident()?;
                let mut bounds = Vec::new();
                if self.eat(&Tok::Colon) {
                    bounds.push(self.ident()?);
                    while self.eat(&Tok::Plus) {
                        bounds.push(self.ident()?);
                    }
                }
                self.type_params.push(name.clone());
                tparams.push(TypeParam { name, bounds });
                if !self.comma_continues(&Tok::RBracket) {
                    break;
                }
            }
        }
        self.expect(&Tok::RBracket)?;
        if tparams.is_empty() {
            return Err(format!("{}: empty type parameter list `[]`", self.place(self.pos)));
        }
        Ok(tparams)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn parse_fn(
        &mut self,
        exported: bool,
        is_pub: bool,
        in_impl: bool,
        is_unsafe: bool,
        fallible: bool,
        attrs: Vec<Attr>,
        abi: Option<String>,
        is_async: bool,
    ) -> PResult<FnDef> {
        let line = self.line() as u32;
        let (name, nidx) = self.ident_idx()?;
        let kind = if in_impl {
            DeclKind::Method
        } else {
            DeclKind::Fn
        };
        let parent = if in_impl {
            self.cur_parent.clone()
        } else {
            None
        };
        self.rec(&name, kind, nidx, parent);
        if !in_impl && attrs.is_empty() {
            self.define(nidx, "function", &name)?;
        }
        let type_params = self.parse_type_params()?;
        // params record against this fn as parent (spanned mode only)
        let prev = self.cur_parent.take();
        if self.decls.is_some() {
            self.cur_parent = Some(name.clone());
        }
        let (params, is_method) = self.parse_params()?;
        self.cur_parent = prev;
        let ret = if self.eat(&Tok::Arrow) {
            self.parse_type()?
        } else {
            Type::Unknown
        };

        self.low_level = abi.is_some() || attrs.iter().any(|a| a.name == "nogc");
        // Two body forms: `fn f() = expr` is sugar for a single-return body,
        // otherwise a `:` header introduces an indented block.
        let body = if self.eat(&Tok::Assign) {
            let e = self.parse_expr()?;
            vec![Stmt::Return(Some(e))]
        } else {
            self.expect(&Tok::Colon)?;
            self.function_body()?
        };
        self.low_level = false;
        Ok(FnDef {
            name,
            type_params,
            params,
            ret,
            body,
            exported,
            is_pub,
            is_method,
            is_unsafe,
            fallible,
            attrs,
            abi,
            is_async,
            line,
        })
    }

    pub(super) fn parse_struct(
        &mut self,
        is_pub: bool,
        repr_c: bool,
        packed: bool,
        align: Option<usize>,
        is_union: bool,
        attrs: Vec<Attr>,
    ) -> PResult<StructDef> {
        if is_union {
            self.expect(&Tok::Union)?;
        } else {
            self.expect(&Tok::Struct)?;
        }
        let (name, nidx) = self.ident_idx()?;
        self.rec(&name, DeclKind::Struct, nidx, None);
        if attrs.is_empty() {
            self.define(nidx, "struct", &name)?;
        }
        let type_params = self.parse_type_params()?;
        self.expect(&Tok::Colon)?;
        self.open_block()?;
        let mut fields = Vec::new();
        while !self.check(&Tok::Dedent) {
            let mut bit_width: Option<u8> = None;
            let pre_attrs = self.parse_attrs()?;
            for a in &pre_attrs {
                if a.name == "bits" {
                    let w: u8 = a
                        .arg
                        .as_deref()
                        .and_then(|s| s.parse().ok())
                        .filter(|&w: &u8| w <= 64)
                        .ok_or_else(|| {
                            format!(
                                "{}: `@bits(N)` requires an integer width 0..=64",
                                self.place(self.pos)
                            )
                        })?;
                    if !repr_c {
                        return Err(format!(
                            "{}: `@bits` fields require a repr(C) struct",
                            self.place(self.pos)
                        ));
                    }
                    bit_width = Some(w);
                } else {
                    return Err(format!(
                        "{}: unknown field attribute '@{}'",
                        self.place(self.pos),
                        a.name
                    ));
                }
            }
            // `volatile field: T` is a field qualifier, not a field name. It is
            // only meaningful (and only accepted) on repr(C) structs, where it
            // marks MMIO-style memory that must not be cached or coalesced.
            let is_volatile = matches!(&self.peek(), Tok::Ident(s) if s == "volatile")
                && matches!(self.toks.get(self.pos + 1).map(|t| &t.tok), Some(Tok::Ident(_)));
            if is_volatile {
                if !repr_c {
                    return Err(format!(
                        "{}: `volatile` fields require a repr(C) struct",
                        self.place(self.pos)
                    ));
                }
                self.advance();
            }
            let (fname, fidx) = self.ident_idx()?;
            self.rec(&fname, DeclKind::Field, fidx, Some(name.clone()));
            if self.check(&Tok::Newline) {
                return Err(format!(
                    "{}: field `{fname}` needs a type, for example `{fname}: int`",
                    self.place(self.pos)
                ));
            }
            self.expect(&Tok::Colon)?;
            let ty = self.parse_type()?;
            if self.check(&Tok::At) {
                let post_attrs = self.parse_attrs()?;
                for a in &post_attrs {
                    if a.name == "bits" {
                        let w: u8 = a
                            .arg
                            .as_deref()
                            .and_then(|s| s.parse().ok())
                            .filter(|&w: &u8| w <= 64)
                            .ok_or_else(|| {
                                format!(
                                    "{}: `@bits(N)` requires an integer width 0..=64",
                                    self.place(self.pos)
                                )
                            })?;
                        if !repr_c {
                            return Err(format!(
                                "{}: `@bits` fields require a repr(C) struct",
                                self.place(self.pos)
                            ));
                        }
                        bit_width = Some(w);
                    } else {
                        return Err(format!(
                            "{}: unknown field attribute '@{}'",
                            self.place(self.pos),
                            a.name
                        ));
                    }
                }
            }
            let default = if self.check(&Tok::Assign) {
                if is_union {
                    return Err(format!("{}: a field of a union cannot have a default", self.place(self.pos)));
                }
                self.advance();
                Some(self.parse_expr()?)
            } else {
                None
            };
            let earlier = fields.iter().rev().find(|f: &&Field| f.default.is_some());
            if let (None, Some(earlier)) = (&default, earlier) {
                return Err(format!(
                    "{}: field `{fname}` needs a default too, because `{}` before it has one; or move it up",
                    self.place(fidx),
                    earlier.name
                ));
            }
            if fields.iter().any(|f| f.name == fname) {
                return Err(self.declared_twice(fidx, "field", &fname));
            }
            fields.push(Field {
                name: fname,
                ty,
                is_volatile,
                bit_width,
                default,
            });
            self.skip_newlines();
        }
        self.expect(&Tok::Dedent)?;
        Ok(StructDef {
            name,
            type_params,
            trait_name: None,
            target_type_args: Vec::new(),
            fields,
            methods: Vec::new(),
            is_pub,
            repr_c,
            packed,
            align,
            is_union,
            attrs,
        })
    }

    // enum NAME[T, ...]: / one variant per line: `Unit` or `Variant(a, b)` / `Variant(a: T, ...)`.
    // Emits first-class `Item::Enum` (lowered after `imports` and `mono`).
    pub(super) fn parse_enum(&mut self, is_pub: bool) -> PResult<Option<Item>> {
        self.expect(&Tok::Enum)?;
        let (name, nidx) = self.ident_idx()?;
        self.rec(&name, DeclKind::Struct, nidx, None);
        self.define(nidx, "enum", &name)?;
        let type_params = self.parse_type_params()?;
        self.expect(&Tok::Colon)?;
        self.open_block()?;
        let mut variant_infos: Vec<EnumVariantInfo> = Vec::new();
        let mut variants: Vec<EnumVariant> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        while !self.check(&Tok::Dedent) && !self.check(&Tok::Eof) {
            let v = self.ident()?;
            if !seen.insert(v.clone()) {
                return Err(format!(
                    "{}: duplicate enum variant {name}.{v}; give one of them another name",
                    self.place(self.pos - 1)
                ));
            }
            let mut fields = Vec::new();
            if self.eat(&Tok::LParen) {
                if !self.check(&Tok::RParen) {
                    loop {
                        let fname = self.ident()?;
                        let fty = if self.eat(&Tok::Colon) {
                            self.parse_type()?
                        } else {
                            Type::Dynamic
                        };
                        fields.push(Field {
                            name: fname,
                            ty: fty,
                            is_volatile: false,
                            bit_width: None,
                            default: None,
                        });
                        if !self.comma_continues(&Tok::RParen) {
                            break;
                        }
                    }
                }
                self.expect(&Tok::RParen)?;
            }
            variant_infos.push(EnumVariantInfo {
                name: v.clone(),
                fields: fields.iter().map(|f| f.name.clone()).collect(),
            });
            variants.push(EnumVariant { name: v, fields });
            self.skip_newlines();
        }
        self.expect(&Tok::Dedent)?;
        if variants.is_empty() {
            return Err(format!("enum {name} has no variants"));
        }
        let info = EnumInfo {
            variants: variant_infos,
            functions: Vec::new(),
        };
        let is_new_input = self.session.as_ref().is_some_and(|s| s.has_enum(&name));
        if self.enums.insert(name.clone(), info).is_some() && !is_new_input {
            return Err(self.declared_twice(nidx, "enum", &name));
        }
        Ok(Some(Item::Enum(EnumDef {
            name,
            type_params,
            variants,
            is_pub,
        })))
    }

    pub(super) fn parse_trait(&mut self, is_pub: bool) -> PResult<TraitDef> {
        self.expect(&Tok::Trait)?;
        let (name, tidx) = self.ident_idx()?;
        self.rec(&name, DeclKind::Struct, tidx, None);
        let type_params = self.parse_type_params()?;
        self.expect(&Tok::Colon)?;
        self.open_block()?;
        let prev = self.cur_parent.take();
        if self.decls.is_some() {
            self.cur_parent = Some(name.clone());
        }
        let mut methods = Vec::new();
        while !self.check(&Tok::Dedent) && !self.check(&Tok::Eof) {
            self.skip_newlines();
            if self.check(&Tok::Dedent) || self.check(&Tok::Eof) {
                break;
            }
            let mattrs = self.parse_attrs()?;
            self.expect(&Tok::Fn)?;
            let (mname, midx) = self.ident_idx()?;
            self.rec(&mname, DeclKind::Method, midx, Some(name.clone()));
            let p2 = self.cur_parent.take();
            if self.decls.is_some() {
                self.cur_parent = Some(mname.clone());
            }
            let (params, is_method) = self.parse_params()?;
            self.cur_parent = p2;
            let ret = if self.eat(&Tok::Arrow) {
                self.parse_type()?
            } else {
                Type::Unknown
            };
            let default_body = if self.eat(&Tok::Assign) {
                let e = self.parse_expr()?;
                self.end_stmt()?;
                Some(vec![Stmt::Return(Some(e))])
            } else if self.eat(&Tok::Colon) {
                Some(self.function_body()?)
            } else {
                self.end_stmt()?;
                None
            };
            methods.push(TraitMethodSig {
                name: mname,
                params,
                ret,
                is_method,
                default_body,
                attrs: mattrs,
            });
            self.skip_newlines();
        }
        self.cur_parent = prev;
        self.expect(&Tok::Dedent)?;
        Ok(TraitDef {
            name,
            type_params,
            methods,
            is_pub,
        })
    }

    pub(super) fn parse_impl(&mut self) -> PResult<Item> {
        self.expect(&Tok::Impl)?;
        let type_params = self.parse_type_params()?;

        let (first, fidx) = self.ident_idx()?;
        let (trait_name, target, tidx) = if self.eat(&Tok::For) {
            let (tgt, ti) = self.ident_idx()?;
            (Some(first), tgt, ti)
        } else {
            (None, first, fidx)
        };
        let mut target_type_args = Vec::new();
        if self.eat(&Tok::LBracket) {
            if !self.check(&Tok::RBracket) {
                loop {
                    target_type_args.push(self.parse_type()?);
                    if !self.comma_continues(&Tok::RBracket) {
                        break;
                    }
                }
            }
            self.expect(&Tok::RBracket)?;
        }
        // Record the impl target as a Struct reference site (methods link to it).
        self.rec(&target, DeclKind::Struct, tidx, None);
        self.expect(&Tok::Colon)?;
        self.open_block()?;
        let prev = self.cur_parent.take();
        if self.decls.is_some() {
            self.cur_parent = Some(target.clone());
        }
        let mut methods = Vec::new();
        while !self.check(&Tok::Dedent) {
            self.skip_newlines();
            if self.check(&Tok::Dedent) {
                break;
            }
            let mattrs = self.parse_attrs()?;
            let mpub = self.eat_pub();
            let is_async = self.eat_async_kw();
            let is_unsafe = self.eat(&Tok::Unsafe);
            self.expect(&Tok::Fn)?;
            methods.push(self.parse_fn(false, mpub, true, is_unsafe, false, mattrs, None, is_async)?);
            self.skip_newlines();
        }
        self.cur_parent = prev;
        self.expect(&Tok::Dedent)?;

        Ok(Item::Struct(StructDef {
            name: target,
            type_params,
            trait_name,
            target_type_args,
            fields: Vec::new(),
            methods,
            is_pub: false,
            repr_c: false,
            packed: false,
            align: None,
            is_union: false,
            attrs: Vec::new(),
        }))
    }

    pub(super) fn parse_extern(&mut self) -> PResult<ExternBlock> {
        self.expect(&Tok::Extern)?;
        let abi = match self.advance() {
            Tok::Str(s) => s,
            other => {
                return Err(format!(
                    "{}: expected ABI string, found {}",
                    self.place(self.pos),
                    other
                ))
            }
        };
        let lib = if self.eat(&Tok::From) {
            match self.advance() {
                Tok::Str(s) => s,
                other => {
                    return Err(format!(
                        "{}: expected library string, found {}",
                        self.place(self.pos),
                        other
                    ))
                }
            }
        } else {
            String::new()
        };
        self.expect(&Tok::Colon)?;
        self.open_block()?;
        let mut fns = Vec::new();
        let mut statics = Vec::new();
        while !self.check(&Tok::Dedent) {
            self.skip_newlines();
            if self.check(&Tok::Dedent) {
                break;
            }
            if self.eat(&Tok::Static) {
                let mutable = self.eat(&Tok::Mut);
                let name_idx = self.pos;
                let name = self.ident()?;
                self.rec(&name, DeclKind::Static, name_idx, None);
                self.expect(&Tok::Colon)?;
                let ty = self.parse_type()?;
                statics.push(ExternStatic { name, mutable, ty });
                self.skip_newlines();
                continue;
            }
            self.expect(&Tok::Fn)?;
            let (name, nidx) = self.ident_idx()?;
            // Extern fns are callable named decls - record like a normal fn so
            // tooling navigation matches. Params record against this fn.
            self.rec(&name, DeclKind::Fn, nidx, None);
            self.define(nidx, "C function", &name)?;
            let prev = self.cur_parent.take();
            if self.decls.is_some() {
                self.cur_parent = Some(name.clone());
            }
            let (params, is_variadic) = self.parse_extern_params()?;
            self.cur_parent = prev;
            let ret = if self.eat(&Tok::Arrow) {
                self.parse_type()?
            } else {
                Type::Nil
            };
            fns.push(ExternFn {
                local: name.clone(),
                name,
                params,
                ret,
                is_variadic,
            });
            self.skip_newlines();
        }
        self.expect(&Tok::Dedent)?;
        Ok(ExternBlock {
            abi,
            lib,
            fns,
            statics,
        })
    }

    pub(super) fn parse_import(&mut self, is_pub: bool) -> PResult<Vec<ImportDef>> {
        let line = self.line();
        if self.eat(&Tok::From) {
            let level = self.leading_dots();
            let module = if level > 0 && !self.check_ident() {
                String::new() // `from .. import x` - dir itself, no module seg
            } else {
                self.dotted_module()?
            };
            self.expect(&Tok::Import)?;
            let mut names = Vec::new();
            let mut name_aliases = Vec::new();
            let mut wildcard = false;
            if self.eat(&Tok::Star) {
                wildcard = true;
            } else {
                let brackets = self.eat(&Tok::LParen);
                loop {
                    let (nm, idx) = self.ident_idx()?;
                    self.rec(&nm, DeclKind::Import, idx, Some(module.clone()));
                    if self.eat(&Tok::As) {
                        let alias = self.ident()?;
                        name_aliases.push((nm.clone(), alias));
                    }
                    names.push(nm);
                    let goes_on = if brackets { self.comma_continues(&Tok::RParen) } else { self.eat(&Tok::Comma) };
                    if !goes_on {
                        break;
                    }
                }
                if brackets {
                    self.expect(&Tok::RParen)?;
                }
            }
            Ok(vec![ImportDef {
                module,
                alias: None,
                names,
                name_aliases,
                wildcard,
                level,
                is_pub,
                line,
            }])
        } else {
            self.expect(&Tok::Import)?;
            let mut imports = Vec::new();
            loop {
                let level = self.leading_dots();
                let midx = self.pos;
                let module = self.dotted_module()?;
                // Anchor the span to the first segment's token (clean single-token
                // span); dotted tails aren't separately navigable.
                let seg = module.split('.').next().unwrap_or(&module).to_string();
                self.rec(&seg, DeclKind::Import, midx, None);
                let alias = if self.eat(&Tok::As) { Some(self.ident()?) } else { None };
                imports.push(ImportDef {
                    module,
                    alias,
                    names: Vec::new(),
                    name_aliases: Vec::new(),
                    wildcard: false,
                    level,
                    is_pub,
                    line,
                });
                if !self.eat(&Tok::Comma) {
                    return Ok(imports);
                }
            }
        }
    }

    // Count + consume leading dots of a relative import. The lexer packs dots as
    // DotDot (2) and Dot (1), so `...x` is DotDot+Dot = level 3.
    pub(super) fn leading_dots(&mut self) -> u8 {
        let mut n = 0u8;
        loop {
            if self.eat(&Tok::Ellipsis) {
                n += 3;
            } else if self.eat(&Tok::DotDot) {
                n += 2;
            } else if self.eat(&Tok::Dot) {
                n += 1;
            } else {
                break;
            }
        }
        n
    }

    pub(super) fn check_ident(&self) -> bool {
        self.pos < self.toks.len() && matches!(&self.toks[self.pos].tok, Tok::Ident(_))
    }

    pub(super) fn dotted_module(&mut self) -> PResult<String> {
        let mut path = self.ident()?;
        while self.eat(&Tok::Dot) {
            path.push('.');
            path.push_str(&self.ident()?);
        }
        Ok(path)
    }
}
