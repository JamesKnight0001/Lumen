//! C header to Lumen FFI binding generator (`lumen bindgen`).
//! Uses bundled `clang -Xclang -ast-dump=json -fsyntax-only` when available,
//! with a clean pure-Rust C header fallback for standalone headers.
use crate::cabi::DataModel;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone)]
pub struct BindgenOptions {
    pub lib_name: Option<String>,
    pub prefix: Option<String>,
    pub include_dirs: Vec<String>,
    pub defines: Vec<String>,
    pub data_model: DataModel,
}

impl Default for BindgenOptions {
    fn default() -> Self {
        Self {
            lib_name: None,
            prefix: None,
            include_dirs: Vec::new(),
            defines: Vec::new(),
            data_model: DataModel::host_default(),
        }
    }
}

#[derive(Debug, Clone)]
enum Json {
    Null,
    Bool(bool),
    Num(#[allow(dead_code)] i64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    fn get(&self, key: &str) -> Option<&Json> {
        if let Json::Obj(kvs) = self {
            kvs.iter().find(|(k, _)| k == key).map(|(_, v)| v)
        } else {
            None
        }
    }
    fn as_str(&self) -> Option<&str> {
        if let Json::Str(s) = self { Some(s) } else { None }
    }
    fn as_arr(&self) -> Option<&[Json]> {
        if let Json::Arr(v) = self { Some(v) } else { None }
    }
    fn as_bool(&self) -> Option<bool> {
        if let Json::Bool(b) = self { Some(*b) } else { None }
    }
}

struct JsonParser<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn ws(&mut self) {
        while self.pos < self.b.len() && self.b[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }
    fn parse(&mut self) -> Result<Json, String> {
        self.ws();
        if self.pos >= self.b.len() {
            return Err("unexpected EOF in clang JSON AST".into());
        }
        match self.b[self.pos] {
            b'{' => {
                self.pos += 1;
                self.ws();
                let mut pairs = Vec::new();
                if self.pos < self.b.len() && self.b[self.pos] == b'}' {
                    self.pos += 1;
                    return Ok(Json::Obj(pairs));
                }
                loop {
                    self.ws();
                    let k = self.parse_str()?;
                    self.ws();
                    if self.pos >= self.b.len() || self.b[self.pos] != b':' {
                        return Err("expected ':' in JSON".into());
                    }
                    self.pos += 1;
                    let v = self.parse()?;
                    pairs.push((k, v));
                    self.ws();
                    if self.pos < self.b.len() && self.b[self.pos] == b',' {
                        self.pos += 1;
                        continue;
                    }
                    if self.pos < self.b.len() && self.b[self.pos] == b'}' {
                        self.pos += 1;
                        break;
                    }
                    return Err("expected ',' or '}' in JSON".into());
                }
                Ok(Json::Obj(pairs))
            }
            b'[' => {
                self.pos += 1;
                self.ws();
                let mut items = Vec::new();
                if self.pos < self.b.len() && self.b[self.pos] == b']' {
                    self.pos += 1;
                    return Ok(Json::Arr(items));
                }
                loop {
                    items.push(self.parse()?);
                    self.ws();
                    if self.pos < self.b.len() && self.b[self.pos] == b',' {
                        self.pos += 1;
                        continue;
                    }
                    if self.pos < self.b.len() && self.b[self.pos] == b']' {
                        self.pos += 1;
                        break;
                    }
                    return Err("expected ',' or ']' in JSON".into());
                }
                Ok(Json::Arr(items))
            }
            b'"' => Ok(Json::Str(self.parse_str()?)),
            b't' => {
                self.pos += 4;
                Ok(Json::Bool(true))
            }
            b'f' => {
                self.pos += 5;
                Ok(Json::Bool(false))
            }
            b'n' => {
                self.pos += 4;
                Ok(Json::Null)
            }
            _ => {
                let start = self.pos;
                if self.b[self.pos] == b'-' {
                    self.pos += 1;
                }
                while self.pos < self.b.len()
                    && (self.b[self.pos].is_ascii_digit()
                        || matches!(self.b[self.pos], b'.' | b'e' | b'E' | b'+' | b'-'))
                {
                    self.pos += 1;
                }
                let s = std::str::from_utf8(&self.b[start..self.pos]).unwrap_or("0");
                let n = s.parse::<i64>().unwrap_or(0);
                Ok(Json::Num(n))
            }
        }
    }
    fn parse_str(&mut self) -> Result<String, String> {
        if self.pos >= self.b.len() || self.b[self.pos] != b'"' {
            return Err("expected JSON string".into());
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.b.len() {
            let c = self.b[self.pos];
            self.pos += 1;
            if c == b'"' {
                return Ok(out);
            }
            if c == b'\\' && self.pos < self.b.len() {
                let e = self.b[self.pos];
                self.pos += 1;
                match e {
                    b'n' => out.push('\n'),
                    b't' => out.push('\t'),
                    b'r' => out.push('\r'),
                    b'\\' => out.push('\\'),
                    b'"' => out.push('"'),
                    b'/' => out.push('/'),
                    b'u' if self.pos + 4 <= self.b.len() => {
                        let hx = std::str::from_utf8(&self.b[self.pos..self.pos + 4]).unwrap_or("0");
                        if let Ok(cp) = u32::from_str_radix(hx, 16) {
                            if let Some(ch) = char::from_u32(cp) {
                                out.push(ch);
                            }
                        }
                        self.pos += 4;
                    }
                    other => out.push(other as char),
                }
            } else {
                out.push(c as char);
            }
        }
        Err("unterminated JSON string".into())
    }
}

#[derive(Debug, Clone)]
enum ConstVal {
    Int(i64),
    Str(String),
}

#[derive(Debug, Clone)]
struct FieldBinding {
    name: String,
    ty: String,
    is_volatile: bool,
    bit_width: Option<u8>,
}

#[derive(Debug, Clone)]
struct RecordBinding {
    is_union: bool,
    fields: Vec<FieldBinding>,
}

type CParam = (String, String);

#[derive(Debug, Clone)]
struct CFnDecl {
    name: String,
    params: Vec<CParam>,
    ret: Option<String>,
    is_variadic: bool,
}

#[derive(Debug, Default)]
struct Bindings {
    consts: Vec<(String, ConstVal)>,
    records: BTreeMap<String, RecordBinding>,
    fns: Vec<CFnDecl>,
}

fn has_volatile_qual(raw: &str) -> bool {
    raw.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .any(|w| w == "volatile")
}

fn strip_c_qualifiers(raw: &str) -> String {
    let mut parts = Vec::new();
    for tok in raw.split_whitespace() {
        if matches!(
            tok,
            "const" | "volatile" | "restrict" | "__restrict" | "__restrict__" | "struct" | "union" | "enum"
        ) {
            continue;
        }
        parts.push(tok);
    }
    let mut s = parts.join(" ");
    while s.contains("  ") {
        s = s.replace("  ", " ");
    }
    s.trim().to_string()
}

fn split_c_params(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                out.push(s[start..idx].trim().to_string());
                start = idx + 1;
            }
            _ => {}
        }
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        out.push(tail.to_string());
    }
    out
}

fn parse_c_fn_ptr(raw: &str, model: DataModel, aliases: &HashMap<String, String>) -> Option<String> {
    let s = raw.trim();
    let marker = s.find("(*")?;
    let ret_part = s[..marker].trim();
    let after_star = &s[marker + 2..];
    // Balance parens around `(*name)`
    let mut depth = 1i32;
    let mut end_ptr = None;
    for (i, ch) in after_star.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    end_ptr = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let end_ptr = end_ptr?;
    let rest = after_star[end_ptr + 1..].trim();
    if !rest.starts_with('(') || !rest.ends_with(')') {
        return None;
    }
    let params_inner = rest[1..rest.len() - 1].trim();
    let mut mapped_params = Vec::new();
    if !params_inner.is_empty() && params_inner != "void" {
        for p in split_c_params(params_inner) {
            if p == "..." {
                continue;
            }
            // Parameter may have an optional name or just a type
            let (pty, _) = if p.contains("(*") {
                (p.as_str(), "")
            } else if let Some(sp) = p.rfind(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
                let tail = p[sp + 1..].trim();
                let head = p[..=sp].trim();
                if tail.is_empty()
                    || head.is_empty()
                    || matches!(tail, "int" | "long" | "short" | "char" | "unsigned" | "signed" | "float" | "double" | "void" | "bool")
                {
                    (p.as_str(), "")
                } else {
                    (head, tail)
                }
            } else {
                (p.as_str(), "")
            };
            let m = map_c_type_depth(pty, model, aliases, 0);
            mapped_params.push(if m.is_empty() { "*u8".into() } else { m });
        }
    }
    let mret = map_c_type_depth(ret_part, model, aliases, 0);
    let ret_str = if mret.is_empty() {
        "nil".to_string()
    } else {
        mret
    };
    Some(format!("fn({}) -> {}", mapped_params.join(", "), ret_str))
}

fn map_c_type_with_ctx(
    raw: &str,
    model: DataModel,
    aliases: &HashMap<String, String>,
) -> String {
    map_c_type_depth(raw, model, aliases, 0)
}

fn map_c_type_depth(
    raw: &str,
    model: DataModel,
    aliases: &HashMap<String, String>,
    depth: usize,
) -> String {
    if depth > 16 {
        return "*u8".into();
    }
    let trimmed = raw.trim();
    if trimmed.starts_with("fn(") {
        return trimmed.to_string();
    }
    if trimmed.contains("(*") {
        if let Some(fp) = parse_c_fn_ptr(trimmed, model, aliases) {
            return fp;
        }
    }
    // Check fixed / flexible arrays: e.g. `int[4]`, `const uint8_t [2][3]`, `int[]`
    if trimmed.ends_with(']') {
        if let Some(lb) = trimmed.find('[') {
            let elem_raw = trimmed[..lb].trim();
            let mut dims = Vec::new();
            let mut rem = &trimmed[lb..];
            while rem.starts_with('[') {
                if let Some(rb) = rem.find(']') {
                    let dim_str = rem[1..rb].trim();
                    let n = if dim_str.is_empty() {
                        0usize
                    } else {
                        dim_str.parse::<usize>().unwrap_or(0)
                    };
                    dims.push(n);
                    rem = rem[rb + 1..].trim();
                } else {
                    break;
                }
            }
            if !dims.is_empty() && rem.is_empty() {
                let mut cur = map_c_type_depth(elem_raw, model, aliases, depth + 1);
                if cur.is_empty() {
                    cur = "u8".into();
                }
                for d in dims.into_iter().rev() {
                    cur = format!("[{cur}; {d}]");
                }
                return cur;
            }
        }
    }
    let s = strip_c_qualifiers(trimmed);
    if s.ends_with('*') {
        let inner = s.trim_end_matches('*').trim();
        if matches!(inner, "void" | "char" | "signed char" | "unsigned char") || inner.is_empty() {
            return "*u8".into();
        }
        let mapped = map_c_type_depth(inner, model, aliases, depth + 1);
        return if mapped.is_empty() {
            "*u8".into()
        } else {
            format!("*{mapped}")
        };
    }
    match s.as_str() {
        "void" => String::new(),
        "bool" | "_Bool" => "bool".into(),
        "char" | "signed char" | "int8_t" => "i8".into(),
        "unsigned char" | "uint8_t" => "u8".into(),
        "short" | "short int" | "signed short" | "signed short int" | "int16_t" => "i16".into(),
        "unsigned short" | "unsigned short int" | "uint16_t" => "u16".into(),
        "int" | "signed" | "signed int" | "int32_t" => "i32".into(),
        "unsigned" | "unsigned int" | "uint32_t" => "u32".into(),
        "long" | "long int" | "signed long" | "signed long int" => {
            if matches!(model, DataModel::Lp64) {
                "i64".into()
            } else {
                "i32".into()
            }
        }
        "unsigned long" | "unsigned long int" => {
            if matches!(model, DataModel::Lp64) {
                "u64".into()
            } else {
                "u32".into()
            }
        }
        "long long" | "long long int" | "signed long long" | "int64_t" => "i64".into(),
        "unsigned long long" | "unsigned long long int" | "uint64_t" => "u64".into(),
        "size_t" | "uintptr_t" => "usize".into(),
        "ssize_t" | "ptrdiff_t" | "intptr_t" => "isize".into(),
        "_Float16" => "f16".into(),
        "__bf16" => "bf16".into(),
        "float" => "f32".into(),
        "double" | "long double" => "f64".into(),
        other => {
            if let Some(target) = aliases.get(other) {
                if target != other {
                    return map_c_type_depth(target, model, aliases, depth + 1);
                }
            }
            other
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect()
        }
    }
}

fn eval_define_int(expr: &str, known: &HashMap<String, i64>) -> Option<i64> {
    let mut s = expr.trim().to_string();
    // Strip wrapping parens if balanced
    while s.starts_with('(') && s.ends_with(')') && s.len() >= 2 {
        let mut d = 0i32;
        let mut whole = true;
        for (idx, ch) in s.char_indices() {
            match ch {
                '(' => d += 1,
                ')' => {
                    d -= 1;
                    if d == 0 && idx + 1 < s.len() {
                        whole = false;
                        break;
                    }
                }
                _ => {}
            }
        }
        if whole && d == 0 {
            s = s[1..s.len() - 1].trim().to_string();
        } else {
            break;
        }
    }
    if s.is_empty() {
        return None;
    }
    // Single char literal 'a'
    if s.starts_with('\'') && s.ends_with('\'') && s.len() == 3 {
        return Some(s.as_bytes()[1] as i64);
    }
    // Handle binary ops (lowest precedence first, right-to-left)
    for (op, is_shift) in [("<<", true), (">>", true), ("|", false), ("^", false), ("&", false), ("+", false), ("-", false)] {
        let mut depth = 0i32;
        let bytes = s.as_bytes();
        let oplen = op.len();
        if s.len() > oplen {
            for pos in (1..=(s.len() - oplen)).rev() {
                match bytes[pos] {
                    b')' => depth += 1,
                    b'(' => depth -= 1,
                    _ => {}
                }
                if depth == 0 && &s[pos..pos + oplen] == op {
                    let lhs = s[..pos].trim();
                    let rhs = s[pos + oplen..].trim();
                    if lhs.is_empty() && op == "-" {
                        continue;
                    }
                    if let (Some(l), Some(r)) = (eval_define_int(lhs, known), eval_define_int(rhs, known)) {
                        let _ = is_shift;
                        return Some(match op {
                            "<<" => l.wrapping_shl(r as u32),
                            ">>" => l.wrapping_shr(r as u32),
                            "|" => l | r,
                            "^" => l ^ r,
                            "&" => l & r,
                            "+" => l.wrapping_add(r),
                            "-" => l.wrapping_sub(r),
                            _ => return None,
                        });
                    }
                }
            }
        }
    }
    if let Some(rest) = s.strip_prefix('-') {
        return eval_define_int(rest, known).map(|v| v.wrapping_neg());
    }
    if let Some(rest) = s.strip_prefix('~') {
        return eval_define_int(rest, known).map(|v| !v);
    }
    if let Some(v) = known.get(&s) {
        return Some(*v);
    }
    // Strip integer suffixes u/U/l/L
    let num = s.trim_end_matches(['u', 'U', 'l', 'L']);
    if let Some(hx) = num.strip_prefix("0x").or_else(|| num.strip_prefix("0X")) {
        return i64::from_str_radix(hx, 16).ok();
    }
    if let Some(bn) = num.strip_prefix("0b").or_else(|| num.strip_prefix("0B")) {
        return i64::from_str_radix(bn, 2).ok();
    }
    if num.starts_with('0') && num.len() > 1 && num.chars().all(|c| ('0'..='7').contains(&c)) {
        return i64::from_str_radix(&num[1..], 8).ok();
    }
    num.parse::<i64>().ok()
}

fn unescape_c_define_str(s: &str) -> Option<String> {
    let t = s.trim();
    if !(t.starts_with('"') && t.ends_with('"') && t.len() >= 2) {
        return None;
    }
    let inner = &t[1..t.len() - 1];
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                other => {
                    out.push('\\');
                    out.push(other);
                }
            }
        } else {
            out.push(c);
        }
    }
    Some(out)
}

fn extract_defines(header_src: &str, macro_dump: Option<&str>, b: &mut Bindings) {
    let mut header_macro_names = Vec::new();
    let mut header_macro_raw: HashMap<String, String> = HashMap::new();
    let clean = strip_c_comments(header_src);
    for line in clean.lines() {
        let t = line.trim();
        let Some(rest) = t.strip_prefix('#') else { continue };
        let rest = rest.trim_start();
        let Some(def) = rest.strip_prefix("define") else { continue };
        if !def.starts_with(|c: char| c.is_ascii_whitespace()) {
            continue;
        }
        let def = def.trim_start();
        let name_end = def
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .unwrap_or(def.len());
        if name_end == 0 {
            continue;
        }
        let name = &def[..name_end];
        let tail = &def[name_end..];
        // Skip function-like macros `NAME(a, b)`
        if tail.starts_with('(') {
            continue;
        }
        let val_str = tail.trim();
        if val_str.is_empty() {
            continue;
        }
        header_macro_names.push(name.to_string());
        header_macro_raw.insert(name.to_string(), val_str.to_string());
    }

    let mut dump_map: HashMap<String, String> = HashMap::new();
    if let Some(dump) = macro_dump {
        for line in dump.lines() {
            if let Some(def) = line.trim().strip_prefix("#define ") {
                if let Some((nm, val)) = def.split_once(char::is_whitespace) {
                    if !nm.contains('(') {
                        dump_map.insert(nm.trim().to_string(), val.trim().to_string());
                    }
                }
            }
        }
    }

    let mut known_ints: HashMap<String, i64> = HashMap::new();
    for name in header_macro_names {
        let raw_val = dump_map
            .get(&name)
            .or_else(|| header_macro_raw.get(&name))
            .map(String::as_str)
            .unwrap_or("");
        if let Some(n) = eval_define_int(raw_val, &known_ints) {
            known_ints.insert(name.clone(), n);
            b.consts.push((name, ConstVal::Int(n)));
        } else if let Some(sv) = unescape_c_define_str(raw_val) {
            b.consts.push((name, ConstVal::Str(sv)));
        }
    }
}

fn sanitize_ident(s: &str, fallback: &str) -> String {
    let clean: String = s
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if clean.is_empty() || matches!(clean.as_str(), "type" | "fn" | "let" | "in" | "as" | "if" | "else" | "match" | "return" | "struct") {
        if clean.is_empty() { fallback.into() } else { format!("{clean}_") }
    } else {
        clean
    }
}

fn node_loc_file(node: &Json) -> Option<&str> {
    let loc = node.get("loc")?;
    if let Some(inc) = loc
        .get("includedFrom")
        .and_then(|v| v.get("file"))
        .and_then(|v| v.as_str())
    {
        return Some(inc);
    }
    if let Some(f) = loc.get("file").and_then(|v| v.as_str()) {
        return Some(f);
    }
    None
}

fn find_json_value_i64(node: &Json) -> Option<i64> {
    if let Some(s) = node.get("value").and_then(|v| v.as_str()) {
        if let Ok(n) = s.parse::<i64>() {
            return Some(n);
        }
    }
    if let Some(arr) = node.get("inner").and_then(|v| v.as_arr()) {
        for c in arr {
            if let Some(n) = find_json_value_i64(c) {
                return Some(n);
            }
        }
    }
    None
}

fn parse_clang_json(
    json_str: &str,
    header: &Path,
    model: DataModel,
    b: &mut Bindings,
) -> Result<(), String> {
    let mut p = JsonParser {
        b: json_str.as_bytes(),
        pos: 0,
    };
    let root = p.parse()?;
    let hname = header
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    let Some(inner) = root.get("inner").and_then(|v| v.as_arr()) else {
        return Ok(());
    };
    let mut typedef_records: BTreeMap<String, String> = BTreeMap::new();
    let mut typedef_aliases: HashMap<String, String> = HashMap::new();
    let mut anon_id_to_rec: BTreeMap<String, RecordBinding> = BTreeMap::new();
    let mut id_to_rec_name: HashMap<String, String> = HashMap::new();
    let mut cur_file_local = false;

    for node in inner {
        if let Some(f) = node_loc_file(node) {
            let norm = f.replace('\\', "/");
            cur_file_local = norm == hname || norm.ends_with(&format!("/{hname}"));
        }
        let kind = node.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        let is_implicit = node.get("isImplicit").and_then(|v| v.as_bool()) == Some(true);
        if kind == "TypedefDecl" && !is_implicit {
            if let Some(tname) = node.get("name").and_then(|v| v.as_str()) {
                let qual = node
                    .get("type")
                    .and_then(|t| t.get("desugaredQualType").or_else(|| t.get("qualType")))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !qual.is_empty()
                    && !qual.contains("unnamed struct")
                    && !qual.contains("unnamed union")
                {
                    typedef_aliases
                        .entry(tname.to_string())
                        .or_insert_with(|| qual.to_string());
                }
            }
        }
        if !cur_file_local || is_implicit {
            continue;
        }
        match kind {
            "EnumDecl" => {
                if let Some(items) = node.get("inner").and_then(|v| v.as_arr()) {
                    let mut next_val = 0i64;
                    for ec in items {
                        if ec.get("kind").and_then(|v| v.as_str()) != Some("EnumConstantDecl") {
                            continue;
                        }
                        if let Some(name) = ec.get("name").and_then(|v| v.as_str()) {
                            let val = find_json_value_i64(ec).unwrap_or(next_val);
                            b.consts.push((name.to_string(), ConstVal::Int(val)));
                            next_val = val + 1;
                        }
                    }
                }
            }
            "RecordDecl" => {
                let is_union = node.get("tagUsed").and_then(|v| v.as_str()) == Some("union");
                let fields: Vec<FieldBinding> = node
                    .get("inner")
                    .and_then(|v| v.as_arr())
                    .map(|arr| {
                        arr.iter()
                            .filter(|c| c.get("kind").and_then(|v| v.as_str()) == Some("FieldDecl"))
                            .enumerate()
                            .map(|(i, fld)| {
                                let fnm = fld
                                    .get("name")
                                    .and_then(|v| v.as_str())
                                    .map(|s| sanitize_ident(s, &format!("f{i}")))
                                    .unwrap_or_else(|| format!("f{i}"));
                                let raw_qual = fld
                                    .get("type")
                                    .and_then(|t| t.get("qualType"))
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                let is_volatile = has_volatile_qual(raw_qual);
                                let fty = map_c_type_with_ctx(raw_qual, model, &typedef_aliases);
                                let bit_width = if fld.get("isBitfield").and_then(|v| v.as_bool()) == Some(true) {
                                    find_json_value_i64(fld).and_then(|v| u8::try_from(v).ok())
                                } else {
                                    None
                                };
                                FieldBinding {
                                    name: fnm,
                                    ty: if fty.is_empty() { "*u8".into() } else { fty },
                                    is_volatile,
                                    bit_width,
                                }
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if !fields.is_empty() {
                    let rec = RecordBinding { is_union, fields };
                    let name = node
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim();
                    if !name.is_empty() {
                        if let Some(id) = node.get("id").and_then(|v| v.as_str()) {
                            id_to_rec_name.insert(id.to_string(), name.to_string());
                        }
                        b.records.insert(name.to_string(), rec);
                    } else if let Some(id) = node.get("id").and_then(|v| v.as_str()) {
                        anon_id_to_rec.insert(id.to_string(), rec);
                    }
                }
            }
            "TypedefDecl" => {
                if let Some(tname) = node.get("name").and_then(|v| v.as_str()) {
                    let qual = node
                        .get("type")
                        .and_then(|t| t.get("qualType"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if !qual.is_empty() && !qual.contains("unnamed struct") && !qual.contains("unnamed union") {
                        typedef_aliases.insert(tname.to_string(), qual.to_string());
                    }
                    if let Some(arr) = node.get("inner").and_then(|v| v.as_arr()) {
                        for c in arr {
                            let tag_id = c
                                .get("ownedTagDecl")
                                .and_then(|od| od.get("id"))
                                .and_then(|v| v.as_str())
                                .or_else(|| {
                                    c.get("decl")
                                        .and_then(|d| d.get("id"))
                                        .and_then(|v| v.as_str())
                                });
                            if let Some(oid) = tag_id {
                                typedef_records.insert(oid.to_string(), tname.to_string());
                                if let Some(orig_name) = id_to_rec_name.get(oid) {
                                    typedef_aliases.insert(tname.to_string(), orig_name.clone());
                                }
                            }
                        }
                    }
                }
            }
            "FunctionDecl" => {
                let Some(fname) = node.get("name").and_then(|v| v.as_str()) else {
                    continue;
                };
                let qual = node
                    .get("type")
                    .and_then(|t| t.get("qualType"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let is_variadic = node.get("variadic").and_then(|v| v.as_bool()) == Some(true)
                    || qual.ends_with("...)");
                let ret_raw = qual.split('(').next().unwrap_or("void").trim();
                let mapped_ret = map_c_type_with_ctx(ret_raw, model, &typedef_aliases);
                let ret = if mapped_ret.is_empty() {
                    None
                } else {
                    Some(mapped_ret)
                };
                let params: Vec<(String, String)> = node
                    .get("inner")
                    .and_then(|v| v.as_arr())
                    .map(|arr| {
                        arr.iter()
                            .filter(|c| c.get("kind").and_then(|v| v.as_str()) == Some("ParmVarDecl"))
                            .enumerate()
                            .map(|(i, pv)| {
                                let pnm = pv
                                    .get("name")
                                    .and_then(|v| v.as_str())
                                    .map(|s| sanitize_ident(s, &format!("arg{i}")))
                                    .unwrap_or_else(|| format!("arg{i}"));
                                let pty = pv
                                    .get("type")
                                    .and_then(|t| t.get("qualType"))
                                    .and_then(|v| v.as_str())
                                    .map(|q| map_c_type_with_ctx(q, model, &typedef_aliases))
                                    .unwrap_or_else(|| "i64".into());
                                (pnm, if pty.is_empty() { "*u8".into() } else { pty })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                b.fns.push(CFnDecl {
                    name: fname.to_string(),
                    params,
                    ret,
                    is_variadic,
                });
            }
            _ => {}
        }
    }
    for (id, tname) in typedef_records {
        if let Some(rec) = anon_id_to_rec.remove(&id) {
            b.records.entry(tname).or_insert(rec);
        }
    }
    Ok(())
}

fn strip_c_comments(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < b.len() {
        if i + 1 < b.len() && b[i] == b'/' && b[i + 1] == b'*' {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                if b[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            i += 2;
        } else if i + 1 < b.len() && b[i] == b'/' && b[i + 1] == b'/' {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else {
            out.push(b[i] as char);
            i += 1;
        }
    }
    out
}

fn parse_c_fallback(src: &str, model: DataModel, b: &mut Bindings) {
    let clean = strip_c_comments(src);
    let no_pp: String = clean
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");

    let mut aliases: HashMap<String, String> = HashMap::new();
    let bytes = no_pp.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let start = i;
        let mut depth = 0i32;
        while i < bytes.len() {
            match bytes[i] {
                b'{' => depth += 1,
                b'}' => depth -= 1,
                b';' if depth <= 0 => {
                    i += 1;
                    break;
                }
                _ => {}
            }
            i += 1;
        }
        let decl = no_pp[start..i.min(no_pp.len())].trim();
        if decl.is_empty() {
            continue;
        }
        parse_one_c_decl(decl, model, &mut aliases, b);
    }
}

fn parse_one_c_decl(
    decl: &str,
    model: DataModel,
    aliases: &mut HashMap<String, String>,
    b: &mut Bindings,
) {
    let is_rec = (decl.starts_with("typedef struct")
        || decl.starts_with("struct")
        || decl.starts_with("typedef union")
        || decl.starts_with("union"))
        && decl.contains('{');
    if is_rec {
        if let (Some(ob), Some(cb)) = (decl.find('{'), decl.rfind('}')) {
            let head = decl[..ob].trim();
            let body = &decl[ob + 1..cb];
            let tail = decl[cb + 1..].trim().trim_end_matches(';').trim();
            let is_union = head.contains("union");
            let name = if !tail.is_empty() {
                tail.split_whitespace().last().unwrap_or("")
            } else {
                head.strip_prefix("struct")
                    .or_else(|| head.strip_prefix("union"))
                    .unwrap_or("")
                    .trim()
            };
            if !name.is_empty() {
                let mut flds = Vec::new();
                for (idx, line) in body.split(';').enumerate() {
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    let is_volatile = has_volatile_qual(line);
                    let (pre_bf, bit_width) = if let Some((lhs, rhs)) = line.rsplit_once(':') {
                        if !lhs.contains("(*") {
                            if let Ok(bw) = rhs.trim().parse::<u8>() {
                                (lhs.trim(), Some(bw))
                            } else {
                                (line, None)
                            }
                        } else {
                            (line, None)
                        }
                    } else {
                        (line, None)
                    };
                    if let Some((fnm, fty)) = parse_c_member_fnptr(pre_bf, model, aliases, idx) {
                        flds.push(FieldBinding {
                            name: fnm,
                            ty: fty,
                            is_volatile,
                            bit_width,
                        });
                        continue;
                    }
                    let (base_part, dims_part) = if let Some(lb) = pre_bf.find('[') {
                        (&pre_bf[..lb], &pre_bf[lb..])
                    } else {
                        (pre_bf, "")
                    };
                    let (fty_raw, fname) = split_c_type_and_name(base_part, &format!("f{idx}"));
                    let full_ty_raw = if dims_part.is_empty() {
                        fty_raw
                    } else {
                        format!("{fty_raw}{dims_part}")
                    };
                    let mty = map_c_type_with_ctx(&full_ty_raw, model, aliases);
                    flds.push(FieldBinding {
                        name: fname,
                        ty: if mty.is_empty() { "*u8".into() } else { mty },
                        is_volatile,
                        bit_width,
                    });
                }
                if !flds.is_empty() {
                    b.records.insert(
                        name.to_string(),
                        RecordBinding {
                            is_union,
                            fields: flds,
                        },
                    );
                }
            }
        }
        return;
    }

    if (decl.starts_with("enum") || decl.starts_with("typedef enum")) && decl.contains('{') {
        if let (Some(ob), Some(cb)) = (decl.find('{'), decl.rfind('}')) {
            let body = &decl[ob + 1..cb];
            let mut next_val = 0i64;
            for item in body.split(',') {
                let item = item.trim();
                if item.is_empty() {
                    continue;
                }
                if let Some((k, v)) = item.split_once('=') {
                    let k = k.trim();
                    let val_str = v.trim();
                    let val = if let Some(hx) = val_str.strip_prefix("0x") {
                        i64::from_str_radix(hx, 16).unwrap_or(next_val)
                    } else {
                        val_str.parse::<i64>().unwrap_or(next_val)
                    };
                    b.consts.push((k.to_string(), ConstVal::Int(val)));
                    next_val = val + 1;
                } else {
                    b.consts.push((item.to_string(), ConstVal::Int(next_val)));
                    next_val += 1;
                }
            }
        }
        return;
    }

    let proto = decl.trim_end_matches(';').trim();
    if let Some(rest) = proto.strip_prefix("typedef ") {
        let rest = rest.trim();
        if let Some((fn_nm, fn_ty)) = parse_c_member_fnptr(rest, model, aliases, 0) {
            aliases.insert(fn_nm, fn_ty);
            return;
        }
        let (target_ty, alias_name) = split_c_type_and_name(rest, "");
        if !alias_name.is_empty() && !target_ty.is_empty() {
            aliases.insert(alias_name, target_ty);
        }
        return;
    }
    if let Some((lp, rp)) = proto.find('(').zip(proto.rfind(')')) {
        let head = proto[..lp].trim();
        let params_raw = proto[lp + 1..rp].trim();
        let (ret_raw, fname) = split_c_type_and_name(head, "");
        if fname.is_empty() || ret_raw.is_empty() {
            return;
        }
        let mret = map_c_type_with_ctx(&ret_raw, model, aliases);
        let ret = if mret.is_empty() { None } else { Some(mret) };
        let mut params = Vec::new();
        let mut is_variadic = false;
        if !params_raw.is_empty() && params_raw != "void" {
            for (idx, p) in split_c_params(params_raw).into_iter().enumerate() {
                let p = p.trim();
                if p == "..." {
                    is_variadic = true;
                    continue;
                }
                if p.is_empty() {
                    continue;
                }
                if let Some((pnm, fpty)) = parse_c_member_fnptr(p, model, aliases, idx) {
                    params.push((pnm, fpty));
                    continue;
                }
                let (pty_raw, pnm) = split_c_type_and_name(p, &format!("arg{idx}"));
                let mty = map_c_type_with_ctx(&pty_raw, model, aliases);
                params.push((pnm, if mty.is_empty() { "*u8".into() } else { mty }));
            }
        }
        b.fns.push(CFnDecl {
            name: fname,
            params,
            ret,
            is_variadic,
        });
    }
}

fn parse_c_member_fnptr(
    decl: &str,
    model: DataModel,
    aliases: &HashMap<String, String>,
    idx: usize,
) -> Option<(String, String)> {
    let marker = decl.find("(*")?;
    let after = &decl[marker + 2..];
    let close = after.find(')')?;
    let raw_name = after[..close].trim();
    let nm = sanitize_ident(raw_name, &format!("fn{idx}"));
    let fpty = parse_c_fn_ptr(decl, model, aliases)?;
    Some((nm, fpty))
}

fn split_c_type_and_name(s: &str, default_name: &str) -> (String, String) {
    let trimmed = s.trim();
    let stars_before = trimmed.rfind(|c: char| !c.is_ascii_alphanumeric() && c != '_');
    match stars_before {
        Some(pos) => {
            let name = trimmed[pos + 1..].trim();
            let ty = trimmed[..=pos].trim();
            if name.is_empty() {
                (trimmed.to_string(), default_name.to_string())
            } else {
                (ty.to_string(), sanitize_ident(name, default_name))
            }
        }
        None => (trimmed.to_string(), default_name.to_string()),
    }
}

pub fn generate_bindings(
    header: &Path,
    lib_name: Option<&str>,
    prefix: Option<&str>,
) -> Result<String, String> {
    generate_bindings_with_opts(
        header,
        &BindgenOptions {
            lib_name: lib_name.map(str::to_string),
            prefix: prefix.map(str::to_string),
            ..Default::default()
        },
    )
}

pub fn generate_bindings_with_opts(header: &Path, opts: &BindgenOptions) -> Result<String, String> {
    if !header.is_file() {
        return Err(format!("header file not found: {}", header.display()));
    }
    let src = std::fs::read_to_string(header)
        .map_err(|e| format!("cannot read {}: {e}", header.display()))?;

    let mut b = Bindings::default();
    let mut used_clang = false;
    let mut macro_dump_str: Option<String> = None;
    let target_triple = match opts.data_model {
        DataModel::Lp64 => {
            if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
                "aarch64-unknown-linux-gnu"
            } else {
                "x86_64-unknown-linux-gnu"
            }
        }
        DataModel::Llp64 => "x86_64-w64-windows-gnu",
    };
    if let Some(clang) = crate::llvm::find_clang()
        .or_else(|| crate::toolchain::find_tool("clang", Some("LUMEN_CLANG")))
    {
        let mut common_args: Vec<String> = vec!["-target".into(), target_triple.into()];
        for inc in &opts.include_dirs {
            common_args.push("-I".into());
            common_args.push(inc.clone());
        }
        for def in &opts.defines {
            common_args.push(format!("-D{def}"));
        }
        if let Ok(dm) = Command::new(&clang.program)
            .args(&common_args)
            .args(["-E", "-dM"])
            .arg(header)
            .output()
        {
            if dm.status.success() {
                macro_dump_str = Some(String::from_utf8_lossy(&dm.stdout).into_owned());
            }
        }
        if let Ok(out) = Command::new(&clang.program)
            .args(&common_args)
            .args(["-Xclang", "-ast-dump=json", "-fsyntax-only"])
            .arg(header)
            .output()
        {
            if out.status.success() {
                let txt = String::from_utf8_lossy(&out.stdout);
                if parse_clang_json(&txt, header, opts.data_model, &mut b).is_ok()
                    && (!b.consts.is_empty() || !b.records.is_empty() || !b.fns.is_empty())
                {
                    used_clang = true;
                }
            }
        }
    }
    if !used_clang {
        b = Bindings::default();
        parse_c_fallback(&src, opts.data_model, &mut b);
    }
    extract_defines(&src, macro_dump_str.as_deref(), &mut b);

    if let Some(ref pfx) = opts.prefix {
        b.consts.retain(|(n, _)| n.starts_with(pfx.as_str()));
        b.records.retain(|n, _| n.starts_with(pfx.as_str()));
        b.fns.retain(|f| f.name.starts_with(pfx.as_str()));
    }

    let lib = opts.lib_name.as_deref().unwrap_or_else(|| {
        header
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("mylib")
    });

    let mut out = format!(
        "# Auto-generated by `lumen bindgen` from {}\n\n",
        header.file_name().and_then(|s| s.to_str()).unwrap_or("header.h")
    );
    let mut seen_consts = HashSet::new();
    for (name, val) in &b.consts {
        if seen_consts.insert(name.clone()) {
            match val {
                ConstVal::Int(n) => out.push_str(&format!("const {name}: i64 = {n}\n")),
                ConstVal::Str(s) => {
                    let esc = s.replace('\\', "\\\\").replace('"', "\\\"");
                    out.push_str(&format!("const {name}: str = \"{esc}\"\n"));
                }
            }
        }
    }
    if !b.consts.is_empty() {
        out.push('\n');
    }
    for (name, rec) in &b.records {
        let kw = if rec.is_union { "union" } else { "struct" };
        out.push_str(&format!("repr(C) {kw} {name}:\n"));
        for f in &rec.fields {
            let mut prefix_attr = String::new();
            if let Some(bw) = f.bit_width {
                prefix_attr.push_str(&format!("@bits({bw}) "));
            }
            if f.is_volatile {
                prefix_attr.push_str("volatile ");
            }
            out.push_str(&format!("    {prefix_attr}{}: {}\n", f.name, f.ty));
        }
        out.push('\n');
    }
    if !b.fns.is_empty() {
        out.push_str(&format!("extern \"C\" from \"{lib}\":\n"));
        let mut seen_fns = HashSet::new();
        for f in &b.fns {
            if !seen_fns.insert(f.name.clone()) {
                continue;
            }
            let mut ps: Vec<String> = f.params.iter().map(|(n, t)| format!("{n}: {t}")).collect();
            if f.is_variadic {
                ps.push("...".to_string());
            }
            if let Some(rt) = &f.ret {
                out.push_str(&format!("    fn {}({}) -> {rt}\n", f.name, ps.join(", ")));
            } else {
                out.push_str(&format!("    fn {}({})\n", f.name, ps.join(", ")));
            }
        }
    }

    crate::parse_program(&out)
        .map_err(|e| format!("generated bindings failed Lumen parse validation: {e}"))?;
    Ok(out)
}

pub fn run_bindgen(args: &[String]) -> Result<(), String> {
    let mut header: Option<PathBuf> = None;
    let mut out_path: Option<PathBuf> = None;
    let mut opts = BindgenOptions::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--out" => {
                i += 1;
                if i >= args.len() {
                    return Err("bindgen: missing path after -o".into());
                }
                out_path = Some(PathBuf::from(&args[i]));
            }
            "--lib" => {
                i += 1;
                if i >= args.len() {
                    return Err("bindgen: missing name after --lib".into());
                }
                opts.lib_name = Some(args[i].clone());
            }
            "--prefix" => {
                i += 1;
                if i >= args.len() {
                    return Err("bindgen: missing string after --prefix".into());
                }
                opts.prefix = Some(args[i].clone());
            }
            "-I" => {
                i += 1;
                if i >= args.len() {
                    return Err("bindgen: missing path after -I".into());
                }
                opts.include_dirs.push(args[i].clone());
            }
            a if a.starts_with("-I") => {
                opts.include_dirs.push(a[2..].to_string());
            }
            "-D" => {
                i += 1;
                if i >= args.len() {
                    return Err("bindgen: missing macro after -D".into());
                }
                opts.defines.push(args[i].clone());
            }
            a if a.starts_with("-D") => {
                opts.defines.push(a[2..].to_string());
            }
            "--data-model" => {
                i += 1;
                if i >= args.len() {
                    return Err("bindgen: missing model after --data-model".into());
                }
                opts.data_model = match args[i].to_ascii_lowercase().as_str() {
                    "lp64" => DataModel::Lp64,
                    "llp64" => DataModel::Llp64,
                    other => return Err(format!("bindgen: unknown data model '{other}' (use lp64 or llp64)")),
                };
            }
            "--help" | "-h" => {
                println!(
                    "usage: lumen bindgen <header.h> [-o out.lm] [--lib <name>] [--prefix <pfx>] [-I <dir>] [-D <macro>] [--data-model lp64|llp64]"
                );
                return Ok(());
            }
            a if a.starts_with('-') => return Err(format!("unknown flag `{a}`")),
            a => {
                if header.is_some() {
                    return Err(format!("unexpected argument `{a}`"));
                }
                header = Some(PathBuf::from(a));
            }
        }
        i += 1;
    }

    let hdr = header.ok_or_else(|| "usage: lumen bindgen <header.h> [-o out.lm] [--lib <name>]".to_string())?;
    let generated = generate_bindings_with_opts(&hdr, &opts)?;
    if let Some(p) = out_path {
        std::fs::write(&p, generated.as_bytes())
            .map_err(|e| format!("cannot write {}: {e}", p.display()))?;
        println!("wrote bindings to {}", p.display());
    } else {
        print!("{generated}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_lumen_from_header() {
        let dir = std::env::temp_dir().join("lumen_bindgen_unit_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let hdr = dir.join("mylib.h");
        std::fs::write(
            &hdr,
            "\
enum Status { STATUS_OK = 0, STATUS_ERR = 1 };
typedef struct { double x; double y; } Vec2;
double vec2_dot(const Vec2 *a, const Vec2 *b);
void noop(int n);
",
        )
        .unwrap();
        let lm = generate_bindings(&hdr, Some("mylib"), None).unwrap();
        assert!(lm.contains("const STATUS_OK: i64 = 0"));
        assert!(lm.contains("repr(C) struct Vec2:"));
        assert!(lm.contains("extern \"C\" from \"mylib\":"));
        assert!(lm.contains("fn vec2_dot("));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn supports_defines_unions_fnptrs_typedefs_bitfields_variadics_and_lp64() {
        let dir = std::env::temp_dir().join("lumen_bindgen_l3b_test");
        let inc = dir.join("inc");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&inc).unwrap();
        std::fs::write(inc.join("defs.h"), "typedef unsigned long ul_alias;\n").unwrap();
        let hdr = dir.join("api.h");
        std::fs::write(
            &hdr,
            "\
#include <stdint.h>
#include \"defs.h\"
#define API_VER 7
#define API_TAG \"lumen\"
#ifdef FEATURE_X
#define FEATURE_VAL 42
#endif
typedef ul_alias my_word;
typedef union { uint32_t i; float f; } WordU;
struct Regs {
    volatile uint32_t ctrl;
    uint32_t flags : 3;
    uint32_t mode : 5;
    int32_t arr[4];
    int32_t tail[];
};
typedef int (*cb_t)(int, double);
int apply_cb(cb_t cb, my_word w, ...);
",
        )
        .unwrap();
        let opts_lp64 = BindgenOptions {
            lib_name: Some("api".into()),
            prefix: None,
            include_dirs: vec![inc.to_string_lossy().into_owned()],
            defines: vec!["FEATURE_X=1".into()],
            data_model: DataModel::Lp64,
        };
        let lp64_lm = generate_bindings_with_opts(&hdr, &opts_lp64).unwrap();
        assert!(lp64_lm.contains("const API_VER: i64 = 7"), "{lp64_lm}");
        assert!(lp64_lm.contains("const API_TAG: str = \"lumen\""), "{lp64_lm}");
        assert!(lp64_lm.contains("const FEATURE_VAL: i64 = 42"), "{lp64_lm}");
        assert!(lp64_lm.contains("repr(C) union WordU:"), "{lp64_lm}");
        assert!(lp64_lm.contains("volatile ctrl: u32"), "{lp64_lm}");
        assert!(lp64_lm.contains("@bits(3) flags: u32"), "{lp64_lm}");
        assert!(lp64_lm.contains("arr: [i32; 4]"), "{lp64_lm}");
        assert!(lp64_lm.contains("tail: [i32; 0]"), "{lp64_lm}");
        assert!(
            lp64_lm.contains("fn apply_cb(cb: fn(i32, f64) -> i32, w: u64, ...) -> i32")
                || lp64_lm.contains("fn apply_cb(arg0: fn(i32, f64) -> i32"),
            "{lp64_lm}"
        );

        let opts_llp64 = BindgenOptions {
            data_model: DataModel::Llp64,
            ..opts_lp64
        };
        let llp64_lm = generate_bindings_with_opts(&hdr, &opts_llp64).unwrap();
        assert!(llp64_lm.contains("w: u32"), "{llp64_lm}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
