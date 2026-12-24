//! Types as C and Rust write them. None of these is a type of Lumen, so they
//! only change an error that is reported anyway.
use super::*;

impl Parser {
    fn token_after(&self, n: usize) -> &Tok {
        &self.toks[(self.pos + n).min(self.toks.len() - 1)].tok
    }

    /// An error that names the type of Lumen, if a type of C or Rust starts here.
    pub(super) fn refuse_foreign_type(&self) -> PResult<()> {
        let word = |n: usize| match self.token_after(n) {
            Tok::Ident(w) => w.as_str(),
            _ => "",
        };
        let starts_type = |n: usize| matches!(self.token_after(n), Tok::Ident(_) | Tok::Star | Tok::LBracket | Tok::Fn);
        let fix = match self.peek() {
            Tok::Amp if *self.token_after(1) == Tok::Fn => {
                "the type of a function pointer has no `&`: write `fn(i64) -> i64`"
            }
            Tok::Amp => "a type has no `&`: write `*T` for a pointer, or only `T` for a value of the program",
            Tok::Star if word(1) == "volatile" && starts_type(2) => {
                "`volatile` belongs to a field: write `repr(C) struct Cell:` with `volatile v: u16`, \
                 and the pointer type `*Cell`"
            }
            Tok::Star if matches!(self.token_after(1), Tok::Const | Tok::Mut) => "a pointer type is written `*T`",
            Tok::Ident(w) if matches!(w.as_str(), "unsigned" | "signed" | "long" | "short") => {
                if !matches!(self.token_after(1), Tok::Ident(_)) {
                    return Ok(());
                }
                "integer types are `int`, `i8` to `i64`, `u8` to `u64`, and `c_int`, `c_uint`, `c_long` for C"
            }
            Tok::Ident(w) if *self.token_after(1) == Tok::Star
                && matches!(self.token_after(2), Tok::RParen | Tok::Comma | Tok::Assign) =>
            {
                return Err(format!("{}: the `*` of a pointer type comes first: write `*{w}`", self.place(self.pos)));
            }
            Tok::Ident(w) if *self.token_after(1) == Tok::LBracket && *self.token_after(3) == Tok::RBracket => {
                let Tok::Int(n) = self.token_after(2) else { return Ok(()) };
                return Err(format!("{}: an array type is written `[{w}; {n}]`", self.place(self.pos)));
            }
            _ => return Ok(()),
        };
        Err(format!("{}: {fix}", self.place(self.pos)))
    }
}
