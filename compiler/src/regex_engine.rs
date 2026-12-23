//! Linear-time Pike VM regex engine (zero external dependencies).
//! Supports capture groups, non-capturing `(?:...)`, `{m,n}` bounded repeats,
//! lazy quantifiers (`*?`, `+?`, `??`, `{m,n}?`), `\b`/`\B` word boundaries,
//! basic `\p{L}`/`\p{N}`/`\p{Z}`/`\p{P}` classes, `(?i)`/`(?m)`/`(?s)` flags,
//! and `$0`..`$9` / `${n}` capture expansion. Mirrors `lumen_rt.c`.

pub const MAX_CAPS: usize = 16;

#[derive(Clone, Copy, Debug)]
struct Flags {
    icase: bool,
    multiline: bool,
    dotall: bool,
}

impl Flags {
    fn from_str(s: &str) -> Self {
        let mut f = Self {
            icase: false,
            multiline: false,
            dotall: false,
        };
        for b in s.bytes() {
            match b {
                b'i' => f.icase = true,
                b'm' => f.multiline = true,
                b's' => f.dotall = true,
                _ => {}
            }
        }
        f
    }
}

#[derive(Clone, Debug)]
enum Inst {
    Byte { b: u8, icase: bool },
    Any { dotall: bool },
    Class { negate: bool, bitmap: [u64; 4] },
    UClass { prop: u8, negate: bool },
    Bol { multiline: bool },
    Eol { multiline: bool },
    WordBound { negate: bool },
    Save(usize),
    Split(usize, usize),
    Jmp(usize),
    Match,
}

#[derive(Clone, Debug)]
pub struct Regex {
    prog: Vec<Inst>,
    start: usize,
    num_caps: usize,
}

struct Parser<'a> {
    pat: &'a [u8],
    pos: usize,
    prog: Vec<Inst>,
    next_cap: usize,
    flags: Flags,
}

struct Frag {
    start: usize,
    outs: Vec<usize>,
}

fn bitmap_set(bm: &mut [u64; 4], b: u8) {
    bm[(b >> 6) as usize] |= 1u64 << (b & 63);
}

fn bitmap_set_case(bm: &mut [u64; 4], b: u8, icase: bool) {
    bitmap_set(bm, b);
    if icase && b.is_ascii_alphabetic() {
        bitmap_set(bm, b.to_ascii_lowercase());
        bitmap_set(bm, b.to_ascii_uppercase());
    }
}

fn bitmap_has(bm: &[u64; 4], b: u8) -> bool {
    (bm[(b >> 6) as usize] & (1u64 << (b & 63))) != 0
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn match_unicode_prop(prop: u8, ch: char) -> bool {
    match prop {
        b'L' => ch.is_alphabetic(),
        b'N' => ch.is_numeric(),
        b'Z' => ch.is_whitespace(),
        b'P' => ch.is_ascii_punctuation() || (!ch.is_alphanumeric() && !ch.is_whitespace() && !ch.is_control()),
        _ => false,
    }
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
                if is_word_byte(b) {
                    bitmap_set(bm, b);
                }
            }
            true
        }
        b'W' => {
            for b in 0..=255u8 {
                if !is_word_byte(b) {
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

/// Where the search goes on after an empty match at `at`: behind the UTF-8
/// character there. The runtime's `rx_utf8_step` does the same.
fn after_empty(text: &[u8], at: usize) -> usize {
    let step = match text[at] {
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf7 => 4,
        _ => 1,
    };
    (at + step).min(text.len())
}

/// The value of ASCII digits; a number that is too large stays the largest.
fn decimal(digits: &[u8]) -> usize {
    digits.iter().fold(0, |n: usize, d| n.saturating_mul(10).saturating_add(usize::from(d - b'0')))
}

impl<'a> Parser<'a> {
    fn new(pat: &'a [u8], flags: Flags) -> Self {
        Self {
            pat,
            pos: 0,
            prog: Vec::new(),
            next_cap: 1,
            flags,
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

    fn atom_inst(&mut self, inst: Inst) -> Frag {
        let idx = self.emit(inst);
        let j = self.emit(Inst::Jmp(usize::MAX));
        Frag {
            start: idx,
            outs: vec![j],
        }
    }

    fn empty_frag(&mut self) -> Frag {
        let j = self.emit(Inst::Jmp(usize::MAX));
        Frag {
            start: j,
            outs: vec![j],
        }
    }

    fn parse_escape_atom(&mut self) -> Result<Inst, String> {
        if self.pos >= self.pat.len() {
            return Err("regex: trailing backslash".into());
        }
        let esc = self.pat[self.pos];
        self.pos += 1;
        if esc == b'b' {
            return Ok(Inst::WordBound { negate: false });
        }
        if esc == b'B' {
            return Ok(Inst::WordBound { negate: true });
        }
        if (esc == b'p' || esc == b'P') && self.pos < self.pat.len() && self.pat[self.pos] == b'{' {
            self.pos += 1;
            let start = self.pos;
            while self.pos < self.pat.len() && self.pat[self.pos] != b'}' {
                self.pos += 1;
            }
            if self.pos >= self.pat.len() {
                return Err("regex: unclosed \\p{...}".into());
            }
            let name = &self.pat[start..self.pos];
            self.pos += 1;
            let prop = name.first().copied().unwrap_or(0).to_ascii_uppercase();
            if !matches!(prop, b'L' | b'N' | b'Z' | b'P') {
                return Err("regex: unsupported unicode property".into());
            }
            return Ok(Inst::UClass {
                prop,
                negate: esc == b'P',
            });
        }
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
        Ok(Inst::Byte {
            b: ch,
            icase: self.flags.icase,
        })
    }

    fn parse_class(&mut self) -> Result<Inst, String> {
        let mut negate = false;
        if self.pos < self.pat.len() && self.pat[self.pos] == b'^' {
            negate = true;
            self.pos += 1;
        }
        let mut bm = [0u64; 4];
        let mut first = true;
        let ic = self.flags.icase;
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
                        bitmap_set_case(&mut bm, b, ic);
                    }
                } else {
                    bitmap_set_case(&mut bm, c, ic);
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
                    bitmap_set_case(&mut bm, b, ic);
                }
            } else {
                bitmap_set_case(&mut bm, c, ic);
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

    fn parse_group_or_flags(&mut self) -> Result<Option<Frag>, String> {
        // `(` already consumed
        let mut capture_slot: Option<usize> = None;
        if self.pos < self.pat.len() && self.pat[self.pos] == b'?' {
            self.pos += 1;
            if self.pos < self.pat.len() && self.pat[self.pos] == b':' {
                self.pos += 1;
            } else {
                // Inline flags (?ims) or (?i:...)
                let mut f = self.flags;
                let mut any_flag = false;
                while self.pos < self.pat.len()
                    && matches!(self.pat[self.pos], b'i' | b'm' | b's')
                {
                    match self.pat[self.pos] {
                        b'i' => f.icase = true,
                        b'm' => f.multiline = true,
                        b's' => f.dotall = true,
                        _ => {}
                    }
                    self.pos += 1;
                    any_flag = true;
                }
                if !any_flag {
                    return Err("regex: unsupported group syntax `(?...)`".into());
                }
                if self.pos < self.pat.len() && self.pat[self.pos] == b')' {
                    self.pos += 1;
                    self.flags = f;
                    return Ok(Some(self.empty_frag()));
                }
                if self.pos < self.pat.len() && self.pat[self.pos] == b':' {
                    self.pos += 1;
                    let saved = self.flags;
                    self.flags = f;
                    let inner = self.parse_alt()?;
                    self.flags = saved;
                    if self.pos >= self.pat.len() || self.pat[self.pos] != b')' {
                        return Err("regex: unclosed `(`".into());
                    }
                    self.pos += 1;
                    return Ok(Some(inner));
                }
                return Err("regex: unsupported inline flag group".into());
            }
        } else if self.next_cap < MAX_CAPS {
            let slot = self.next_cap;
            self.next_cap += 1;
            capture_slot = Some(slot);
        }

        let inner = self.parse_alt()?;
        if self.pos >= self.pat.len() || self.pat[self.pos] != b')' {
            return Err("regex: unclosed `(`".into());
        }
        self.pos += 1;

        if let Some(slot) = capture_slot {
            let s_open = self.emit(Inst::Save(slot * 2));
            let j_in = self.emit(Inst::Jmp(inner.start));
            let _ = j_in;
            let s_close = self.emit(Inst::Save(slot * 2 + 1));
            let j_out = self.emit(Inst::Jmp(usize::MAX));
            self.patch(inner.outs, s_close);
            Ok(Some(Frag {
                start: s_open,
                outs: vec![j_out],
            }))
        } else {
            Ok(Some(inner))
        }
    }

    fn parse_atom(&mut self) -> Result<Option<(Frag, usize)>, String> {
        if self.pos >= self.pat.len() {
            return Ok(None);
        }
        match self.pat[self.pos] {
            b'|' | b')' => Ok(None),
            b'*' | b'+' | b'?' | b'{' => Err("regex: quantifier has nothing to repeat".into()),
            b'(' => {
                let saved_pos = self.pos;
                self.pos += 1;
                let frag = self.parse_group_or_flags()?.unwrap();
                Ok(Some((frag, saved_pos)))
            }
            b'[' => {
                let saved_pos = self.pos;
                self.pos += 1;
                let inst = self.parse_class()?;
                Ok(Some((self.atom_inst(inst), saved_pos)))
            }
            b'.' => {
                let saved_pos = self.pos;
                self.pos += 1;
                let inst = Inst::Any {
                    dotall: self.flags.dotall,
                };
                Ok(Some((self.atom_inst(inst), saved_pos)))
            }
            b'^' => {
                let saved_pos = self.pos;
                self.pos += 1;
                let inst = Inst::Bol {
                    multiline: self.flags.multiline,
                };
                Ok(Some((self.atom_inst(inst), saved_pos)))
            }
            b'$' => {
                let saved_pos = self.pos;
                self.pos += 1;
                let inst = Inst::Eol {
                    multiline: self.flags.multiline,
                };
                Ok(Some((self.atom_inst(inst), saved_pos)))
            }
            b'\\' => {
                let saved_pos = self.pos;
                self.pos += 1;
                let inst = self.parse_escape_atom()?;
                Ok(Some((self.atom_inst(inst), saved_pos)))
            }
            b => {
                let saved_pos = self.pos;
                self.pos += 1;
                let inst = Inst::Byte {
                    b,
                    icase: self.flags.icase,
                };
                Ok(Some((self.atom_inst(inst), saved_pos)))
            }
        }
    }

    fn clone_atom_at(&mut self, atom_pat_pos: usize) -> Result<Frag, String> {
        let cur = self.pos;
        let saved_cap = self.next_cap;
        self.pos = atom_pat_pos;
        let (frag, _) = self.parse_atom()?.ok_or("regex: internal repeat error")?;
        self.pos = cur;
        let _ = saved_cap;
        Ok(frag)
    }

    fn parse_brace_quant(&mut self) -> Option<(usize, Option<usize>)> {
        let save = self.pos;
        if self.pos >= self.pat.len() || self.pat[self.pos] != b'{' {
            return None;
        }
        self.pos += 1;
        let m_start = self.pos;
        while self.pos < self.pat.len() && self.pat[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        if self.pos == m_start {
            self.pos = save;
            return None;
        }
        let min = decimal(&self.pat[m_start..self.pos]);
        if min > 64 {
            self.pos = save;
            return None;
        }
        if self.pos < self.pat.len() && self.pat[self.pos] == b'}' {
            self.pos += 1;
            return Some((min, Some(min)));
        }
        if self.pos >= self.pat.len() || self.pat[self.pos] != b',' {
            self.pos = save;
            return None;
        }
        self.pos += 1;
        if self.pos < self.pat.len() && self.pat[self.pos] == b'}' {
            self.pos += 1;
            return Some((min, None));
        }
        let n_start = self.pos;
        while self.pos < self.pat.len() && self.pat[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        if self.pos == n_start || self.pos >= self.pat.len() || self.pat[self.pos] != b'}' {
            self.pos = save;
            return None;
        }
        let max = decimal(&self.pat[n_start..self.pos]);
        if max < min || max > 64 {
            self.pos = save;
            return None;
        }
        self.pos += 1;
        Some((min, Some(max)))
    }

    fn apply_lazy_check(&mut self) -> bool {
        if self.pos < self.pat.len() && self.pat[self.pos] == b'?' {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn parse_term(&mut self) -> Result<Option<Frag>, String> {
        let Some((mut frag, atom_pos)) = self.parse_atom()? else {
            return Ok(None);
        };
        while self.pos < self.pat.len() {
            match self.pat[self.pos] {
                b'*' => {
                    self.pos += 1;
                    let lazy = self.apply_lazy_check();
                    let sp = if lazy {
                        self.emit(Inst::Split(usize::MAX, frag.start))
                    } else {
                        self.emit(Inst::Split(frag.start, usize::MAX))
                    };
                    self.patch(frag.outs, sp);
                    frag = Frag {
                        start: sp,
                        outs: vec![sp],
                    };
                }
                b'+' => {
                    self.pos += 1;
                    let lazy = self.apply_lazy_check();
                    let sp = if lazy {
                        self.emit(Inst::Split(usize::MAX, frag.start))
                    } else {
                        self.emit(Inst::Split(frag.start, usize::MAX))
                    };
                    self.patch(frag.outs, sp);
                    frag = Frag {
                        start: frag.start,
                        outs: vec![sp],
                    };
                }
                b'?' => {
                    self.pos += 1;
                    let lazy = self.apply_lazy_check();
                    let sp = if lazy {
                        self.emit(Inst::Split(usize::MAX, frag.start))
                    } else {
                        self.emit(Inst::Split(frag.start, usize::MAX))
                    };
                    let mut outs = frag.outs;
                    outs.push(sp);
                    frag = Frag { start: sp, outs };
                }
                b'{' => {
                    let Some((min, max)) = self.parse_brace_quant() else {
                        break;
                    };
                    let lazy = self.apply_lazy_check();
                    let mut seq: Option<Frag> = None;
                    for i in 0..min {
                        let copy = if i == 0 {
                            std::mem::replace(&mut frag, self.empty_frag())
                        } else {
                            self.clone_atom_at(atom_pos)?
                        };
                        seq = Some(match seq {
                            None => copy,
                            Some(prev) => {
                                self.patch(prev.outs, copy.start);
                                Frag {
                                    start: prev.start,
                                    outs: copy.outs,
                                }
                            }
                        });
                    }
                    if min == 0 {
                        // discard unused first frag placeholder cleanly (we don't run it)
                    }
                    match max {
                        None => {
                            let tail_atom = if min == 0 {
                                frag
                            } else {
                                self.clone_atom_at(atom_pos)?
                            };
                            let sp = if lazy {
                                self.emit(Inst::Split(usize::MAX, tail_atom.start))
                            } else {
                                self.emit(Inst::Split(tail_atom.start, usize::MAX))
                            };
                            self.patch(tail_atom.outs, sp);
                            let tail = Frag {
                                start: sp,
                                outs: vec![sp],
                            };
                            frag = match seq {
                                None => tail,
                                Some(prev) => {
                                    self.patch(prev.outs, tail.start);
                                    Frag {
                                        start: prev.start,
                                        outs: tail.outs,
                                    }
                                }
                            };
                        }
                        Some(mx) => {
                            let extra = mx - min;
                            let mut cur = seq;
                            for j in 0..extra {
                                let opt_atom = if min == 0 && j == 0 {
                                    std::mem::replace(&mut frag, self.empty_frag())
                                } else {
                                    self.clone_atom_at(atom_pos)?
                                };
                                let sp = if lazy {
                                    self.emit(Inst::Split(usize::MAX, opt_atom.start))
                                } else {
                                    self.emit(Inst::Split(opt_atom.start, usize::MAX))
                                };
                                let mut outs = opt_atom.outs;
                                outs.push(sp);
                                let opt = Frag { start: sp, outs };
                                cur = Some(match cur {
                                    None => opt,
                                    Some(prev) => {
                                        self.patch(prev.outs, opt.start);
                                        Frag {
                                            start: prev.start,
                                            outs: opt.outs,
                                        }
                                    }
                                });
                            }
                            frag = cur.unwrap_or_else(|| self.empty_frag());
                        }
                    }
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
            None => Ok(self.empty_frag()),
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

#[derive(Clone)]
struct Thread {
    pc: usize,
    wait: usize,
    caps: [isize; MAX_CAPS * 2],
}

impl Regex {
    pub fn compile(pattern: impl AsRef<[u8]>) -> Result<Self, String> {
        Self::compile_with_flags(pattern, "")
    }

    pub fn compile_with_flags(pattern: impl AsRef<[u8]>, flags: &str) -> Result<Self, String> {
        Self::build_fixed(pattern.as_ref(), flags)
    }

    fn build_fixed(pattern: &[u8], flags: &str) -> Result<Self, String> {
        let mut p = Parser::new(pattern, Flags::from_str(flags));
        let s_open = p.emit(Inst::Save(0));
        let j_start = p.emit(Inst::Jmp(usize::MAX));
        let root = p.parse_alt()?;
        if p.pos != p.pat.len() {
            return Err("regex: unexpected trailing `)`".into());
        }
        p.prog[j_start] = Inst::Jmp(root.start);
        let s_close = p.emit(Inst::Save(1));
        let m = p.emit(Inst::Match);
        p.patch(root.outs, s_close);
        let _ = m; // Save(1) is directly at s_close, m is at s_close + 1
        Ok(Self {
            prog: p.prog,
            start: s_open,
            num_caps: p.next_cap.min(MAX_CAPS),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn add_thread(
        &self,
        list: &mut Vec<Thread>,
        seen: &mut [usize],
        gen: usize,
        pc: usize,
        pos: usize,
        bytes: &[u8],
        caps: [isize; MAX_CAPS * 2],
    ) {
        if seen[pc] == gen {
            return;
        }
        seen[pc] = gen;
        match self.prog[pc] {
            Inst::Jmp(t) => self.add_thread(list, seen, gen, t, pos, bytes, caps),
            Inst::Split(a, b) => {
                self.add_thread(list, seen, gen, a, pos, bytes, caps);
                self.add_thread(list, seen, gen, b, pos, bytes, caps);
            }
            Inst::Save(slot) => {
                let mut nc = caps;
                if slot < nc.len() {
                    nc[slot] = pos as isize;
                }
                self.add_thread(list, seen, gen, pc + 1, pos, bytes, nc);
            }
            Inst::Bol { multiline } => {
                let ok = pos == 0 || (multiline && pos > 0 && bytes[pos - 1] == b'\n');
                if ok {
                    self.add_thread(list, seen, gen, pc + 1, pos, bytes, caps);
                }
            }
            Inst::Eol { multiline } => {
                let ok = pos == bytes.len() || (multiline && pos < bytes.len() && bytes[pos] == b'\n');
                if ok {
                    self.add_thread(list, seen, gen, pc + 1, pos, bytes, caps);
                }
            }
            Inst::WordBound { negate } => {
                let prev_w = pos > 0 && is_word_byte(bytes[pos - 1]);
                let next_w = pos < bytes.len() && is_word_byte(bytes[pos]);
                if (prev_w != next_w) ^ negate {
                    self.add_thread(list, seen, gen, pc + 1, pos, bytes, caps);
                }
            }
            _ => list.push(Thread { pc, wait: 0, caps }),
        }
    }

    fn match_caps_at(&self, bytes: &[u8], start: usize) -> Option<[isize; MAX_CAPS * 2]> {
        let n = self.prog.len();
        let mut clist: Vec<Thread> = Vec::with_capacity(n);
        let mut nlist: Vec<Thread> = Vec::with_capacity(n);
        let mut seen = vec![0usize; n];
        let mut gen = 1usize;

        let init_caps = [-1isize; MAX_CAPS * 2];
        self.add_thread(&mut clist, &mut seen, gen, self.start, start, bytes, init_caps);
        let mut best: Option<[isize; MAX_CAPS * 2]> = None;

        for i in start..=bytes.len() {
            if clist.is_empty() {
                break;
            }
            nlist.clear();
            gen += 1;
            let has_byte = i < bytes.len();
            for th in &clist {
                if th.wait > 0 {
                    if has_byte {
                        if th.wait == 1 {
                            self.add_thread(&mut nlist, &mut seen, gen, th.pc + 1, i + 1, bytes, th.caps);
                        } else {
                            nlist.push(Thread {
                                pc: th.pc,
                                wait: th.wait - 1,
                                caps: th.caps,
                            });
                        }
                    }
                    continue;
                }
                match &self.prog[th.pc] {
                    Inst::Match => {
                        best = Some(th.caps);
                        break;
                    }
                    Inst::Byte { b, icase } => {
                        if has_byte {
                            let c = bytes[i];
                            let ok = if *icase {
                                c.eq_ignore_ascii_case(b)
                            } else {
                                c == *b
                            };
                            if ok {
                                self.add_thread(&mut nlist, &mut seen, gen, th.pc + 1, i + 1, bytes, th.caps);
                            }
                        }
                    }
                    Inst::Any { dotall } => {
                        if has_byte && (*dotall || bytes[i] != b'\n') {
                            self.add_thread(&mut nlist, &mut seen, gen, th.pc + 1, i + 1, bytes, th.caps);
                        }
                    }
                    Inst::Class { negate, bitmap } => {
                        if has_byte && (bitmap_has(bitmap, bytes[i]) ^ *negate) {
                            self.add_thread(&mut nlist, &mut seen, gen, th.pc + 1, i + 1, bytes, th.caps);
                        }
                    }
                    Inst::UClass { prop, negate } if has_byte => {
                        if let Ok(s) = std::str::from_utf8(&bytes[i..]) {
                            if let Some(ch) = s.chars().next() {
                                if match_unicode_prop(*prop, ch) ^ *negate {
                                    let clen = ch.len_utf8();
                                    if clen == 1 {
                                        self.add_thread(&mut nlist, &mut seen, gen, th.pc + 1, i + 1, bytes, th.caps);
                                    } else {
                                        nlist.push(Thread {
                                            pc: th.pc,
                                            wait: clen - 1,
                                            caps: th.caps,
                                        });
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            std::mem::swap(&mut clist, &mut nlist);
        }
        best
    }

    pub fn is_match(&self, text: &[u8]) -> bool {
        self.find_span(text).is_some()
    }

    pub fn find_span(&self, text: &[u8]) -> Option<(usize, usize)> {
        self.find_captures_from(text, 0)
            .map(|c| (c[0] as usize, c[1] as usize))
    }

    pub fn find_captures_from(&self, text: &[u8], from: usize) -> Option<[isize; MAX_CAPS * 2]> {
        for start in from..=text.len() {
            if let Some(c) = self.match_caps_at(text, start) {
                return Some(c);
            }
        }
        None
    }

    pub fn captures<'t>(&self, text: &'t [u8]) -> Vec<Option<&'t [u8]>> {
        let Some(c) = self.find_captures_from(text, 0) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(self.num_caps);
        for g in 0..self.num_caps {
            let s = c[g * 2];
            let e = c[g * 2 + 1];
            if s >= 0 && e >= s && (e as usize) <= text.len() {
                out.push(Some(&text[s as usize..e as usize]));
            } else {
                out.push(None);
            }
        }
        out
    }

    pub fn find_all<'t>(&self, text: &'t [u8]) -> Vec<&'t [u8]> {
        let mut out = Vec::new();
        let mut pos = 0usize;
        while pos <= text.len() {
            let Some(c) = self.find_captures_from(text, pos) else {
                break;
            };
            let (s, e) = (c[0] as usize, c[1] as usize);
            out.push(&text[s..e]);
            if e > s {
                pos = e;
            } else if s < text.len() {
                pos = after_empty(text, s);
            } else {
                break;
            }
        }
        out
    }

    fn expand_repl(text: &[u8], caps: &[isize; MAX_CAPS * 2], repl: &[u8], out: &mut Vec<u8>) {
        let mut i = 0;
        while i < repl.len() {
            if repl[i] == b'$' && i + 1 < repl.len() {
                let nxt = repl[i + 1];
                if nxt == b'$' {
                    out.push(b'$');
                    i += 2;
                    continue;
                }
                if nxt.is_ascii_digit() {
                    let g = (nxt - b'0') as usize;
                    if g < MAX_CAPS && caps[g * 2] >= 0 && caps[g * 2 + 1] >= caps[g * 2] {
                        out.extend_from_slice(&text[caps[g * 2] as usize..caps[g * 2 + 1] as usize]);
                    }
                    i += 2;
                    continue;
                }
                if nxt == b'{' {
                    let mut j = i + 2;
                    while j < repl.len() && repl[j].is_ascii_digit() {
                        j += 1;
                    }
                    if j > i + 2 && j < repl.len() && repl[j] == b'}' {
                        let g = decimal(&repl[i + 2..j]);
                        if g < MAX_CAPS && caps[g * 2] >= 0 && caps[g * 2 + 1] >= caps[g * 2] {
                            out.extend_from_slice(&text[caps[g * 2] as usize..caps[g * 2 + 1] as usize]);
                        }
                        i = j + 1;
                        continue;
                    }
                }
            }
            out.push(repl[i]);
            i += 1;
        }
    }

    pub fn replace(&self, text: &[u8], repl: &[u8]) -> Vec<u8> {
        let Some(c) = self.find_captures_from(text, 0) else {
            return text.to_vec();
        };
        let (s, e) = (c[0] as usize, c[1] as usize);
        let mut out = Vec::with_capacity(text.len() + repl.len());
        out.extend_from_slice(&text[..s]);
        Self::expand_repl(text, &c, repl, &mut out);
        out.extend_from_slice(&text[e..]);
        out
    }

    pub fn replace_all(&self, text: &[u8], repl: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(text.len());
        let mut last_emit = 0usize;
        let mut pos = 0usize;
        while pos <= text.len() {
            let Some(c) = self.find_captures_from(text, pos) else {
                break;
            };
            let (s, e) = (c[0] as usize, c[1] as usize);
            out.extend_from_slice(&text[last_emit..s]);
            Self::expand_repl(text, &c, repl, &mut out);
            last_emit = e;
            if e > s {
                pos = e;
            } else if s < text.len() {
                let end = after_empty(text, s);
                out.extend_from_slice(&text[s..end]);
                last_emit = end;
                pos = end;
            } else {
                break;
            }
        }
        if last_emit < text.len() {
            out.extend_from_slice(&text[last_emit..]);
        }
        out
    }

    pub fn split<'t>(&self, text: &'t [u8]) -> Vec<&'t [u8]> {
        let mut out = Vec::new();
        let mut last = 0usize;
        let mut pos = 0usize;
        while pos <= text.len() {
            let Some((s, e)) = self.find_captures_from(text, pos).map(|c| (c[0] as usize, c[1] as usize)) else {
                break;
            };
            if e == s && s == last && s < text.len() {
                pos = after_empty(text, s);
                continue;
            }
            out.push(&text[last..s]);
            last = e;
            if e > s {
                pos = e;
            } else if s < text.len() {
                pos = after_empty(text, s);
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

    fn rx(pattern: &str) -> Regex {
        Regex::compile(pattern).unwrap()
    }

    fn text(parts: Vec<&[u8]>) -> Vec<&str> {
        parts.into_iter().map(|p| std::str::from_utf8(p).unwrap()).collect()
    }

    #[test]
    fn basic_and_redos_resistance() {
        let re = rx(r"^[\w.+-]+@[a-zA-Z0-9-]+\.[a-zA-Z]{0,}$|^[a-z0-9]+$");
        assert!(!re.is_match(b"bad@@"));
        assert!(rx(r"\d+").is_match(b"abc123def"));
        assert_eq!(
            text(rx(r"\d+").find_all(b"a1b22c333")),
            vec!["1", "22", "333"]
        );
        assert_eq!(
            text(rx(r",\s*").split(b"a, b,c")),
            vec!["a", "b", "c"]
        );
        assert_eq!(
            rx("foo").replace_all(b"foo bar foo", b"baz"),
            b"baz bar baz"
        );
        // Thompson/Pike VM linear-time ReDoS immunity test (a?^25 a^25):
        let pat = format!("{}{}", "a?".repeat(25), "a".repeat(25));
        let txt = "a".repeat(25);
        assert!(rx(&pat).is_match(txt.as_bytes()));
    }

    #[test]
    fn captures_lazy_bounds_flags_and_backrefs() {
        let r1 = rx(r"(\w+)=(\d+)");
        assert_eq!(
            r1.captures(b"x=42"),
            vec![Some(&b"x=42"[..]), Some(b"x"), Some(b"42")]
        );
        assert_eq!(
            r1.replace_all(b"a=1 b=2", b"$2:$1"),
            b"1:a 2:b"
        );
        assert_eq!(
            text(rx(r"a+?").find_all(b"aaa")),
            vec!["a", "a", "a"]
        );
        assert_eq!(
            text(rx(r"\bcat\b").find_all(b"cat scatter cat")),
            vec!["cat", "cat"]
        );
        assert_eq!(
            text(rx(r"(?i)hello").find_all(b"HeLLo")),
            vec!["HeLLo"]
        );
        assert_eq!(
            text(rx(r"\d{2,3}").find_all(b"1 22 333 4444")),
            vec!["22", "333", "444"]
        );
        assert!(rx(r"\p{L}+\p{N}+").is_match(b"abc123"));
    }

    #[test]
    fn text_of_any_bytes_is_searched_byte_by_byte() {
        let e = "\u{e9}".as_bytes();
        assert_eq!(rx(".").find_span(e), Some((0, 1)));
        assert_eq!(rx("x?").find_all(e), vec![b"", b""]);
        assert_eq!(rx("x*").replace_all(e, b"-"), b"-\xc3\xa9-");
        assert_eq!(rx("a").split(b"\xffa\xfe"), vec![b"\xff", b"\xfe"]);
        // A count that does not fit in a number is refused, like one above 64.
        assert!(Regex::compile("a{99999999999999999999999}").is_err());
    }
}
