//! Lambda lifting. Hoists every lambda into a private top-level function,
//! turning its free variables into leading parameters and the lambda site into
//! a Closure (or a bare fn reference when there are no captures). The subtle
//! bit is the capture strategy: a variable that is both captured AND mutated is
//! "celled" (boxed in a one-element list) so the closure and its enclosing scope
//! share one mutable slot; everything else is captured by value.
use crate::ast::*;
use crate::nested_functions::{rename_self, runs_in_steps, take_async_mark, OUTER_SELF};
use std::collections::HashSet;

/// The text of a function as a value: `<fn area>`, or `<fn>` for one that the
/// source gives no name.
pub(crate) fn function_text(name: &str) -> String {
    match name.ends_with(LIFTED_SUFFIX) {
        true => "<fn>".into(),
        false => format!("<fn {}>", crate::imports::source_name(name)),
    }
}

pub(crate) const LIFTED_SUFFIX: &str = ".closure";

pub fn lift_program(prog: &mut Program) {
    Lifter::default().program(prog, HashSet::new(), &mut HashSet::new(), false);
}

/// Moves only the nested functions out that `await` or `yield`, for
/// `async_lower.rs`. The others stay as they are, with the shared cells of the
/// function around them.
pub(crate) fn lift_stepping(prog: &mut Program) {
    let mut lifter = Lifter { only_stepping: true, ..Lifter::default() };
    lifter.program(prog, HashSet::new(), &mut HashSet::new(), false);
}

/// A prompt can introduce a new function or mutate a captured binding at any
/// later submission. Keep generated names unique and shared cells alive for
/// the duration of the REPL.
#[derive(Default)]
pub struct ReplLifter {
    lifter: Lifter,
    cells: HashSet<String>,
    /// Builtin names that earlier submissions defined.
    pub names: crate::builtin_names::UserNames,
    /// The parameters of the functions that earlier submissions defined.
    pub(crate) signatures: crate::call_args::Signatures,
    /// Imports of earlier submissions, with the directory they start from.
    imports: Vec<(ImportDef, std::path::PathBuf)>,
    /// Module variables that are set up already.
    statics: HashSet<String>,
    /// Functions and variables that earlier submissions defined.
    pub(crate) defined: HashSet<String>,
    /// The types and constants of earlier submissions.
    pub session: crate::parser::Session,
}

impl ReplLifter {
    /// Put the imports of earlier submissions ahead of this one.
    pub fn add_imports(&self, prog: &mut Program, base: &std::path::Path) {
        let usable = |(imp, from): &&(ImportDef, std::path::PathBuf)| {
            from == base || imp.level == 0 && crate::builtins::is_module(&imp.module)
        };
        let earlier = self.imports.iter().filter(usable);
        let earlier: Vec<Item> = earlier.map(|(imp, _)| Item::Import(imp.clone())).collect();
        prog.splice(0..0, earlier);
    }

    /// Keep the imports of a submission that compiled. A name that it defines
    /// no longer means what was imported.
    pub fn keep_imports(&mut self, submission: &mut Program, base: &std::path::Path) {
        let mut defined = HashSet::new();
        crate::shadow::for_each_top_level_binding(submission, &mut |n| {
            defined.insert(n.to_string());
        });
        for item in submission.iter() {
            match item {
                Item::Fn(f) => {
                    defined.insert(f.name.clone());
                }
                Item::Struct(s) => {
                    defined.insert(s.name.clone());
                }
                _ => {}
            }
        }
        for item in submission.iter() {
            if let Item::Import(imp) = item {
                let mut imp = imp.clone();
                imp.line = 0;
                let entry = (imp, base.to_path_buf());
                self.imports.retain(|e| *e != entry);
                self.imports.push(entry);
            }
        }
        self.imports.retain_mut(|(imp, _)| {
            if imp.names.is_empty() {
                let last = imp.module.rsplit('.').next().unwrap_or_default();
                let local = imp.alias.as_deref().unwrap_or(last);
                return imp.wildcard || !defined.contains(local);
            }
            let aliases = &imp.name_aliases;
            imp.names.retain(|n| {
                let alias = aliases.iter().find(|(from, _)| from == n);
                !defined.contains(alias.map_or(n, |(_, to)| to))
            });
            !imp.names.is_empty()
        });
        self.defined.extend(defined);
    }

    /// Drop the module variables that an earlier submission set up, so they
    /// keep their values.
    pub fn keep_statics(&mut self, prog: &mut Program) {
        prog.retain(|item| match item {
            Item::Static { name, .. } if self.session.statics.contains(name) => false,
            Item::Static { name, .. } if crate::imports::source_name(name) != name => self.statics.insert(name.clone()),
            _ => true,
        });
    }

    pub fn lift_submission(&mut self, prog: &mut Program, bindings: HashSet<String>) {
        // A branch or failed initializer may never have produced its local.
        self.cells.retain(|name| bindings.contains(name));
        self.lifter.program(prog, bindings, &mut self.cells, true);
    }
}

#[derive(Default)]
struct Lifter {
    /// See `lift_stepping`.
    only_stepping: bool,
    counter: u64,
    comprehension: u64,
    /// The line of the statement that is being read.
    line: u32,
    generated: Vec<FnDef>,
    visible: HashSet<String>,
}

impl Lifter {
    fn program(
        &mut self,
        prog: &mut Program,
        previous: HashSet<String>,
        cells: &mut HashSet<String>,
        interactive: bool,
    ) {
        for item in prog.iter_mut() {
            match item {
                Item::Fn(f) => self.process_unit(&mut f.body, &f.params, &[], &HashSet::new()),
                Item::Struct(s) => {
                    for m in &mut s.methods {
                        self.process_unit(&mut m.body, &m.params, &[], &HashSet::new());
                    }
                }
                Item::Static { value, .. } => self.lift_expr(value, &HashSet::new()),
                _ => {}
            }
        }

        let mut scope = Scope::default();
        for item in prog.iter() {
            if let Item::Stmt(s) = item {
                scope.stmt(s);
            }
        }
        scope.bindings.extend(previous.iter().cloned());
        let mut prologue = Vec::new();
        for name in scope.captured.intersection(&scope.bindings) {
            if interactive || scope.assigned.contains(name) {
                let newly_celled = cells.insert(name.clone());
                if newly_celled && previous.contains(name) {
                    // The earlier submission stored a scalar. Promote it before
                    // the first capture so later assignments update the same slot.
                    prologue.push(Item::Stmt(box_binding(name)));
                }
            }
        }
        self.visible = previous;
        let mut i = 0usize;
        while i < prog.len() {
            if let Item::Stmt(s) = &mut prog[i] {
                if !cells.is_empty() {
                    if let Stmt::Let { name, value, .. } = s {
                        if cells.contains(name) && is_self_rec_lambda(name, value) {
                            cell_expr(value, cells);
                            let rhs = std::mem::replace(value, Expr::List(vec![Expr::Nil]));
                            let assign = Item::Stmt(Stmt::Assign {
                                target: cell_index(name),
                                value: rhs,
                            });
                            prog.insert(i + 1, assign);
                            if let Item::Stmt(st) = &mut prog[i] {
                                self.lift_stmt(st, cells);
                            }
                            if let Item::Stmt(st2) = &mut prog[i + 1] {
                                self.lift_stmt(st2, cells);
                            }
                            i += 2;
                            continue;
                        }
                    }
                    cell_stmt(s, cells);
                }
                self.lift_stmt(s, cells);
            }
            i += 1;
        }
        self.visible.clear();
        prog.splice(0..0, prologue);
        prog.extend(self.generated.drain(..).map(Item::Fn));
    }

    fn fresh_name(&mut self) -> String {
        // A dot is valid in both native symbol formats and cannot occur in
        // a Lumen identifier, including identifiers in future REPL inputs.
        let n = self.counter;
        self.counter += 1;
        let kind = if self.only_stepping { "stepping" } else { "lambda" };
        format!("__{kind}_{n}{LIFTED_SUFFIX}")
    }

    fn process_unit(
        &mut self,
        body: &mut Vec<Stmt>,
        params: &[Param],
        captures: &[String],
        outer_cells: &HashSet<String>,
    ) {
        let mut scope = Scope::default();
        for s in body.iter() {
            scope.stmt(s);
        }
        scope.bindings.extend(params.iter().map(|p| p.name.clone()));
        let mut cells: HashSet<_> = scope
            .captured
            .intersection(&scope.assigned)
            .filter(|n| scope.bindings.contains(*n))
            .cloned()
            .collect();
        cells.extend(
            captures
                .iter()
                .filter(|n| outer_cells.contains(*n))
                .cloned(),
        );

        if !cells.is_empty() {
            cell_block(body, &cells);
            // Captured parameters arrive as scalars. Insert the prologue after
            // rewriting reads so its own input is never indexed.
            let prologue = params
                .iter()
                .filter(|p| p.name != "self" && cells.contains(&p.name))
                .map(|p| box_binding(&p.name));
            body.splice(0..0, prologue);
        }
        // Only bindings reached before a closure literal can be captured there.
        let outer = std::mem::take(&mut self.visible);
        self.visible.extend(params.iter().map(|p| p.name.clone()));
        self.visible.extend(captures.iter().cloned());
        self.lift_block(body, &cells);
        self.visible = outer;
    }

    fn lift_block(&mut self, body: &mut [Stmt], celled: &HashSet<String>) {
        for s in body.iter_mut() {
            self.lift_stmt(s, celled);
        }
    }

    fn lift_stmt(&mut self, s: &mut Stmt, celled: &HashSet<String>) {
        match s {
            Stmt::Let { name, value, .. } => {
                self.lift_expr(value, celled);
                self.visible.insert(name.clone());
            }
            Stmt::Assign { target, value } => {
                self.lift_expr(target, celled);
                self.lift_expr(value, celled);
            }
            Stmt::DerefAssign { ptr, value } => {
                self.lift_expr(ptr, celled);
                self.lift_expr(value, celled);
            }
            Stmt::ExprStmt(e) | Stmt::Return(Some(e)) | Stmt::Yield(Some(e)) => self.lift_expr(e, celled),
            Stmt::Return(None) | Stmt::Yield(None) => {}
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                self.lift_expr(cond, celled);
                let before = self.visible.clone();
                self.lift_block(then, celled);
                let mut after = HashSet::new();
                for (c, b) in elifs.iter_mut() {
                    after.extend(self.visible.drain());
                    self.visible.clone_from(&before);
                    self.lift_expr(c, celled);
                    self.lift_block(b, celled);
                }
                if let Some(b) = els {
                    after.extend(self.visible.drain());
                    self.visible.clone_from(&before);
                    self.lift_block(b, celled);
                }
                self.visible.extend(after);
            }
            Stmt::While { cond, body } => {
                self.lift_expr(cond, celled);
                self.lift_block(body, celled);
            }
            Stmt::For { var, iter, body } => {
                self.lift_expr(iter, celled);
                self.visible.insert(var.clone());
                self.lift_block(body, celled);
            }
            Stmt::Try {
                body,
                catch_var,
                catch_body,
            } => {
                self.lift_block(body, celled);
                self.visible.insert(catch_var.clone());
                self.lift_block(catch_body, celled);
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                for s in body {
                    self.lift_stmt(s, celled);
                }
            }
            Stmt::Raise(e) => self.lift_expr(e, celled),
            Stmt::SrcLine(n) => self.line = *n,
            Stmt::Break | Stmt::Continue => {}
        }
    }

    fn lift_expr(&mut self, e: &mut Expr, celled: &HashSet<String>) {
        match e {
            Expr::Unary { expr, .. } | Expr::Deref(expr) | Expr::Await(expr) => {
                self.lift_expr(expr, celled)
            }
            Expr::Binary { lhs, rhs, .. } => {
                self.lift_expr(lhs, celled);
                self.lift_expr(rhs, celled);
            }
            Expr::Call { callee, args } => {
                self.lift_expr(callee, celled);
                for a in args.iter_mut() {
                    self.lift_expr(a, celled);
                }
            }
            Expr::NamedCall { callee, args } => {
                self.lift_expr(callee, celled);
                for (_, a) in args.iter_mut() {
                    self.lift_expr(a, celled);
                }
            }
            Expr::Method { obj, args, .. } => {
                self.lift_expr(obj, celled);
                for a in args.iter_mut() {
                    self.lift_expr(a, celled);
                }
            }
            Expr::Field { obj, .. } => self.lift_expr(obj, celled),
            Expr::Index { obj, index } => {
                self.lift_expr(obj, celled);
                self.lift_expr(index, celled);
            }
            Expr::List(xs) => {
                for x in xs.iter_mut() {
                    self.lift_expr(x, celled);
                }
            }
            Expr::Map(kvs) => {
                for (k, v) in kvs.iter_mut() {
                    self.lift_expr(k, celled);
                    self.lift_expr(v, celled);
                }
            }
            Expr::Range { lo, hi } => {
                self.lift_expr(lo, celled);
                self.lift_expr(hi, celled);
            }
            Expr::FStr(parts) => {
                for p in parts.iter_mut() {
                    if let FStrPart::Expr(pe) = p {
                        self.lift_expr(pe, celled);
                    }
                }
            }
            Expr::IfElse { cond, then, els } => {
                self.lift_expr(cond, celled);
                self.lift_expr(then, celled);
                self.lift_expr(els, celled);
            }
            Expr::Slice { obj, lo, hi } => {
                self.lift_expr(obj, celled);
                for bound in [lo, hi].into_iter().flatten() {
                    self.lift_expr(bound, celled);
                }
            }
            Expr::ListComp {
                elem,
                var,
                iter,
                cond,
            } => {
                self.lift_expr(iter, celled);
                let added = self.visible.insert(var.clone());
                let mut inner_cells = celled.clone();
                inner_cells.remove(var);
                self.lift_expr(elem, &inner_cells);
                if let Some(c) = cond {
                    self.lift_expr(c, &inner_cells);
                }
                if added {
                    self.visible.remove(var);
                }
                // A comprehension binds its own variable even when the
                // surrounding frame uses that name for a shared closure cell.
                // Lower to a private loop slot before the native for-loop pass.
                if !var.starts_with('#') && !self.only_stepping {
                    let name = format!("#comp{}", self.comprehension);
                    self.comprehension += 1;
                    crate::opt::rename_binder(elem, var, &name);
                    if let Some(c) = cond {
                        crate::opt::rename_binder(c, var, &name);
                    }
                    *var = name;
                }
            }
            Expr::Lambda { params, body } => {
                let line = self.line;
                let mut captures = lambda_free_vars(params, body);
                captures.retain(|n| self.visible.contains(n));
                let mut lifted_body = std::mem::take(body);
                let stepping = runs_in_steps(&lifted_body);
                let is_async = take_async_mark(&mut lifted_body);
                let mut values: Vec<_> = captures.iter().cloned().map(Expr::Ident).collect();
                if let (true, Some(i)) = (stepping, captures.iter().position(|n| n == "self")) {
                    rename_self(&mut lifted_body);
                    captures[i] = OUTER_SELF.into();
                    values[i] = Expr::SelfExpr;
                }
                let mut fn_params: Vec<_> = captures.iter().cloned().map(dynamic_param).collect();
                let params: Vec<_> = std::mem::take(params)
                    .into_iter()
                    .map(dynamic_param)
                    .collect();
                self.process_unit(&mut lifted_body, &params, &captures, celled);
                if self.only_stepping && !stepping {
                    let params = params.into_iter().map(|p| p.name).collect();
                    *e = Expr::Lambda { params, body: lifted_body };
                    return;
                }
                fn_params.extend(params);

                let name = self.fresh_name();
                let def = FnDef {
                    name: name.clone(),
                    type_params: Vec::new(),
                    params: fn_params,
                    ret: Type::Unknown,
                    body: lifted_body,
                    exported: false,
                    is_pub: false,
                    is_method: false,
                    is_unsafe: false,
                    fallible: false,
                    attrs: vec![Attr {
                        name: CLOSURE_LINE.into(),
                        arg: Some(line.to_string()),
                    }],
                    abi: None,
                    is_async,
                    line,
                };
                self.generated.push(def);

                if captures.is_empty() {
                    // No captures: just a named top-level fn, refer to it by name.
                    *e = Expr::Ident(name);
                } else {
                    *e = Expr::Closure {
                        fn_name: name,
                        captures: values,
                    };
                }
            }
            Expr::Closure { captures, .. } => {
                for c in captures {
                    self.lift_expr(c, celled);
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
            | Expr::SizeOf(_)
            | Expr::AlignOf(_)
            | Expr::OffsetOf { .. } => {}
            Expr::AddrOf(expr) | Expr::Cast { expr, .. } | Expr::TypeApp { callee: expr, .. } => {
                self.lift_expr(expr, celled)
            }
            Expr::InlineAsm { inputs, .. } => {
                for a in inputs {
                    self.lift_expr(a, celled);
                }
            }
        }
    }
}

fn dynamic_param(name: String) -> Param {
    Param {
        name,
        ty: Type::Dynamic,
        default: None,
        is_restrict: false,
        is_rest: false,
    }
}

fn box_binding(name: &str) -> Stmt {
    Stmt::Assign {
        target: Expr::Ident(name.to_string()),
        value: Expr::List(vec![Expr::Ident(name.to_string())]),
    }
}

// A celled variable lives as the single element of a one-element list, so every
// read/write of `x` becomes `x[0]`. This gives the closure and outer scope a
// shared, mutable box without a dedicated cell type in the runtime.
fn cell_index(name: &str) -> Expr {
    Expr::Index {
        obj: Box::new(Expr::Ident(name.to_string())),
        index: Box::new(Expr::Int(0)),
    }
}

fn is_self_rec_lambda(name: &str, value: &Expr) -> bool {
    matches!(value, Expr::Lambda { params, body } if lambda_free_vars(params, body).iter().any(|s| s == name))
}

fn cell_block(body: &mut Vec<Stmt>, celled: &HashSet<String>) {
    let mut i = 0usize;
    while i < body.len() {
        if let Stmt::Let { name, value, .. } = &mut body[i] {
            if celled.contains(name) && is_self_rec_lambda(name, value) {
                cell_expr(value, celled);
                let rhs = std::mem::replace(value, Expr::List(vec![Expr::Nil]));
                let assign = Stmt::Assign {
                    target: cell_index(name),
                    value: rhs,
                };
                body.insert(i + 1, assign);
                i += 2;
                continue;
            }
        }
        cell_stmt(&mut body[i], celled);
        i += 1;
    }
}

fn cell_stmt(s: &mut Stmt, celled: &HashSet<String>) {
    match s {
        Stmt::Let { name, value, .. } => {
            cell_expr(value, celled);
            if celled.contains(name) {
                let init = std::mem::replace(value, Expr::Nil);
                *value = Expr::List(vec![init]);
            }
        }
        Stmt::Assign { target, value } => {
            cell_expr(value, celled);

            cell_expr(target, celled);
        }
        Stmt::DerefAssign { ptr, value } => {
            cell_expr(ptr, celled);
            cell_expr(value, celled);
        }
        Stmt::ExprStmt(e) | Stmt::Return(Some(e)) | Stmt::Yield(Some(e)) => cell_expr(e, celled),
        Stmt::Return(None) | Stmt::Yield(None) => {}
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            cell_expr(cond, celled);
            cell_block(then, celled);
            for (c, b) in elifs.iter_mut() {
                cell_expr(c, celled);
                cell_block(b, celled);
            }
            if let Some(b) = els {
                cell_block(b, celled);
            }
        }
        Stmt::While { cond, body } => {
            cell_expr(cond, celled);
            cell_block(body, celled);
        }
        Stmt::For { var, iter, body } => {
            cell_expr(iter, celled);
            cell_block(body, celled);
            if celled.contains(var) {
                body.insert(0, box_binding(var));
            }
        }
        Stmt::Try {
            body,
            catch_var,
            catch_body,
        } => {
            cell_block(body, celled);
            cell_block(catch_body, celled);
            if celled.contains(catch_var) {
                catch_body.insert(0, box_binding(catch_var));
            }
        }
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
            cell_block(body, celled);
        }
        Stmt::Raise(e) => cell_expr(e, celled),
        Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {}
    }
}

fn cell_expr(e: &mut Expr, celled: &HashSet<String>) {
    match e {
        Expr::Ident(n) => {
            if celled.contains(n) {
                *e = cell_index(n);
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
        | Expr::SelfExpr => {}
        Expr::Unary { expr, .. }
        | Expr::Deref(expr)
        | Expr::AddrOf(expr)
        | Expr::Await(expr)
        | Expr::Cast { expr, .. } => cell_expr(expr, celled),
        Expr::InlineAsm { inputs, .. } => {
            for a in inputs.iter_mut() {
                cell_expr(a, celled);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            cell_expr(lhs, celled);
            cell_expr(rhs, celled);
        }
        Expr::Call { callee, args } => {
            cell_expr(callee, celled);
            for a in args.iter_mut() {
                cell_expr(a, celled);
            }
        }
        Expr::NamedCall { callee, args } => {
            cell_expr(callee, celled);
            for (_, a) in args.iter_mut() {
                cell_expr(a, celled);
            }
        }
        Expr::Method { obj, args, .. } => {
            cell_expr(obj, celled);
            for a in args.iter_mut() {
                cell_expr(a, celled);
            }
        }
        Expr::Field { obj, .. } => cell_expr(obj, celled),
        Expr::Index { obj, index } => {
            cell_expr(obj, celled);
            cell_expr(index, celled);
        }
        Expr::List(xs) => {
            for x in xs.iter_mut() {
                cell_expr(x, celled);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs.iter_mut() {
                cell_expr(k, celled);
                cell_expr(v, celled);
            }
        }
        Expr::Range { lo, hi } => {
            cell_expr(lo, celled);
            cell_expr(hi, celled);
        }
        Expr::IfElse { cond, then, els } => {
            cell_expr(cond, celled);
            cell_expr(then, celled);
            cell_expr(els, celled);
        }
        Expr::ListComp {
            elem,
            var,
            iter,
            cond,
        } => {
            cell_expr(iter, celled);
            let mut inner = celled.clone();
            inner.remove(var);
            cell_expr(elem, &inner);
            if let Some(c) = cond {
                cell_expr(c, &inner);
            }
        }
        Expr::Slice { obj, lo, hi } => {
            cell_expr(obj, celled);
            if let Some(lo) = lo {
                cell_expr(lo, celled);
            }
            if let Some(hi) = hi {
                cell_expr(hi, celled);
            }
        }
        Expr::FStr(parts) => {
            for p in parts.iter_mut() {
                if let FStrPart::Expr(pe) = p {
                    cell_expr(pe, celled);
                }
            }
        }

        Expr::Closure { captures, .. } => {
            for c in captures.iter_mut() {
                if let Expr::Ident(n) = c {
                    if celled.contains(n) {
                        continue;
                    }
                }
                cell_expr(c, celled);
            }
        }

        Expr::Lambda { .. }
        | Expr::SizeOf(_)
        | Expr::AlignOf(_)
        | Expr::OffsetOf { .. }
        | Expr::TypeApp { .. } => {}
    }
}

// Collect bindings and mutations in this frame. A nested function contributes
// only its free variables: its own parameters and locals belong to its frame.
#[derive(Default)]
struct Scope {
    bindings: HashSet<String>,
    captured: HashSet<String>,
    assigned: HashSet<String>,
}

impl Scope {
    fn block(&mut self, body: &[Stmt]) {
        for s in body {
            self.stmt(s);
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Let { name, value, .. } => {
                if is_self_rec_lambda(name, value) {
                    self.captured.insert(name.clone());
                    self.assigned.insert(name.clone());
                }
                self.bindings.insert(name.clone());
                self.expr(value);
            }
            Stmt::Assign { target, value } => {
                if let Expr::Ident(name) = target {
                    self.assigned.insert(name.clone());
                }
                self.expr(target);
                self.expr(value);
            }
            Stmt::DerefAssign { ptr, value } => {
                self.expr(ptr);
                self.expr(value);
            }
            Stmt::ExprStmt(e) | Stmt::Return(Some(e)) | Stmt::Raise(e) | Stmt::Yield(Some(e)) => {
                self.expr(e)
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                self.expr(cond);
                self.block(then);
                for (c, b) in elifs {
                    self.expr(c);
                    self.block(b);
                }
                if let Some(b) = els {
                    self.block(b);
                }
            }
            Stmt::While { cond, body } => {
                self.expr(cond);
                self.block(body);
            }
            Stmt::For { var, iter, body } => {
                self.bindings.insert(var.clone());
                self.expr(iter);
                self.block(body);
            }
            Stmt::Try {
                body,
                catch_var,
                catch_body,
            } => {
                self.bindings.insert(catch_var.clone());
                self.block(body);
                self.block(catch_body);
            }
            Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => self.block(body),
            Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) | Stmt::Return(None) | Stmt::Yield(None) => {}
        }
    }

    fn expr(&mut self, e: &Expr) {
        match e {
            Expr::Lambda { params, body } => {
                let mut inner = Scope::default();
                inner.block(body);
                for name in lambda_free_vars(params, body) {
                    if inner.assigned.contains(&name) {
                        self.assigned.insert(name.clone());
                    }
                    self.captured.insert(name);
                }
            }
            Expr::Unary { expr, .. }
            | Expr::Deref(expr)
            | Expr::AddrOf(expr)
            | Expr::Await(expr)
            | Expr::Cast { expr, .. }
            | Expr::Field { obj: expr, .. } => self.expr(expr),
            Expr::InlineAsm { inputs, .. } => {
                for a in inputs {
                    self.expr(a);
                }
            }
            Expr::Binary { lhs, rhs, .. }
            | Expr::Range { lo: lhs, hi: rhs }
            | Expr::Index {
                obj: lhs,
                index: rhs,
            } => {
                self.expr(lhs);
                self.expr(rhs);
            }
            Expr::Call { callee, args }
            | Expr::Method {
                obj: callee, args, ..
            } => {
                self.expr(callee);
                for arg in args {
                    self.expr(arg);
                }
            }
            Expr::NamedCall { callee, args } => {
                self.expr(callee);
                for (_, arg) in args {
                    self.expr(arg);
                }
            }
            Expr::List(xs) | Expr::Closure { captures: xs, .. } => {
                for x in xs {
                    self.expr(x);
                }
            }
            Expr::Map(kvs) => {
                for (k, v) in kvs {
                    self.expr(k);
                    self.expr(v);
                }
            }
            Expr::FStr(parts) => {
                for p in parts {
                    if let FStrPart::Expr(e) = p {
                        self.expr(e);
                    }
                }
            }
            Expr::IfElse { cond, then, els } => {
                self.expr(cond);
                self.expr(then);
                self.expr(els);
            }
            Expr::Slice { obj, lo, hi } => {
                self.expr(obj);
                for bound in [lo, hi].into_iter().flatten() {
                    self.expr(bound);
                }
            }
            Expr::ListComp {
                elem,
                var,
                iter,
                cond,
            } => {
                self.expr(iter);
                let mut inner = Scope::default();
                inner.expr(elem);
                if let Some(c) = cond {
                    inner.expr(c);
                }
                inner.captured.remove(var);
                inner.assigned.remove(var);
                self.captured.extend(inner.captured);
                self.assigned.extend(inner.assigned);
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
            | Expr::SizeOf(_)
            | Expr::AlignOf(_)
            | Expr::OffsetOf { .. }
            | Expr::TypeApp { .. } => {}
        }
    }
}

fn lambda_free_vars(params: &[String], body: &[Stmt]) -> Vec<String> {
    let mut bound = params.iter().cloned().collect();
    let mut free = Vec::new();
    fv_block(body, &mut bound, &mut free);
    free
}

fn free_vars(e: &Expr, bound: &HashSet<String>, out: &mut Vec<String>) {
    match e {
        Expr::SelfExpr => {
            if !bound.contains("self") && !out.iter().any(|n| n == "self") {
                out.push("self".to_string());
            }
        }
        Expr::Ident(n) => {
            if !bound.contains(n) && !out.contains(n) {
                out.push(n.clone());
            }
        }
        Expr::Int(_)
        | Expr::Float(_)
        | Expr::Str(_)
        | Expr::ByteStr(_)
        | Expr::Utf16Str(_)
        | Expr::Bool(_)
        | Expr::Nil
        | Expr::Zeroed => {}
        Expr::Unary { expr, .. }
        | Expr::Deref(expr)
        | Expr::AddrOf(expr)
        | Expr::Await(expr)
        | Expr::Cast { expr, .. } => free_vars(expr, bound, out),
        Expr::InlineAsm { inputs, .. } => {
            for a in inputs {
                free_vars(a, bound, out);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            free_vars(lhs, bound, out);
            free_vars(rhs, bound, out);
        }
        Expr::Call { callee, args } => {
            free_vars(callee, bound, out);
            for a in args {
                free_vars(a, bound, out);
            }
        }
        Expr::NamedCall { callee, args } => {
            free_vars(callee, bound, out);
            for (_, a) in args {
                free_vars(a, bound, out);
            }
        }
        Expr::Method { obj, args, .. } => {
            free_vars(obj, bound, out);
            for a in args {
                free_vars(a, bound, out);
            }
        }
        Expr::Field { obj, .. } => free_vars(obj, bound, out),
        Expr::Index { obj, index } => {
            free_vars(obj, bound, out);
            free_vars(index, bound, out);
        }
        Expr::List(xs) => {
            for x in xs {
                free_vars(x, bound, out);
            }
        }
        Expr::Map(kvs) => {
            for (k, v) in kvs {
                free_vars(k, bound, out);
                free_vars(v, bound, out);
            }
        }
        Expr::Range { lo, hi } => {
            free_vars(lo, bound, out);
            free_vars(hi, bound, out);
        }
        Expr::IfElse { cond, then, els } => {
            free_vars(cond, bound, out);
            free_vars(then, bound, out);
            free_vars(els, bound, out);
        }
        Expr::ListComp {
            elem,
            var,
            iter,
            cond,
        } => {
            free_vars(iter, bound, out);
            let mut inner = bound.clone();
            inner.insert(var.clone());
            free_vars(elem, &inner, out);
            if let Some(c) = cond {
                free_vars(c, &inner, out);
            }
        }
        Expr::Slice { obj, lo, hi } => {
            free_vars(obj, bound, out);
            if let Some(lo) = lo {
                free_vars(lo, bound, out);
            }
            if let Some(hi) = hi {
                free_vars(hi, bound, out);
            }
        }
        Expr::FStr(parts) => {
            for p in parts {
                if let FStrPart::Expr(pe) = p {
                    free_vars(pe, bound, out);
                }
            }
        }
        Expr::Lambda { params, body } => {
            let mut inner = bound.clone();
            inner.extend(params.iter().cloned());
            fv_block(body, &mut inner, out);
        }
        Expr::Closure { fn_name, captures } => {
            if !out.contains(fn_name) {
                out.push(fn_name.clone());
            }
            for c in captures {
                free_vars(c, bound, out);
            }
        }
        Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } | Expr::TypeApp { .. } => {}
    }
}

fn fv_block(body: &[Stmt], bound: &mut HashSet<String>, out: &mut Vec<String>) {
    for s in body {
        fv_stmt(s, bound, out);
    }
}

fn fv_stmt(s: &Stmt, bound: &mut HashSet<String>, out: &mut Vec<String>) {
    match s {
        Stmt::Let { name, value, .. } => {
            free_vars(value, bound, out);
            bound.insert(name.clone());
        }
        Stmt::Assign { target, value } => {
            free_vars(target, bound, out);
            free_vars(value, bound, out);
        }
        Stmt::DerefAssign { ptr, value } => {
            free_vars(ptr, bound, out);
            free_vars(value, bound, out);
        }
        Stmt::ExprStmt(e) | Stmt::Return(Some(e)) | Stmt::Yield(Some(e)) => free_vars(e, bound, out),
        Stmt::Return(None) | Stmt::Yield(None) => {}
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => {
            let mut branches = Vec::new();
            for (test, block) in
                std::iter::once((cond, then)).chain(elifs.iter().map(|(c, b)| (c, b)))
            {
                free_vars(test, bound, out);
                let mut path = bound.clone();
                fv_block(block, &mut path, out);
                branches.push((test, path));
            }
            if let Some(b) = els {
                fv_block(b, bound, out);
            }
            // After a conditional, a read needs an outer value only if a
            // reachable branch can finish without creating the local.
            for (test, path) in branches.into_iter().rev() {
                match test {
                    Expr::Bool(true) => *bound = path,
                    Expr::Bool(false) => {}
                    _ => bound.retain(|name| path.contains(name)),
                }
            }
        }
        Stmt::While { cond, body } => {
            free_vars(cond, bound, out);
            fv_block(body, &mut bound.clone(), out);
        }
        Stmt::For { var, iter, body } => {
            free_vars(iter, bound, out);
            let mut inner = bound.clone();
            inner.insert(var.clone());
            fv_block(body, &mut inner, out);
        }
        Stmt::Try {
            body,
            catch_var,
            catch_body,
        } => {
            let mut inner = bound.clone();
            fv_block(body, bound, out);
            inner.insert(catch_var.clone());
            fv_block(catch_body, &mut inner, out);
            bound.retain(|name| inner.contains(name));
        }
        Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => fv_block(body, bound, out),
        Stmt::Raise(e) => free_vars(e, bound, out),
        Stmt::Break | Stmt::Continue | Stmt::SrcLine(_) => {}
    }
}
