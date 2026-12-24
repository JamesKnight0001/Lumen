//! `const` in a function: a variable that nothing assigns to again.

use super::*;

impl super::Parser {
    /// `const NAME = value` in a block. The value may depend on the running
    /// program; only a `const` of the top level is computed by the compiler.
    pub(super) fn parse_local_const(&mut self) -> PResult<Stmt> {
        self.expect(&Tok::Const)?;
        let name = self.ident()?;
        let ty = if self.eat(&Tok::Colon) { self.parse_type()? } else { Type::Unknown };
        self.expect(&Tok::Assign)?;
        let value = self.parse_expr()?;
        self.local_consts.push(name.clone());
        Ok(Stmt::Let { name, mutable: false, ty, value })
    }

    /// Checks the block that made the constants after the first `before`.
    pub(super) fn close_consts(&mut self, before: usize, block: &[Stmt]) -> PResult<()> {
        for name in self.local_consts.split_off(before) {
            let made = |s: &Stmt| matches!(s, Stmt::Let { name: n, .. } if *n == name);
            let after = block.iter().position(made).map_or(0, |at| at + 1);
            let mut line = 0;
            if assigns(&name, &block[after..], &mut line) {
                return Err(format!("line {line}: cannot assign to const '{name}'; write `let {name} = ...` if it changes"));
            }
        }
        Ok(())
    }
}

/// Whether a function with this body has a variable `name` of its own.
pub(super) fn makes(name: &str, body: &[Stmt]) -> bool {
    body.iter().any(|s| matches!(s, Stmt::Let { name: n, .. } if n == name))
}

/// Whether a statement of `block` assigns to the variable `name` from outside.
/// `line` is then the line of that statement.
pub(super) fn assigns(name: &str, block: &[Stmt], line: &mut u32) -> bool {
    for s in block {
        let found = match s {
            Stmt::SrcLine(n) => {
                *line = *n;
                false
            }
            Stmt::Assign { target: Expr::Ident(n), .. } => n == name,
            // A block has no variables of its own, but a function has.
            Stmt::Let { name: n, value, .. } => {
                n == name
                    || matches!(value, Expr::Lambda { params, body }
                        if !params.iter().any(|p| p == name) && !makes(name, body) && assigns(name, body, line))
            }
            Stmt::If { then, elifs, els, .. } => {
                assigns(name, then, line)
                    || elifs.iter().any(|(_, b)| assigns(name, b, line))
                    || els.as_ref().is_some_and(|b| assigns(name, b, line))
            }
            Stmt::For { var, body, .. } => var == name || assigns(name, body, line),
            Stmt::While { body, .. } | Stmt::Unsafe(body) | Stmt::Defer(body) | Stmt::ErrDefer(body) => {
                assigns(name, body, line)
            }
            Stmt::Try { body, catch_var, catch_body } => {
                assigns(name, body, line) || catch_var == name || assigns(name, catch_body, line)
            }
            _ => false,
        };
        if found {
            return true;
        }
    }
    false
}
