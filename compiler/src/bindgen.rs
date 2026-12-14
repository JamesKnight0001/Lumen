//! C header to Lumen FFI binding generator (`lumen bindgen`).
//! Uses bundled `clang -Xclang -ast-dump=json -fsyntax-only` when available,
//! with a clean pure-Rust C header fallback for standalone headers.
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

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

type CParam = (String, String);
type CFnDecl = (String, Vec<CParam>, Option<String>);

#[derive(Debug, Default)]
struct Bindings {
    consts: Vec<(String, i64)>,
    structs: BTreeMap<String, Vec<CParam>>,
    fns: Vec<CFnDecl>,
}

fn map_c_type(raw: &str) -> String {
    let mut s = raw
        .replace("const ", "")
        .replace("volatile ", "")
        .replace("restrict ", "")
        .replace("struct ", "")
        .trim()
        .to_string();
    while s.contains("  ") {
        s = s.replace("  ", " ");
    }
    if s.ends_with('*') {
        let inner = s.trim_end_matches('*').trim();
        if matches!(inner, "void" | "char" | "signed char" | "unsigned char") || inner.is_empty() {
            return "*u8".into();
        }
        return format!("*{}", map_c_type(inner));
    }
    match s.as_str() {
        "void" => String::new(),
        "bool" | "_Bool" => "bool".into(),
        "char" | "signed char" | "int8_t" => "i8".into(),
        "unsigned char" | "uint8_t" => "u8".into(),
        "short" | "short int" | "signed short" | "int16_t" => "i16".into(),
        "unsigned short" | "unsigned short int" | "uint16_t" => "u16".into(),
        "int" | "signed" | "signed int" | "int32_t" => "i32".into(),
        "unsigned" | "unsigned int" | "uint32_t" => "u32".into(),
        "long" | "long int" => "i32".into(),
        "unsigned long" | "unsigned long int" => "u32".into(),
        "long long" | "long long int" | "signed long long" | "int64_t" => "i64".into(),
        "unsigned long long" | "unsigned long long int" | "uint64_t" => "u64".into(),
        "size_t" | "uintptr_t" => "usize".into(),
        "ssize_t" | "ptrdiff_t" | "intptr_t" => "isize".into(),
        "float" => "f32".into(),
        "double" | "long double" => "f64".into(),
        other => other
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect(),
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

fn parse_clang_json(json_str: &str, header: &Path, b: &mut Bindings) -> Result<(), String> {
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
    let mut anon_id_to_fields: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut cur_file_local = false;

    for node in inner {
        if let Some(f) = node_loc_file(node) {
            let norm = f.replace('\\', "/");
            cur_file_local = norm == hname || norm.ends_with(&format!("/{hname}"));
        }
        if !cur_file_local || node.get("isImplicit").and_then(|v| v.as_bool()) == Some(true) {
            continue;
        }
        let kind = node.get("kind").and_then(|v| v.as_str()).unwrap_or("");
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
                            b.consts.push((name.to_string(), val));
                            next_val = val + 1;
                        }
                    }
                }
            }
            "RecordDecl" => {
                let fields: Vec<(String, String)> = node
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
                                let fty = fld
                                    .get("type")
                                    .and_then(|t| t.get("qualType"))
                                    .and_then(|v| v.as_str())
                                    .map(map_c_type)
                                    .unwrap_or_else(|| "i64".into());
                                (fnm, if fty.is_empty() { "*u8".into() } else { fty })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if !fields.is_empty() {
                    let name = node
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim();
                    if !name.is_empty() {
                        b.structs.insert(name.to_string(), fields);
                    } else if let Some(id) = node.get("id").and_then(|v| v.as_str()) {
                        anon_id_to_fields.insert(id.to_string(), fields);
                    }
                }
            }
            "TypedefDecl" => {
                if let Some(tname) = node.get("name").and_then(|v| v.as_str()) {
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
                let ret_raw = qual.split('(').next().unwrap_or("void").trim();
                let mapped_ret = map_c_type(ret_raw);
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
                                    .map(map_c_type)
                                    .unwrap_or_else(|| "i64".into());
                                (pnm, if pty.is_empty() { "*u8".into() } else { pty })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                b.fns.push((fname.to_string(), params, ret));
            }
            _ => {}
        }
    }
    for (id, tname) in typedef_records {
        if let Some(flds) = anon_id_to_fields.remove(&id) {
            b.structs.entry(tname).or_insert(flds);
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

fn parse_c_fallback(src: &str, b: &mut Bindings) {
    let clean = strip_c_comments(src);
    let no_pp: String = clean
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");

    // Simple scan of `;` statements and `{ ... }` struct/enum definitions.
    let bytes = no_pp.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        // Scan one declaration up to `;` at brace depth 0.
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
        parse_one_c_decl(decl, b);
    }
}

fn parse_one_c_decl(decl: &str, b: &mut Bindings) {
    if (decl.starts_with("typedef struct") || decl.starts_with("struct")) && decl.contains('{') {
        if let (Some(ob), Some(cb)) = (decl.find('{'), decl.rfind('}')) {
            let head = decl[..ob].trim();
            let body = &decl[ob + 1..cb];
            let tail = decl[cb + 1..].trim().trim_end_matches(';').trim();
            let name = if !tail.is_empty() {
                tail.split_whitespace().last().unwrap_or("")
            } else {
                head.strip_prefix("struct").unwrap_or("").trim()
            };
            if !name.is_empty() {
                let mut flds = Vec::new();
                for (idx, line) in body.split(';').enumerate() {
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    let (fty, fname) = split_c_type_and_name(line, &format!("f{idx}"));
                    let mty = map_c_type(&fty);
                    flds.push((fname, if mty.is_empty() { "*u8".into() } else { mty }));
                }
                if !flds.is_empty() {
                    b.structs.insert(name.to_string(), flds);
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
                    b.consts.push((k.to_string(), val));
                    next_val = val + 1;
                } else {
                    b.consts.push((item.to_string(), next_val));
                    next_val += 1;
                }
            }
        }
        return;
    }

    // Function prototype: RetType name(Params...)
    let proto = decl.trim_end_matches(';').trim();
    if proto.starts_with("typedef ") {
        return;
    }
    if let (Some(lp), Some(rp)) = (proto.find('('), proto.rfind(')')) {
        let head = proto[..lp].trim();
        let params_raw = proto[lp + 1..rp].trim();
        let (ret_raw, fname) = split_c_type_and_name(head, "");
        if fname.is_empty() || ret_raw.is_empty() {
            return;
        }
        let mret = map_c_type(&ret_raw);
        let ret = if mret.is_empty() { None } else { Some(mret) };
        let mut params = Vec::new();
        if !params_raw.is_empty() && params_raw != "void" {
            for (idx, p) in params_raw.split(',').enumerate() {
                let p = p.trim();
                if p == "..." || p.is_empty() {
                    continue;
                }
                let (pty_raw, pnm) = split_c_type_and_name(p, &format!("arg{idx}"));
                let mty = map_c_type(&pty_raw);
                params.push((pnm, if mty.is_empty() { "*u8".into() } else { mty }));
            }
        }
        b.fns.push((fname, params, ret));
    }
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
    if !header.is_file() {
        return Err(format!("header file not found: {}", header.display()));
    }
    let src = std::fs::read_to_string(header)
        .map_err(|e| format!("cannot read {}: {e}", header.display()))?;

    let mut b = Bindings::default();
    let mut used_clang = false;
    if let Some(clang) = crate::toolchain::find_tool("clang", Some("LUMEN_CLANG")) {
        if let Ok(out) = Command::new(&clang.program)
            .args(["-Xclang", "-ast-dump=json", "-fsyntax-only"])
            .arg(header)
            .output()
        {
            if out.status.success() {
                let txt = String::from_utf8_lossy(&out.stdout);
                if parse_clang_json(&txt, header, &mut b).is_ok()
                    && (!b.consts.is_empty() || !b.structs.is_empty() || !b.fns.is_empty())
                {
                    used_clang = true;
                }
            }
        }
    }
    if !used_clang {
        b = Bindings::default();
        parse_c_fallback(&src, &mut b);
    }

    if let Some(pfx) = prefix {
        b.consts.retain(|(n, _)| n.starts_with(pfx));
        b.structs.retain(|n, _| n.starts_with(pfx));
        b.fns.retain(|(n, _, _)| n.starts_with(pfx));
    }

    let lib = lib_name.unwrap_or_else(|| {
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
            out.push_str(&format!("const {name}: i64 = {val}\n"));
        }
    }
    if !b.consts.is_empty() {
        out.push('\n');
    }
    for (name, flds) in &b.structs {
        out.push_str(&format!("repr(C) struct {name}:\n"));
        for (fnm, fty) in flds {
            out.push_str(&format!("    {fnm}: {fty}\n"));
        }
        out.push('\n');
    }
    if !b.fns.is_empty() {
        out.push_str(&format!("extern \"C\" from \"{lib}\":\n"));
        let mut seen_fns = HashSet::new();
        for (fname, params, ret) in &b.fns {
            if !seen_fns.insert(fname.clone()) {
                continue;
            }
            let ps: Vec<String> = params.iter().map(|(n, t)| format!("{n}: {t}")).collect();
            if let Some(rt) = ret {
                out.push_str(&format!("    fn {fname}({}) -> {rt}\n", ps.join(", ")));
            } else {
                out.push_str(&format!("    fn {fname}({})\n", ps.join(", ")));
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
    let mut lib: Option<String> = None;
    let mut prefix: Option<String> = None;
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
                lib = Some(args[i].clone());
            }
            "--prefix" => {
                i += 1;
                if i >= args.len() {
                    return Err("bindgen: missing string after --prefix".into());
                }
                prefix = Some(args[i].clone());
            }
            "--help" | "-h" => {
                println!("usage: lumen bindgen <header.h> [-o out.lm] [--lib <name>] [--prefix <pfx>]");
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
    let generated = generate_bindings(&hdr, lib.as_deref(), prefix.as_deref())?;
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
    use super::generate_bindings;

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
}
