//! `#types.check`, see `typecheck::contracts`.
use super::*;

impl LlvmGen {
    /// Generate the check of a number or bool: a test of its tag, and the call
    /// only if that is not enough. `None` for every other type.
    pub(super) fn gen_type_check(
        &mut self,
        args: &[Expr],
        ctx: &mut Ctx,
        out: &mut String,
    ) -> Result<Option<String>, String> {
        let [value, Expr::Str(form), place, expected] = args else { return Ok(None) };
        let form = form.text().to_string();
        // The top 16 bits of an int, a bool, and all values except floats.
        let test = match form.as_str() {
            "i" => "icmp eq i64 {tag}, 32761",
            "b" => "icmp eq i64 {tag}, 32762",
            "f" => "icmp ne i64 {tag}, 32760",
            _ => return Ok(None),
        };
        let v = self.gen_expr(value, ctx, out)?;
        let mut tag = self.vreg();
        let _ = writeln!(out, "  {tag} = lshr i64 {v}, 48");
        if form == "f" {
            let bits = self.vreg();
            let _ = writeln!(out, "  {bits} = and i64 {tag}, 32760");
            tag = bits;
        }
        let (fits, slow, end) = (self.vreg(), self.label("type_slow"), self.label("type_end"));
        let _ = writeln!(out, "  {fits} = {}", test.replace("{tag}", &tag));
        let _ = writeln!(out, "  br i1 {fits}, label %{end}, label %{slow}\n{slow}:");
        let form = self.gen_expr(&args[1], ctx, out)?;
        let place = self.gen_expr(place, ctx, out)?;
        let expected = self.gen_expr(expected, ctx, out)?;
        self.need_call("lumen_types_check", 4);
        let r = self.vreg();
        let _ = writeln!(
            out,
            "  {r} = call i64 @lumen_types_check(i64 {v}, i64 {form}, i64 {place}, i64 {expected})"
        );
        let _ = writeln!(out, "  br label %{end}\n{end}:");
        Ok(Some(v))
    }
    /// `#types.receiver`, see `arity::receiver`: a test of the type inline, and
    /// the call if none of `tags` is the one.
    pub(super) fn gen_receiver(&mut self, args: &[Expr], ctx: &mut Ctx, out: &mut String) -> Result<String, String> {
        let [value, Expr::Str(tags), rest @ ..] = args else { return Err("#types.receiver takes 4 arguments".into()) };
        let v = self.gen_expr(value, ctx, out)?;
        let (slow, end, object) = (self.label("recv_slow"), self.label("recv_end"), self.label("recv_obj"));
        let (tag, is_object) = (self.vreg(), self.vreg());
        let _ = writeln!(out, "  {tag} = lshr i64 {v}, 48\n  {is_object} = icmp eq i64 {tag}, 65528");
        let _ = writeln!(out, "  br i1 {is_object}, label %{object}, label %{slow}\n{object}:");
        let (address, pointer, kind) = (self.vreg(), self.vreg(), self.vreg());
        let _ = writeln!(out, "  {address} = and i64 {v}, 281474976710655");
        let _ = writeln!(out, "  {pointer} = inttoptr i64 {address} to ptr\n  {kind} = load i32, ptr {pointer}");
        let _ = write!(out, "  switch i32 {kind}, label %{slow} [");
        for t in tags.text().chars().filter(char::is_ascii_digit) {
            let _ = write!(out, " i32 {t}, label %{end}");
        }
        let _ = writeln!(out, " ]\n{slow}:");
        let mut sig = format!("i64 {v}");
        for a in std::iter::once(&args[1]).chain(rest) {
            let _ = write!(sig, ", i64 {}", self.gen_expr(a, ctx, out)?);
        }
        self.need_call("lumen_types_receiver", args.len());
        let r = self.vreg();
        let _ = writeln!(out, "  {r} = call i64 @lumen_types_receiver({sig})\n  br label %{end}\n{end}:");
        Ok(v)
    }
}
