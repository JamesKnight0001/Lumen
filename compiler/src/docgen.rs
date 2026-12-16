//! API documentation generator (`lumen doc`) producing Markdown or standalone HTML.
use crate::ast::{DeclKind, ExternBlock, FnDef, Item, Param, Type};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
struct DocEntry {
    kind: &'static str,
    name: String,
    signature: String,
    doc: String,
    badges: Vec<String>,
    children: Vec<DocEntry>,
}

#[derive(Clone, Debug)]
struct ModuleDocs {
    title: String,
    entries: Vec<DocEntry>,
}

fn fmt_type(ty: &Type) -> String {
    match ty {
        Type::Named(s) => s.clone(),
        Type::Generic(n, args) => {
            let ps: Vec<String> = args.iter().map(fmt_type).collect();
            format!("{n}[{}]", ps.join(", "))
        }
        Type::Ptr(t) => format!("*{}", fmt_type(t)),
        Type::Array(t, crate::ast::ArrayLen::Lit(n)) => format!("[{}; {n}]", fmt_type(t)),
        Type::Array(t, crate::ast::ArrayLen::Const(c)) => format!("[{}; {c}]", fmt_type(t)),
        Type::Slice(t) => format!("[]{}", fmt_type(t)),
        Type::Optional(t) => format!("{}?", fmt_type(t)),
        Type::Tuple(elems) => {
            let ps: Vec<String> = elems.iter().map(fmt_type).collect();
            format!("({})", ps.join(", "))
        }
        Type::FnPtr { abi, params, ret } => {
            let ps: Vec<String> = params.iter().map(fmt_type).collect();
            let ab = abi.as_deref().map(|a| format!("extern \"{a}\" ")).unwrap_or_default();
            if matches!(ret.as_ref(), Type::Unknown) {
                format!("{ab}fn({})", ps.join(", "))
            } else {
                format!("{ab}fn({}) -> {}", ps.join(", "), fmt_type(ret))
            }
        }
        Type::Dynamic => "dynamic".into(),
        Type::Nil => "nil".into(),
        Type::Unknown => String::new(),
    }
}

fn fmt_param(p: &Param) -> String {
    let mut s = if p.is_restrict {
        format!("restrict {}", p.name)
    } else {
        p.name.clone()
    };
    let t = fmt_type(&p.ty);
    if !t.is_empty() {
        s.push_str(&format!(": {t}"));
    }
    if let Some(d) = &p.default {
        s.push_str(&format!(" = {}", fmt_expr_brief(d)));
    }
    s
}

fn fmt_expr_brief(e: &crate::ast::Expr) -> String {
    match e {
        crate::ast::Expr::Int(n) => n.to_string(),
        crate::ast::Expr::Float(x) => x.to_string(),
        crate::ast::Expr::Str(s) => format!("{s:?}"),
        crate::ast::Expr::Bool(b) => b.to_string(),
        crate::ast::Expr::Nil => "nil".into(),
        crate::ast::Expr::Ident(n) => n.clone(),
        _ => "...".into(),
    }
}

fn fmt_fn_sig(f: &FnDef, is_method: bool) -> String {
    let mut out = String::new();
    for a in &f.attrs {
        if let Some(arg) = &a.arg {
            out.push_str(&format!("@{}({arg}) ", a.name));
        } else {
            out.push_str(&format!("@{} ", a.name));
        }
    }
    if f.is_pub && !is_method {
        out.push_str("pub ");
    }
    if f.exported {
        out.push_str("export ");
    }
    out.push_str("fn ");
    out.push_str(&f.name);
    let ps: Vec<String> = f.params.iter().map(fmt_param).collect();
    out.push('(');
    out.push_str(&ps.join(", "));
    out.push(')');
    let rt = fmt_type(&f.ret);
    if !rt.is_empty() {
        out.push_str(&format!(" -> {rt}"));
    }
    out
}

fn leading_comment(lines: &[&str], one_based_line: usize) -> String {
    if one_based_line <= 1 || one_based_line - 1 > lines.len() {
        return String::new();
    }
    let mut acc = Vec::new();
    let mut idx = (one_based_line - 2) as isize;
    while idx >= 0 {
        let t = lines[idx as usize].trim();
        if let Some(rest) = t.strip_prefix('#') {
            if !rest.starts_with('[') {
                acc.push(rest.trim_start().to_string());
                idx -= 1;
                continue;
            }
        }
        break;
    }
    acc.reverse();
    acc.join("\n")
}

fn find_item_line(
    decls: &[crate::ast::DeclSpan],
    kind: DeclKind,
    name: &str,
    parent: Option<&str>,
) -> Option<usize> {
    decls.iter().find_map(|d| {
        if d.kind == kind && d.name == name && d.parent.as_deref() == parent {
            Some(d.line)
        } else {
            None
        }
    })
}

fn collect_module_docs(path: &Path, root: &Path) -> Result<ModuleDocs, String> {
    let src = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let (prog, decls) = crate::parse_spanned(&src).map_err(|e| format!("{}: {e}", path.display()))?;
    let lines: Vec<&str> = src.lines().collect();

    let rel = path
        .strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/");
    let title = if rel.is_empty() {
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("module")
            .to_string()
    } else {
        rel
    };

    let mut entries = Vec::new();

    for item in &prog {
        match item {
            Item::Struct(s) => {
                let line = find_item_line(&decls, DeclKind::Struct, &s.name, None).unwrap_or(0);
                let mut sig = String::new();
                if s.is_pub {
                    sig.push_str("pub ");
                }
                if s.repr_c {
                    sig.push_str("repr(C) ");
                }
                sig.push_str(if s.is_union { "union " } else { "struct " });
                sig.push_str(&s.name);
                let mut badges = Vec::new();
                if s.is_pub {
                    badges.push("pub".into());
                }
                if s.repr_c {
                    badges.push("repr(C)".into());
                }
                let mut children = Vec::new();
                for f in &s.fields {
                    let ft = fmt_type(&f.ty);
                    let fdoc = find_item_line(&decls, DeclKind::Field, &f.name, Some(&s.name))
                        .map(|l| leading_comment(&lines, l))
                        .unwrap_or_default();
                    children.push(DocEntry {
                        kind: "field",
                        name: f.name.clone(),
                        signature: if ft.is_empty() {
                            f.name.clone()
                        } else {
                            format!("{}: {ft}", f.name)
                        },
                        doc: fdoc,
                        badges: if f.is_volatile {
                            vec!["volatile".into()]
                        } else {
                            Vec::new()
                        },
                        children: Vec::new(),
                    });
                }
                for m in &s.methods {
                    let ml = find_item_line(&decls, DeclKind::Method, &m.name, Some(&s.name))
                        .unwrap_or(0);
                    let mbadges = m.attrs.iter().map(|a| format!("@{}", a.name)).collect();
                    children.push(DocEntry {
                        kind: "method",
                        name: format!("{}.{}", s.name, m.name),
                        signature: fmt_fn_sig(m, true),
                        doc: leading_comment(&lines, ml),
                        badges: mbadges,
                        children: Vec::new(),
                    });
                }
                entries.push(DocEntry {
                    kind: if s.is_union { "union" } else { "struct" },
                    name: s.name.clone(),
                    signature: sig,
                    doc: leading_comment(&lines, line),
                    badges,
                    children,
                });
            }
            Item::Fn(f) => {
                let line = find_item_line(&decls, DeclKind::Fn, &f.name, None).unwrap_or(0);
                let mut badges: Vec<String> = Vec::new();
                if f.is_pub {
                    badges.push("pub".into());
                }
                for a in &f.attrs {
                    badges.push(format!("@{}", a.name));
                }
                entries.push(DocEntry {
                    kind: "fn",
                    name: f.name.clone(),
                    signature: fmt_fn_sig(f, false),
                    doc: leading_comment(&lines, line),
                    badges,
                    children: Vec::new(),
                });
            }
            Item::Const {
                name, ty, value, is_pub,
            } => {
                let line = find_item_line(&decls, DeclKind::Const, name, None).unwrap_or(0);
                let t = fmt_type(ty);
                let pub_p = if *is_pub { "pub " } else { "" };
                let sig = if t.is_empty() {
                    format!("{pub_p}const {name} = {}", fmt_expr_brief(value))
                } else {
                    format!("{pub_p}const {name}: {t} = {}", fmt_expr_brief(value))
                };
                entries.push(DocEntry {
                    kind: "const",
                    name: name.clone(),
                    signature: sig,
                    doc: leading_comment(&lines, line),
                    badges: if *is_pub { vec!["pub".into()] } else { Vec::new() },
                    children: Vec::new(),
                });
            }
            Item::Static {
                name,
                mutable,
                ty,
                value,
                is_pub,
                ..
            } => {
                let line = find_item_line(&decls, DeclKind::Static, name, None).unwrap_or(0);
                let t = fmt_type(ty);
                let pub_p = if *is_pub { "pub " } else { "" };
                let kw = if *mutable { "static mut" } else { "static" };
                entries.push(DocEntry {
                    kind: "static",
                    name: name.clone(),
                    signature: format!("{pub_p}{kw} {name}: {t} = {}", fmt_expr_brief(value)),
                    doc: leading_comment(&lines, line),
                    badges: if *is_pub { vec!["pub".into()] } else { Vec::new() },
                    children: Vec::new(),
                });
            }
            Item::ExternBlock(ExternBlock {
                abi,
                lib,
                fns,
                statics: ext_statics,
            }) => {
                for es in ext_statics {
                    let kw = if es.mutable { "static mut" } else { "static" };
                    let t = fmt_type(&es.ty);
                    entries.push(DocEntry {
                        kind: "static",
                        name: es.name.clone(),
                        signature: format!("extern \"{abi}\" {kw} {}: {t}", es.name),
                        doc: String::new(),
                        badges: if lib.is_empty() {
                            Vec::new()
                        } else {
                            vec![format!("from {lib}")]
                        },
                        children: Vec::new(),
                    });
                }
                for ef in fns {
                    let ps: Vec<String> = ef.params.iter().map(fmt_param).collect();
                    let rt = fmt_type(&ef.ret);
                    let sig = if rt.is_empty() {
                        format!("extern \"{abi}\" fn {}({})", ef.name, ps.join(", "))
                    } else {
                        format!("extern \"{abi}\" fn {}({}) -> {rt}", ef.name, ps.join(", "))
                    };
                    entries.push(DocEntry {
                        kind: "extern",
                        name: ef.name.clone(),
                        signature: sig,
                        doc: String::new(),
                        badges: vec![format!("from {lib}")],
                        children: Vec::new(),
                    });
                }
            }
            Item::Enum(e) => {
                let vs: Vec<&str> = e.variants.iter().map(|v| v.name.as_str()).collect();
                let tps = if e.type_params.is_empty() {
                    String::new()
                } else {
                    let ns: Vec<&str> = e.type_params.iter().map(|tp| tp.name.as_str()).collect();
                    format!("[{}]", ns.join(", "))
                };
                entries.push(DocEntry {
                    kind: "enum",
                    name: e.name.clone(),
                    signature: format!("enum {}{tps}: {}", e.name, vs.join(" | ")),
                    doc: String::new(),
                    badges: Vec::new(),
                    children: Vec::new(),
                });
            }
            Item::TypeAlias { name, type_params, ty, .. } => {
                let tps = if type_params.is_empty() {
                    String::new()
                } else {
                    let ns: Vec<&str> = type_params.iter().map(|tp| tp.name.as_str()).collect();
                    format!("[{}]", ns.join(", "))
                };
                entries.push(DocEntry {
                    kind: "type",
                    name: name.clone(),
                    signature: format!("type {name}{tps} = {}", fmt_type(ty)),
                    doc: String::new(),
                    badges: Vec::new(),
                    children: Vec::new(),
                });
            }
            Item::Trait(_) | Item::Import(_) | Item::Stmt(_) => {}
        }
    }
    Ok(ModuleDocs { title, entries })
}

fn render_markdown(mods: &[ModuleDocs]) -> String {
    let mut out = String::from("# Lumen API Reference\n\n");
    for m in mods {
        if m.entries.is_empty() {
            continue;
        }
        out.push_str(&format!("## {}\n\n", m.title));
        for e in &m.entries {
            out.push_str(&format!("### `{}` ({})\n\n", e.name, e.kind));
            out.push_str(&format!("```lumen\n{}\n```\n\n", e.signature));
            if !e.doc.is_empty() {
                out.push_str(&format!("{}\n\n", e.doc));
            }
            if !e.children.is_empty() {
                out.push_str("**Members:**\n\n");
                for c in &e.children {
                    if c.doc.is_empty() {
                        out.push_str(&format!("- `{}`\n", c.signature));
                    } else {
                        out.push_str(&format!("- `{}` — {}\n", c.signature, c.doc.replace('\n', " ")));
                    }
                }
                out.push('\n');
            }
        }
    }
    out
}

fn html_esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn render_html(mods: &[ModuleDocs]) -> String {
    let mut sidebar = String::new();
    let mut main = String::new();
    for m in mods {
        if m.entries.is_empty() {
            continue;
        }
        sidebar.push_str(&format!(
            "<div class=\"mod-hdr\">{}</div>",
            html_esc(&m.title)
        ));
        main.push_str(&format!(
            "<section class=\"mod-sec\"><h2>{}</h2>",
            html_esc(&m.title)
        ));
        for e in &m.entries {
            let id = format!("sym-{}", html_esc(&e.name).replace('.', "_"));
            sidebar.push_str(&format!(
                "<a class=\"nav-item\" href=\"#{id}\"><span class=\"kind k-{0}\">{0}</span> {1}</a>",
                e.kind,
                html_esc(&e.name)
            ));
            let badges_html: String = e
                .badges
                .iter()
                .map(|b| format!("<span class=\"badge\">{}</span>", html_esc(b)))
                .collect();
            main.push_str(&format!(
                "<article class=\"card\" id=\"{id}\" data-name=\"{}\">\
                <div class=\"card-top\"><span class=\"kind k-{}\">{}</span><strong>{}</strong>{badges_html}</div>\
                <pre><code>{}</code></pre>",
                html_esc(&e.name.to_lowercase()),
                e.kind,
                e.kind,
                html_esc(&e.name),
                html_esc(&e.signature)
            ));
            if !e.doc.is_empty() {
                main.push_str(&format!("<p class=\"doc\">{}</p>", html_esc(&e.doc)));
            }
            if !e.children.is_empty() {
                main.push_str("<ul class=\"members\">");
                for c in &e.children {
                    main.push_str(&format!("<li><code>{}</code>", html_esc(&c.signature)));
                    if !c.doc.is_empty() {
                        main.push_str(&format!(" — {}", html_esc(&c.doc)));
                    }
                    main.push_str("</li>");
                }
                main.push_str("</ul>");
            }
            main.push_str("</article>");
        }
        main.push_str("</section>");
    }

    format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>Lumen API Docs</title><style>\
body{{margin:0;font-family:system-ui,-apple-system,Segoe UI,sans-serif;background:#0b0f14;color:#e6edf3;display:flex;min-height:100vh}}\
aside{{width:280px;background:#11161d;border-right:1px solid #212832;padding:16px;overflow:auto;position:sticky;top:0;height:100vh;box-sizing:border-box}}\
main{{flex:1;padding:28px 36px;max-width:960px}}\
input{{width:100%;padding:8px 10px;border-radius:6px;border:1px solid #2d3643;background:#0b0f14;color:#e6edf3;box-sizing:border-box;margin-bottom:14px}}\
.mod-hdr{{font-size:12px;text-transform:uppercase;color:#8b949e;margin:14px 0 6px;letter-spacing:.05em}}\
.nav-item{{display:block;color:#c9d1d9;text-decoration:none;padding:4px 6px;border-radius:4px;font-size:13px}}\
.nav-item:hover{{background:#1b222c}}\
.card{{background:#11161d;border:1px solid #212832;border-radius:8px;padding:16px;margin-bottom:14px}}\
.card-top{{display:flex;align-items:center;gap:8px;margin-bottom:8px;flex-wrap:wrap}}\
pre{{background:#0b0f14;border:1px solid #212832;border-radius:6px;padding:10px 12px;overflow:auto;margin:0;font-size:13px}}\
.kind{{font-size:11px;padding:2px 6px;border-radius:4px;background:#1f6feb33;color:#79c0ff;font-weight:600}}\
.badge{{font-size:11px;padding:2px 6px;border-radius:4px;background:#23863633;color:#7ee787}}\
.doc{{color:#b1bac4;line-height:1.5;margin:10px 0 0;white-space:pre-line}}\
.members{{margin:10px 0 0;padding-left:18px;color:#b1bac4;font-size:13px}}\
</style></head><body>\
<aside><h3>Lumen Docs</h3><input id=\"q\" placeholder=\"Filter symbols...\" oninput=\"filterDocs(this.value)\">{sidebar}</aside>\
<main><h1>API Reference</h1>{main}</main>\
<script>function filterDocs(q){{q=q.toLowerCase();document.querySelectorAll('.card').forEach(c=>{{c.style.display=c.dataset.name.includes(q)||c.textContent.toLowerCase().includes(q)?'':'none';}});}}</script>\
</body></html>\n"
    )
}

fn collect_files(target: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if target.is_file() {
        out.push(target.to_path_buf());
        return Ok(());
    }
    if !target.exists() {
        return Err(format!("path does not exist: {}", target.display()));
    }
    let rd = std::fs::read_dir(target)
        .map_err(|e| format!("cannot read directory {}: {e}", target.display()))?;
    let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        if matches!(name.as_str(), ".git" | "target" | ".lumen_cache" | "venv") {
            continue;
        }
        let p = entry.path();
        if p.is_dir() {
            collect_files(&p, out)?;
        } else if p.extension().and_then(|s| s.to_str()) == Some("lm") {
            out.push(p);
        }
    }
    Ok(())
}

pub fn generate_docs(input: &Path, format: &str) -> Result<String, String> {
    let effective = if input == Path::new(".") && Path::new("src").is_dir() {
        PathBuf::from("src")
    } else {
        input.to_path_buf()
    };
    let root = if effective.is_file() {
        effective.parent().unwrap_or_else(|| Path::new(".")).to_path_buf()
    } else {
        effective.clone()
    };
    let mut files = Vec::new();
    collect_files(&effective, &mut files)?;
    if files.is_empty() {
        return Err(format!("no .lm files found under {}", effective.display()));
    }
    let mut mods = Vec::new();
    for f in &files {
        mods.push(collect_module_docs(f, &root)?);
    }
    match format {
        "md" | "markdown" => Ok(render_markdown(&mods)),
        "html" => Ok(render_html(&mods)),
        other => Err(format!("unknown doc format '{other}' (expected md or html)")),
    }
}

pub fn run_doc(args: &[String]) -> Result<(), String> {
    let mut input: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut format = "md".to_string();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--out" => {
                i += 1;
                if i >= args.len() {
                    return Err("doc: missing path after -o".into());
                }
                out_dir = Some(PathBuf::from(&args[i]));
            }
            "--format" => {
                i += 1;
                if i >= args.len() {
                    return Err("doc: missing value after --format (md|html)".into());
                }
                format = args[i].clone();
            }
            "--help" | "-h" => {
                println!("usage: lumen doc [file_or_dir] [-o out_dir] [--format md|html]");
                return Ok(());
            }
            a if a.starts_with('-') => return Err(format!("unknown flag `{a}`")),
            a => {
                if input.is_some() {
                    return Err(format!("unexpected argument `{a}`"));
                }
                input = Some(PathBuf::from(a));
            }
        }
        i += 1;
    }

    let target = input.unwrap_or_else(|| PathBuf::from("."));
    let rendered = generate_docs(&target, &format)?;
    if let Some(dir) = out_dir {
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        let fname = if format == "html" { "index.html" } else { "api.md" };
        let out_file = dir.join(fname);
        std::fs::write(&out_file, rendered.as_bytes())
            .map_err(|e| format!("cannot write {}: {e}", out_file.display()))?;
        println!("wrote {}", out_file.display());
    } else {
        print!("{rendered}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::generate_docs;

    #[test]
    fn generates_md_and_html_docs() {
        let dir = std::env::temp_dir().join("lumen_doc_unit_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sample.lm");
        std::fs::write(
            &file,
            "\
# Adds two integers cleanly.
pub fn add(a: int, b: int = 1) -> int:
    return a + b

# 2D point.
repr(C) struct Vec2:
    x: f64
    y: f64
impl Vec2:
    fn norm(self) -> f64:
        return self.x * self.x + self.y * self.y
",
        )
        .unwrap();
        let md = generate_docs(&file, "md").unwrap();
        assert!(md.contains("Adds two integers cleanly."));
        assert!(md.contains("pub fn add(a: int, b: int = 1) -> int"));
        assert!(md.contains("repr(C) struct Vec2"));
        let html = generate_docs(&file, "html").unwrap();
        assert!(html.contains("<html"));
        assert!(html.contains("Adds two integers cleanly."));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
