//! API documentation generator (`lumen doc`) producing Markdown or standalone HTML.
use crate::ast::{DeclKind, ExternBlock, FnDef, Item, Param, Type, TypeParam};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default)]
pub struct DocOptions {
    pub pub_only: bool,
}

#[derive(Clone, Debug)]
struct DocEntry {
    kind: &'static str,
    name: String,
    signature: String,
    doc: String,
    badges: Vec<String>,
    children: Vec<DocEntry>,
    is_pub: bool,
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
    if p.is_rest {
        s.insert(0, '*');
    }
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

fn fmt_type_params(tps: &[TypeParam]) -> String {
    if tps.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = tps
        .iter()
        .map(|tp| {
            if tp.bounds.is_empty() {
                tp.name.clone()
            } else {
                format!("{}: {}", tp.name, tp.bounds.join(" + "))
            }
        })
        .collect();
    format!("[{}]", parts.join(", "))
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
    if f.is_unsafe {
        out.push_str("unsafe ");
    }
    if f.is_async {
        out.push_str("async ");
    }
    out.push_str("fn ");
    out.push_str(&f.name);
    out.push_str(&fmt_type_params(&f.type_params));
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
    if idx >= 0 && lines[idx as usize].trim().ends_with("]#") {
        let mut block = Vec::new();
        while idx >= 0 {
            let t = lines[idx as usize].trim();
            let clean = t
                .trim_start_matches("#[")
                .trim_end_matches("]#")
                .trim()
                .to_string();
            if !clean.is_empty() {
                block.push(clean);
            }
            if t.starts_with("#[") {
                break;
            }
            idx -= 1;
        }
        block.reverse();
        return block.join("\n");
    }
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

fn find_header_line(lines: &[&str], kind_kw: &str, name: &str) -> Option<usize> {
    for (idx, raw) in lines.iter().enumerate() {
        let t = raw.trim();
        if t.contains(kind_kw) && t.contains(name) {
            return Some(idx + 1);
        }
    }
    None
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

fn collect_module_docs(path: &Path, root: &Path, opts: DocOptions) -> Result<ModuleDocs, String> {
    let src = crate::file_lookup::read_text(path)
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

    let mut entries: Vec<DocEntry> = Vec::new();

    for item in &prog {
        match item {
            Item::Struct(s) => {
                // Separate `impl Type:` block merges into existing struct/enum entry if present.
                let is_bare_impl = s.fields.is_empty() && s.trait_name.is_none() && !s.repr_c;
                let mut method_children = Vec::new();
                for m in &s.methods {
                    let ml = find_item_line(&decls, DeclKind::Method, &m.name, Some(&s.name))
                        .unwrap_or(0);
                    let mut mbadges: Vec<String> = m.attrs.iter().map(|a| format!("@{}", a.name)).collect();
                    if m.is_async {
                        mbadges.push("async".into());
                    }
                    if m.is_unsafe {
                        mbadges.push("unsafe".into());
                    }
                    method_children.push(DocEntry {
                        kind: "method",
                        name: format!("{}.{}", s.name, m.name),
                        signature: fmt_fn_sig(m, true),
                        doc: leading_comment(&lines, ml),
                        badges: mbadges,
                        children: Vec::new(),
                        is_pub: s.is_pub || m.is_pub,
                    });
                }
                if is_bare_impl {
                    if let Some(parent) = entries
                        .iter_mut()
                        .find(|e| e.name == s.name && matches!(e.kind, "struct" | "union" | "enum"))
                    {
                        parent.children.extend(method_children);
                        continue;
                    }
                }

                let line = find_item_line(&decls, DeclKind::Struct, &s.name, None)
                    .or_else(|| find_header_line(&lines, "impl ", &s.name))
                    .unwrap_or(0);
                let mut sig = String::new();
                if s.is_pub {
                    sig.push_str("pub ");
                }
                if s.repr_c {
                    sig.push_str(if s.packed { "repr(C, packed) " } else { "repr(C) " });
                }
                if let Some(tr) = &s.trait_name {
                    let tps = fmt_type_params(&s.type_params);
                    sig.push_str(&format!("impl{tps} {tr} for {}", s.name));
                } else if is_bare_impl {
                    let tps = fmt_type_params(&s.type_params);
                    sig.push_str(&format!("impl{tps} {}", s.name));
                } else {
                    sig.push_str(if s.is_union { "union " } else { "struct " });
                    sig.push_str(&s.name);
                    sig.push_str(&fmt_type_params(&s.type_params));
                }
                let mut badges = Vec::new();
                if s.is_pub {
                    badges.push("pub".into());
                }
                if s.repr_c {
                    badges.push("repr(C)".into());
                }
                if s.trait_name.is_some() {
                    badges.push("impl trait".into());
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
                        is_pub: s.is_pub,
                    });
                }
                children.extend(method_children);
                entries.push(DocEntry {
                    kind: if s.trait_name.is_some() || is_bare_impl {
                        "impl"
                    } else if s.is_union {
                        "union"
                    } else {
                        "struct"
                    },
                    name: if let Some(tr) = &s.trait_name {
                        format!("{tr} for {}", s.name)
                    } else {
                        s.name.clone()
                    },
                    signature: sig,
                    doc: leading_comment(&lines, line),
                    badges,
                    children,
                    is_pub: s.is_pub || s.trait_name.is_some(),
                });
            }
            Item::Fn(f) => {
                let line = find_item_line(&decls, DeclKind::Fn, &f.name, None).unwrap_or(0);
                let mut badges: Vec<String> = Vec::new();
                if f.is_pub {
                    badges.push("pub".into());
                }
                if f.exported {
                    badges.push("export".into());
                }
                if f.is_async {
                    badges.push("async".into());
                }
                if f.is_unsafe {
                    badges.push("unsafe".into());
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
                    is_pub: f.is_pub || f.exported,
                });
            }
            Item::Const {
                name, ty, value, is_pub, ..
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
                    is_pub: *is_pub,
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
                    is_pub: *is_pub,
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
                    let line = find_header_line(&lines, &es.name, ":").unwrap_or(0);
                    entries.push(DocEntry {
                        kind: "static",
                        name: es.name.clone(),
                        signature: format!("extern \"{abi}\" {kw} {}: {t}", es.name),
                        doc: leading_comment(&lines, line),
                        badges: if lib.is_empty() {
                            Vec::new()
                        } else {
                            vec![format!("from {lib}")]
                        },
                        children: Vec::new(),
                        is_pub: true,
                    });
                }
                for ef in fns {
                    let ps: Vec<String> = ef.params.iter().map(fmt_param).collect();
                    let rt = fmt_type(&ef.ret);
                    let var_sfx = if ef.is_variadic {
                        if ps.is_empty() { "..." } else { ", ..." }
                    } else {
                        ""
                    };
                    let sig = if rt.is_empty() {
                        format!("extern \"{abi}\" fn {}({}{var_sfx})", ef.name, ps.join(", "))
                    } else {
                        format!("extern \"{abi}\" fn {}({}{var_sfx}) -> {rt}", ef.name, ps.join(", "))
                    };
                    let line = find_header_line(&lines, "fn ", &ef.name).unwrap_or(0);
                    entries.push(DocEntry {
                        kind: "extern",
                        name: ef.name.clone(),
                        signature: sig,
                        doc: leading_comment(&lines, line),
                        badges: if lib.is_empty() {
                            Vec::new()
                        } else {
                            vec![format!("from {lib}")]
                        },
                        children: Vec::new(),
                        is_pub: true,
                    });
                }
            }
            Item::Enum(e) => {
                let line = find_header_line(&lines, "enum ", &e.name).unwrap_or(0);
                let vs: Vec<String> = e
                    .variants
                    .iter()
                    .map(|v| {
                        if v.fields.is_empty() {
                            v.name.clone()
                        } else {
                            let fs: Vec<String> = v
                                .fields
                                .iter()
                                .map(|f| {
                                    let ft = fmt_type(&f.ty);
                                    if ft.is_empty() {
                                        f.name.clone()
                                    } else {
                                        format!("{}: {ft}", f.name)
                                    }
                                })
                                .collect();
                            format!("{}({})", v.name, fs.join(", "))
                        }
                    })
                    .collect();
                let tps = fmt_type_params(&e.type_params);
                let pub_p = if e.is_pub { "pub " } else { "" };
                let children = e
                    .variants
                    .iter()
                    .map(|v| {
                        let v_sig = if v.fields.is_empty() {
                            v.name.clone()
                        } else {
                            let fs: Vec<String> = v
                                .fields
                                .iter()
                                .map(|f| format!("{}: {}", f.name, fmt_type(&f.ty)))
                                .collect();
                            format!("{}({})", v.name, fs.join(", "))
                        };
                        DocEntry {
                            kind: "variant",
                            name: format!("{}.{}", e.name, v.name),
                            signature: v_sig,
                            doc: String::new(),
                            badges: Vec::new(),
                            children: Vec::new(),
                            is_pub: e.is_pub,
                        }
                    })
                    .collect();
                entries.push(DocEntry {
                    kind: "enum",
                    name: e.name.clone(),
                    signature: format!("{pub_p}enum {}{tps}: {}", e.name, vs.join(" | ")),
                    doc: leading_comment(&lines, line),
                    badges: if e.is_pub { vec!["pub".into()] } else { Vec::new() },
                    children,
                    is_pub: e.is_pub,
                });
            }
            Item::Trait(tr) => {
                let line = find_header_line(&lines, "trait ", &tr.name).unwrap_or(0);
                let tps = fmt_type_params(&tr.type_params);
                let pub_p = if tr.is_pub { "pub " } else { "" };
                let children = tr
                    .methods
                    .iter()
                    .map(|m| {
                        let ps: Vec<String> = m.params.iter().map(fmt_param).collect();
                        let rt = fmt_type(&m.ret);
                        let msig = if rt.is_empty() {
                            format!("fn {}({})", m.name, ps.join(", "))
                        } else {
                            format!("fn {}({}) -> {rt}", m.name, ps.join(", "))
                        };
                        DocEntry {
                            kind: "method",
                            name: format!("{}.{}", tr.name, m.name),
                            signature: msig,
                            doc: String::new(),
                            badges: Vec::new(),
                            children: Vec::new(),
                            is_pub: tr.is_pub,
                        }
                    })
                    .collect();
                entries.push(DocEntry {
                    kind: "trait",
                    name: tr.name.clone(),
                    signature: format!("{pub_p}trait {}{tps}", tr.name),
                    doc: leading_comment(&lines, line),
                    badges: if tr.is_pub { vec!["pub".into()] } else { Vec::new() },
                    children,
                    is_pub: tr.is_pub,
                });
            }
            Item::TypeAlias { name, type_params, ty, is_pub } => {
                let tps = fmt_type_params(type_params);
                let pub_p = if *is_pub { "pub " } else { "" };
                let line = find_header_line(&lines, "type ", name).unwrap_or(0);
                entries.push(DocEntry {
                    kind: "type",
                    name: name.clone(),
                    signature: format!("{pub_p}type {name}{tps} = {}", fmt_type(ty)),
                    doc: leading_comment(&lines, line),
                    badges: if *is_pub { vec!["pub".into()] } else { Vec::new() },
                    children: Vec::new(),
                    is_pub: *is_pub,
                });
            }
            Item::Import(_) | Item::Stmt(_) => {}
        }
    }
    if opts.pub_only {
        entries.retain(|e| e.is_pub);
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
        let mod_slug: String = m
            .title
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        for e in &m.entries {
            let sym_slug: String = e
                .name
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            let id = format!("mod_{mod_slug}_sym_{sym_slug}");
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
    generate_docs_with_options(input, format, DocOptions::default())
}

pub fn generate_docs_with_options(input: &Path, format: &str, opts: DocOptions) -> Result<String, String> {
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
        mods.push(collect_module_docs(f, &root, opts)?);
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
    let mut opts = DocOptions::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--pub-only" => opts.pub_only = true,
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
                println!("usage: lumen doc [file_or_dir] [-o out_dir] [--format md|html] [--pub-only]");
                println!("       lumen doc <module>[.<function>]   the library reference");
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
    // Not a file: a module or a function of the library, such as `json.pretty`.
    if !target.exists() && target.extension() != Some(std::ffi::OsStr::new("lm")) {
        let query = target.to_string_lossy();
        if !query.contains(['/', '\\']) {
            print!("{}", crate::library_docs::lookup(&query)?);
            return Ok(());
        }
    }
    let rendered = generate_docs_with_options(&target, &format, opts)?;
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

    #[test]
    fn docs_cover_traits_payload_enums_generics_pub_only_and_anchors() {
        let dir = std::env::temp_dir().join("lumen_doc_v2_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("rich.lm");
        std::fs::write(
            &file,
            "\
#[ Trait for stringifyable values. ]#
pub trait Show:
    fn show(self) -> str

pub enum Maybe[T]:
    Some(val: T)
    None

pub async fn fetch[T](x: T) -> T:
    return x

fn helper_priv() -> int:
    return 1

impl Maybe:
    pub fn is_some(self) -> bool:
        return true
",
        )
        .unwrap();
        let md_all = super::generate_docs_with_options(&file, "md", super::DocOptions { pub_only: false }).unwrap();
        assert!(md_all.contains("pub trait Show"), "{md_all}");
        assert!(md_all.contains("Trait for stringifyable values."));
        assert!(md_all.contains("Some(val: T)"));
        assert!(md_all.contains("pub async fn fetch[T](x: T) -> T"));
        assert!(md_all.contains("helper_priv"));
        assert!(md_all.contains("fn is_some"));

        let md_pub = super::generate_docs_with_options(&file, "md", super::DocOptions { pub_only: true }).unwrap();
        assert!(!md_pub.contains("helper_priv"));
        assert!(md_pub.contains("pub trait Show"));

        let html = super::generate_docs_with_options(&file, "html", super::DocOptions { pub_only: true }).unwrap();
        assert!(html.contains("id=\"mod_"), "{html}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
