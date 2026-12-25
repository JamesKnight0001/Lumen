//! Recursive-descent parser with a Pratt (precedence-climbing) expression core.
//! Statements use the layout tokens from the lexer: a `:` header followed by an
//! indented block, or a single inline statement. It also sprinkles SrcLine
//! markers into the AST so later errors can point at the right source line.
use crate::ast::*;
use crate::lexer::{Tok, Token};

mod items;
mod local_consts;
mod statements;
mod expressions;
mod comprehension;
mod short_forms;
mod unpacking;
mod mistakes;
mod enums;
mod foreign_types;
pub(crate) mod lambda_types;
mod list_patterns;
mod top_consts;
mod type_names;
pub use type_names::UnknownType;
mod fstring;
mod session;
pub use session::Session;
use enums::*;
use fstring::*;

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
    /// Whether `return`, or `break` and `continue`, can stand here.
    in_fn: bool,
    /// Inside a `@nogc` or `extern "C"` function.
    low_level: bool,
    in_loop: bool,
    /// Names of the top level and what they are, without those of items with
    /// attributes: `@cfg` can choose one of several.
    named: Vec<(String, &'static str)>,
    /// The other modules of `import a, b`.
    more_items: Vec<Item>,
    /// Where the last `x in xs` ended, and its operator.
    member_end: Option<(usize, usize)>,
    // enum NAME { variants }: collected during parse, then a post-parse pass
    // rewrites `NAME.Variant` to the discriminant string "NAME.Variant".
    enums: EnumMap,
    /// The constants of the open blocks of functions.
    local_consts: Vec<String>,
    // Current parse_bp recursion depth. Recursive-descent parsing without a
    // bound lets a pathological source file (e.g. 200k open parens) overflow
    // the native stack and abort the process with no diagnostic. The guard
    // turns that into an ordinary parse error (ROB-1).
    depth: usize,
    /// The names of types (positions in `toks`) and of type parameters.
    type_names: Vec<usize>,
    type_params: Vec<String>,
    unknown_types: Vec<UnknownType>,
    /// The earlier inputs of an interactive session.
    session: Option<Session>,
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
            in_fn: false,
            low_level: false,
            in_loop: false,
            named: Vec::new(),
            more_items: Vec::new(),
            member_end: None,
            enums: std::collections::HashMap::new(),
            local_consts: Vec::new(),
            depth: 0,
            type_names: Vec::new(),
            type_params: Vec::new(),
            unknown_types: Vec::new(),
            session: None,
        }
    }

    // Enable span collection (tooling). Returns collected decls after parsing.
    /// After parsing. In an interactive session, an earlier line can have them.
    pub fn take_unknown_types(&mut self) -> Vec<UnknownType> {
        std::mem::take(&mut self.unknown_types)
    }

    pub fn new_spanned(toks: Vec<Token>) -> Self {
        Parser {
            toks,
            pos: 0,
            decls: Some(Vec::new()),
            cur_parent: None,
            mprelude: Vec::new(),
            mtemp: 0,
            in_fn: false,
            low_level: false,
            in_loop: false,
            named: Vec::new(),
            more_items: Vec::new(),
            member_end: None,
            enums: std::collections::HashMap::new(),
            local_consts: Vec::new(),
            depth: 0,
            type_names: Vec::new(),
            type_params: Vec::new(),
            unknown_types: Vec::new(),
            session: None,
        }
    }

    /// Whether an error is about the end of the tokens.
    pub(crate) fn is_at_end(&self) -> bool {
        self.toks[self.pos].tok == Tok::Eof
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
    /// `line N, col C` of the token at `idx`, for the start of an error.
    fn place(&self, idx: usize) -> String {
        let t = &self.toks[idx.min(self.toks.len() - 1)];
        // The end of a line or block has no text. What is missing there belongs
        // after the last token, not on the next line.
        if matches!(t.tok, Tok::Newline | Tok::Dedent | Tok::Eof) {
            if let Some(last) = self.toks[..idx.min(self.toks.len())].iter().rfind(|t| t.start > 0) {
                return format!("line {}, col {}", last.line, last.col);
            }
        }
        match t.start {
            0 => format!("line {}", t.line),
            c => format!("line {}, col {c}", t.line),
        }
    }
    /// The place of `t`, which `advance` just returned. `advance` stays on the
    /// end of the file.
    fn place_of(&self, t: &Tok) -> String {
        self.place(if *t == Tok::Eof { self.pos } else { self.pos.saturating_sub(1) })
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
                "{}: expected {}, found {}",
                self.place(self.pos),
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
            let help = match self.peek() {
                Tok::Comma => "; several values need brackets, as in `[a, b]`",
                Tok::Else => "; it starts a line of its own below its `if`, and a value is chosen with `a if x else b`",
                _ => "",
            };
            Err(format!(
                "{}: expected the end of the line, found {}{help}",
                self.place(self.pos),
                self.peek()
            ))
        }
    }

    pub fn parse_program(&mut self) -> PResult<Program> {
        self.parse_items().map_err(|error| mistakes::explain(&self.toks, self.pos, error))
    }

    fn parse_items(&mut self) -> PResult<Program> {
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
            items.append(&mut self.more_items);
            self.skip_newlines();
        }
        let mut items = self.with_earlier_items(items);
        // Rewrite every NAME.Variant access into its discriminant string.
        if !self.enums.is_empty() {
            for item in &items {
                if let Item::Struct(s) = item {
                    if let Some(info) = self.enums.get_mut(&s.name) {
                        info.functions.extend(s.methods.iter().map(|m| m.name.clone()));
                    }
                }
            }
            let mut err: Option<String> = None;
            for item in items.iter_mut() {
                rewrite_enum_item(item, &self.enums, &mut err);
            }
            if let Some(e) = err {
                return Err(e);
            }
        }
        self.check_type_names(&items)?;
        let earlier = self.session.as_ref().map(|s| s.variables.clone());
        top_consts::close(&mut items, earlier.unwrap_or_default())?;
        self.keep_items(&items);
        Ok(items)
    }

    fn comma_continues(&mut self, close: &Tok) -> bool {
        if !self.eat(&Tok::Comma) {
            return false;
        }
        !self.check(close)
    }

    fn ident(&mut self) -> PResult<String> {
        match self.advance() {
            Tok::Ident(s) => Ok(s),
            other => Err(ident_error(self.place_of(&other), &other)),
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
            other => Err(ident_error(self.place_of(&other), &other)),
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
    line: u32,
    /// `cond` holds the guard or a constant, so an error in it is of this line.
    guarded: bool,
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
            // The line of the guard. It stands here and not in front of the `if`,
            // where `typecheck` would take the rest of the chain for a default.
            let mut inner = vec![Stmt::SrcLine(arm.line)];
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
            let mut out = vec![Stmt::SrcLine(arm.line)];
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

impl Parser {
    fn parse_top(&mut self) -> PResult<Expr> {
        self.skip_newlines();
        let value = self.parse_expr()?;
        self.skip_newlines();
        if !self.check(&Tok::Eof) {
            return Err(format!(
                "{}: expected the end of the file, found {}; an operator is missing before it",
                self.place(self.pos),
                self.peek()
            ));
        }
        Ok(value)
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
fn ident_error(place: String, found: &Tok) -> String {
    match crate::lexer::keyword_spelling(found) {
        Some(k) => format!("{place}: `{k}` is a keyword and cannot be used as a name"),
        None => format!("{place}: expected a name, found {found}"),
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
            crate::lexer::Token::without_text(crate::lexer::Tok::Ident("f".into()), 1),
            crate::lexer::Token::without_text(crate::lexer::Tok::LParen, 1),
            crate::lexer::Token::without_text(crate::lexer::Tok::Ident("x".into()), 1),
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
            } if matches!(rhs.as_ref(), Expr::Binary { op: BinOp::Add | BinOp::AddAssign, .. })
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
