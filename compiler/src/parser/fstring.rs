//! Interpolated strings.

use super::*;

fn literal(text: String) -> FStrPart {
    if crate::raw_bytes::has_bytes(&text) {
        FStrPart::Expr(Expr::Str(std::sync::Arc::new(crate::raw_bytes::value(&text))))
    } else {
        FStrPart::Lit(text)
    }
}

/// `holes` has the line and column of each `{...}` that stands in `s` itself.
pub(super) fn parse_fstring(s: &str, line: usize, holes: &[(usize, usize)]) -> PResult<Vec<FStrPart>> {
    let mut holes = holes.iter();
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
                parts.push(literal(std::mem::take(&mut lit)));
            }

            // Find the matching `}` while skipping nested string literals
            // (including nested f-strings) and their escapes. A `}` inside
            // `f"{ "}" }"` is text, not the end of the interpolation (LB-13).
            let start = i + 1;
            let end = find_fstring_expr_end(&bytes, start).ok_or_else(|| {
                format!("line {line}: this `{{` of the f-string is never closed; add the missing `}}`, or write `{{{{` for a brace in the text")
            })?;
            let hole = holes.next();
            let place = hole.map_or(format!("line {line}"), |(line, col)| format!("line {line}, col {col}"));
            let raw_interp: String = bytes[start..end].iter().collect();
            let raw_trimmed = raw_interp.trim();
            if raw_trimmed.is_empty() {
                return Err(format!("{place}: `{{}}` in an f-string holds nothing; write a value in it, or `{{{{}}}}` for braces in the text"));
            }
            i = end + 1;

            let (expr_src, spec_opt) = split_fstring_format(&raw_interp);
            let spec_place = match (hole, spec_opt) {
                (Some((line, col)), Some(spec)) if !raw_interp.contains('\n') => {
                    format!("line {line}, col {}", col + raw_interp.len() - spec.len())
                }
                _ => place.clone(),
            };
            // `{n=}` writes the text of the expression too, as in Python.
            let mut expr_src = expr_src.trim();
            if let Some(shown) = shown_with_its_text(expr_src) {
                lit.push_str(raw_interp.split_once(shown).map_or("", |(blanks, _)| blanks));
                let text_end = raw_interp.rfind('=').map_or(raw_interp.len(), |at| at + 1);
                let after = &raw_interp[text_end..];
                lit.push_str(raw_interp[..text_end].trim_start());
                lit.push_str(&after[..after.len() - after.trim_start().len()]);
                parts.push(literal(std::mem::take(&mut lit)));
                expr_src = shown;
            }
            if expr_src.is_empty() {
                return Err(format!("{place}: `{{}}` in an f-string holds nothing; write a value in it, or `{{{{}}}}` for braces in the text"));
            }

            let mut lexer = crate::lexer::Lexer::new(expr_src);
            if let Some((line, col)) = hole {
                let blanks = raw_interp.len() - raw_interp.trim_start().len();
                lexer = lexer.starting_at(*line, col + blanks);
            }
            match lexer
                .tokenize()
                .and_then(|t| Parser::new(t).parse_top())
            {
                Ok(e) => {
                    if let Some(spec) = spec_opt {
                        parts.push(FStrPart::Expr(Expr::Method {
                            obj: Box::new(Expr::Ident("#fmt".into())),
                            name: "spec".into(),
                            args: vec![e, spec_expr(spec, line, &spec_place)?],
                        }));
                    } else {
                        parts.push(FStrPart::Expr(e));
                    }
                }
                // An invalid interpolation is a parse error, not literal text:
                // silently printing "{1 +}" hides typos (COR-2).
                Err(reason) => {
                    if let Some(value) = ["!r", "!s", "!a"].iter().find_map(|c| expr_src.strip_suffix(c)) {
                        let conversion = &expr_src[value.len()..];
                        return Err(format!(
                            "{place}: `{conversion}` is not supported; write {{str({value})}}"
                        ));
                    }
                    let reason = reason.replace("the end of the file", "the end of the `{...}`");
                    let (at, what) = match reason.split_once(": ") {
                        Some((at, what)) if hole.is_some() && at.starts_with("line ") => (at, what),
                        _ => (place.as_str(), reason.as_str()),
                    };
                    return Err(format!("{at}: invalid expression in f-string {{{expr_src}}}: {what}"));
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
        parts.push(literal(lit));
    }
    Ok(parts)
}

/// The expression of `{n=}`, or nil if the `=` belongs to an operator.
fn shown_with_its_text(source: &str) -> Option<&str> {
    let value = source.strip_suffix('=')?;
    let operator = value.ends_with(['=', '!', '<', '>', '+', '-', '*', '/', '%', '&', '|', '^', '~', ':']);
    (!operator && !value.trim().is_empty()).then(|| value.trim())
}

/// The format spec as a value. As in Python, `{...}` inside it is replaced by
/// what it evaluates to, so `{x:.{digits}f}` works.
fn spec_expr(spec: &str, line: usize, place: &str) -> PResult<Expr> {
    if spec.contains('{') {
        Ok(Expr::FStr(parse_fstring(spec, line, &[])?))
    } else {
        crate::builtins::format_spec::check(spec).map_err(|e| format!("{place}: {e}"))?;
        Ok(Expr::Str(std::sync::Arc::new(spec.to_string().into())))
    }
}

pub(super) fn split_fstring_format(s: &str) -> (&str, Option<&str>) {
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

/// Return the index of the `}` that closes an interpolation whose `{` is at
/// `start - 1`. Strings and nested f-strings are skipped so their braces and
/// quotes do not affect the depth (LB-13).
pub(super) fn find_fstring_expr_end(chars: &[char], mut i: usize) -> Option<usize> {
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
pub(super) fn skip_fstring_string(chars: &[char], i: usize) -> usize {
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
