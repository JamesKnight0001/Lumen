//! `#types.check`, see `typecheck::contracts`.
use super::*;

impl Codegen {
    /// Generate the check of a number or bool: a test of its tag, and the call
    /// only if that is not enough. False for every other type.
    pub(super) fn gen_type_check(
        &mut self,
        args: &[Expr],
        ctx: &mut FnCtx,
        out: &mut String,
    ) -> Result<bool, String> {
        let [value, Expr::Str(form), rest @ ..] = args else { return Ok(false) };
        // The top 16 bits of an int, a bool, and all values except floats.
        let test = match &*form.text() {
            "i" => "    cmp rcx, 0x7FF9\n    je",
            "b" => "    cmp rcx, 0x7FFA\n    je",
            "f" => "    and rcx, 0x7FF8\n    cmp rcx, 0x7FF8\n    jne",
            _ => return Ok(false),
        };
        self.gen_expr(value, ctx, out)?;
        let end = self.new_label("type_end");
        let _ = writeln!(out, "    mov rcx, rax\n    shr rcx, 48\n{test} {end}");
        let mut slots = vec![self.temp(ctx)];
        let _ = writeln!(out, "    mov [rbp{}], rax", slots[0]);
        for a in std::iter::once(&args[1]).chain(rest) {
            self.gen_expr(a, ctx, out)?;
            slots.push(self.temp(ctx));
            let _ = writeln!(out, "    mov [rbp{}], rax", slots[slots.len() - 1]);
        }
        for (register, slot) in ["rcx", "rdx", "r8", "r9"].iter().zip(slots) {
            let _ = writeln!(out, "    mov {register}, [rbp{slot}]");
        }
        let _ = writeln!(out, "    call lumen_types_check\n{end}:");
        Ok(true)
    }
}
