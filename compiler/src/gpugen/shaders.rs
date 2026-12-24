//! Vulkan and Metal source.

use super::*;

pub(super) fn shader_ty(ty: &Type, is_metal: bool) -> String {
    match ty {
        Type::Nil | Type::Unknown => "void".into(),
        Type::Named(n) => match n.as_str() {
            "f32" => "float".into(),
            "f64" | "float" => if is_metal { "float".into() } else { "double".into() },
            "f16" => "half".into(),
            "i32" | "int" => "int".into(),
            "u32" => "uint".into(),
            "i64" => if is_metal { "long".into() } else { "int64_t".into() },
            "u64" => if is_metal { "ulong".into() } else { "uint64_t".into() },
            "i8" | "u8" => if is_metal { "uchar".into() } else { "uint".into() },
            "bool" => "bool".into(),
            "void" => "void".into(),
            other => other.to_string(),
        },
        Type::Ptr(inner) => {
            if is_metal {
                format!("device {}*", shader_ty(inner, true))
            } else {
                shader_ty(inner, false)
            }
        }
        _ => "int".into(),
    }
}

pub(super) fn shader_expr(e: &Expr, is_metal: bool) -> Result<String, String> {
    match e {
        Expr::Int(n) => Ok(n.to_string()),
        Expr::Float(f) => {
            let s = format!("{f:?}");
            Ok(if is_metal { format!("{s}f") } else { s })
        }
        Expr::Bool(b) => Ok(if *b { "true" } else { "false" }.into()),
        Expr::Ident(n) => Ok(n.clone()),
        Expr::Cast { expr, ty } => Ok(format!("({}({}))", shader_ty(ty, is_metal), shader_expr(expr, is_metal)?)),
        Expr::Index { obj, index } => Ok(format!("{}[{}]", shader_expr(obj, is_metal)?, shader_expr(index, is_metal)?)),
        Expr::Unary { op, expr } => {
            let s = shader_expr(expr, is_metal)?;
            let sym = match op { UnOp::Neg => "-", UnOp::Not => "!", UnOp::BitNot => "~" };
            Ok(format!("({sym}{s})"))
        }
        Expr::Binary { op, lhs, rhs } => {
            let l = shader_expr(lhs, is_metal)?;
            let r = shader_expr(rhs, is_metal)?;
            let sym = match op {
                BinOp::Add | BinOp::AddAssign => "+", BinOp::Sub => "-", BinOp::Mul => "*", BinOp::Div => "/",
                BinOp::Mod => "%", BinOp::Eq => "==", BinOp::Ne => "!=", BinOp::Lt => "<",
                BinOp::Le => "<=", BinOp::Gt => ">", BinOp::Ge => ">=", BinOp::And => "&&",
                BinOp::Or => "||", BinOp::BitAnd => "&", BinOp::BitOr => "|", BinOp::BitXor => "^",
                BinOp::Shl => "<<", BinOp::Shr => ">>",
                _ => return Err(format!("@gpu shader: unsupported binary op {op:?}")),
            };
            Ok(format!("({l} {sym} {r})"))
        }
        Expr::Call { callee, args } => {
            let Expr::Ident(name) = &**callee else {
                return Err("@gpu shader: call requires identifier".into());
            };
            let sa: Result<Vec<String>, String> = args.iter().map(|a| shader_expr(a, is_metal)).collect();
            Ok(format!("{name}({})", sa?.join(", ")))
        }
        Expr::Method { obj, name, args } => {
            if let Expr::Ident(m) = &**obj {
                if m == "gpu" {
                    return Ok(match (name.as_str(), is_metal) {
                        ("thread_x", false) => "int(gl_LocalInvocationID.x)".into(),
                        ("thread_y", false) => "int(gl_LocalInvocationID.y)".into(),
                        ("thread_z", false) => "int(gl_LocalInvocationID.z)".into(),
                        ("block_x", false) => "int(gl_WorkGroupID.x)".into(),
                        ("block_y", false) => "int(gl_WorkGroupID.y)".into(),
                        ("block_z", false) => "int(gl_WorkGroupID.z)".into(),
                        ("block_dim_x", false) => "int(gl_WorkGroupSize.x)".into(),
                        ("block_dim_y", false) => "int(gl_WorkGroupSize.y)".into(),
                        ("block_dim_z", false) => "int(gl_WorkGroupSize.z)".into(),
                        ("grid_dim_x", false) => "int(gl_NumWorkGroups.x)".into(),
                        ("grid_dim_y", false) => "int(gl_NumWorkGroups.y)".into(),
                        ("grid_dim_z", false) => "int(gl_NumWorkGroups.z)".into(),
                        ("lane_id", false) => "int(gl_SubgroupInvocationID)".into(),
                        ("warp_size", false) => "int(gl_SubgroupSize)".into(),
                        ("sync_threads", false) => "barrier()".into(),
                        ("thread_x", true) => "int(__tid.x)".into(),
                        ("thread_y", true) => "int(__tid.y)".into(),
                        ("thread_z", true) => "int(__tid.z)".into(),
                        ("block_x", true) => "int(__bid.x)".into(),
                        ("block_y", true) => "int(__bid.y)".into(),
                        ("block_z", true) => "int(__bid.z)".into(),
                        ("block_dim_x", true) => "int(__bdim.x)".into(),
                        ("block_dim_y", true) => "int(__bdim.y)".into(),
                        ("block_dim_z", true) => "int(__bdim.z)".into(),
                        ("grid_dim_x", true) => "int(__gdim.x)".into(),
                        ("grid_dim_y", true) => "int(__gdim.y)".into(),
                        ("grid_dim_z", true) => "int(__gdim.z)".into(),
                        ("lane_id", true) => "int(__lane)".into(),
                        ("warp_size", true) => "32".into(),
                        ("sync_threads", true) => "threadgroup_barrier(mem_flags::mem_threadgroup)".into(),
                        ("atomic_add_i32" | "atomic_add_f32", false) => {
                            let p = shader_expr(&args[0], false)?;
                            let v = shader_expr(&args[1], false)?;
                            format!("atomicAdd({p}, {v})")
                        }
                        ("atomic_add_i32" | "atomic_add_f32", true) => {
                            let p = shader_expr(&args[0], true)?;
                            let v = shader_expr(&args[1], true)?;
                            format!("atomic_fetch_add_explicit((device atomic_int*)({p}), {v}, memory_order_relaxed)")
                        }
                        _ => format!("/* gpu.{name} */ 0"),
                    });
                }
                if m == "math" {
                    let sa: Result<Vec<String>, String> = args.iter().map(|a| shader_expr(a, is_metal)).collect();
                    return Ok(format!("{name}({})", sa?.join(", ")));
                }
            }
            Err("@gpu shader: unsupported method expression".into())
        }
        _ => Err("@gpu shader: unsupported expression".into()),
    }
}

pub(super) fn shader_block(stmts: &[Stmt], indent: usize, is_metal: bool, shm_decls: &mut Vec<String>, out: &mut String) -> Result<(), String> {
    let pad = " ".repeat(indent);
    for st in stmts {
        match st {
            Stmt::SrcLine(_) => {}
            Stmt::Let { name, ty, value, .. } => {
                if let Expr::Method { obj, name: mn, args } = value {
                    if matches!(&**obj, Expr::Ident(m) if m == "gpu") && mn.starts_with("shared_") {
                        let el = match mn.as_str() {
                            "shared_i32" => "int",
                            "shared_f16" => "half",
                            _ => "float",
                        };
                        let n = if let Some(Expr::Int(k)) = args.first() { *k } else { 64 };
                        if is_metal {
                            let _ = writeln!(out, "{pad}threadgroup {el} {name}[{n}];");
                        } else {
                            shm_decls.push(format!("shared {el} {name}[{n}];"));
                        }
                        continue;
                    }
                }
                let ty_s = if matches!(ty, Type::Unknown) {
                    if matches!(value, Expr::Float(_)) { "float".into() } else { "auto".into() }
                } else {
                    shader_ty(ty, is_metal)
                };
                let decl_ty = if !is_metal && ty_s == "auto" { "float" } else { ty_s.as_str() };
                let _ = writeln!(out, "{pad}{decl_ty} {name} = {};", shader_expr(value, is_metal)?);
            }
            Stmt::Assign { target, value } => {
                let _ = writeln!(out, "{pad}{} = {};", shader_expr(target, is_metal)?, shader_expr(value, is_metal)?);
            }
            Stmt::Return(None) => { let _ = writeln!(out, "{pad}return;"); }
            Stmt::Return(Some(e)) => { let _ = writeln!(out, "{pad}return {};", shader_expr(e, is_metal)?); }
            Stmt::ExprStmt(e) => { let _ = writeln!(out, "{pad}{};", shader_expr(e, is_metal)?); }
            Stmt::Break => { let _ = writeln!(out, "{pad}break;"); }
            Stmt::Continue => { let _ = writeln!(out, "{pad}continue;"); }
            Stmt::If { cond, then, elifs, els } => {
                let _ = writeln!(out, "{pad}if ({}) {{", shader_expr(cond, is_metal)?);
                shader_block(then, indent + 4, is_metal, shm_decls, out)?;
                for (c, b) in elifs {
                    let _ = writeln!(out, "{pad}}} else if ({}) {{", shader_expr(c, is_metal)?);
                    shader_block(b, indent + 4, is_metal, shm_decls, out)?;
                }
                if let Some(eb) = els {
                    let _ = writeln!(out, "{pad}}} else {{");
                    shader_block(eb, indent + 4, is_metal, shm_decls, out)?;
                }
                let _ = writeln!(out, "{pad}}}");
            }
            Stmt::While { cond, body } => {
                let _ = writeln!(out, "{pad}while ({}) {{", shader_expr(cond, is_metal)?);
                shader_block(body, indent + 4, is_metal, shm_decls, out)?;
                let _ = writeln!(out, "{pad}}}");
            }
            Stmt::For { var, iter: Expr::Range { lo, hi }, body } => {
                let lv = shader_expr(lo, is_metal)?;
                let hv = shader_expr(hi, is_metal)?;
                let _ = writeln!(out, "{pad}for (int {var} = {lv}; {var} < {hv}; {var}++) {{");
                shader_block(body, indent + 4, is_metal, shm_decls, out)?;
                let _ = writeln!(out, "{pad}}}");
            }
            Stmt::Unsafe(b) => shader_block(b, indent, is_metal, shm_decls, out)?,
            _ => return Err("@gpu shader: unsupported statement".into()),
        }
    }
    Ok(())
}

pub(super) fn generate_vulkan_glsl(prog: &Program) -> Result<String, String> {
    let mut out = String::from("// Lumen Vulkan GLSL 450 Compute Shader\n#version 450\nlayout(local_size_x = 64, local_size_y = 1, local_size_z = 1) in;\n\n");
    let mut shm = Vec::new();
    let mut dev_src = String::new();
    let mut kern_src = String::new();
    for it in prog {
        if let Item::Fn(f) = it {
            if f.has_attr("gpu_device") {
                let ps: Vec<String> = f.params.iter().map(|p| format!("{} {}", shader_ty(&p.ty, false), p.name)).collect();
                let _ = writeln!(dev_src, "{} {}({}) {{", shader_ty(&f.ret, false), f.name, ps.join(", "));
                shader_block(&f.body, 4, false, &mut shm, &mut dev_src)?;
                dev_src.push_str("}\n\n");
            } else if f.has_attr("gpu") {
                let mut binding = 0usize;
                let mut push_fields = Vec::new();
                for p in &f.params {
                    if let Type::Ptr(inner) = &p.ty {
                        let el = shader_ty(inner, false);
                        let _ = writeln!(out, "layout(std430, binding = {binding}) buffer Buf_{name} {{ {el} {name}[]; }};", name = p.name);
                        binding += 1;
                    } else {
                        push_fields.push(format!("{} {};", shader_ty(&p.ty, false), p.name));
                    }
                }
                if !push_fields.is_empty() {
                    let _ = writeln!(out, "layout(push_constant) uniform Params {{ {} }};", push_fields.join(" "));
                }
                let _ = writeln!(kern_src, "void main() {{ // kernel {}", f.name);
                shader_block(&f.body, 4, false, &mut shm, &mut kern_src)?;
                kern_src.push_str("}\n\n");
            }
        }
    }
    for s in &shm {
        let _ = writeln!(out, "{s}");
    }
    out.push('\n');
    out.push_str(&dev_src);
    out.push_str(&kern_src);
    Ok(out)
}

pub(super) fn generate_metal_msl(prog: &Program) -> Result<String, String> {
    let mut out = String::from("// Lumen Apple Metal MSL 3.0 Compute Shader\n#include <metal_stdlib>\nusing namespace metal;\n\n");
    let mut shm = Vec::new();
    for it in prog {
        if let Item::Fn(f) = it {
            if f.has_attr("gpu_device") {
                let ps: Vec<String> = f.params.iter().map(|p| format!("{} {}", shader_ty(&p.ty, true), p.name)).collect();
                let _ = writeln!(out, "{} {}({}) {{", shader_ty(&f.ret, true), f.name, ps.join(", "));
                shader_block(&f.body, 4, true, &mut shm, &mut out)?;
                out.push_str("}\n\n");
            } else if f.has_attr("gpu") {
                let mut ps = Vec::new();
                for (idx, p) in f.params.iter().enumerate() {
                    if matches!(p.ty, Type::Ptr(_)) {
                        ps.push(format!("{} {} [[buffer({idx})]]", shader_ty(&p.ty, true), p.name));
                    } else {
                        ps.push(format!("constant {}& {} [[buffer({idx})]]", shader_ty(&p.ty, true), p.name));
                    }
                }
                ps.extend([
                    "uint3 __tid [[thread_position_in_threadgroup]]".into(),
                    "uint3 __bid [[threadgroup_position_in_grid]]".into(),
                    "uint3 __bdim [[threads_per_threadgroup]]".into(),
                    "uint3 __gdim [[threadgroups_per_grid]]".into(),
                    "uint __lane [[thread_index_in_simdgroup]]".into(),
                ]);
                let _ = writeln!(out, "kernel void {}(\n    {}\n) {{", f.name, ps.join(",\n    "));
                shader_block(&f.body, 4, true, &mut shm, &mut out)?;
                out.push_str("}\n\n");
            }
        }
    }
    Ok(out)
}
