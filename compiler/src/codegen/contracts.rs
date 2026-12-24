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
    /// `#types.receiver`, see `arity::receiver`: a test of the type inline, and
    /// the call if none of `tags` is the one.
    pub(super) fn gen_receiver(&mut self, args: &[Expr], ctx: &mut FnCtx, out: &mut String) -> Result<(), String> {
        let [value, Expr::Str(tags), ..] = args else { return Err("#types.receiver takes 4 arguments".into()) };
        self.gen_expr(value, ctx, out)?;
        let (slow, end) = (self.new_label("recv_slow"), self.new_label("recv_end"));
        let _ = writeln!(out, "    mov rcx, rax\n    shr rcx, 48\n    cmp ecx, 0xFFF8\n    jne {slow}");
        out.push_str("    mov rcx, rax\n    shl rcx, 16\n    shr rcx, 16\n    mov ecx, dword ptr [rcx]\n");
        for t in tags.text().chars().filter(char::is_ascii_digit) {
            let _ = writeln!(out, "    cmp ecx, {t}\n    je {end}");
        }
        let _ = writeln!(out, "{slow}:");
        let mut slots = vec![self.temp(ctx)];
        let _ = writeln!(out, "    mov [rbp{}], rax", slots[0]);
        for a in &args[1..] {
            self.gen_expr(a, ctx, out)?;
            slots.push(self.temp(ctx));
            let _ = writeln!(out, "    mov [rbp{}], rax", slots[slots.len() - 1]);
        }
        self.win64_call("lumen_types_receiver", &slots, out);
        let _ = writeln!(out, "{end}:");
        Ok(())
    }
}
