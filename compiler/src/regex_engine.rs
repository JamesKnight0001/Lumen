//! Linear-time Thompson NFA regex engine (zero external dependencies).
//! Shares exact syntax and semantics with the C runtime in `lumen_rt.c`.

#[derive(Clone, Debug)]
enum Inst {
    Byte(u8),
    Any,
    Class { negate: bool, bitmap: [u64; 4] },
    Bol,
    Eol,
    Split(usize, usize),
    Jmp(usize),
    Match,
}

#[derive(Clone, Debug)]
pub struct Regex {
    prog: Vec<Inst>,
    start: usize,
}

struct Parser<'a> {
    pat: &'a [u8],
    pos: usize,
    prog: Vec<Inst>,
}

struct Frag {
    start: usize,
    outs: Vec<usize>, // Inst indices whose target(s) need patching
}

fn bitmap_set(bm: &mut [u64; 4], b: u8) {
    bm[(b >> 6) as usize] |= 1u64 << (b & 63);
}

fn bitmap_has(bm: &[u64; 4], b: u8) -> bool {
    (bm[(b >> 6) as usize] & (1u64 << (b & 63))) != 0
}

fn fill_escape_class(bm: &mut [u64; 4], esc: u8) -> bool {
    match esc {
        b'd' => {
            for b in b'0'..=b'9' {
                bitmap_set(bm, b);
            }
            true
        }
        b'D' => {
            for b in 0..=255u8 {
                if !b.is_ascii_digit() {
                    bitmap_set(bm, b);
                }
            }
            true
        }
        b'w' => {
            for b in 0..=255u8 {
                if b.is_ascii_alphanumeric() || b == b'_' {
                    bitmap_set(bm, b);
                }
            }
            true
        }
        b'W' => {
            for b in 0..=255u8 {
                if !(b.is_ascii_alphanumeric() || b == b'_') {
                    bitmap_set(bm, b);
                }
            }
            true
        }
        b's' => {
            for b in [b' ', b'\t', b'\r', b'\n', 0x0B, 0x0C] {
                bitmap_set(bm, b);
            }
            true
        }
        b'S' => {
            for b in 0..=255u8 {
                if !matches!(b, b' ' | b'\t' | b'\r' | b'\n' | 0x0B | 0x0C) {
                    bitmap_set(bm, b);
                }
            }
            true
        }
        _ => false,
    }
}

impl<'a> Parser<'a> {
    fn new(pat: &'a [u8]) -> Self {
        Self {
            pat,
            pos: 0,
            prog: Vec::new(),
        }
    }

    fn patch(&mut self, outs: Vec<usize>, target: usize) {
        for idx in outs {
            match &mut self.prog[idx] {
                Inst::Jmp(t) => *t = target,
                Inst::Split(a, b) => {
                    if *a == usize::MAX {
                        *a = target;
                    }
                    if *b == usize::MAX {
                        *b = target;
                    }
                }
                _ => {}
            }
        }
    }

    fn emit(&mut self, inst: Inst) -> usize {
        let idx = self.prog.len();
        self.prog.push(inst);
        idx
    }

    fn parse_escape_atom(&mut self) -> Result<Inst, String> {
        if self.pos >= self.pat.len() {
            return Err("regex: trailing backslash".into());
        }
        let esc = self.pat[self.pos];
        self.pos += 1;
        let mut bm = [0u64; 4];
        if fill_escape_class(&mut bm, esc) {
            return Ok(Inst::Class {
                negate: false,
                bitmap: bm,
            });
        }
        let ch = match esc {
            b'n' => b'\n',
            b't' => b'\t',
            b'r' => b'\r',
            other => other,
        };
        Ok(Inst::Byte(ch))
    }

    fn parse_class(&mut self) -> Result<Inst, String> {
        // `[` already consumed.
        let mut negate = false;
        if self.pos < self.pat.len() && self.pat[self.pos] == b'^' {
            negate = true;
            self.pos += 1;
        }
        let mut bm = [0u64; 4];
        let mut first = true;
        while self.pos < self.pat.len() {
            if self.pat[self.pos] == b']' && !first {
                self.pos += 1;
                return Ok(Inst::Class { negate, bitmap: bm });
            }
            first = false;
            if self.pat[self.pos] == b'\\' {
                self.pos += 1;
                if self.pos >= self.pat.len() {
                    return Err("regex: trailing backslash in class".into());
                }
                let esc = self.pat[self.pos];
                self.pos += 1;
                if fill_escape_class(&mut bm, esc) {
                    continue;
                }
                let c = match esc {
                    b'n' => b'\n',
                    b't' => b'\t',
                    b'r' => b'\r',
                    other => other,
                };
                if self.pos + 1 < self.pat.len()
                    && self.pat[self.pos] == b'-'
                    && self.pat[self.pos + 1] != b']'
                {
                    self.pos += 1;
                    let end = self.class_char()?;
                    if end < c {
                        return Err("regex: reversed character range".into());
                    }
                    for b in c..=end {
                        bitmap_set(&mut bm, b);
                    }
                } else {
                    bitmap_set(&mut bm, c);
                }
                continue;
            }
            let c = self.pat[self.pos];
            self.pos += 1;
            if self.pos + 1 < self.pat.len()
                && self.pat[self.pos] == b'-'
                && self.pat[self.pos + 1] != b']'
            {
                self.pos += 1;
                let end = self.class_char()?;
                if end < c {
                    return Err("regex: reversed character range".into());
                }
                for b in c..=end {
                    bitmap_set(&mut bm, b);
                }
            } else {
                bitmap_set(&mut bm, c);
            }
        }
        Err("regex: unclosed character class `[`".into())
    }

    fn class_char(&mut self) -> Result<u8, String> {
        if self.pos >= self.pat.len() {
            return Err("regex: unclosed character class".into());
        }
        if self.pat[self.pos] == b'\\' {
            self.pos += 1;
            if self.pos >= self.pat.len() {
                return Err("regex: trailing backslash".into());
            }
            let esc = self.pat[self.pos];
            self.pos += 1;
            Ok(match esc {
                b'n' => b'\n',
                b't' => b'\t',
                b'r' => b'\r',
                other => other,
            })
        } else {
            let b = self.pat[self.pos];
            self.pos += 1;
            Ok(b)
        }
    }

    fn parse_atom(&mut self) -> Result<Option<Frag>, String> {
        if self.pos >= self.pat.len() {
            return Ok(None);
        }
        match self.pat[self.pos] {
            b'|' | b')' => Ok(None),
            b'*' | b'+' | b'?' => Err("regex: quantifier has nothing to repeat".into()),
            b'(' => {
                self.pos += 1;
                let inner = self.parse_alt()?;
                if self.pos >= self.pat.len() || self.pat[self.pos] != b')' {
                    return Err("regex: unclosed `(`".into());
                }
                self.pos += 1;
                Ok(Some(inner))
            }
            b'[' => {
                self.pos += 1;
                let inst = self.parse_class()?;
                let idx = self.emit(inst);
                let j = self.emit(Inst::Jmp(usize::MAX));
                let _ = idx;
                // Wait: Inst::Byte/Class auto-advances pc + 1! So outs is `[idx]` if we handle pc+1, OR emit Jmp. Using Jmp makes patching uniform? Actually direct `pc + 1` or `out = idx` for Split/Jmp.
                // Let's keep it crystal clear: non-branching op advances to `pc + 1`, so fragment outputs are ONLY `Jmp`/`Split` slots! Putting a `Jmp` after atom is clean and avoids patching non-jump insts.
                // Wait: removing that Jmp by returning `{ start: idx, outs: vec![j] }` where `self.prog[idx]` flows into `j` is completely uniform.
                Ok(Some(Frag {
                    start: idx,
                    outs: vec![j],
                }))
            }
            b'.' => {
                self.pos += 1;
                let idx = self.emit(Inst::Any);
                let j = self.emit(Inst::Jmp(usize::MAX));
                Ok(Some(Frag {
                    start: idx,
                    outs: vec![j],
                }))
            }
            b'^' => {
                self.pos += 1;
                let idx = self.emit(Inst::Bol);
                let j = self.emit(Inst::Jmp(usize::MAX));
                Ok(Some(Frag {
                    start: idx,
                    outs: vec![j],
                }))
            }
            b'$' => {
                self.pos += 1;
                let idx = self.emit(Inst::Eol);
                let j = self.emit(Inst::Jmp(usize::MAX));
                Ok(Some(Frag {
                    start: idx,
                    outs: vec![j],
                }))
            }
            b'\\' => {
                self.pos += 1;
                let inst = self.parse_escape_atom()?;
                let idx = self.emit(inst);
                let j = self.emit(Inst::Jmp(usize::MAX));
                Ok(Some(Frag {
                    start: idx,
                    outs: vec![j],
                }))
            }
            b => {
                self.pos += 1;
                let idx = self.emit(Inst::Byte(b));
                let j = self.emit(Inst::Jmp(usize::MAX));
                Ok(Some(Frag {
                    start: idx,
                    outs: vec![j],
                }))
            }
        }
    }

    fn parse_term(&mut self) -> Result<Option<Frag>, String> {
        let Some(mut frag) = self.parse_atom()? else {
            return Ok(None);
        };
        while self.pos < self.pat.len() {
            match self.pat[self.pos] {
                b'*' => {
                    self.pos += 1;
                    let sp = self.emit(Inst::Split(frag.start, usize::MAX));
                    self.patch(frag.outs, sp);
                    frag = Frag {
                        start: sp,
                        outs: vec![sp],
                    };
                }
                b'+' => {
                    self.pos += 1;
                    let sp = self.emit(Inst::Split(frag.start, usize::MAX));
                    self.patch(frag.outs, sp);
                    frag = Frag {
                        start: frag.start,
                        outs: vec![sp],
                    };
                }
                b'?' => {
                    self.pos += 1;
                    let sp = self.emit(Inst::Split(frag.start, usize::MAX));
                    let mut outs = frag.outs;
                    outs.push(sp);
                    frag = Frag { start: sp, outs };
                }
                _ => break,
            }
        }
        Ok(Some(frag))
    }

    fn parse_concat(&mut self) -> Result<Frag, String> {
        let mut acc: Option<Frag> = None;
        while let Some(next) = self.parse_term()? {
            acc = Some(match acc {
                None => next,
                Some(prev) => {
                    self.patch(prev.outs, next.start);
                    Frag {
                        start: prev.start,
                        outs: next.outs,
                    }
                }
            });
        }
        match acc {
            Some(f) => Ok(f),
            None => {
                let j = self.emit(Inst::Jmp(usize::MAX));
                Ok(Frag {
                    start: j,
                    outs: vec![j],
                })
            }
        }
    }

    fn parse_alt(&mut self) -> Result<Frag, String> {
        let mut cur = self.parse_concat()?;
        while self.pos < self.pat.len() && self.pat[self.pos] == b'|' {
            self.pos += 1;
            let rhs = self.parse_concat()?;
            let sp = self.emit(Inst::Split(cur.start, rhs.start));
            let mut outs = cur.outs;
            outs.extend(rhs.outs);
            cur = Frag { start: sp, outs };
        }
        Ok(cur)
    }
}

impl Regex {
    pub fn compile(pattern: &str) -> Result<Self, String> {
        let mut p = Parser::new(pattern.as_bytes());
        let root = p.parse_alt()?;
        if p.pos != p.pat.len() {
            return Err("regex: unexpected trailing `)`".into());
        }
        let m = p.emit(Inst::Match);
        p.patch(root.outs, m);
        Ok(Self {
            prog: p.prog,
            start: root.start,
        })
    }

    fn add_state(&self, list: &mut Vec<usize>, seen: &mut [usize], gen: usize, pc: usize, pos: usize, text_len: usize) {
        if seen[pc] == gen {
            return;
        }
        seen[pc] = gen;
        match self.prog[pc] {
            Inst::Jmp(t) => self.add_state(list, seen, gen, t, pos, text_len),
            Inst::Split(a, b) => {
                self.add_state(list, seen, gen, a, pos, text_len);
                self.add_state(list, seen, gen, b, pos, text_len);
            }
            Inst::Bol => {
                if pos == 0 {
                    self.add_state(list, seen, gen, pc + 1, pos, text_len);
                }
            }
            Inst::Eol => {
                if pos == text_len {
                    self.add_state(list, seen, gen, pc + 1, pos, text_len);
                }
            }
            _ => list.push(pc),
        }
    }

    /// Returns longest match starting strictly at `start`, if any.
    fn match_at(&self, bytes: &[u8], start: usize) -> Option<usize> {
        let n = self.prog.len();
        let mut clist = Vec::with_capacity(n);
        let mut nlist = Vec::with_capacity(n);
        let mut seen = vec![0usize; n];
        let mut gen = 1usize;

        self.add_state(&mut clist, &mut seen, gen, self.start, start, bytes.len());
        let mut best_end: Option<usize> = None;
        for &pc in &clist {
            if matches!(self.prog[pc], Inst::Match) {
                best_end = Some(start);
                break;
            }
        }

        for i in start..bytes.len() {
            if clist.is_empty() {
                break;
            }
            let b = bytes[i];
            nlist.clear();
            gen += 1;
            for &pc in &clist {
                let matched = match &self.prog[pc] {
                    Inst::Byte(x) => b == *x,
                    Inst::Any => b != b'\n',
                    Inst::Class { negate, bitmap } => bitmap_has(bitmap, b) ^ *negate,
                    _ => false,
                };
                if matched {
                    self.add_state(&mut nlist, &mut seen, gen, pc + 1, i + 1, bytes.len());
                }
            }
            std::mem::swap(&mut clist, &mut nlist);
            for &pc in &clist {
                if matches!(self.prog[pc], Inst::Match) {
                    best_end = Some(i + 1);
                    break;
                }
            }
        }
        best_end
    }

    pub fn is_match(&self, text: &str) -> bool {
        self.find_span(text).is_some()
    }

    pub fn find_span(&self, text: &str) -> Option<(usize, usize)> {
        let bytes = text.as_bytes();
        for start in 0..=bytes.len() {
            if let Some(end) = self.match_at(bytes, start) {
                return Some((start, end));
            }
        }
        None
    }

    pub fn find_all<'t>(&self, text: &'t str) -> Vec<&'t str> {
        let bytes = text.as_bytes();
        let mut out = Vec::new();
        let mut pos = 0usize;
        while pos <= bytes.len() {
            let mut found = None;
            for s in pos..=bytes.len() {
                if let Some(e) = self.match_at(bytes, s) {
                    found = Some((s, e));
                    break;
                }
            }
            let Some((s, e)) = found else { break };
            out.push(&text[s..e]);
            if e > s {
                pos = e;
            } else if s < bytes.len() {
                pos = s + 1;
            } else {
                break;
            }
        }
        out
    }

    pub fn replace(&self, text: &str, repl: &str) -> String {
        let Some((s, e)) = self.find_span(text) else {
            return text.to_string();
        };
        let mut out = String::with_capacity(text.len() + repl.len());
        out.push_str(&text[..s]);
        out.push_str(repl);
        out.push_str(&text[e..]);
        out
    }

    pub fn replace_all(&self, text: &str, repl: &str) -> String {
        let bytes = text.as_bytes();
        let mut out = String::with_capacity(text.len());
        let mut last_emit = 0usize;
        let mut pos = 0usize;
        while pos <= bytes.len() {
            let mut found = None;
            for s in pos..=bytes.len() {
                if let Some(e) = self.match_at(bytes, s) {
                    found = Some((s, e));
                    break;
                }
            }
            let Some((s, e)) = found else { break };
            out.push_str(&text[last_emit..s]);
            out.push_str(repl);
            last_emit = e;
            if e > s {
                pos = e;
            } else if s < bytes.len() {
                let step = text[s..].chars().next().map_or(1, char::len_utf8);
                let end = (s + step).min(bytes.len());
                out.push_str(&text[s..end]);
                last_emit = end;
                pos = end;
            } else {
                break;
            }
        }
        if last_emit < bytes.len() {
            out.push_str(&text[last_emit..]);
        }
        out
    }

    pub fn split<'t>(&self, text: &'t str) -> Vec<&'t str> {
        let bytes = text.as_bytes();
        let mut out = Vec::new();
        let mut last = 0usize;
        let mut pos = 0usize;
        while pos <= bytes.len() {
            let mut found = None;
            for s in pos..=bytes.len() {
                if let Some(e) = self.match_at(bytes, s) {
                    found = Some((s, e));
                    break;
                }
            }
            let Some((s, e)) = found else { break };
            if e == s && s == last && s < bytes.len() {
                pos = s + 1;
                continue;
            }
            out.push(&text[last..s]);
            last = e;
            if e > s {
                pos = e;
            } else if s < bytes.len() {
                pos = s + 1;
            } else {
                break;
            }
        }
        out.push(&text[last..]);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::Regex;

    #[test]
    fn basic_and_redos_resistance() {
        let re = Regex::compile(r"^[\w.+-]+@[a-zA-Z0-9-]+\.[a-zA-Z]{0,}$|^[a-z0-9]+$").unwrap();
        assert!(!re.is_match("bad@@"));
        assert!(Regex::compile(r"\d+").unwrap().is_match("abc123def"));
        assert_eq!(
            Regex::compile(r"\d+").unwrap().find_all("a1b22c333"),
            vec!["1", "22", "333"]
        );
        assert_eq!(
            Regex::compile(r",\s*").unwrap().split("a, b,c"),
            vec!["a", "b", "c"]
        );
        assert_eq!(
            Regex::compile("foo").unwrap().replace_all("foo bar foo", "baz"),
            "baz bar baz"
        );
        // Thompson NFA linear-time ReDoS immunity test (a?^25 a^25):
        let pat = format!("{}{}", "a?".repeat(25), "a".repeat(25));
        let txt = "a".repeat(25);
        assert!(Regex::compile(&pat).unwrap().is_match(&txt));
    }
}
