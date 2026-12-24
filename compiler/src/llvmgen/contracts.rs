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
}
