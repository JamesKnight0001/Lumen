//! Recursive-descent parser with a Pratt (precedence-climbing) expression core.
//! Statements use the layout tokens from the lexer: a `:` header followed by an
//! indented block, or a single inline statement. It also sprinkles SrcLine
//! markers into the AST so later errors can point at the right source line.
use crate::ast::*;
use crate::lexer::{Tok, Token};

pub struct Parser {
    toks: Vec<Token>,
    pos: usize,
    // Span side-table, populated only in spanned mode (tooling). None on the
    // normal compile path, so that path is byte-for-byte unchanged.
    decls: Option<Vec<DeclSpan>>,
    // Name of the decl currently being parsed (struct/impl target or fn), so
    // fields/params/methods can record their parent. Spanned mode only.
    cur_parent: Option<String>,
    // match-lowering: the SUBJ `let` bindings to emit before a lowered `match`,
    // and a counter for the fresh temp names. See plan/match-design.md.
    mprelude: Vec<Stmt>,
    mtemp: usize,
    // enum NAME { variants }: collected during parse, then a post-parse pass
    // rewrites `NAME.Variant` to the discriminant string "NAME.Variant".
    enums: EnumMap,
    // Current parse_bp recursion depth. Recursive-descent parsing without a
    // bound lets a pathological source file (e.g. 200k open parens) overflow
    // the native stack and abort the process with no diagnostic. The guard
    // turns that into an ordinary parse error (ROB-1).
    depth: usize,
}

// Deep enough for any hand-written or machine-generated expression
// (1000 levels of nesting), shallow enough to stay far from stack limits.
const PARSE_DEPTH_LIMIT: usize = 1000;

type PResult<T> = Result<T, String>;

impl Parser {
    pub fn new(toks: Vec<Token>) -> Self {
        Parser {
            toks,
            pos: 0,
            decls: None,
            cur_parent: None,
            mprelude: Vec::new(),
            mtemp: 0,
            enums: std::collections::HashMap::new(),
            depth: 0,
        }
    }

    // Enable span collection (tooling). Returns collected decls after parsing.
    pub fn new_spanned(toks: Vec<Token>) -> Self {
        Parser {
            toks,
            pos: 0,
            decls: Some(Vec::new()),
            cur_parent: None,
            mprelude: Vec::new(),
            mtemp: 0,
            enums: std::collections::HashMap::new(),
            depth: 0,
        }
    }

    pub fn take_decls(&mut self) -> Vec<DeclSpan> {
        self.decls.take().unwrap_or_default()
    }

    // Record a decl span if collecting. `tok_idx` is the name token's index.
    // The lexer stamps `col` AFTER scanning a token, so token.col is the
    // exclusive END column; the start is end - byte length. Idents are ASCII,
    // so byte length == char count here.
    fn rec(&mut self, name: &str, kind: DeclKind, tok_idx: usize, parent: Option<String>) {
        if self.decls.is_none() {
            return;
        }
        let t = &self.toks[tok_idx];
        let end = t.col;
        let start = end.saturating_sub(name.len());
        if let Some(v) = self.decls.as_mut() {
            v.push(DeclSpan {
                name: name.to_string(),
                kind,
                line: t.line,
                col: start,
                end_col: end,
                parent,
            });
        }
    }

    fn peek(&self) -> &Tok {
        &self.toks[self.pos].tok
    }
    fn line(&self) -> usize {
        self.toks[self.pos].line
    }
    /// Line of the token `advance` just returned, for errors about it.
    fn prev_line(&self) -> usize {
        self.toks[self.pos.saturating_sub(1)].line
    }
    fn advance(&mut self) -> Tok {
        let t = self.toks[self.pos].tok.clone();
        if self.pos < self.toks.len() - 1 {
            self.pos += 1;
        }
        t
    }
    fn check(&self, t: &Tok) -> bool {
        self.peek() == t
    }
    fn eat(&mut self, t: &Tok) -> bool {
        if self.check(t) {
            self.advance();
            true
        } else {
            false
        }
    }
    fn expect(&mut self, t: &Tok) -> PResult<()> {
        if self.eat(t) {
            Ok(())
        } else {
            Err(format!(
                "line {}: expected {:?}, found {:?}",
                self.line(),
                t,
                self.peek()
            ))
        }
    }
    fn skip_newlines(&mut self) {
        while matches!(self.peek(), Tok::Newline | Tok::Semi) {
            self.advance();
        }
    }

    // A statement must end at a line boundary: Newline, Semi (`;`),
    // Dedent, or Eof. Anything else means trailing junk on the line (e.g.
    // `return x  999`), which we reject instead of silently starting a new stmt.
    fn end_stmt(&mut self) -> PResult<()> {
        if matches!(
            self.peek(),
            Tok::Newline | Tok::Semi | Tok::Dedent | Tok::Eof
        ) {
            Ok(())
        } else {
            Err(format!(
                "line {}: unexpected {:?} after statement (expected end of line)",
                self.line(),
                self.peek()
            ))
        }
    }

    pub fn parse_program(&mut self) -> PResult<Program> {
        let mut items = Vec::new();
        self.skip_newlines();
        while !matches!(self.peek(), Tok::Eof) {
            // `enum` (or `pub enum`) declares discriminants only; it emits no AST item. Collect
            // it, then a post-parse pass rewrites NAME.Variant to a string.
            let is_pub_enum = matches!(&self.peek(), Tok::Ident(s) if s == "pub")
                && matches!(self.toks.get(self.pos + 1).map(|t| &t.tok), Some(Tok::Enum));
            if is_pub_enum {
                self.advance();
                if let Some(item) = self.parse_enum(true)? {
                    items.push(item);
                }
                self.skip_newlines();
                continue;
            }
            if matches!(self.peek(), Tok::Enum) {
                if let Some(item) = self.parse_enum(false)? {
                    items.push(item);
                }
                self.skip_newlines();
                continue;
            }
            let line = self.line() as u32;
            let item = self.parse_item()?;
            match &item {
                Item::Fn(f) => validate_control_block(&f.body, true, false)?,
                Item::Struct(s) => {
                    for m in &s.methods {
                        validate_control_block(&m.body, true, false)?;
                    }
                }
                Item::Trait(t) => {
                    for m in &t.methods {
                        if let Some(body) = &m.default_body {
                            validate_control_block(body, true, false)?;
                        }
                    }
                }
                Item::Stmt(s) => validate_control_stmt(s, false, false)?,
                Item::Enum(_)
                | Item::TypeAlias { .. }
                | Item::Const { .. }
                | Item::Static { .. }
                | Item::ExternBlock(_)
                | Item::Import(_) => {}
            }

            if let Item::Stmt(_) = &item {
                items.push(Item::Stmt(Stmt::SrcLine(line)));
            }
            // A top-level `match` may have left a SUBJ `let` in the prelude;
            // emit it as an item before the lowered statement.
            for p in self.mprelude.drain(..) {
                items.push(Item::Stmt(p));
            }
            items.push(item);
            self.skip_newlines();
        }
        // Rewrite every NAME.Variant access into its discriminant string.
        if !self.enums.is_empty() {
            let mut err: Option<String> = None;
            for item in items.iter_mut() {
                rewrite_enum_item(item, &self.enums, &mut err);
            }
            if let Some(e) = err {
                return Err(e);
            }
        }
        Ok(items)
    }

    fn parse_attrs(&mut self) -> PResult<Vec<Attr>> {
        let mut attrs = Vec::new();
        while self.eat(&Tok::At) {
            let name = self.ident()?;
            let arg = if self.eat(&Tok::LParen) {
                let a = match self.advance() {
                    Tok::Str(s) => s,
                    Tok::Ident(s) => s,
                    Tok::Int(n) => n.to_string(),
                    other => {
                        return Err(format!(
                            "line {}: expected attribute argument, found {:?}",
                            self.line(),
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

    fn is_type_alias_at(&self, offset: usize) -> bool {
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

    fn is_async_fn_at(&self, idx: usize) -> bool {
        matches!(
            self.toks.get(idx).map(|t| &t.tok),
            Some(Tok::Ident(s)) if s == "async"
        ) && matches!(
            self.toks.get(idx + 1).map(|t| &t.tok),
            Some(Tok::Fn | Tok::Export | Tok::Unsafe | Tok::Extern)
        )
    }

    fn eat_async_kw(&mut self) -> bool {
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

    fn eat_pub(&mut self) -> bool {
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

    fn parse_item(&mut self) -> PResult<Item> {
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
                "line {}: attribute '@{}' cannot be applied to {:?}",
                self.line(),
                attrs[0].name,
                self.peek()
            ));
        }
        if attrs.is_empty() && !is_async && self.is_type_alias_at(self.pos) {
            return self.parse_type_alias(is_pub);
        }
        match self.peek() {
            Tok::Const => {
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
                        "line {}: static declaration requires '= initializer' (or '@extern')",
                        self.line()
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
                                        "line {}: expected ABI string after extern, found {:?}",
                                        self.line(),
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
                        "line {}: unsupported repr '{tag}' (only repr(C), repr(C, packed), and repr(C, align(N)) are defined)",
                        self.line()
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
                                    "line {}: align(N) requires a positive power-of-two integer, found {:?}",
                                    self.line(),
                                    other
                                ))
                            }
                        }
                        self.expect(&Tok::RParen)?;
                    } else {
                        return Err(format!(
                            "line {}: unsupported repr(C, {modifier}) (expected `packed` or `align(N)`)",
                            self.line()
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
            Tok::Import | Tok::From => Ok(Item::Import(self.parse_import(is_pub)?)),
            Tok::Trait => Ok(Item::Trait(self.parse_trait(is_pub)?)),
            Tok::Impl => self.parse_impl(),
            _ => Ok(Item::Stmt(self.parse_stmt()?)),
        }
    }

    fn parse_type_alias(&mut self, is_pub: bool) -> PResult<Item> {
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

    fn parse_type(&mut self) -> PResult<Type> {
        let mut ty = self.parse_type_primary()?;
        while self.eat(&Tok::Question) {
            ty = Type::Optional(Box::new(ty));
        }
        Ok(ty)
    }

    fn parse_type_primary(&mut self) -> PResult<Type> {
        match self.advance() {
            Tok::Ident(mut s) => {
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
                                "line {}: array length must be >= 0",
                                self.line()
                            ));
                        }
                        crate::ast::ArrayLen::Lit(n as usize)
                    }
                    Tok::Ident(c) => crate::ast::ArrayLen::Const(c),
                    other => {
                        return Err(format!(
                            "line {}: expected integer or const identifier for array length, found {:?}",
                            self.line(),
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
            Tok::Dynamic => Ok(Type::Dynamic),
            Tok::Nil => Ok(Type::Nil),
            Tok::SelfKw => Ok(Type::Named("Self".into())),
            other => Err(format!(
                "line {}: expected type, found {:?}",
                self.prev_line(),
                other
            )),
        }
    }

    fn parse_extern_params(&mut self) -> PResult<(Vec<Param>, bool)> {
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
                });
                if !self.comma_continues(&Tok::RParen) {
                    break;
                }
            }
        }
        self.expect(&Tok::RParen)?;
        Ok((params, is_variadic))
    }

    fn parse_params(&mut self) -> PResult<(Vec<Param>, bool)> {
        self.expect(&Tok::LParen)?;
        let mut params = Vec::new();
        let mut is_method = false;
        if !self.check(&Tok::RParen) {
            loop {
                if self.check(&Tok::SelfKw) {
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
                    });
                } else {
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
                    // Optional default value: `name = expr`. Makes the arg
                    // omittable at call sites (defaults pad trailing args).
                    let default = if self.eat(&Tok::Assign) {
                        Some(self.parse_expr()?)
                    } else {
                        None
                    };
                    params.push(Param {
                        name,
                        ty,
                        default,
                        is_restrict,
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

    fn parse_type_params(&mut self) -> PResult<Vec<TypeParam>> {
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
                tparams.push(TypeParam { name, bounds });
                if !self.comma_continues(&Tok::RBracket) {
                    break;
                }
            }
        }
        self.expect(&Tok::RBracket)?;
        if tparams.is_empty() {
            return Err(format!("line {}: empty type parameter list `[]`", self.line()));
        }
        Ok(tparams)
    }

    #[allow(clippy::too_many_arguments)]
    fn parse_fn(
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

        // Two body forms: `fn f() = expr` is sugar for a single-return body,
        // otherwise a `:` header introduces an indented block.
        let body = if self.eat(&Tok::Assign) {
            let e = self.parse_expr()?;
            vec![Stmt::Return(Some(e))]
        } else {
            self.expect(&Tok::Colon)?;
            self.parse_body()?
        };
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
        })
    }

    fn parse_struct(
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
        let type_params = self.parse_type_params()?;
        self.expect(&Tok::Colon)?;
        self.expect(&Tok::Newline)?;
        self.expect(&Tok::Indent)?;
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
                                "line {}: `@bits(N)` requires an integer width 0..=64",
                                self.line()
                            )
                        })?;
                    if !repr_c {
                        return Err(format!(
                            "line {}: `@bits` fields require a repr(C) struct",
                            self.line()
                        ));
                    }
                    bit_width = Some(w);
                } else {
                    return Err(format!(
                        "line {}: unknown field attribute '@{}'",
                        self.line(),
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
                        "line {}: `volatile` fields require a repr(C) struct",
                        self.line()
                    ));
                }
                self.advance();
            }
            let (fname, fidx) = self.ident_idx()?;
            self.rec(&fname, DeclKind::Field, fidx, Some(name.clone()));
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
                                    "line {}: `@bits(N)` requires an integer width 0..=64",
                                    self.line()
                                )
                            })?;
                        if !repr_c {
                            return Err(format!(
                                "line {}: `@bits` fields require a repr(C) struct",
                                self.line()
                            ));
                        }
                        bit_width = Some(w);
                    } else {
                        return Err(format!(
                            "line {}: unknown field attribute '@{}'",
                            self.line(),
                            a.name
                        ));
                    }
                }
            }
            fields.push(Field {
                name: fname,
                ty,
                is_volatile,
                bit_width,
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
    fn parse_enum(&mut self, is_pub: bool) -> PResult<Option<Item>> {
        self.expect(&Tok::Enum)?;
        let (name, nidx) = self.ident_idx()?;
        self.rec(&name, DeclKind::Struct, nidx, None);
        let type_params = self.parse_type_params()?;
        self.expect(&Tok::Colon)?;
        self.expect(&Tok::Newline)?;
        self.expect(&Tok::Indent)?;
        let mut variant_infos: Vec<EnumVariantInfo> = Vec::new();
        let mut variants: Vec<EnumVariant> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        while !self.check(&Tok::Dedent) && !self.check(&Tok::Eof) {
            let v = self.ident()?;
            if !seen.insert(v.clone()) {
                return Err(format!("duplicate enum variant {name}.{v}"));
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
                        });
                        if !self.comma_continues(&Tok::RParen) {
                            break;
                        }
                    }
                }
                self.expect(&Tok::RParen)?;
            }
            let arity = fields.len();
            variant_infos.push(EnumVariantInfo {
                name: v.clone(),
                arity,
            });
            variants.push(EnumVariant { name: v, fields });
            self.skip_newlines();
        }
        self.expect(&Tok::Dedent)?;
        if variants.is_empty() {
            return Err(format!("enum {name} has no variants"));
        }
        let has_payload = variants.iter().any(|v| !v.fields.is_empty());
        let info = EnumInfo {
            variants: variant_infos,
            has_payload,
        };
        if self.enums.insert(name.clone(), info).is_some() {
            return Err(format!("enum {name} declared twice"));
        }
        Ok(Some(Item::Enum(EnumDef {
            name,
            type_params,
            variants,
            is_pub,
        })))
    }

    fn parse_trait(&mut self, is_pub: bool) -> PResult<TraitDef> {
        self.expect(&Tok::Trait)?;
        let (name, tidx) = self.ident_idx()?;
        self.rec(&name, DeclKind::Struct, tidx, None);
        let type_params = self.parse_type_params()?;
        self.expect(&Tok::Colon)?;
        self.expect(&Tok::Newline)?;
        self.expect(&Tok::Indent)?;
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
                Some(self.parse_body()?)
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

    fn parse_impl(&mut self) -> PResult<Item> {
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
        self.expect(&Tok::Newline)?;
        self.expect(&Tok::Indent)?;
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

    fn parse_extern(&mut self) -> PResult<ExternBlock> {
        self.expect(&Tok::Extern)?;
        let abi = match self.advance() {
            Tok::Str(s) => s,
            other => {
                return Err(format!(
                    "line {}: expected ABI string, found {:?}",
                    self.line(),
                    other
                ))
            }
        };
        let lib = if self.eat(&Tok::From) {
            match self.advance() {
                Tok::Str(s) => s,
                other => {
                    return Err(format!(
                        "line {}: expected library string, found {:?}",
                        self.line(),
                        other
                    ))
                }
            }
        } else {
            String::new()
        };
        self.expect(&Tok::Colon)?;
        self.expect(&Tok::Newline)?;
        self.expect(&Tok::Indent)?;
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

    fn parse_import(&mut self, is_pub: bool) -> PResult<ImportDef> {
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
                loop {
                    let (nm, idx) = self.ident_idx()?;
                    self.rec(&nm, DeclKind::Import, idx, Some(module.clone()));
                    if self.eat(&Tok::As) {
                        let alias = self.ident()?;
                        name_aliases.push((nm.clone(), alias));
                    }
                    names.push(nm);
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
            }
            Ok(ImportDef {
                module,
                alias: None,
                names,
                name_aliases,
                wildcard,
                level,
                is_pub,
                line,
            })
        } else {
            self.expect(&Tok::Import)?;
            let level = self.leading_dots();
            let midx = self.pos;
            let module = self.dotted_module()?;
            // Anchor the span to the first segment's token (clean single-token
            // span); dotted tails aren't separately navigable.
            let seg = module.split('.').next().unwrap_or(&module).to_string();
            self.rec(&seg, DeclKind::Import, midx, None);
            let alias = if self.eat(&Tok::As) {
                Some(self.ident()?)
            } else {
                None
            };
            Ok(ImportDef {
                module,
                alias,
                names: Vec::new(),
                name_aliases: Vec::new(),
                wildcard: false,
                level,
                is_pub,
                line,
            })
        }
    }

    // Count + consume leading dots of a relative import. The lexer packs dots as
    // DotDot (2) and Dot (1), so `...x` is DotDot+Dot = level 3.
    fn leading_dots(&mut self) -> u8 {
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

    fn check_ident(&self) -> bool {
        self.pos < self.toks.len() && matches!(&self.toks[self.pos].tok, Tok::Ident(_))
    }

    fn dotted_module(&mut self) -> PResult<String> {
        let mut path = self.ident()?;
        while self.eat(&Tok::Dot) {
            path.push('.');
            path.push_str(&self.ident()?);
        }
        Ok(path)
    }

    fn comma_continues(&mut self, close: &Tok) -> bool {
        if !self.eat(&Tok::Comma) {
            return false;
        }
        !self.check(close)
    }

    fn parse_block(&mut self) -> PResult<Vec<Stmt>> {
        self.expect(&Tok::Newline)?;
        self.expect(&Tok::Indent)?;
        let mut stmts = Vec::new();
        while !self.check(&Tok::Dedent) && !self.check(&Tok::Eof) {
            self.skip_newlines();
            if self.check(&Tok::Dedent) || self.check(&Tok::Eof) {
                break;
            }
            stmts.push(Stmt::SrcLine(self.line() as u32));
            let s = self.parse_stmt()?;
            stmts.append(&mut self.mprelude);
            stmts.push(s);
            self.skip_newlines();
        }
        self.expect(&Tok::Dedent)?;
        Ok(stmts)
    }

    // A `:` body is either a newline+indented block or a single inline statement
    // on the same line. The inline case still records a SrcLine for diagnostics.
    fn parse_body(&mut self) -> PResult<Vec<Stmt>> {
        if self.check(&Tok::Newline) {
            return self.parse_block();
        }
        let line = self.line() as u32;
        let stmt = self.parse_stmt()?;
        self.skip_newlines();
        let mut out = vec![Stmt::SrcLine(line)];
        out.append(&mut self.mprelude);
        out.push(stmt);
        Ok(out)
    }

    fn parse_stmt(&mut self) -> PResult<Stmt> {
        // Compound statements own their block (and its Dedent), so they're
        // self-terminating and return early. Leaf statements build `stmt` and
        // fall through to a shared end-of-line check that rejects trailing junk.
        let stmt = match self.peek() {
            Tok::If => return self.parse_if(),
            Tok::Match => return self.parse_match(),
            Tok::While => {
                self.advance();
                if self.eat(&Tok::Let) {
                    let (target, _, vn, bnames) = self.parse_enum_pat_head()?;
                    self.expect(&Tok::Assign)?;
                    let rhs = self.parse_expr()?;
                    self.expect(&Tok::Colon)?;
                    let mut then = self.parse_block()?;
                    let tname = format!("#wl{}", self.mtemp);
                    self.mtemp += 1;
                    let subref = Expr::Ident(tname.clone());
                    for (idx, bn) in bnames.into_iter().enumerate().rev() {
                        if bn != "_" {
                            then.insert(
                                0,
                                Stmt::Let {
                                    name: bn,
                                    mutable: false,
                                    ty: Type::Unknown,
                                    value: Expr::Field {
                                        obj: Box::new(subref.clone()),
                                        name: format!("_{idx}"),
                                    },
                                },
                            );
                        }
                    }
                    let cond = Expr::Call {
                        callee: Box::new(Expr::Ident("#enum_is".into())),
                        args: vec![subref, target, Expr::Str(std::rc::Rc::new(vn))],
                    };
                    let loop_body = vec![
                        Stmt::Let {
                            name: tname,
                            mutable: false,
                            ty: Type::Unknown,
                            value: rhs,
                        },
                        Stmt::If {
                            cond,
                            then,
                            elifs: Vec::new(),
                            els: Some(vec![Stmt::Break]),
                        },
                    ];
                    return Ok(Stmt::While {
                        cond: Expr::Bool(true),
                        body: loop_body,
                    });
                }
                let cond = self.parse_expr()?;
                self.expect(&Tok::Colon)?;
                let body = self.parse_block()?;
                return Ok(Stmt::While { cond, body });
            }
            Tok::Ident(s)
                if s == "parallel"
                    && self
                        .toks
                        .get(self.pos + 1)
                        .is_some_and(|t| t.tok == Tok::For) =>
            {
                self.advance(); // parallel
                self.advance(); // for
                let var = self.ident()?;
                self.expect(&Tok::In)?;
                let iter = self.parse_expr()?;
                self.expect(&Tok::Colon)?;
                let body = self.parse_block()?;
                let Expr::Range { lo, hi } = iter else {
                    return Err(format!(
                        "line {}: parallel for requires a `lo..hi` range",
                        self.line()
                    ));
                };
                let lo_nm = format!("#plo{}", self.mtemp);
                let hi_nm = format!("#phi{}", self.mtemp);
                self.mtemp += 1;
                return Ok(Stmt::ExprStmt(Expr::Method {
                    obj: Box::new(Expr::Ident("parallel".into())),
                    name: "for_range".into(),
                    args: vec![
                        *lo,
                        *hi,
                        Expr::Lambda {
                            params: vec![lo_nm.clone(), hi_nm.clone()],
                            body: vec![Stmt::For {
                                var,
                                iter: Expr::Range {
                                    lo: Box::new(Expr::Ident(lo_nm)),
                                    hi: Box::new(Expr::Ident(hi_nm)),
                                },
                                body,
                            }],
                        },
                        Expr::Int(0),
                    ],
                }));
            }
            Tok::For => {
                self.advance();
                let var = self.ident()?;
                // `for a, b in xs:` destructures each element into a, b, ...
                if self.check(&Tok::Comma) {
                    let mut names = vec![var];
                    while self.eat(&Tok::Comma) {
                        names.push(self.ident()?);
                    }
                    self.expect(&Tok::In)?;
                    let iter = self.parse_expr()?;
                    self.expect(&Tok::Colon)?;
                    let mut body = self.parse_block()?;
                    // Bind the loop temp's elements at the top of the body.
                    let t = format!("#d{}", self.mtemp);
                    self.mtemp += 1;
                    let mut binds = Vec::with_capacity(names.len());
                    for (i, n) in names.into_iter().enumerate() {
                        binds.push(Stmt::Let {
                            name: n,
                            mutable: false,
                            ty: Type::Unknown,
                            value: Expr::Index {
                                obj: Box::new(Expr::Ident(t.clone())),
                                index: Box::new(Expr::Int(i as i64)),
                            },
                        });
                    }
                    binds.append(&mut body);
                    return Ok(Stmt::For {
                        var: t,
                        iter,
                        body: binds,
                    });
                }
                self.expect(&Tok::In)?;
                let iter = self.parse_expr()?;
                self.expect(&Tok::Colon)?;
                let body = self.parse_block()?;
                return Ok(Stmt::For { var, iter, body });
            }
            Tok::Unsafe => {
                self.advance();
                self.expect(&Tok::Colon)?;
                let body = self.parse_block()?;
                return Ok(Stmt::Unsafe(body));
            }
            Tok::Defer | Tok::ErrDefer => {
                let is_err = matches!(self.advance(), Tok::ErrDefer);
                let body = if self.eat(&Tok::Colon) {
                    self.parse_block()?
                } else {
                    let line = self.line() as u32;
                    let s = self.parse_stmt()?;
                    let mut v = vec![Stmt::SrcLine(line)];
                    v.append(&mut self.mprelude);
                    v.push(s);
                    v
                };
                return Ok(if is_err {
                    Stmt::ErrDefer(body)
                } else {
                    Stmt::Defer(body)
                });
            }
            Tok::Try => {
                self.advance();
                self.expect(&Tok::Colon)?;
                let body = self.parse_block()?;
                self.skip_newlines();
                let has_catch = self.check(&Tok::Catch);
                let (catch_var, catch_body) = if has_catch {
                    self.advance();
                    let cv = self.ident()?;
                    self.expect(&Tok::Colon)?;
                    let cb = self.parse_block()?;
                    self.skip_newlines();
                    (cv, cb)
                } else {
                    let ev = format!("#fin_r_{}", self.mtemp);
                    self.mtemp += 1;
                    (ev.clone(), vec![Stmt::Raise(Expr::Ident(ev))])
                };
                if matches!(self.peek(), Tok::Ident(s) if s == "finally")
                    && matches!(self.toks.get(self.pos + 1).map(|t| &t.tok), Some(Tok::Colon))
                {
                    self.advance();
                    self.expect(&Tok::Colon)?;
                    let fin_body = self.parse_block()?;
                    let mut try_stmt = Stmt::Try {
                        body,
                        catch_var,
                        catch_body,
                    };
                    inject_finally_stmt(&mut try_stmt, &fin_body, &mut self.mtemp);
                    let err_var = format!("#fin_e_{}", self.mtemp);
                    self.mtemp += 1;
                    let mut fin_rethrow = fin_body.clone();
                    fin_rethrow.push(Stmt::Raise(Expr::Ident(err_var.clone())));
                    let mut wrapped = vec![Stmt::Try {
                        body: vec![try_stmt],
                        catch_var: err_var,
                        catch_body: fin_rethrow,
                    }];
                    wrapped.extend(fin_body);
                    return Ok(Stmt::If {
                        cond: Expr::Bool(true),
                        then: wrapped,
                        elifs: Vec::new(),
                        els: None,
                    });
                }
                if !has_catch {
                    return Err(format!("line {}: expected `catch` or `finally` after `try`", self.line()));
                }
                return Ok(Stmt::Try {
                    body,
                    catch_var,
                    catch_body,
                });
            }
            Tok::Let | Tok::Mut => {
                let mutable = matches!(self.advance(), Tok::Mut);
                let name = self.ident()?;
                // Destructuring: `let a, b, ... = expr` binds each element of a
                // list/tuple-shaped RHS. Lowered here to a temp + indexed lets
                // (parser-only, so backends stay byte-identical).
                if self.check(&Tok::Comma) {
                    let mut names = vec![name];
                    while self.eat(&Tok::Comma) {
                        names.push(self.ident()?);
                    }
                    self.expect(&Tok::Assign)?;
                    let value = self.parse_expr()?;
                    let stmt = self.lower_destructure(names, value, mutable)?;
                    self.end_stmt()?;
                    return Ok(stmt);
                }
                let ty = if self.eat(&Tok::Colon) {
                    self.parse_type()?
                } else {
                    Type::Unknown
                };
                self.expect(&Tok::Assign)?;
                let value = self.parse_expr()?;

                Stmt::Let {
                    name,
                    mutable,
                    ty,
                    value,
                }
            }
            Tok::Return => {
                self.advance();
                if matches!(
                    self.peek(),
                    Tok::Newline | Tok::Semi | Tok::Dedent | Tok::Eof
                ) {
                    Stmt::Return(None)
                } else {
                    Stmt::Return(Some(self.parse_expr()?))
                }
            }
            Tok::Break => {
                self.advance();
                Stmt::Break
            }
            Tok::Continue => {
                self.advance();
                Stmt::Continue
            }
            Tok::Raise => {
                self.advance();
                let e = self.parse_expr()?;
                Stmt::Raise(e)
            }
            Tok::Ident(kw)
                if kw == "yield"
                    && !matches!(
                        self.toks.get(self.pos + 1).map(|t| &t.tok),
                        Some(
                            Tok::Assign
                                | Tok::PlusEq
                                | Tok::MinusEq
                                | Tok::StarEq
                                | Tok::SlashEq
                                | Tok::SlashSlashEq
                                | Tok::PercentEq
                                | Tok::StarStarEq
                                | Tok::AtEq
                                | Tok::AmpEq
                                | Tok::PipeEq
                                | Tok::CaretEq
                                | Tok::ShlEq
                                | Tok::ShrEq
                                | Tok::QuestionQuestionEq
                                | Tok::LParen
                                | Tok::Dot
                                | Tok::LBracket
                        )
                    ) =>
            {
                self.advance();
                if matches!(
                    self.peek(),
                    Tok::Newline | Tok::Semi | Tok::Dedent | Tok::Eof
                ) {
                    Stmt::Yield(None)
                } else {
                    Stmt::Yield(Some(self.parse_expr()?))
                }
            }
            _ => {
                let e = self.parse_expr()?;
                if self.eat(&Tok::Assign) {
                    let value = self.parse_expr()?;
                    match e {
                        Expr::Deref(inner) => Stmt::DerefAssign {
                            ptr: *inner,
                            value,
                        },
                        target => Stmt::Assign { target, value },
                    }
                } else if let Some(op) = self.compound_op() {
                    let rhs = self.parse_expr()?;
                    fn bind_tmp(p: &mut Parser, expr: Expr) -> Expr {
                        if matches!(
                            expr,
                            Expr::Ident(_)
                                | Expr::SelfExpr
                                | Expr::Int(_)
                                | Expr::Float(_)
                                | Expr::Str(_)
                                | Expr::Bool(_)
                                | Expr::Nil
                        ) {
                            return expr;
                        }
                        let tmp = format!("{}{}", crate::compound::PARSER_TEMP, p.mtemp);
                        p.mtemp += 1;
                        p.mprelude.push(Stmt::Let {
                            name: tmp.clone(),
                            mutable: false,
                            ty: Type::Unknown,
                            value: expr,
                        });
                        Expr::Ident(tmp)
                    }
                    // Bind non-trivial subexpressions once while preserving syntactic
                    // `Deref`/`Field`/`Index` chains so `cabi::resolve_access` keeps types.
                    fn bind_place(p: &mut Parser, expr: Expr) -> Expr {
                        match expr {
                            Expr::Deref(inner) => Expr::Deref(Box::new(bind_place(p, *inner))),
                            Expr::Field { obj, name } => Expr::Field {
                                obj: Box::new(bind_place(p, *obj)),
                                name,
                            },
                            Expr::Index { obj, index } => Expr::Index {
                                obj: Box::new(bind_place(p, *obj)),
                                index: Box::new(bind_tmp(p, *index)),
                            },
                            other => bind_tmp(p, other),
                        }
                    }
                    use crate::compound::{marker, runs_code};
                    if matches!(e, Expr::Index { .. } | Expr::Field { .. })
                        && (runs_code(&rhs) || runs_code(&e))
                    {
                        self.mprelude.push(marker());
                    }
                    match e {
                        Expr::Deref(inner) => {
                            let ptr = bind_place(self, *inner);
                            let read_expr = Expr::Deref(Box::new(ptr.clone()));
                            Stmt::DerefAssign {
                                ptr,
                                value: Expr::Binary {
                                    op,
                                    lhs: Box::new(read_expr),
                                    rhs: Box::new(rhs),
                                },
                            }
                        }
                        Expr::Index { obj, index } => {
                            let o = bind_place(self, *obj);
                            let idx = bind_tmp(self, *index);
                            let target = Expr::Index {
                                obj: Box::new(o),
                                index: Box::new(idx),
                            };
                            let value = Expr::Binary {
                                op,
                                lhs: Box::new(target.clone()),
                                rhs: Box::new(rhs),
                            };
                            Stmt::Assign { target, value }
                        }
                        Expr::Field { obj, name } => {
                            let o = bind_place(self, *obj);
                            let target = Expr::Field {
                                obj: Box::new(o),
                                name,
                            };
                            let value = Expr::Binary {
                                op,
                                lhs: Box::new(target.clone()),
                                rhs: Box::new(rhs),
                            };
                            Stmt::Assign { target, value }
                        }
                        target => {
                            let value = Expr::Binary {
                                op,
                                lhs: Box::new(target.clone()),
                                rhs: Box::new(rhs),
                            };
                            Stmt::Assign { target, value }
                        }
                    }
                } else {
                    Stmt::ExprStmt(e)
                }
            }
        };
        // Leaf statement must end the line; trailing tokens are an error.
        self.end_stmt()?;
        Ok(stmt)
    }

    fn compound_op(&mut self) -> Option<BinOp> {
        let op = match self.peek() {
            Tok::PlusEq => BinOp::Add,
            Tok::MinusEq => BinOp::Sub,
            Tok::StarEq => BinOp::Mul,
            Tok::SlashEq => BinOp::Div,
            Tok::SlashSlashEq => BinOp::FloorDiv,
            Tok::PercentEq => BinOp::Mod,
            Tok::AtEq => BinOp::MatMul,
            Tok::StarStarEq => BinOp::Pow,
            Tok::QuestionQuestionEq => BinOp::Coalesce,
            Tok::AmpEq => BinOp::BitAnd,
            Tok::PipeEq => BinOp::BitOr,
            Tok::CaretEq => BinOp::BitXor,
            Tok::ShlEq => BinOp::Shl,
            Tok::ShrEq => BinOp::Shr,
            _ => return None,
        };
        self.advance();
        Some(op)
    }

    fn parse_enum_pat_head(&mut self) -> PResult<(Expr, Option<String>, String, Vec<String>)> {
        let first = self.ident()?;
        let is_mod_qual = !self.enums.contains_key(&first)
            && matches!(
                (
                    self.toks.get(self.pos).map(|t| &t.tok),
                    self.toks.get(self.pos + 2).map(|t| &t.tok),
                ),
                (Some(Tok::Dot), Some(Tok::Dot | Tok::LBracket))
            );
        let (mut target, local_en) = if is_mod_qual {
            self.expect(&Tok::Dot)?;
            let en2 = self.ident()?;
            (
                Expr::Field {
                    obj: Box::new(Expr::Ident(first)),
                    name: en2,
                },
                None,
            )
        } else {
            let le = if self.enums.contains_key(&first) {
                Some(first.clone())
            } else {
                None
            };
            (Expr::Ident(first), le)
        };
        if self.eat(&Tok::LBracket) {
            let mut type_args = Vec::new();
            if !self.check(&Tok::RBracket) {
                loop {
                    type_args.push(self.parse_type()?);
                    if !self.comma_continues(&Tok::RBracket) {
                        break;
                    }
                }
            }
            self.expect(&Tok::RBracket)?;
            target = Expr::TypeApp {
                callee: Box::new(target),
                type_args,
            };
        }
        self.expect(&Tok::Dot)?;
        let vn = self.ident()?;
        let local_vinfo = if let Some(ref en) = local_en {
            let einfo = self.enums.get(en).unwrap();
            let vinfo = einfo
                .variants
                .iter()
                .find(|v| v.name == vn)
                .ok_or_else(|| format!("{en} has no variant {vn}"))?
                .clone();
            Some((en.clone(), vinfo))
        } else {
            None
        };
        let mut bnames = Vec::new();
        if self.eat(&Tok::LParen) {
            if !self.check(&Tok::RParen) {
                loop {
                    bnames.push(self.ident()?);
                    if !self.comma_continues(&Tok::RParen) {
                        break;
                    }
                }
            }
            self.expect(&Tok::RParen)?;
            if let Some((ref en, ref vinfo)) = local_vinfo {
                if bnames.len() != vinfo.arity {
                    return Err(format!(
                        "{en}.{vn} expects {} payload field(s), got {}",
                        vinfo.arity,
                        bnames.len()
                    ));
                }
            }
        } else if let Some((ref en, ref vinfo)) = local_vinfo {
            if vinfo.arity > 0 {
                return Err(format!(
                    "{en}.{vn} requires {} payload binding(s)",
                    vinfo.arity
                ));
            }
        }
        Ok((target, local_en, vn, bnames))
    }

    fn parse_if(&mut self) -> PResult<Stmt> {
        self.expect(&Tok::If)?;
        if self.eat(&Tok::Let) {
            let (target, _, vn, bnames) = self.parse_enum_pat_head()?;
            self.expect(&Tok::Assign)?;
            let rhs = self.parse_expr()?;
            self.expect(&Tok::Colon)?;
            let mut then = self.parse_block()?;
            let tname = format!("#il{}", self.mtemp);
            self.mtemp += 1;
            let subref = Expr::Ident(tname.clone());
            for (idx, bn) in bnames.into_iter().enumerate().rev() {
                if bn != "_" {
                    then.insert(
                        0,
                        Stmt::Let {
                            name: bn,
                            mutable: false,
                            ty: Type::Unknown,
                            value: Expr::Field {
                                obj: Box::new(subref.clone()),
                                name: format!("_{idx}"),
                            },
                        },
                    );
                }
            }
            let cond = Expr::Call {
                callee: Box::new(Expr::Ident("#enum_is".into())),
                args: vec![subref, target, Expr::Str(std::rc::Rc::new(vn))],
            };
            let mut els = None;
            self.skip_newlines();
            if self.eat(&Tok::Else) {
                self.expect(&Tok::Colon)?;
                els = Some(self.parse_block()?);
            }
            self.mprelude.push(Stmt::Let {
                name: tname,
                mutable: false,
                ty: Type::Unknown,
                value: rhs,
            });
            return Ok(Stmt::If {
                cond,
                then,
                elifs: Vec::new(),
                els,
            });
        }
        let cond = self.parse_expr()?;
        self.expect(&Tok::Colon)?;
        let then = self.parse_block()?;
        let mut elifs = Vec::new();
        let mut els = None;
        loop {
            self.skip_newlines();
            if self.eat(&Tok::Elif) {
                let c = self.parse_expr()?;
                self.expect(&Tok::Colon)?;
                let b = self.parse_block()?;
                elifs.push((c, b));
            } else if self.eat(&Tok::Else) {
                self.expect(&Tok::Colon)?;
                els = Some(self.parse_block()?);
                break;
            } else {
                break;
            }
        }
        Ok(Stmt::If {
            cond,
            then,
            elifs,
            els,
        })
    }

    // `let a, b, c = expr`: bind RHS to a temp once, then bind each name to an
    // indexed element. The temp + all-but-last bindings go through mprelude (so
    // the enclosing block emits them first); the last binding is returned.
    fn lower_destructure(
        &mut self,
        names: Vec<String>,
        value: Expr,
        mutable: bool,
    ) -> PResult<Stmt> {
        let t = format!("#d{}", self.mtemp);
        self.mtemp += 1;
        self.mprelude.push(Stmt::Let {
            name: t.clone(),
            mutable: false,
            ty: Type::Unknown,
            value,
        });
        let n = names.len();
        for (i, name) in names.into_iter().enumerate() {
            let bind = Stmt::Let {
                name,
                mutable,
                ty: Type::Unknown,
                value: Expr::Index {
                    obj: Box::new(Expr::Ident(t.clone())),
                    index: Box::new(Expr::Int(i as i64)),
                },
            };
            if i + 1 == n {
                return Ok(bind);
            }
            self.mprelude.push(bind);
        }
        unreachable!("destructure always has at least one name")
    }

    fn peek_is_enum_pat(&self) -> bool {
        let mut idx = self.pos;
        let Some(Tok::Ident(first)) = self.toks.get(idx).map(|t| &t.tok) else {
            return false;
        };
        if self.enums.contains_key(first) {
            idx += 1;
            if matches!(self.toks.get(idx).map(|t| &t.tok), Some(Tok::LBracket)) {
                let mut depth = 0usize;
                while idx < self.toks.len() {
                    match self.toks[idx].tok {
                        Tok::LBracket => depth += 1,
                        Tok::RBracket => {
                            depth -= 1;
                            if depth == 0 {
                                idx += 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                    idx += 1;
                }
                if depth != 0 {
                    return false;
                }
            }
            return matches!(
                (
                    self.toks.get(idx).map(|t| &t.tok),
                    self.toks.get(idx + 1).map(|t| &t.tok),
                ),
                (Some(Tok::Dot), Some(Tok::Ident(_)))
            );
        }
        // External/imported enum pattern: `[mod.]Enum[T...].Variant[(b0, ...)] (: | if | ,)`
        if matches!(
            (
                self.toks.get(idx + 1).map(|t| &t.tok),
                self.toks.get(idx + 2).map(|t| &t.tok),
            ),
            (Some(Tok::Dot), Some(Tok::Ident(_)))
        ) && matches!(
            self.toks.get(idx + 3).map(|t| &t.tok),
            Some(Tok::Dot | Tok::LBracket)
        ) {
            idx += 2;
        }
        let Some(Tok::Ident(en)) = self.toks.get(idx).map(|t| &t.tok) else {
            return false;
        };
        if !en.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
            return false;
        }
        idx += 1;
        if matches!(self.toks.get(idx).map(|t| &t.tok), Some(Tok::LBracket)) {
            let mut depth = 0usize;
            while idx < self.toks.len() {
                match self.toks[idx].tok {
                    Tok::LBracket => depth += 1,
                    Tok::RBracket => {
                        depth -= 1;
                        if depth == 0 {
                            idx += 1;
                            break;
                        }
                    }
                    _ => {}
                }
                idx += 1;
            }
            if depth != 0 {
                return false;
            }
        }
        let (Some(Tok::Dot), Some(Tok::Ident(vn))) = (
            self.toks.get(idx).map(|t| &t.tok),
            self.toks.get(idx + 1).map(|t| &t.tok),
        ) else {
            return false;
        };
        if !vn.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
            return false;
        }
        idx += 2;
        if matches!(self.toks.get(idx).map(|t| &t.tok), Some(Tok::LParen)) {
            idx += 1;
            if !matches!(self.toks.get(idx).map(|t| &t.tok), Some(Tok::RParen)) {
                loop {
                    if !matches!(self.toks.get(idx).map(|t| &t.tok), Some(Tok::Ident(_))) {
                        return false;
                    }
                    idx += 1;
                    if matches!(self.toks.get(idx).map(|t| &t.tok), Some(Tok::Comma)) {
                        idx += 1;
                        if matches!(self.toks.get(idx).map(|t| &t.tok), Some(Tok::RParen)) {
                            break;
                        }
                    } else {
                        break;
                    }
                }
            }
            if !matches!(self.toks.get(idx).map(|t| &t.tok), Some(Tok::RParen)) {
                return false;
            }
            idx += 1;
        }
        matches!(
            self.toks.get(idx).map(|t| &t.tok),
            Some(Tok::Colon | Tok::If | Tok::Comma)
        )
    }

    // match SUBJ: / case PAT [, PAT...] [if GUARD]: BODY / case _ : BODY
    // Lowered entirely to a Stmt::If chain here, so no backend sees `match`
    // (3-way byte-identical is automatic). See plan/match-design.md.
    fn parse_match(&mut self) -> PResult<Stmt> {
        self.expect(&Tok::Match)?;
        let subj = self.parse_expr()?;
        self.expect(&Tok::Colon)?;
        self.expect(&Tok::Newline)?;
        self.expect(&Tok::Indent)?;

        // Bind SUBJ to a fresh temp unless it is already trivial to re-read.
        // The binding is held locally and pushed to mprelude only at the very
        // end: case bodies call parse_body, which drains mprelude, so pushing
        // early would let the first case steal our SUBJ `let`.
        let trivial = matches!(
            subj,
            Expr::Ident(_)
                | Expr::Int(_)
                | Expr::Str(_)
                | Expr::Bool(_)
                | Expr::Nil
                | Expr::SelfExpr
        );
        let mut subj_let: Option<Stmt> = None;
        let subref: Expr = if trivial {
            subj.clone()
        } else {
            let t = format!("#m{}", self.mtemp);
            self.mtemp += 1;
            subj_let = Some(Stmt::Let {
                name: t.clone(),
                mutable: false,
                ty: Type::Unknown,
                value: subj,
            });
            Expr::Ident(t)
        };

        // Keep binding and guard metadata until lowering. A guarded binding needs
        // a small nested fallback chain so its binding executes before its guard.
        let mut arms: Vec<MatchArm> = Vec::new();
        let mut seen_default = false;
        let mut matched_enum: Option<String> = None;
        let mut mixed_match = false;
        let mut covered_variants: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        loop {
            self.skip_newlines();
            if self.check(&Tok::Dedent) || self.check(&Tok::Eof) {
                break;
            }
            self.expect(&Tok::Case)?;
            if seen_default {
                return Err("a case after `_`/binding is unreachable".into());
            }

            // Check whether this case starts with an enum variant pattern (`Enum.Variant...`
            // or `[mod.]Enum[T...].Variant[(...)]`).
            let is_enum_pat = self.peek_is_enum_pat();
            if is_enum_pat {
                let mut conds: Vec<Expr> = Vec::new();
                let mut destructure: Vec<(String, Expr)> = Vec::new();
                let mut arm_variants: Vec<(String, String)> = Vec::new();
                let mut multi = false;
                loop {
                    let first = self.ident()?;
                    let is_mod_qual = !self.enums.contains_key(&first)
                        && matches!(
                            (
                                self.toks.get(self.pos).map(|t| &t.tok),
                                self.toks.get(self.pos + 2).map(|t| &t.tok),
                            ),
                            (Some(Tok::Dot), Some(Tok::Dot | Tok::LBracket))
                        );
                    let (mut target, local_en) = if is_mod_qual {
                        self.expect(&Tok::Dot)?;
                        let en2 = self.ident()?;
                        (
                            Expr::Field {
                                obj: Box::new(Expr::Ident(first)),
                                name: en2,
                            },
                            None,
                        )
                    } else {
                        let le = if self.enums.contains_key(&first) {
                            Some(first.clone())
                        } else {
                            None
                        };
                        (Expr::Ident(first), le)
                    };
                    if self.eat(&Tok::LBracket) {
                        let mut type_args = Vec::new();
                        if !self.check(&Tok::RBracket) {
                            loop {
                                type_args.push(self.parse_type()?);
                                if !self.comma_continues(&Tok::RBracket) {
                                    break;
                                }
                            }
                        }
                        self.expect(&Tok::RBracket)?;
                        target = Expr::TypeApp {
                            callee: Box::new(target),
                            type_args,
                        };
                    }
                    self.expect(&Tok::Dot)?;
                    let vn = self.ident()?;
                    let local_vinfo = if let Some(ref en) = local_en {
                        let einfo = self.enums.get(en).unwrap();
                        let vinfo = einfo
                            .variants
                            .iter()
                            .find(|v| v.name == vn)
                            .ok_or_else(|| format!("{en} has no variant {vn}"))?
                            .clone();
                        Some((en.clone(), vinfo))
                    } else {
                        None
                    };
                    if self.eat(&Tok::LParen) {
                        if multi {
                            return Err(
                                "cannot destructure enum payload in comma-separated or-pattern"
                                    .into(),
                            );
                        }
                        let mut bnames = Vec::new();
                        if !self.check(&Tok::RParen) {
                            loop {
                                bnames.push(self.ident()?);
                                if !self.comma_continues(&Tok::RParen) {
                                    break;
                                }
                            }
                        }
                        self.expect(&Tok::RParen)?;
                        if let Some((ref en, ref vinfo)) = local_vinfo {
                            if bnames.len() != vinfo.arity {
                                return Err(format!(
                                    "{en}.{vn} expects {} payload field(s), got {}",
                                    vinfo.arity,
                                    bnames.len()
                                ));
                            }
                        }
                        for (idx, bn) in bnames.into_iter().enumerate() {
                            if bn != "_" {
                                destructure.push((
                                    bn,
                                    Expr::Field {
                                        obj: Box::new(subref.clone()),
                                        name: format!("_{idx}"),
                                    },
                                ));
                            }
                        }
                    } else if let Some((ref en, ref vinfo)) = local_vinfo {
                        if vinfo.arity > 0 {
                            return Err(format!(
                                "{en}.{vn} requires {} payload binding(s)",
                                vinfo.arity
                            ));
                        }
                    }
                    conds.push(Expr::Call {
                        callee: Box::new(Expr::Ident("#enum_is".into())),
                        args: vec![
                            subref.clone(),
                            target,
                            Expr::Str(std::rc::Rc::new(vn.clone())),
                        ],
                    });
                    if let Some(en) = local_en {
                        arm_variants.push((en, vn));
                    } else {
                        mixed_match = true;
                    }
                    if self.eat(&Tok::Comma) {
                        if !destructure.is_empty() {
                            return Err(
                                "cannot combine payload destructuring with comma-separated patterns"
                                    .into(),
                            );
                        }
                        multi = true;
                        continue;
                    }
                    break;
                }
                let guard = if self.eat(&Tok::If) {
                    Some(self.parse_bp(0)?)
                } else {
                    None
                };
                if guard.is_none() {
                    for (en, vn) in arm_variants {
                        match &matched_enum {
                            None => {
                                matched_enum = Some(en);
                                covered_variants.insert(vn);
                            }
                            Some(prev) if prev == &en => {
                                covered_variants.insert(vn);
                            }
                            Some(_) => mixed_match = true,
                        }
                    }
                }
                self.expect(&Tok::Colon)?;
                let mut body = self.parse_body()?;
                let mut combined = conds.remove(0);
                for extra in conds {
                    combined = Expr::Binary {
                        op: BinOp::Or,
                        lhs: Box::new(combined),
                        rhs: Box::new(extra),
                    };
                }
                if guard.is_none() && !destructure.is_empty() {
                    for (bn, val) in destructure.drain(..).rev() {
                        body.insert(
                            0,
                            Stmt::Let {
                                name: bn,
                                mutable: false,
                                ty: Type::Unknown,
                                value: val,
                            },
                        );
                    }
                }
                arms.push(MatchArm {
                    cond: Some(combined),
                    binding: None,
                    destructure,
                    guard,
                    body,
                });
                continue;
            }

            // First pattern: a binding/wildcard ident, or a value to compare.
            let mut bind: Option<String> = None;
            let mut alts: Vec<Expr> = Vec::new();
            if let Tok::Ident(name) = self.peek().clone() {
                // bare ident, NOT followed by a member/call/index, is a binding
                let is_binding = self.pos + 1 < self.toks.len()
                    && matches!(
                        &self.toks[self.pos + 1].tok,
                        Tok::Colon | Tok::If | Tok::Comma
                    );
                if is_binding {
                    bind = Some(name);
                    self.advance();
                } else {
                    alts.push(self.parse_bp(0)?);
                }
            } else {
                alts.push(self.parse_bp(0)?);
            }
            // or-pattern: more comma-separated values (only for value patterns)
            while bind.is_none() && self.eat(&Tok::Comma) {
                alts.push(self.parse_bp(0)?);
            }
            if bind.is_none() {
                mixed_match = true;
            }
            // optional guard
            let mut guard = if self.eat(&Tok::If) {
                Some(self.parse_bp(0)?)
            } else {
                None
            };
            self.expect(&Tok::Colon)?;
            let mut body = self.parse_body()?;

            // Build this arm's condition.
            let is_wild = bind.as_deref() == Some("_");
            if let Some(name) = &bind {
                // Binding/wildcard without a guard is an irrefutable default. A
                // guarded binding remains refutable and is lowered separately.
                let binding = if is_wild { None } else { Some(name.clone()) };
                if binding.is_none() {
                    if guard.is_none() {
                        seen_default = true;
                    }
                    arms.push(MatchArm {
                        cond: guard.take(),
                        binding,
                        destructure: Vec::new(),
                        guard: None,
                        body,
                    });
                } else {
                    if guard.is_none() {
                        if let Some(name) = &binding {
                            body.insert(
                                0,
                                Stmt::Let {
                                    name: name.clone(),
                                    mutable: false,
                                    ty: Type::Unknown,
                                    value: subref.clone(),
                                },
                            );
                        }
                        seen_default = true;
                    }
                    arms.push(MatchArm {
                        cond: None,
                        binding,
                        destructure: Vec::new(),
                        guard,
                        body,
                    });
                }
            } else {
                // Value pattern(s): SUBJ == a [or SUBJ == b ...]. A value guard
                // can remain part of the condition because it needs no binding.
                let mut cond = eq_chain(&subref, &alts);
                if let Some(g) = guard {
                    cond = Expr::Binary {
                        op: BinOp::And,
                        lhs: Box::new(cond),
                        rhs: Box::new(g),
                    };
                }
                arms.push(MatchArm {
                    cond: Some(cond),
                    binding: None,
                    destructure: Vec::new(),
                    guard: None,
                    body,
                });
            }
        }
        self.expect(&Tok::Dedent)?;

        if !seen_default && !mixed_match {
            if let Some(ename) = &matched_enum {
                if let Some(einfo) = self.enums.get(ename) {
                    let missing: Vec<&str> = einfo
                        .variants
                        .iter()
                        .filter(|v| !covered_variants.contains(&v.name))
                        .map(|v| v.name.as_str())
                        .collect();
                    if !missing.is_empty() {
                        return Err(format!(
                            "non-exhaustive match on enum {ename}: missing variant(s) {}",
                            missing.join(", ")
                        ));
                    }
                }
            }
        }

        let has_binding_guard = arms
            .iter()
            .any(|arm| arm.guard.is_some() && (arm.binding.is_some() || !arm.destructure.is_empty()));
        let stmt = if has_binding_guard {
            // Existing matches keep their compact if/elif/else shape. Only the
            // binding-guard form needs nested ifs to bind before evaluating guard.
            let chain = lower_match_chain(&arms, 0, &subref);
            Stmt::If {
                cond: Expr::Bool(true),
                then: chain,
                elifs: Vec::new(),
                els: None,
            }
        } else {
            // Fold arms into an If chain. Leading guarded/value arms -> cond/elifs,
            // a trailing default (cond=None) -> els.
            let mut els: Option<Vec<Stmt>> = None;
            if matches!(
                arms.last(),
                Some(MatchArm {
                    cond: None,
                    guard: None,
                    ..
                })
            ) {
                els = Some(arms.pop().unwrap().body);
            }
            if arms.is_empty() {
                // only a default (or nothing): run it unconditionally (or no-op)
                Stmt::If {
                    cond: Expr::Bool(true),
                    then: els.unwrap_or_default(),
                    elifs: Vec::new(),
                    els: None,
                }
            } else {
                let first = arms.remove(0);
                let elifs: Vec<(Expr, Vec<Stmt>)> = arms
                    .into_iter()
                    .map(|arm| (arm.cond.expect("non-default match arm"), arm.body))
                    .collect();
                Stmt::If {
                    cond: first.cond.expect("non-default match arm"),
                    then: first.body,
                    elifs,
                    els,
                }
            }
        };
        // Now that all case bodies are parsed (and have drained their own
        // preludes), publish the SUBJ binding so the enclosing block emits it
        // right before this lowered `if`.
        if let Some(sl) = subj_let {
            self.mprelude.push(sl);
        }
        Ok(stmt)
    }

    fn parse_expr(&mut self) -> PResult<Expr> {
        let value = self.parse_bp(0)?;

        if self.eat(&Tok::If) {
            let cond = self.parse_bp(0)?;
            self.expect(&Tok::Else)?;
            let els = self.parse_expr()?;
            return Ok(Expr::IfElse {
                cond: Box::new(cond),
                then: Box::new(value),
                els: Box::new(els),
            });
        }
        Ok(value)
    }

    fn prefix_bp(op: &Tok) -> Option<u8> {
        match op {
            Tok::Not => Some(8),
            Tok::Minus => Some(27),
            Tok::Tilde => Some(27),
            Tok::Star | Tok::StarStar | Tok::Amp => Some(29),
            _ => None,
        }
    }

    // Binding powers for infix operators as (left_bp, right_bp). Higher binds
    // tighter; left < right means left-associative. StarStar uses (28, 27) so it
    // is right-associative (2 ** 3 ** 2 groups as 2 ** (3 ** 2)).
    fn infix_bp(op: &Tok) -> Option<(u8, u8)> {
        Some(match op {
            Tok::PipeGt => (1, 2),
            Tok::QuestionQuestion => (3, 4),
            Tok::Or => (5, 6),
            Tok::And => (7, 8),
            Tok::EqEq | Tok::NotEq => (9, 10),
            Tok::Lt | Tok::LtEq | Tok::Gt | Tok::GtEq => (11, 12),

            Tok::In => (11, 12),
            Tok::Not => (11, 12),
            Tok::DotDot | Tok::DotDotEq => (13, 14),
            Tok::Pipe => (15, 16),
            Tok::Caret => (17, 18),
            Tok::Amp => (19, 20),
            Tok::Shl | Tok::Shr => (21, 22),
            Tok::Plus | Tok::Minus => (23, 24),
            Tok::Star | Tok::Slash | Tok::SlashSlash | Tok::Percent | Tok::At => (25, 26),

            Tok::StarStar => (28, 27),
            Tok::As => (28, 29),
            _ => return None,
        })
    }

    fn parse_bp(&mut self, min_bp: u8) -> PResult<Expr> {
        // Every recursive expression path (prefix, infix rhs, grouped primaries)
        // funnels through here, so one guard bounds the whole descent.
        if self.depth >= PARSE_DEPTH_LIMIT {
            return Err(format!("line {}: expression too deeply nested", self.line()));
        }
        self.depth += 1;
        let r = self.parse_bp_inner(min_bp);
        self.depth -= 1;
        r
    }

    fn parse_bp_inner(&mut self, min_bp: u8) -> PResult<Expr> {
        let is_await = matches!(self.peek(), Tok::Ident(s) if s == "await")
            && matches!(
                self.toks.get(self.pos + 1).map(|t| &t.tok),
                Some(
                    Tok::Ident(_)
                        | Tok::Int(_)
                        | Tok::Float(_)
                        | Tok::Str(_)
                        | Tok::FStr(_)
                        | Tok::ByteStr(_)
                        | Tok::Utf16Str(_)
                        | Tok::True
                        | Tok::False
                        | Tok::Nil
                        | Tok::SelfKw
                        | Tok::LParen
                        | Tok::LBracket
                        | Tok::LBrace
                        | Tok::Minus
                        | Tok::Not
                        | Tok::Tilde
                        | Tok::Amp
                        | Tok::Star
                        | Tok::StarStar
                )
            );
        let mut lhs = if is_await {
            self.advance();
            let rhs = self.parse_bp(27)?;
            Expr::Await(Box::new(rhs))
        } else if let Some(bp) = Self::prefix_bp(self.peek()) {
            let op = self.advance();
            let rhs = self.parse_bp(bp)?;
            match op {
                Tok::Minus => Expr::Unary {
                    op: UnOp::Neg,
                    expr: Box::new(rhs),
                },
                Tok::Not => Expr::Unary {
                    op: UnOp::Not,
                    expr: Box::new(rhs),
                },
                Tok::Tilde => Expr::Unary {
                    op: UnOp::BitNot,
                    expr: Box::new(rhs),
                },
                Tok::Star => Expr::Deref(Box::new(rhs)),
                Tok::StarStar => Expr::Deref(Box::new(Expr::Deref(Box::new(rhs)))),
                Tok::Amp => Expr::AddrOf(Box::new(rhs)),
                _ => unreachable!(),
            }
        } else {
            self.parse_postfix()?
        };

        loop {
            let op = self.peek().clone();
            let Some((lbp, rbp)) = Self::infix_bp(&op) else {
                break;
            };
            if lbp < min_bp {
                break;
            }
            self.advance();
            if matches!(op, Tok::As) {
                let ty = self.parse_type()?;
                lhs = Expr::Cast {
                    expr: Box::new(lhs),
                    ty,
                };
                continue;
            }
            if matches!(op, Tok::DotDot | Tok::DotDotEq) {
                let rhs = self.parse_bp(rbp)?;
                let hi = if matches!(op, Tok::DotDotEq) {
                    Expr::Binary {
                        op: BinOp::Add,
                        lhs: Box::new(rhs),
                        rhs: Box::new(Expr::Int(1)),
                    }
                } else {
                    rhs
                };
                lhs = Expr::Range {
                    lo: Box::new(lhs),
                    hi: Box::new(hi),
                };
                continue;
            }

            if matches!(op, Tok::Not) {
                self.expect(&Tok::In)?;
                let rhs = self.parse_bp(rbp)?;
                lhs = Expr::Binary {
                    op: BinOp::NotIn,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                };
                continue;
            }
            if matches!(op, Tok::PipeGt) {
                let rhs = self.parse_bp(rbp)?;
                lhs = Self::lower_pipe(lhs, rhs);
                continue;
            }
            let rhs = self.parse_bp(rbp)?;
            let bop = match op {
                Tok::QuestionQuestion => BinOp::Coalesce,
                Tok::Plus => BinOp::Add,
                Tok::Minus => BinOp::Sub,
                Tok::Star => BinOp::Mul,
                Tok::At => BinOp::MatMul,
                Tok::StarStar => BinOp::Pow,
                Tok::Slash => BinOp::Div,
                Tok::SlashSlash => BinOp::FloorDiv,
                Tok::Percent => BinOp::Mod,
                Tok::Pipe => BinOp::BitOr,
                Tok::Caret => BinOp::BitXor,
                Tok::Amp => BinOp::BitAnd,
                Tok::Shl => BinOp::Shl,
                Tok::Shr => BinOp::Shr,
                Tok::EqEq => BinOp::Eq,
                Tok::NotEq => BinOp::Ne,
                Tok::Lt => BinOp::Lt,
                Tok::LtEq => BinOp::Le,
                Tok::Gt => BinOp::Gt,
                Tok::GtEq => BinOp::Ge,
                Tok::And => BinOp::And,
                Tok::Or => BinOp::Or,
                Tok::In => BinOp::In,
                _ => unreachable!(),
            };
            lhs = Expr::Binary {
                op: bop,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
            };
        }
        Ok(lhs)
    }

    fn lower_pipe(lhs: Expr, rhs: Expr) -> Expr {
        match rhs {
            Expr::Call { callee, mut args } => {
                if let Some(pos) = args
                    .iter()
                    .position(|a| matches!(a, Expr::Ident(s) if s == "_"))
                {
                    args[pos] = lhs;
                } else {
                    args.insert(0, lhs);
                }
                Expr::Call { callee, args }
            }
            Expr::Method {
                obj,
                name,
                mut args,
            } => {
                if let Some(pos) = args
                    .iter()
                    .position(|a| matches!(a, Expr::Ident(s) if s == "_"))
                {
                    args[pos] = lhs;
                } else {
                    args.insert(0, lhs);
                }
                Expr::Method { obj, name, args }
            }
            Expr::Field { obj, name } => Expr::Method {
                obj,
                name,
                args: vec![lhs],
            },
            other => Expr::Call {
                callee: Box::new(other),
                args: vec![lhs],
            },
        }
    }

    fn parse_postfix(&mut self) -> PResult<Expr> {
        let mut e = self.parse_primary()?;
        loop {
            match self.peek() {
                Tok::LParen => {
                    self.advance();
                    if self.is_nargs() {
                        let args = self.parse_nargs()?;
                        e = Expr::NamedCall {
                            callee: Box::new(e),
                            args,
                        };
                    } else {
                        let mut args = Vec::new();
                        if !self.check(&Tok::RParen) {
                            loop {
                                args.push(self.parse_expr()?);
                                if !self.comma_continues(&Tok::RParen) {
                                    break;
                                }
                            }
                        }
                        self.expect(&Tok::RParen)?;
                        e = Expr::Call {
                            callee: Box::new(e),
                            args,
                        };
                    }
                }
                Tok::Dot => {
                    self.advance();
                    let name = self.member_ident()?;
                    if self.check(&Tok::LParen) {
                        self.advance();
                        let mut args = Vec::new();
                        if !self.check(&Tok::RParen) {
                            loop {
                                args.push(self.parse_expr()?);
                                if !self.comma_continues(&Tok::RParen) {
                                    break;
                                }
                            }
                        }
                        self.expect(&Tok::RParen)?;
                        e = Expr::Method {
                            obj: Box::new(e),
                            name,
                            args,
                        };
                    } else {
                        e = Expr::Field {
                            obj: Box::new(e),
                            name,
                        };
                    }
                }
                Tok::QuestionDot => {
                    self.advance();
                    let name = self.member_ident()?;
                    if self.check(&Tok::LParen) {
                        self.advance();
                        let mut margs = vec![e, Expr::Str(std::rc::Rc::new(name))];
                        if !self.check(&Tok::RParen) {
                            loop {
                                margs.push(self.parse_expr()?);
                                if !self.comma_continues(&Tok::RParen) {
                                    break;
                                }
                            }
                        }
                        self.expect(&Tok::RParen)?;
                        e = Expr::Call {
                            callee: Box::new(Expr::Ident("#opt_method".into())),
                            args: margs,
                        };
                    } else {
                        e = Expr::Call {
                            callee: Box::new(Expr::Ident("#opt_field".into())),
                            args: vec![e, Expr::Str(std::rc::Rc::new(name))],
                        };
                    }
                }
                Tok::LBracket => {
                    self.advance();

                    if self.check(&Tok::Colon) {
                        self.advance();
                        let hi = if self.check(&Tok::RBracket) {
                            None
                        } else {
                            Some(Box::new(self.parse_expr()?))
                        };
                        self.expect(&Tok::RBracket)?;
                        e = Expr::Slice {
                            obj: Box::new(e),
                            lo: None,
                            hi,
                        };
                    } else {
                        let first = self.parse_expr()?;
                        if self.eat(&Tok::Colon) {
                            let hi = if self.check(&Tok::RBracket) {
                                None
                            } else {
                                Some(Box::new(self.parse_expr()?))
                            };
                            self.expect(&Tok::RBracket)?;
                            e = Expr::Slice {
                                obj: Box::new(e),
                                lo: Some(Box::new(first)),
                                hi,
                            };
                        } else if self.eat(&Tok::Comma) {
                            let mut type_args = vec![expr_to_type_syntax(&first)?];
                            if !self.check(&Tok::RBracket) {
                                loop {
                                    let arg_expr = self.parse_expr()?;
                                    type_args.push(expr_to_type_syntax(&arg_expr)?);
                                    if !self.comma_continues(&Tok::RBracket) {
                                        break;
                                    }
                                }
                            }
                            self.expect(&Tok::RBracket)?;
                            e = Expr::TypeApp {
                                callee: Box::new(e),
                                type_args,
                            };
                        } else {
                            self.expect(&Tok::RBracket)?;
                            e = Expr::Index {
                                obj: Box::new(e),
                                index: Box::new(first),
                            };
                        }
                    }
                }
                _ => break,
            }
        }
        Ok(e)
    }

    // Distinguish `f(x: 1)` (named/struct-literal args) from a positional call by
    // peeking for `Ident :` right after the open paren.
    fn is_nargs(&self) -> bool {
        self.pos + 1 < self.toks.len()
            && matches!(&self.toks[self.pos].tok, Tok::Ident(_))
            && matches!(&self.toks[self.pos + 1].tok, Tok::Colon)
    }

    fn parse_nargs(&mut self) -> PResult<Vec<(String, Expr)>> {
        let mut args = Vec::new();
        if !self.check(&Tok::RParen) {
            loop {
                let name = self.ident()?;
                self.expect(&Tok::Colon)?;
                let val = self.parse_expr()?;
                args.push((name, val));
                if !self.comma_continues(&Tok::RParen) {
                    break;
                }
            }
        }
        self.expect(&Tok::RParen)?;
        Ok(args)
    }

    fn parse_primary(&mut self) -> PResult<Expr> {
        match self.advance() {
            Tok::Int(n) => Ok(Expr::Int(n)),
            Tok::Float(f) => Ok(Expr::Float(f)),
            Tok::Str(s) => Ok(Expr::Str(std::rc::Rc::new(s))),
            Tok::ByteStr(b) => Ok(Expr::ByteStr(b)),
            Tok::Utf16Str(u) => Ok(Expr::Utf16Str(u)),
            Tok::FStr(s) => Ok(Expr::FStr(parse_fstring(&s, self.line())?)),
            Tok::True => Ok(Expr::Bool(true)),
            Tok::False => Ok(Expr::Bool(false)),
            Tok::Nil => Ok(Expr::Nil),
            Tok::SelfKw => Ok(Expr::SelfExpr),
            Tok::Ident(s) if s == "zeroed" && self.check(&Tok::LParen) => {
                self.advance();
                self.expect(&Tok::RParen)?;
                Ok(Expr::Zeroed)
            }
            Tok::Ident(s) if s == "asm" && self.check(&Tok::LParen) => {
                self.advance();
                let template = match self.advance() {
                    Tok::Str(t) => t,
                    other => {
                        return Err(format!(
                            "line {}: asm() expects template string first, found {:?}",
                            self.line(),
                            other
                        ))
                    }
                };
                self.expect(&Tok::Comma)?;
                let constraints = match self.advance() {
                    Tok::Str(c) => c,
                    other => {
                        return Err(format!(
                            "line {}: asm() expects constraint string second, found {:?}",
                            self.line(),
                            other
                        ))
                    }
                };
                let mut inputs = Vec::new();
                while self.eat(&Tok::Comma) {
                    if self.check(&Tok::RParen) {
                        break;
                    }
                    inputs.push(self.parse_expr()?);
                }
                self.expect(&Tok::RParen)?;
                let has_output = constraints.trim_start().starts_with('=');
                Ok(Expr::InlineAsm {
                    template,
                    constraints,
                    inputs,
                    has_output,
                })
            }
            Tok::Ident(s) if s == "sizeof" && self.check(&Tok::LParen) => {
                self.advance();
                let ty = self.parse_type()?;
                self.expect(&Tok::RParen)?;
                Ok(Expr::SizeOf(ty))
            }
            Tok::Ident(s) if s == "alignof" && self.check(&Tok::LParen) => {
                self.advance();
                let ty = self.parse_type()?;
                self.expect(&Tok::RParen)?;
                Ok(Expr::AlignOf(ty))
            }
            Tok::Ident(s) if s == "offsetof" && self.check(&Tok::LParen) => {
                self.advance();
                let ty = self.ident()?;
                self.expect(&Tok::Comma)?;
                let field = self.ident()?;
                self.expect(&Tok::RParen)?;
                Ok(Expr::OffsetOf { ty, field })
            }
            Tok::Ident(s) => Ok(Expr::Ident(s)),
            Tok::Fn => {
                self.expect(&Tok::LParen)?;
                let mut params = Vec::new();
                if !self.check(&Tok::RParen) {
                    loop {
                        params.push(self.ident()?);
                        if !self.eat(&Tok::Comma) {
                            break;
                        }
                    }
                }
                self.expect(&Tok::RParen)?;
                let expression_body = self.eat(&Tok::Assign);
                if !expression_body && !self.eat(&Tok::Colon) {
                    return Err(format!(
                        "line {}: expected '=' or ':' after closure parameters",
                        self.line()
                    ));
                }
                let body = if !expression_body && self.check(&Tok::Newline) {
                    let body = self.parse_block()?;
                    // parse_block consumes the Newline that ended its last
                    // statement and the block's Dedent, so the enclosing
                    // statement would otherwise see the next statement's first
                    // token and fail `end_stmt` (P3-05). Re-create the boundary
                    // as a synthetic Newline.
                    if !matches!(
                        self.peek(),
                        Tok::Newline | Tok::Semi | Tok::Dedent | Tok::Eof
                    ) {
                        self.toks.insert(
                            self.pos,
                            Token {
                                tok: Tok::Newline,
                                line: self.line(),
                                col: 0,
                            },
                        );
                    }
                    body
                } else if !expression_body && self.check(&Tok::Return) {
                    // Inside parentheses the lexer suppresses Newline/Indent, so
                    // there is no block to parse. Point at the real fix instead
                    // of reporting `unexpected Return in expression`.
                    return Err(format!(
                        "line {}: a block-bodied closure cannot appear inside parentheses; bind it to a variable first",
                        self.line()
                    ));
                } else {
                    let ex = self.parse_expr()?;
                    vec![Stmt::Return(Some(ex))]
                };
                validate_control_block(&body, true, false)?;
                Ok(Expr::Lambda { params, body })
            }
            Tok::LParen => {
                if self.eat(&Tok::RParen) {
                    return Ok(Expr::Nil);
                }
                let e = self.parse_expr()?;
                if self.eat(&Tok::Comma) {
                    let mut elems = vec![e];
                    if !self.check(&Tok::RParen) {
                        loop {
                            elems.push(self.parse_expr()?);
                            if !self.comma_continues(&Tok::RParen) {
                                break;
                            }
                        }
                    }
                    self.expect(&Tok::RParen)?;
                    Ok(Expr::List(elems))
                } else {
                    self.expect(&Tok::RParen)?;
                    Ok(e)
                }
            }
            Tok::LBracket => {
                if self.check(&Tok::RBracket) {
                    self.advance();
                    return Ok(Expr::List(Vec::new()));
                }

                let first = self.parse_expr()?;
                // `[expr for x in iter if cond]` is a list comprehension; without
                // the `for` it is just a list literal. We parse the first element
                // either way, then branch on what follows.
                if self.check(&Tok::For) {
                    self.advance();
                    let var = self.ident()?;
                    self.expect(&Tok::In)?;

                    let iter = self.parse_bp(0)?;
                    let cond = if self.check(&Tok::If) {
                        self.advance();
                        Some(Box::new(self.parse_bp(0)?))
                    } else {
                        None
                    };
                    self.expect(&Tok::RBracket)?;
                    return Ok(Expr::ListComp {
                        elem: Box::new(first),
                        var,
                        iter: Box::new(iter),
                        cond,
                    });
                }
                let mut elems = vec![first];
                if self.comma_continues(&Tok::RBracket) {
                    loop {
                        elems.push(self.parse_expr()?);
                        if !self.comma_continues(&Tok::RBracket) {
                            break;
                        }
                    }
                }
                self.expect(&Tok::RBracket)?;
                Ok(Expr::List(elems))
            }
            Tok::LBrace => {
                let mut entries = Vec::new();
                if !self.check(&Tok::RBrace) {
                    loop {
                        let k = self.parse_expr()?;
                        self.expect(&Tok::Colon)?;
                        let v = self.parse_expr()?;
                        entries.push((k, v));
                        if !self.comma_continues(&Tok::RBrace) {
                            break;
                        }
                    }
                }
                self.expect(&Tok::RBrace)?;
                Ok(Expr::Map(entries))
            }
            other => Err(format!(
                "line {}: unexpected token in expression: {:?}",
                self.prev_line(),
                other
            )),
        }
    }

    fn ident(&mut self) -> PResult<String> {
        match self.advance() {
            Tok::Ident(s) => Ok(s),
            other => Err(ident_error(self.prev_line(), &other)),
        }
    }

    fn member_ident(&mut self) -> PResult<String> {
        match self.advance() {
            Tok::Ident(s) => Ok(s),
            Tok::Union => Ok("union".into()),
            Tok::Match => Ok("match".into()),
            Tok::From => Ok("from".into()),
            Tok::Static => Ok("static".into()),
            Tok::TypeKw => Ok("type".into()),
            Tok::Dynamic => Ok("dynamic".into()),
            Tok::Weak => Ok("weak".into()),
            Tok::Repr => Ok("repr".into()),
            other => Err(ident_error(self.prev_line(), &other)),
        }
    }

    // Like ident(), but also returns the name token's index (for span recording).
    fn ident_idx(&mut self) -> PResult<(String, usize)> {
        let idx = self.pos;
        let s = self.ident()?;
        Ok((s, idx))
    }
}

struct MatchArm {
    cond: Option<Expr>,
    binding: Option<String>,
    destructure: Vec<(String, Expr)>,
    guard: Option<Expr>,
    body: Vec<Stmt>,
}

fn lower_match_chain(arms: &[MatchArm], index: usize, subref: &Expr) -> Vec<Stmt> {
    if index >= arms.len() {
        return Vec::new();
    }
    let arm = &arms[index];
    let rest = lower_match_chain(arms, index + 1, subref);
    let els = (!rest.is_empty()).then_some(rest);

    match (&arm.cond, &arm.guard) {
        (Some(cond), None) => vec![Stmt::If {
            cond: cond.clone(),
            then: arm.body.clone(),
            elifs: Vec::new(),
            els,
        }],
        (Some(cond), Some(guard)) => {
            let mut inner = Vec::new();
            for (bn, val) in &arm.destructure {
                inner.push(Stmt::Let {
                    name: bn.clone(),
                    mutable: false,
                    ty: Type::Unknown,
                    value: val.clone(),
                });
            }
            inner.push(Stmt::If {
                cond: guard.clone(),
                then: arm.body.clone(),
                elifs: Vec::new(),
                els: els.clone(),
            });
            vec![Stmt::If {
                cond: cond.clone(),
                then: inner,
                elifs: Vec::new(),
                els,
            }]
        }
        (None, Some(guard)) => {
            let mut out = Vec::new();
            if let Some(name) = &arm.binding {
                out.push(Stmt::Let {
                    name: name.clone(),
                    mutable: false,
                    ty: Type::Unknown,
                    value: subref.clone(),
                });
            }
            out.push(Stmt::If {
                cond: guard.clone(),
                then: arm.body.clone(),
                elifs: Vec::new(),
                els,
            });
            out
        }
        (None, None) => arm.body.clone(),
    }
}

// Build `subj == a` or `(subj == a) or (subj == b) or ...` for or-patterns.
fn eq_chain(subj: &Expr, alts: &[Expr]) -> Expr {
    let mk = |a: &Expr| Expr::Binary {
        op: BinOp::Eq,
        lhs: Box::new(subj.clone()),
        rhs: Box::new(a.clone()),
    };
    let mut it = alts.iter();
    let mut cond = mk(it.next().expect("at least one pattern"));
    for a in it {
        cond = Expr::Binary {
            op: BinOp::Or,
            lhs: Box::new(cond),
            rhs: Box::new(mk(a)),
        };
    }
    cond
}

fn expr_to_type_syntax(e: &Expr) -> PResult<Type> {
    match e {
        Expr::Ident(s) => Ok(Type::Named(s.clone())),
        Expr::Nil => Ok(Type::Nil),
        Expr::Deref(inner) => Ok(Type::Ptr(Box::new(expr_to_type_syntax(inner)?))),
        Expr::Index { obj, index } => {
            if let Expr::Ident(n) = obj.as_ref() {
                Ok(Type::Generic(n.clone(), vec![expr_to_type_syntax(index)?]))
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
        Expr::List(xs) if xs.len() == 1 => {
            Ok(Type::Slice(Box::new(expr_to_type_syntax(&xs[0])?)))
        }
        _ => Err("expected type argument in `[...]`".into()),
    }
}

#[derive(Clone)]
struct EnumVariantInfo {
    name: String,
    arity: usize,
}

#[derive(Clone)]
struct EnumInfo {
    variants: Vec<EnumVariantInfo>,
    has_payload: bool,
}

type EnumMap = std::collections::HashMap<String, EnumInfo>;

// Rewrite NAME.Variant field access into the discriminant string "NAME.Variant"
// across an item. A NAME.field where NAME is a known enum but field is not a
// variant is a typo: the first such is recorded in `err`.
fn rewrite_enum_item(item: &mut Item, enums: &EnumMap, err: &mut Option<String>) {
    match item {
        Item::Fn(f) => rewrite_enum_block(&mut f.body, enums, err),
        Item::Struct(s) => {
            for m in s.methods.iter_mut() {
                rewrite_enum_block(&mut m.body, enums, err);
            }
        }
        Item::Trait(t) => {
            for m in t.methods.iter_mut() {
                if let Some(body) = &mut m.default_body {
                    rewrite_enum_block(body, enums, err);
                }
            }
        }
        Item::Const { value, .. } | Item::Static { value, .. } => {
            rewrite_enum_expr(value, enums, err)
        }
        Item::Stmt(s) => rewrite_enum_stmt(s, enums, err),
        Item::Enum(_) | Item::TypeAlias { .. } | Item::ExternBlock(_) | Item::Import(_) => {}
    }
}

fn rewrite_enum_block(body: &mut [Stmt], enums: &EnumMap, err: &mut Option<String>) {
    for s in body.iter_mut() {
        rewrite_enum_stmt(s, enums, err);
    }
}

fn rewrite_enum_stmt(s: &mut Stmt, enums: &EnumMap, err: &mut Option<String>) {
    match s {
        Stmt::Let { value, .. } => rewrite_enum_expr(value, enums, err),
        Stmt::Assign { target, value } => {
            rewrite_enum_expr(target, enums, err);
            rewrite_enum_expr(value, enums, err);
        }
        Stmt::DerefAssign { ptr, value } => {
            rewrite_enum_expr(ptr, enums, err);
            rewrite_enum_expr(value, enums, err);
        }
        Stmt::ExprStmt(e) | Stmt::Return(Some(e)) | Stmt::Yield(Some(e)) => {
            rewrite_enum_expr(e, enums, err);
        }
        Stmt::Return(None) | Stmt::Yield(None) => {}
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            rewrite_enum_expr(cond, enums, err);
            rewrite_enum_block(then, enums, err);
            for (c, b) in elifs.iter_mut() {
                rewrite_enum_expr(c, enums, err);
                rewrite_enum_block(b, enums, err);
            }
            if let Some(b) = els {
                rewrite_enum_block(b, enums, err);
            }
        }
        Stmt::While { cond, body } => {
            rewrite_enum_expr(cond, enums, err);
            rewrite_enum_block(body, enums, err);
        }
        Stmt::For { iter, body, .. } => {
            rewrite_enum_expr(iter, enums, err);
            rewrite_enum_block(body, enums, err);
        }
        Stmt::Try {
            body, catch_body, ..
        } => {
            rewrite_enum_block(body, enums, err);
            rewrite_enum_block(catch_body, enums, err);
        }
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
            rewrite_enum_block(body, enums, err)
        }
        Stmt::Raise(e) => rewrite_enum_expr(e, enums, err),
        Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {}
    }
}

fn rewrite_enum_expr(e: &mut Expr, enums: &EnumMap, err: &mut Option<String>) {
    // Validate local `NAME.Variant[(args...)]` uses without lowering yet
    // (`typecheck::lower_enums` lowers all enums after `imports` and `mono`).
    if let Expr::Call { callee, args } = e {
        if matches!(callee.as_ref(), Expr::Ident(s) if s == "#enum_is") {
            if let Some(subj) = args.first_mut() {
                rewrite_enum_expr(subj, enums, err);
            }
            return;
        }
    }
    if let Expr::Method { obj, name, args } = e {
        let base_en = match obj.as_ref() {
            Expr::Ident(en) => Some(en.as_str()),
            Expr::Index { obj: inner, .. } => match inner.as_ref() {
                Expr::Ident(en) => Some(en.as_str()),
                _ => None,
            },
            Expr::TypeApp { callee, .. } => match callee.as_ref() {
                Expr::Ident(en) => Some(en.as_str()),
                _ => None,
            },
            _ => None,
        };
        if let Some(en) = base_en {
            if let Some(info) = enums.get(en).cloned() {
                for a in args.iter_mut() {
                    rewrite_enum_expr(a, enums, err);
                }
                if let Some(vinfo) = info.variants.iter().find(|v| v.name == *name) {
                    if !info.has_payload {
                        if !args.is_empty() && err.is_none() {
                            *err = Some(format!("enum variant {en}.{name} takes no payload arguments"));
                        }
                        return;
                    }
                    if args.len() != vinfo.arity && err.is_none() {
                        *err = Some(format!(
                            "{en}.{name} expects {} payload argument(s), got {}",
                            vinfo.arity,
                            args.len()
                        ));
                    }
                    return;
                }
                if err.is_none() {
                    *err = Some(format!("{en} has no variant {name}"));
                }
                return;
            }
        }
    }
    if let Expr::Field { obj, name } = e {
        let base_en = match obj.as_ref() {
            Expr::Ident(en) => Some(en.as_str()),
            Expr::Index { obj: inner, .. } => match inner.as_ref() {
                Expr::Ident(en) => Some(en.as_str()),
                _ => None,
            },
            Expr::TypeApp { callee, .. } => match callee.as_ref() {
                Expr::Ident(en) => Some(en.as_str()),
                _ => None,
            },
            _ => None,
        };
        if let Some(en) = base_en {
            if let Some(info) = enums.get(en) {
                if let Some(vinfo) = info.variants.iter().find(|v| v.name == *name) {
                    if info.has_payload && vinfo.arity > 0 && err.is_none() {
                        *err = Some(format!(
                            "{en}.{name} requires {} payload argument(s)",
                            vinfo.arity
                        ));
                    }
                    return;
                }
                if err.is_none() {
                    *err = Some(format!("{en} has no variant {name}"));
                }
                return;
            }
        }
    }
    match e {
        Expr::Unary { expr, .. }
        | Expr::Deref(expr)
        | Expr::AddrOf(expr)
        | Expr::Cast { expr, .. } => rewrite_enum_expr(expr, enums, err),
        Expr::TypeApp { callee, .. } => rewrite_enum_expr(callee, enums, err),
        Expr::InlineAsm { inputs, .. } => {
            for a in inputs.iter_mut() {
                rewrite_enum_expr(a, enums, err);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            rewrite_enum_expr(lhs, enums, err);
            rewrite_enum_expr(rhs, enums, err);
        }
        Expr::Call { callee, args } => {
            rewrite_enum_expr(callee, enums, err);
            for a in args.iter_mut() {
                rewrite_enum_expr(a, enums, err);
            }
        }
        Expr::NamedCall { callee, args } => {
            rewrite_enum_expr(callee, enums, err);
            for (_, a) in args.iter_mut() {
                rewrite_enum_expr(a, enums, err);
            }
        }
        Expr::Method { obj, args, .. } => {
            rewrite_enum_expr(obj, enums, err);
            for a in args.iter_mut() {
                rewrite_enum_expr(a, enums, err);
            }
        }
        Expr::Field { obj, .. } => rewrite_enum_expr(obj, enums, err),
        Expr::Index { obj, index } => {
            rewrite_enum_expr(obj, enums, err);
            rewrite_enum_expr(index, enums, err);
        }
        Expr::Slice { obj, lo, hi } => {
            rewrite_enum_expr(obj, enums, err);
            if let Some(lo) = lo {
                rewrite_enum_expr(lo, enums, err);
            }
            if let Some(hi) = hi {
                rewrite_enum_expr(hi, enums, err);
            }
        }
        Expr::List(xs) => {
            for x in xs.iter_mut() {
                rewrite_enum_expr(x, enums, err);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs.iter_mut() {
                rewrite_enum_expr(k, enums, err);
                rewrite_enum_expr(v, enums, err);
            }
        }
        Expr::Range { lo, hi } => {
            rewrite_enum_expr(lo, enums, err);
            rewrite_enum_expr(hi, enums, err);
        }
        Expr::IfElse { cond, then, els } => {
            rewrite_enum_expr(cond, enums, err);
            rewrite_enum_expr(then, enums, err);
            rewrite_enum_expr(els, enums, err);
        }
        Expr::ListComp {
            elem, iter, cond, ..
        } => {
            rewrite_enum_expr(elem, enums, err);
            rewrite_enum_expr(iter, enums, err);
            if let Some(c) = cond {
                rewrite_enum_expr(c, enums, err);
            }
        }
        Expr::Lambda { body, .. } => rewrite_enum_block(body, enums, err),
        Expr::FStr(parts) => {
            for p in parts.iter_mut() {
                if let FStrPart::Expr(pe) = p {
                    rewrite_enum_expr(pe, enums, err);
                }
            }
        }
        _ => {}
    }
}

fn parse_fstring(s: &str, line: usize) -> PResult<Vec<FStrPart>> {
    let mut parts = Vec::new();
    let mut lit = String::new();
    let bytes: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c == '{' {
            if i + 1 < bytes.len() && bytes[i + 1] == '{' {
                lit.push('{');
                i += 2;
                continue;
            }

            if !lit.is_empty() {
                parts.push(FStrPart::Lit(std::mem::take(&mut lit)));
            }

            // Find the matching `}` while skipping nested string literals
            // (including nested f-strings) and their escapes. A `}` inside
            // `f"{ "}" }"` is text, not the end of the interpolation (LB-13).
            let start = i + 1;
            let end = find_fstring_expr_end(&bytes, start).ok_or_else(|| {
                format!("line {line}: unterminated '{{' in f-string")
            })?;
            let raw_interp: String = bytes[start..end].iter().collect();
            let raw_trimmed = raw_interp.trim();
            if raw_trimmed.is_empty() {
                return Err(format!("line {line}: empty expression in f-string"));
            }
            i = end + 1;

            let (expr_src, spec_opt) = split_fstring_format(raw_trimmed);
            let expr_src = expr_src.trim();
            if expr_src.is_empty() {
                return Err(format!("line {line}: empty expression in f-string"));
            }

            match crate::lexer::Lexer::new(expr_src)
                .tokenize()
                .and_then(|t| Parser::new(t).parse_top())
            {
                Ok(e) => {
                    if let Some(spec) = spec_opt {
                        parts.push(FStrPart::Expr(Expr::Method {
                            obj: Box::new(Expr::Ident("#fmt".into())),
                            name: "spec".into(),
                            args: vec![e, Expr::Str(std::rc::Rc::new(spec.trim().to_string()))],
                        }));
                    } else {
                        parts.push(FStrPart::Expr(e));
                    }
                }
                // An invalid interpolation is a parse error, not literal text:
                // silently printing "{1 +}" hides typos (COR-2).
                Err(reason) => {
                    return Err(format!(
                        "line {line}: invalid expression in f-string {{{expr_src}}}: {reason}"
                    ))
                }
            }
        } else if c == '}' && i + 1 < bytes.len() && bytes[i + 1] == '}' {
            lit.push('}');
            i += 2;
        } else {
            lit.push(c);
            i += 1;
        }
    }
    if !lit.is_empty() {
        parts.push(FStrPart::Lit(lit));
    }
    Ok(parts)
}

fn split_fstring_format(s: &str) -> (&str, Option<&str>) {
    let bytes = s.as_bytes();
    let mut paren = 0usize;
    let mut brack = 0usize;
    let mut brace = 0usize;
    let mut in_str: Option<u8> = None;
    let mut esc = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_str {
            if esc {
                esc = false;
            } else if b == b'\\' {
                esc = true;
            } else if b == q {
                in_str = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => in_str = Some(b),
            b'(' => paren += 1,
            b')' => paren = paren.saturating_sub(1),
            b'[' => brack += 1,
            b']' => brack = brack.saturating_sub(1),
            b'{' => brace += 1,
            b'}' => brace = brace.saturating_sub(1),
            b':' if paren == 0 && brack == 0 && brace == 0 => {
                return (&s[..i], Some(&s[i + 1..]));
            }
            _ => {}
        }
        i += 1;
    }
    (s, None)
}

fn inject_finally_block(stmts: &mut Vec<Stmt>, fin: &[Stmt], in_loop: bool, tmp: &mut usize) {
    let mut i = 0usize;
    while i < stmts.len() {
        match &mut stmts[i] {
            Stmt::Return(Some(_)) => {
                let expr = match std::mem::replace(&mut stmts[i], Stmt::Break) {
                    Stmt::Return(Some(e)) => e,
                    _ => unreachable!(),
                };
                let t = format!("#fret_{}", *tmp);
                *tmp += 1;
                stmts[i] = Stmt::Let {
                    name: t.clone(),
                    mutable: false,
                    ty: Type::Unknown,
                    value: expr,
                };
                let mut idx = i + 1;
                for f in fin {
                    stmts.insert(idx, f.clone());
                    idx += 1;
                }
                stmts.insert(idx, Stmt::Return(Some(Expr::Ident(t))));
                i = idx + 1;
                continue;
            }
            Stmt::Return(None) => {
                for (k, f) in fin.iter().enumerate() {
                    stmts.insert(i + k, f.clone());
                }
                i += fin.len() + 1;
                continue;
            }
            Stmt::Break | Stmt::Continue if !in_loop => {
                for (k, f) in fin.iter().enumerate() {
                    stmts.insert(i + k, f.clone());
                }
                i += fin.len() + 1;
                continue;
            }
            _ => inject_finally_stmt(&mut stmts[i], fin, tmp),
        }
        i += 1;
    }
}

fn inject_finally_stmt(s: &mut Stmt, fin: &[Stmt], tmp: &mut usize) {
    match s {
        Stmt::If {
            then, elifs, els, ..
        } => {
            inject_finally_block(then, fin, false, tmp);
            for (_, b) in elifs.iter_mut() {
                inject_finally_block(b, fin, false, tmp);
            }
            if let Some(b) = els {
                inject_finally_block(b, fin, false, tmp);
            }
        }
        Stmt::While { body, .. } | Stmt::For { body, .. } => {
            inject_finally_block(body, fin, true, tmp);
        }
        Stmt::Try {
            body, catch_body, ..
        } => {
            inject_finally_block(body, fin, false, tmp);
            inject_finally_block(catch_body, fin, false, tmp);
        }
        Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => {
            inject_finally_block(b, fin, false, tmp);
        }
        _ => {}
    }
}

/// Return the index of the `}` that closes an interpolation whose `{` is at
/// `start - 1`. Strings and nested f-strings are skipped so their braces and
/// quotes do not affect the depth (LB-13).
fn find_fstring_expr_end(chars: &[char], mut i: usize) -> Option<usize> {
    let mut depth = 1usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '"' || c == '\'' {
            i = skip_fstring_string(chars, i);
            continue;
        }
        if c == '{' {
            depth += 1;
        } else if c == '}' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// Skip a quoted string inside an f-string expression. If the string is itself
/// an f-string, its `{...}` interpolations are skipped recursively.
fn skip_fstring_string(chars: &[char], i: usize) -> usize {
    let quote = chars[i];
    let fstring = i > 0
        && (chars[i - 1] == 'f' || chars[i - 1] == 'F')
        && (i < 2 || !(chars[i - 2].is_alphanumeric() || chars[i - 2] == '_'));
    let mut j = i + 1;
    while j < chars.len() {
        let c = chars[j];
        if c == '\\' {
            j += 2;
            continue;
        }
        if c == quote {
            return j + 1;
        }
        if fstring && c == '{' {
            if j + 1 < chars.len() && chars[j + 1] == '{' {
                j += 2;
                continue;
            }
            match find_fstring_expr_end(chars, j + 1) {
                Some(end) => {
                    j = end + 1;
                    continue;
                }
                None => return chars.len(),
            }
        }
        j += 1;
    }
    chars.len()
}

impl Parser {
    fn parse_top(&mut self) -> PResult<Expr> {
        self.skip_newlines();
        self.parse_expr()
    }
}

fn validate_control_block(body: &[Stmt], in_fn: bool, in_loop: bool) -> PResult<()> {
    for stmt in body {
        validate_control_stmt(stmt, in_fn, in_loop)?;
    }
    Ok(())
}

fn validate_control_stmt(stmt: &Stmt, in_fn: bool, in_loop: bool) -> PResult<()> {
    match stmt {
        Stmt::Return(_) if !in_fn => Err("return outside function".into()),
        Stmt::Break if !in_loop => Err("break outside loop".into()),
        Stmt::Continue if !in_loop => Err("continue outside loop".into()),
        Stmt::If {
            then, elifs, els, ..
        } => {
            validate_control_block(then, in_fn, in_loop)?;
            for (_, body) in elifs {
                validate_control_block(body, in_fn, in_loop)?;
            }
            if let Some(body) = els {
                validate_control_block(body, in_fn, in_loop)?;
            }
            Ok(())
        }
        Stmt::While { body, .. } | Stmt::For { body, .. } => {
            validate_control_block(body, in_fn, true)
        }
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
            validate_control_block(body, in_fn, in_loop)
        }
        Stmt::Try {
            body, catch_body, ..
        } => {
            validate_control_block(body, in_fn, in_loop)?;
            validate_control_block(catch_body, in_fn, in_loop)
        }
        _ => Ok(()),
    }
}

/// Error text for an identifier position, using the spelling of reserved words.
fn ident_error(line: usize, found: &Tok) -> String {
    match crate::lexer::keyword_spelling(found) {
        Some(k) => format!("line {line}: `{k}` is a keyword and cannot be used as a name"),
        None => format!("line {line}: expected identifier, found {found:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::Parser;
    use crate::ast::DeclKind;
    use crate::parse_spanned;

    // Every decl span must slice back to exactly its own name in the source.
    #[test]
    fn spans_named() {
        let src = "from math import sqrt, pi\n\
                   struct Point:\n    x: int\n    y: int\n\
                   impl Point:\n    fn dist(self, other):\n        return sqrt(other)\n\
                   fn main(a, b):\n    print(a)\n";
        let (_, decls) = parse_spanned(src).expect("parse");
        let lines: Vec<&str> = src.split('\n').collect();
        for d in &decls {
            let l = lines[d.line - 1];
            let slice = &l[d.col - 1..d.end_col - 1];
            assert_eq!(slice, d.name, "span mismatch for {:?}", d);
        }
        // Spot-check kinds/parents are wired up.
        assert!(decls.iter().any(|d| d.kind == DeclKind::Method
            && d.name == "dist"
            && d.parent.as_deref() == Some("Point")));
        assert!(decls.iter().any(|d| d.kind == DeclKind::Param
            && d.name == "other"
            && d.parent.as_deref() == Some("dist")));
        assert!(decls
            .iter()
            .any(|d| d.kind == DeclKind::Import && d.name == "sqrt"));
    }

    // LB-13: braces/quotes inside interpolation string literals must not end
    // the interpolation or the outer f-string. Includes nested f-strings.
    #[test]
    fn fstring_nested_braces_and_strings() {
        let src = r#"fn main():
    let x = 5
    print(f"{f"{x}"}")
    print(f"{ "}" }")
    print(f"{ "a\"b" }")
    print(f"{ {"a": 1}.get("a") }")
    print(f"{ {"v": "x"}[\"v\"] }")
    print(f"{{x}} {x}")
"#;
        crate::parse_program(src).expect("f-string with nested strings should parse");
    }

    // The normal (spanless) parse path must yield no decls.
    #[test]
    fn spanless_empty() {
        let toks = crate::lexer::Lexer::new("fn f():\n    return 1\n")
            .tokenize()
            .unwrap();
        let mut p = super::Parser::new(toks);
        p.parse_program().unwrap();
        assert!(p.take_decls().is_empty());
    }

    // Trailing tokens after a statement are junk and must be rejected, not
    // silently parsed as a second statement. Regression for `return x 999`,
    // `let x = 1 2`, bare-literal-then-more, `f() garbage`, etc.
    #[test]
    fn reject_junk() {
        let bad = [
            "fn f():\n    return 1 999\n",
            "fn f():\n    let x = 1 2 3\n    return x\n",
            "fn f():\n    return \"neg\" 321313\n",
            "fn main():\n    print(1) garbage\n",
            "fn main():\n    421421412241 7\n",
        ];
        for src in bad {
            assert!(
                crate::parse_program(src).is_err(),
                "should reject trailing junk: {src:?}"
            );
        }
    }

    #[test]
    fn incomplete_call_is_parse_error_not_panic() {
        let result = std::panic::catch_unwind(|| crate::parse_program("fn main():\n    f(\n"));
        assert!(result.is_ok(), "incomplete call must not panic");
        assert!(result.unwrap().is_err(), "incomplete call must be rejected");

        // Parser is public and must also remain panic-free for an incomplete
        // caller-provided token stream without a trailing Eof token.
        let toks = vec![
            crate::lexer::Token {
                tok: crate::lexer::Tok::Ident("f".into()),
                line: 1,
                col: 1,
            },
            crate::lexer::Token {
                tok: crate::lexer::Tok::LParen,
                line: 1,
                col: 2,
            },
            crate::lexer::Token {
                tok: crate::lexer::Tok::Ident("x".into()),
                line: 1,
                col: 3,
            },
        ];
        let result = std::panic::catch_unwind(|| Parser::new(toks).parse_program());
        assert!(result.is_ok(), "truncated token stream must not panic");
        assert!(result.unwrap().is_err(), "truncated call must be rejected");
    }

    #[test]
    fn reject_control_flow_outside_function_or_loop() {
        for src in [
            "return 1\n",
            "break\n",
            "continue\n",
            "if true:\n    return 1\n",
        ] {
            assert!(
                crate::parse_program(src).is_err(),
                "top-level control flow should be rejected: {src:?}"
            );
        }
        assert!(crate::parse_program("while true:\n    break\n").is_ok());
    }

    // `;` is a statement separator (lexes to Newline), so these stay valid.
    // Compound statements remain self-terminating. Guards against over-rejection.
    #[test]
    fn stmt_ends() {
        let good = [
            "fn main():\n    print(1); print(2)\n",
            "fn main():\n    print(1);\n",
            "fn f(n: i64):\n    if n > 0:\n        return n\n    else:\n        return 0\n",
            "fn main():\n    for i in 0..3:\n        print(i)\n",
            "fn main():\n    let x = 1\n    x += 5\n",
        ];
        for src in good {
            assert!(
                crate::parse_program(src).is_ok(),
                "should accept valid stmt end: {src:?}"
            );
        }
    }

    // Leading dots on an import set the relative `level`: 0 = absolute, 1 = .x,
    // 2 = ..x, 3 = ...pkg.x. `from .x import y` carries level too.
    #[test]
    fn import_levels() {
        let cases = [
            ("import foo\n", 0u8, "foo"),
            ("import .foo\n", 1, "foo"),
            ("import ..foo\n", 2, "foo"),
            ("import ...pkg.foo\n", 3, "pkg.foo"),
            ("from .foo import bar\n", 1, "foo"),
            ("from ..pkg.foo import bar\n", 2, "pkg.foo"),
        ];
        for (src, lvl, module) in cases {
            let prog = crate::parse_program(src).unwrap();
            let imp = prog
                .iter()
                .find_map(|it| match it {
                    crate::ast::Item::Import(i) => Some(i),
                    _ => None,
                })
                .expect("an import");
            assert_eq!(imp.level, lvl, "level for {src:?}");
            assert_eq!(imp.module, module, "module for {src:?}");
        }
    }

    // A param's `= expr` is recorded as its default; bare params have none.
    #[test]
    fn param_defaults() {
        let prog = crate::parse_program("fn f(a, b=10, c=\"x\"):\n    return a\n").unwrap();
        let f = prog
            .iter()
            .find_map(|it| match it {
                crate::ast::Item::Fn(f) => Some(f),
                _ => None,
            })
            .expect("a fn");
        assert!(f.params[0].default.is_none(), "a has no default");
        assert!(f.params[1].default.is_some(), "b has a default");
        assert!(f.params[2].default.is_some(), "c has a default");
    }

    // `match` lowers to a Stmt::If: first case is the cond/then, the rest elifs,
    // a trailing `_` is the else.
    #[test]
    fn match_lowers_to_if() {
        let prog = crate::parse_program(
            "fn f(n):\n    match n:\n        case 1:\n            return 10\n        case 2, 3:\n            return 20\n        case _:\n            return 0\n",
        )
        .unwrap();
        let f = prog
            .iter()
            .find_map(|it| match it {
                crate::ast::Item::Fn(f) => Some(f),
                _ => None,
            })
            .expect("a fn");
        let has_if = f
            .body
            .iter()
            .any(|s| matches!(s, crate::ast::Stmt::If { elifs, els, .. } if elifs.len() == 1 && els.is_some()));
        assert!(
            has_if,
            "match should lower to an if/elif/else: {:?}",
            f.body
        );
    }

    #[test]
    fn unguarded_wildcard_rejects_following_case_without_panicking() {
        let result = std::panic::catch_unwind(|| {
            crate::parse_program(
                "fn f(n):\n    match n:\n        case _:\n            return 0\n        case 1:\n            return 1\n",
            )
        });
        assert!(result.is_ok(), "wildcard followed by case must not panic");
        assert!(
            result.unwrap().is_err(),
            "case after wildcard must be rejected"
        );
    }

    // A non-trivial subject is bound to a `#m` temp before the lowered if.
    #[test]
    fn match_binds_subject_temp() {
        let prog =
            crate::parse_program("fn f(xs):\n    match xs.len():\n        case 0:\n            return 1\n        case _:\n            return 2\n")
                .unwrap();
        let f = prog
            .iter()
            .find_map(|it| match it {
                crate::ast::Item::Fn(f) => Some(f),
                _ => None,
            })
            .expect("a fn");
        let binds = f
            .body
            .iter()
            .any(|s| matches!(s, crate::ast::Stmt::Let { name, .. } if name.starts_with("#m")));
        assert!(binds, "subject should be bound to a #m temp: {:?}", f.body);
    }

    // `let a, b = e` lowers to a #d temp plus one indexed let per name.
    #[test]
    fn destructure_let() {
        let prog = crate::parse_program("fn f(p):\n    let a, b = p\n    return a\n").unwrap();
        let f = prog
            .iter()
            .find_map(|it| match it {
                crate::ast::Item::Fn(f) => Some(f),
                _ => None,
            })
            .expect("a fn");
        let temps = f
            .body
            .iter()
            .filter(|s| matches!(s, crate::ast::Stmt::Let { name, .. } if name.starts_with("#d")))
            .count();
        let named = f
            .body
            .iter()
            .filter(
                |s| matches!(s, crate::ast::Stmt::Let { name, .. } if name == "a" || name == "b"),
            )
            .count();
        assert_eq!(temps, 1, "one #d temp: {:?}", f.body);
        assert_eq!(named, 2, "a and b bound: {:?}", f.body);
    }

    // `for a, b in xs:` lowers to a for over a #d temp with element binds inside.
    #[test]
    fn destructure_for() {
        let prog =
            crate::parse_program("fn f(xs):\n    for a, b in xs:\n        print(a)\n").unwrap();
        let f = prog
            .iter()
            .find_map(|it| match it {
                crate::ast::Item::Fn(f) => Some(f),
                _ => None,
            })
            .expect("a fn");
        let ok = f.body.iter().any(|s| matches!(
            s,
            crate::ast::Stmt::For { var, body, .. }
                if var.starts_with("#d")
                    && body.iter().filter(|b| matches!(b, crate::ast::Stmt::Let { .. })).count() >= 2
        ));
        assert!(ok, "for should destructure via #d temp: {:?}", f.body);
    }

    // enum emits Item::Enum; typecheck::lower_enums rewrites NAME.Variant to "NAME.Variant".
    #[test]
    fn enum_variant_to_string() {
        let mut prog = crate::parse_program(
            "enum Color:\n    Red\n    Green\nfn f():\n    return Color.Green\n",
        )
        .unwrap();
        let enums = prog
            .iter()
            .filter(|it| matches!(it, crate::ast::Item::Enum(_)))
            .count();
        assert_eq!(enums, 1, "one enum AST item: {prog:?}");
        crate::typecheck::lower_enums(&mut prog).unwrap();
        let fns = prog
            .iter()
            .filter(|it| matches!(it, crate::ast::Item::Fn(_)))
            .count();
        assert_eq!(fns, 1, "one fn after lowering: {prog:?}");
        let f = prog
            .iter()
            .find_map(|it| match it {
                crate::ast::Item::Fn(f) => Some(f),
                _ => None,
            })
            .unwrap();
        let ok = f.body.iter().any(|s| {
            matches!(
                s,
                crate::ast::Stmt::Return(Some(crate::ast::Expr::Str(s))) if &**s == "Color.Green"
            )
        });
        assert!(
            ok,
            "Color.Green should be the string discriminant: {:?}",
            f.body
        );
    }

    // Referencing a variant that was not declared is a parse error.
    #[test]
    fn enum_unknown_variant_errors() {
        let r = crate::parse_program("enum C:\n    Red\nfn f():\n    return C.Blue\n");
        assert!(r.is_err(), "unknown variant should error");
    }

    #[test]
    fn bitwise_precedence_and_compound_ops() {
        use crate::ast::{BinOp, Expr, Item, Stmt, UnOp};
        let prog = crate::parse_program(
            "fn f(x):\n    let a = x & 1 == 0\n    let b = ~1 & 0xFF\n    let c = 1 << 2 + 1\n    mut y = x\n    y &= 3; y |= 4; y ^= 1; y <<= 2; y >>= 1; y %= 5\n    return a\n",
        )
        .unwrap();
        let f = prog
            .iter()
            .find_map(|it| match it {
                Item::Fn(f) => Some(f),
                _ => None,
            })
            .unwrap();
        let find_let = |name: &str| {
            f.body
                .iter()
                .find_map(|s| match s {
                    Stmt::Let { name: n, value, .. } if n == name => Some(value),
                    _ => None,
                })
                .unwrap()
        };
        assert!(matches!(
            find_let("a"),
            Expr::Binary {
                op: BinOp::Eq,
                lhs,
                ..
            } if matches!(lhs.as_ref(), Expr::Binary { op: BinOp::BitAnd, .. })
        ));
        assert!(matches!(
            find_let("b"),
            Expr::Binary {
                op: BinOp::BitAnd,
                lhs,
                ..
            } if matches!(lhs.as_ref(), Expr::Unary { op: UnOp::BitNot, .. })
        ));
        assert!(matches!(
            find_let("c"),
            Expr::Binary {
                op: BinOp::Shl,
                rhs,
                ..
            } if matches!(rhs.as_ref(), Expr::Binary { op: BinOp::Add, .. })
        ));
    }

    #[test]
    fn const_and_unsafe_block_parse_and_spans() {
        use crate::ast::{Item, Stmt};
        let src = "const FLAGS: int = 0x10 | 0x01\nunsafe:\n    let p = 1\nfn f():\n    unsafe:\n        return FLAGS\n";
        let (prog, decls) = parse_spanned(src).unwrap();
        assert!(prog.iter().any(|it| matches!(it, Item::Const { name, .. } if name == "FLAGS")));
        assert!(prog
            .iter()
            .any(|it| matches!(it, Item::Stmt(Stmt::Unsafe(_)))));
        assert!(decls
            .iter()
            .any(|d| d.kind == DeclKind::Const && d.name == "FLAGS"));
    }

    #[test]
    fn array_types_packed_deref_and_layout_intrinsics() {
        use crate::ast::{ArrayLen, Expr, Item, Stmt, Type};
        let src = "\
repr(C, packed) struct Hdr:
    magic: u16
    vals: [u32; 4]
    buf: [u8; CAP]
fn f(p: *u32) -> int:
    unsafe:
        *p = 7
        *p += 1
        return sizeof(Hdr) + alignof([u16; 3]) + offsetof(Hdr, vals) + *p
";
        let prog = crate::parse_program(src).unwrap();
        let st = prog
            .iter()
            .find_map(|it| match it {
                Item::Struct(s) if s.name == "Hdr" => Some(s),
                _ => None,
            })
            .unwrap();
        assert!(st.repr_c && st.packed);
        assert!(matches!(
            &st.fields[1].ty,
            Type::Array(inner, ArrayLen::Lit(4)) if matches!(inner.as_ref(), Type::Named(n) if n == "u32")
        ));
        assert!(matches!(
            &st.fields[2].ty,
            Type::Array(_, ArrayLen::Const(c)) if c == "CAP"
        ));
        let f = prog
            .iter()
            .find_map(|it| match it {
                Item::Fn(f) if f.name == "f" => Some(f),
                _ => None,
            })
            .unwrap();
        let dbg = format!("{:?}", f.body);
        assert!(dbg.contains("DerefAssign"));
        assert!(dbg.contains("SizeOf"));
        assert!(dbg.contains("AlignOf"));
        assert!(dbg.contains("OffsetOf"));
        assert!(matches!(f.body.iter().find_map(|s| match s {
            Stmt::Unsafe(b) => b.iter().find_map(|bs| match bs {
                Stmt::Return(Some(e)) => Some(e),
                _ => None,
            }),
            _ => None,
        }), Some(Expr::Binary { .. })));
    }

    #[test]
    fn parses_pub_visibility_and_keeps_ident_compat() {
        use crate::ast::Item;
        let src = r#"
pub const MAX: int = 10
pub static mut COUNTER: int = 0

@nogc
pub fn fast_add(a: i64, b: i64) -> i64:
    return a + b

pub @inline fn helper(x):
    return x + 1

pub struct Boxed:
    val: int

impl Boxed:
    pub fn get(self):
        return self.val

pub enum Kind:
    A
    B

fn main():
    let pub = 42
    print(pub)
"#;
        let prog = crate::parse_program(src).unwrap();
        assert!(prog.iter().any(|it| matches!(it, Item::Const { name, is_pub: true, .. } if name == "MAX")));
        assert!(prog.iter().any(|it| matches!(it, Item::Static { name, is_pub: true, .. } if name == "COUNTER")));
        assert!(prog.iter().any(|it| matches!(it, Item::Fn(f) if f.name == "fast_add" && f.is_pub && f.has_attr("nogc"))));
        assert!(prog.iter().any(|it| matches!(it, Item::Fn(f) if f.name == "helper" && f.is_pub && f.has_attr("inline"))));
        assert!(prog.iter().any(|it| matches!(it, Item::Struct(s) if s.name == "Boxed" && s.is_pub)));
        assert!(prog.iter().any(|it| matches!(it, Item::Fn(f) if f.name == "main" && !f.is_pub)));
    }
}
