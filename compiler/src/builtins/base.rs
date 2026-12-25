//! Builtin table: formatting, math, os, rand, time, json and cffi.
use crate::int_ops;
use super::*;
use crate::typecheck::contracts;

/// A type in the short form of `contracts`, which the compiler wrote.
fn form_arg(args: &[Value], i: usize) -> &str {
    match args.get(i) {
        Some(Value::Str(s)) => s.as_utf8().unwrap_or("*"),
        _ => "*",
    }
}

pub(super) const TABLE: &[ModuleFn] = &[
    ModuleFn {
        module: "#fmt",
        name: "spec",
        arity: 2,
        symbol: "lumen_fmt_spec",
        eval: |a| format_spec::apply(arg(a, 0)?, &str_arg(a, 1)?),
    },
    ModuleFn {
        module: "#num",
        name: "round",
        arity: 2,
        symbol: "lumen_round_digits",
        eval: |a| round_digits(arg(a, 0)?, arg(a, 1)?),
    },
    ModuleFn {
        module: "#vars",
        name: "unset",
        arity: 1,
        symbol: "lumen_vars_unset",
        eval: |a| Err(format!("undefined variable: {}", str_arg(a, 0)?)),
    },
    ModuleFn {
        module: "#types",
        name: "check",
        arity: 4,
        symbol: "lumen_types_check",
        eval: |a| contracts::check(arg(a, 0)?, form_arg(a, 1), &|| str_arg(a, 2).unwrap_or_default(), &|| str_arg(a, 3).unwrap_or_default()),
    },
    ModuleFn {
        module: "#types",
        name: "receiver",
        arity: 4,
        symbol: "lumen_types_receiver",
        // Only the native generators write it.
        eval: |a| Ok(arg(a, 0)?.clone()),
    },
    ModuleFn {
        module: "#types",
        name: "copy",
        arity: 1,
        symbol: "lumen_types_copy",
        eval: |a| Ok(crate::struct_copies::copy(arg(a, 0)?)),
    },
    ModuleFn {
        module: "#types",
        name: "machine",
        arity: 4,
        symbol: "lumen_types_machine",
        // The interpreters and the assembly backend call it.
        eval: crate::machine_numbers::machine,
    },
    ModuleFn {
        module: "#types",
        name: "slice",
        arity: 1,
        symbol: "lumen_types_slice",
        // Writes to a slice reach the array, which the lists here cannot do.
        eval: |_| Err("a slice in a `@nogc` function needs a native program, use `lumen build`".into()),
    },
    ModuleFn {
        module: "#types",
        name: "copy_array",
        arity: 1,
        symbol: "lumen_types_copy_array",
        eval: |a| Ok(crate::struct_copies::field(arg(a, 0)?)),
    },
    ModuleFn {
        module: "#types",
        name: "assertion_failed",
        arity: 1,
        symbol: "lumen_types_assertion_failed",
        eval: |a| Err(str_arg(a, 0)?),
    },
    ModuleFn {
        module: "#types",
        name: "field",
        arity: 4,
        symbol: "lumen_types_field",
        eval: |a| contracts::check_field(arg(a, 0)?, arg(a, 1)?, form_arg(a, 2), &|| str_arg(a, 3).unwrap_or_default()),
    },
    ModuleFn {
        module: "#async",
        name: "push_spawn",
        arity: 1,
        symbol: "lumen_async_push_spawn",
        eval: |a| {
            let fut = arg(a, 0)?.clone();
            ASYNC_SPAWNS.with(|q| q.borrow_mut().push(fut));
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "#async",
        name: "take_spawns",
        arity: 0,
        symbol: "lumen_async_take_spawns",
        eval: |_| {
            let items = ASYNC_SPAWNS.with(|q| std::mem::take(&mut *q.borrow_mut()));
            Ok(Value::new_list(items))
        },
    },
    ModuleFn {
        module: "#async",
        name: "error_line",
        arity: 0,
        symbol: "lumen_async_error_line",
        eval: |_| Ok(Value::Int(i64::from(crate::task_errors::caught_line()))),
    },
    ModuleFn {
        module: "#async",
        name: "report_error",
        arity: 2,
        symbol: "lumen_async_report_error",
        eval: |a| {
            crate::task_errors::report(arg(a, 0)?, int_of(arg(a, 1)?));
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "math",
        name: "sqrt",
        arity: 1,
        symbol: "lumen_math_sqrt",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.sqrt")?.sqrt())),
    },
    ModuleFn {
        module: "math",
        name: "sin",
        arity: 1,
        symbol: "lumen_math_sin",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.sin")?.sin())),
    },
    ModuleFn {
        module: "math",
        name: "cos",
        arity: 1,
        symbol: "lumen_math_cos",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.cos")?.cos())),
    },
    ModuleFn {
        module: "math",
        name: "tan",
        arity: 1,
        symbol: "lumen_math_tan",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.tan")?.tan())),
    },
    ModuleFn {
        module: "math",
        name: "abs",
        arity: 1,
        symbol: "lumen_math_abs",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.abs")?.abs())),
    },
    ModuleFn {
        module: "math",
        name: "floor",
        arity: 1,
        symbol: "lumen_math_floor",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.floor")?.floor())),
    },
    ModuleFn {
        module: "math",
        name: "ceil",
        arity: 1,
        symbol: "lumen_math_ceil",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.ceil")?.ceil())),
    },
    ModuleFn {
        module: "math",
        name: "pow",
        arity: 2,
        symbol: "lumen_math_pow",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.pow")?.powf(math_arg(a, 1, "math.pow")?))),
    },
    ModuleFn {
        module: "math",
        name: "log",
        arity: 1,
        symbol: "lumen_math_log",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.log")?.ln())),
    },
    ModuleFn {
        module: "math",
        name: "log10",
        arity: 1,
        symbol: "lumen_math_log10",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.log10")?.log10())),
    },
    ModuleFn {
        module: "math",
        name: "exp",
        arity: 1,
        symbol: "lumen_math_exp",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.exp")?.exp())),
    },
    ModuleFn {
        module: "math",
        name: "pi",
        arity: 0,
        symbol: "lumen_math_pi",
        eval: |_| Ok(Value::Float(std::f64::consts::PI)),
    },
    ModuleFn {
        module: "math",
        name: "e",
        arity: 0,
        symbol: "lumen_math_e",
        eval: |_| Ok(Value::Float(std::f64::consts::E)),
    },
    ModuleFn {
        module: "math",
        name: "tau",
        arity: 0,
        symbol: "lumen_math_tau",
        eval: |_| Ok(Value::Float(std::f64::consts::TAU)),
    },
    ModuleFn {
        module: "math",
        name: "inf",
        arity: 0,
        symbol: "lumen_math_inf",
        eval: |_| Ok(Value::Float(f64::INFINITY)),
    },
    ModuleFn {
        module: "math",
        name: "nan",
        arity: 0,
        symbol: "lumen_math_nan",
        eval: |_| Ok(Value::Float(f64::NAN)),
    },
    ModuleFn {
        module: "math",
        name: "log2",
        arity: 1,
        symbol: "lumen_math_log2",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.log2")?.log2())),
    },
    ModuleFn {
        module: "math",
        name: "cbrt",
        arity: 1,
        symbol: "lumen_math_cbrt",
        eval: |a| Ok(Value::Float(cube_root(math_arg(a, 0, "math.cbrt")?))),
    },
    ModuleFn {
        module: "math",
        name: "asin",
        arity: 1,
        symbol: "lumen_math_asin",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.asin")?.asin())),
    },
    ModuleFn {
        module: "math",
        name: "acos",
        arity: 1,
        symbol: "lumen_math_acos",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.acos")?.acos())),
    },
    ModuleFn {
        module: "math",
        name: "atan",
        arity: 1,
        symbol: "lumen_math_atan",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.atan")?.atan())),
    },
    ModuleFn {
        module: "math",
        name: "atan2",
        arity: 2,
        symbol: "lumen_math_atan2",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.atan2")?.atan2(math_arg(a, 1, "math.atan2")?))),
    },
    ModuleFn {
        module: "math",
        name: "sinh",
        arity: 1,
        symbol: "lumen_math_sinh",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.sinh")?.sinh())),
    },
    ModuleFn {
        module: "math",
        name: "cosh",
        arity: 1,
        symbol: "lumen_math_cosh",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.cosh")?.cosh())),
    },
    ModuleFn {
        module: "math",
        name: "tanh",
        arity: 1,
        symbol: "lumen_math_tanh",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.tanh")?.tanh())),
    },
    ModuleFn {
        module: "math",
        name: "hypot",
        arity: 2,
        symbol: "lumen_math_hypot",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.hypot")?.hypot(math_arg(a, 1, "math.hypot")?))),
    },
    ModuleFn {
        module: "math",
        name: "round",
        arity: 1,
        symbol: "lumen_math_round",

        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.round")?.round())),
    },
    ModuleFn {
        module: "math",
        name: "trunc",
        arity: 1,
        symbol: "lumen_math_trunc",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.trunc")?.trunc())),
    },
    ModuleFn {
        module: "math",
        name: "min",
        arity: 2,
        symbol: "lumen_math_min",

        eval: |a| {
            let x = math_arg(a, 0, "math.min")?;
            let y = math_arg(a, 1, "math.min")?;
            Ok(Value::Float(if x < y { x } else { y }))
        },
    },
    ModuleFn {
        module: "math",
        name: "max",
        arity: 2,
        symbol: "lumen_math_max",
        eval: |a| {
            let x = math_arg(a, 0, "math.max")?;
            let y = math_arg(a, 1, "math.max")?;
            Ok(Value::Float(if x > y { x } else { y }))
        },
    },
    ModuleFn {
        module: "math",
        name: "sign",
        arity: 1,
        symbol: "lumen_math_sign",
        eval: |a| {
            let x = math_arg(a, 0, "math.sign")?;
            Ok(Value::Float(if x > 0.0 {
                1.0
            } else if x < 0.0 {
                -1.0
            } else {
                0.0
            }))
        },
    },
    ModuleFn {
        module: "math",
        name: "deg",
        arity: 1,
        symbol: "lumen_math_deg",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.deg")?.to_degrees())),
    },
    ModuleFn {
        module: "math",
        name: "rad",
        arity: 1,
        symbol: "lumen_math_rad",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.rad")?.to_radians())),
    },
    ModuleFn {
        module: "math",
        name: "isnan",
        arity: 1,
        symbol: "lumen_math_isnan",
        eval: |a| Ok(Value::Bool(math_arg(a, 0, "math.isnan")?.is_nan())),
    },
    ModuleFn {
        module: "math",
        name: "isinf",
        arity: 1,
        symbol: "lumen_math_isinf",
        eval: |a| Ok(Value::Bool(math_arg(a, 0, "math.isinf")?.is_infinite())),
    },
    ModuleFn {
        module: "math",
        name: "gcd",
        arity: 2,
        symbol: "lumen_math_gcd",
        eval: |a| {
            let num = |v: &Value| -> Result<i64, String> {
                match v {
                    Value::Int(n) => Ok(*n),
                    _ => {
                        let x = as_f(v).map_err(|_| "math.gcd: expected a number".to_string())?;
                        // The range of an i64, as in the native runtime.
                        if !(x >= i64::MIN as f64 && x < i64::MAX as f64) {
                            return Err("gcd number out of range".into());
                        }
                        Ok(x as i64)
                    }
                }
            };
            let mut ux = num(arg(a, 0)?)?.unsigned_abs();
            let mut uy = num(arg(a, 1)?)?.unsigned_abs();
            while uy != 0 {
                let t = ux % uy;
                ux = uy;
                uy = t;
            }
            Ok(Value::Int(ux as i64))
        },
    },
    ModuleFn {
        module: "math",
        name: "lcm",
        arity: 2,
        symbol: "lumen_math_lcm",
        eval: |a| {
            let num = |v: &Value| -> Result<i64, String> {
                match v {
                    Value::Int(n) => Ok(*n),
                    _ => {
                        let x = as_f(v).map_err(|_| "math.lcm: expected a number".to_string())?;
                        // The range of an i64, as in the native runtime.
                        if !(x >= i64::MIN as f64 && x < i64::MAX as f64) {
                            return Err("lcm number out of range".into());
                        }
                        Ok(x as i64)
                    }
                }
            };
            let ux = num(arg(a, 0)?)?.unsigned_abs();
            let uy = num(arg(a, 1)?)?.unsigned_abs();
            if ux == 0 || uy == 0 {
                return Ok(Value::Int(0));
            }
            let (mut g, mut h) = (ux, uy);
            while h != 0 {
                let t = g % h;
                g = h;
                h = t;
            }
            (ux / g)
                .checked_mul(uy)
                .and_then(|r| i64::try_from(r).ok())
                .map(Value::Int)
                .ok_or_else(|| int_ops::IntOp::Lcm.overflow())
        },
    },
    ModuleFn {
        module: "math",
        name: "wrapping_add",
        arity: 2,
        symbol: "lumen_math_wrapping_add",
        eval: |a| int_ops::wrapping("math.wrapping_add", a, i64::wrapping_add),
    },
    ModuleFn {
        module: "math",
        name: "wrapping_sub",
        arity: 2,
        symbol: "lumen_math_wrapping_sub",
        eval: |a| int_ops::wrapping("math.wrapping_sub", a, i64::wrapping_sub),
    },
    ModuleFn {
        module: "math",
        name: "wrapping_mul",
        arity: 2,
        symbol: "lumen_math_wrapping_mul",
        eval: |a| int_ops::wrapping("math.wrapping_mul", a, i64::wrapping_mul),
    },
    ModuleFn {
        module: "math",
        name: "factorial",
        arity: 1,
        symbol: "lumen_math_factorial",
        eval: |a| {
            let k = match arg(a, 0)? {
                Value::Int(n) => *n,
                v => match as_f(v).map_err(|_| "math.factorial: expected a number")? {
                    x if x.fract() == 0.0 => x as i64,
                    _ => return Err("math.factorial needs a whole number".into()),
                },
            };
            if k < 0 {
                return Ok(Value::Int(0));
            }
            if k > 20 {
                return Err(format!(
                    "math.factorial: {k}! does not fit in an int; multiply with bigint.mul for larger results"
                ));
            }
            Ok(Value::Int((2..=k).product::<i64>().max(1)))
        },
    },
    ModuleFn {
        module: "math",
        name: "fmod",
        arity: 2,
        symbol: "lumen_math_fmod",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.fmod")? % math_arg(a, 1, "math.fmod")?)),
    },
    ModuleFn {
        module: "math",
        name: "copysign",
        arity: 2,
        symbol: "lumen_math_copysign",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.copysign")?.copysign(math_arg(a, 1, "math.copysign")?))),
    },
    ModuleFn {
        module: "math",
        name: "log1p",
        arity: 1,
        symbol: "lumen_math_log1p",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.log1p")?.ln_1p())),
    },
    ModuleFn {
        module: "math",
        name: "expm1",
        arity: 1,
        symbol: "lumen_math_expm1",
        eval: |a| Ok(Value::Float(math_arg(a, 0, "math.expm1")?.exp_m1())),
    },
    ModuleFn {
        module: "math",
        name: "isfinite",
        arity: 1,
        symbol: "lumen_math_isfinite",
        eval: |a| Ok(Value::Bool(math_arg(a, 0, "math.isfinite")?.is_finite())),
    },
    ModuleFn {
        module: "os",
        name: "read",
        arity: 1,
        symbol: "lumen_os_read",
        eval: |a| {
            Ok(match std::fs::read(str_arg(a, 0)?) {
                Ok(bytes) => str_val(&bytes),
                Err(_) => Value::Nil,
            })
        },
    },
    ModuleFn {
        module: "os",
        name: "write",
        arity: 2,
        symbol: "lumen_os_write",
        eval: |a| {
            Ok(Value::Bool(
                std::fs::write(str_arg(a, 0)?, data_arg(a, 1)?).is_ok(),
            ))
        },
    },
    ModuleFn {
        module: "os",
        name: "append",
        arity: 2,
        symbol: "lumen_os_append",
        eval: |a| {
            use std::io::Write;
            let (path, data) = (str_arg(a, 0)?, data_arg(a, 1)?);
            let ok = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .and_then(|mut f| f.write_all(&data))
                .is_ok();
            Ok(Value::Bool(ok))
        },
    },
    ModuleFn {
        module: "os",
        name: "exists",
        arity: 1,
        symbol: "lumen_os_exists",
        eval: |a| Ok(Value::Bool(std::path::Path::new(&str_arg(a, 0)?).exists())),
    },
    ModuleFn {
        module: "os",
        name: "is_file",
        arity: 1,
        symbol: "lumen_os_is_file",
        eval: |a| Ok(Value::Bool(std::path::Path::new(&str_arg(a, 0)?).is_file())),
    },
    ModuleFn {
        module: "os",
        name: "is_dir",
        arity: 1,
        symbol: "lumen_os_is_dir",
        eval: |a| Ok(Value::Bool(std::path::Path::new(&str_arg(a, 0)?).is_dir())),
    },
    ModuleFn {
        module: "os",
        name: "remove",
        arity: 1,
        symbol: "lumen_os_remove",
        eval: |a| Ok(Value::Bool(std::fs::remove_file(str_arg(a, 0)?).is_ok())),
    },
    ModuleFn {
        module: "os",
        name: "rmdir",
        arity: 1,
        symbol: "lumen_os_rmdir",
        eval: |a| Ok(Value::Bool(std::fs::remove_dir(str_arg(a, 0)?).is_ok())),
    },
    ModuleFn {
        module: "os",
        name: "rename",
        arity: 2,
        symbol: "lumen_os_rename",
        eval: |a| {
            Ok(Value::Bool(
                std::fs::rename(str_arg(a, 0)?, str_arg(a, 1)?).is_ok(),
            ))
        },
    },
    ModuleFn {
        module: "os",
        name: "mkdir",
        arity: 1,
        symbol: "lumen_os_mkdir",
        eval: |a| Ok(Value::Bool(std::fs::create_dir(str_arg(a, 0)?).is_ok())),
    },
    ModuleFn {
        module: "os",
        name: "listdir",
        arity: 1,
        symbol: "lumen_os_listdir",
        eval: |a| match std::fs::read_dir(str_arg(a, 0)?) {
            Ok(rd) => {
                let mut names: Vec<String> = rd
                    .filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect();
                names.sort();
                Ok(list_val(names.into_iter().map(str_val).collect()))
            }
            Err(_) => Ok(Value::Nil),
        },
    },
    ModuleFn {
        module: "os",
        name: "getenv",
        arity: 1,
        symbol: "lumen_os_getenv",
        eval: |a| {
            Ok(match std::env::var(str_arg(a, 0)?) {
                Ok(v) => str_val(v),
                Err(_) => Value::Nil,
            })
        },
    },
    ModuleFn {
        module: "os",
        name: "setenv",
        arity: 2,
        symbol: "lumen_os_setenv",
        eval: |a| {
            let (name, value) = (str_arg(a, 0)?, str_arg(a, 1)?);
            // set_var panics on these, and no system can store them.
            if name.is_empty() || name.contains(['=', '\0']) || value.contains('\0') {
                return Ok(Value::Bool(false));
            }
            std::env::set_var(name, value);
            Ok(Value::Bool(true))
        },
    },
    ModuleFn {
        module: "os",
        name: "cwd",
        arity: 0,
        symbol: "lumen_os_cwd",
        eval: |_| {
            Ok(match std::env::current_dir() {
                Ok(p) => str_val(p.to_string_lossy().into_owned()),
                Err(_) => Value::Nil,
            })
        },
    },
    ModuleFn {
        module: "os",
        name: "time",
        arity: 0,
        symbol: "lumen_os_time",

        eval: |_| {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            Ok(Value::Int(secs))
        },
    },
    ModuleFn {
        module: "os",
        name: "clock",
        arity: 0,
        symbol: "lumen_os_clock",

        eval: |_| {
            use std::sync::OnceLock;
            use std::time::Instant;
            static START: OnceLock<Instant> = OnceLock::new();
            let start = START.get_or_init(Instant::now);
            Ok(Value::Int(start.elapsed().as_millis() as i64))
        },
    },
    ModuleFn {
        module: "os",
        name: "getpid",
        arity: 0,
        symbol: "lumen_os_getpid",
        eval: |_| Ok(Value::Int(std::process::id() as i64)),
    },
    ModuleFn {
        module: "os",
        name: "sep",
        arity: 0,
        symbol: "lumen_os_sep",
        eval: |_| Ok(str_val(std::path::MAIN_SEPARATOR.to_string())),
    },
    ModuleFn {
        module: "os",
        name: "platform",
        arity: 0,
        symbol: "lumen_os_platform",
        eval: |_| {
            let p = if cfg!(target_os = "windows") {
                "windows"
            } else if cfg!(target_os = "macos") {
                "macos"
            } else {
                "linux"
            };
            Ok(str_val(p.to_string()))
        },
    },
    ModuleFn {
        module: "os",
        name: "system",
        arity: 1,
        symbol: "lumen_os_system",

        eval: |a| {
            let cmd = str_arg(a, 0)?;
            let code = super::shell::shell(&cmd)
                .status()
                .ok()
                .and_then(|s| s.code())
                .unwrap_or(-1);
            Ok(Value::Int(code as i64))
        },
    },
    ModuleFn {
        module: "os",
        name: "exec",
        arity: 1,
        symbol: "lumen_os_exec",

        eval: |a| {
            let cmd = str_arg(a, 0)?;
            // The rest of its input and output is that of the program, as in a build.
            let started = super::shell::shell(&cmd)
                .stdin(std::process::Stdio::inherit())
                .stderr(std::process::Stdio::inherit())
                .output();
            Ok(started.map_or(Value::Nil, |out| str_val(&out.stdout)))
        },
    },
    ModuleFn {
        module: "os",
        name: "exit",
        arity: 1,
        symbol: "lumen_os_exit",

        eval: |a| {
            let code = match a.first() {
                Some(Value::Int(n)) => *n as i32,
                _ => 0,
            };
            std::process::exit(code);
        },
    },
    ModuleFn {
        module: "os",
        name: "args",
        arity: 0,
        symbol: "lumen_os_args",

        eval: |_| Ok(list_val(std::env::args().map(str_val).collect())),
    },
    ModuleFn {
        module: "os",
        name: "user_args",
        arity: 0,
        symbol: "lumen_os_user_args",

        eval: |_| {
            let args = super::USER_ARGS.get().cloned().unwrap_or_default();
            Ok(list_val(args.into_iter().map(str_val).collect()))
        },
    },
    ModuleFn {
        module: "rand",
        name: "seed",
        arity: 1,
        symbol: "lumen_rand_seed",
        eval: |a| {
            let s = match a.first() {
                Some(Value::Int(n)) => *n as u64,
                _ => 0,
            };
            rng_set(s);
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "rand",
        name: "int",
        arity: 2,
        symbol: "lumen_rand_int",
        eval: |a| {
            let lo = match a.first() {
                Some(Value::Int(n)) => *n,
                _ => 0,
            };
            let hi = match a.get(1) {
                Some(Value::Int(n)) => *n,
                _ => 0,
            };
            if hi < lo {
                return Ok(Value::Int(lo));
            }
            // As in `sockets.c`: the whole range of an int has no `span + 1`.
            let span = hi.wrapping_sub(lo) as u64;
            let draw = rng_next();
            let r = if span == u64::MAX { draw } else { draw % (span + 1) } as i64;
            Ok(Value::Int(lo.wrapping_add(r)))
        },
    },
    ModuleFn {
        module: "rand",
        name: "float",
        arity: 0,
        symbol: "lumen_rand_float",
        eval: |_| {
            let r = rng_next() >> 11;
            Ok(Value::Float(r as f64 / 9007199254740992.0))
        },
    },
    ModuleFn {
        module: "time",
        name: "now",
        arity: 0,
        symbol: "lumen_time_now",

        eval: |_| {
            let ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            Ok(Value::Int(ms))
        },
    },
    ModuleFn {
        module: "time",
        name: "format",
        arity: 1,
        symbol: "lumen_time_format",

        eval: |a| {
            let t = math_arg(a, 0, "time.format")?;
            // The range of an i64, as in the native runtime.
            if !(t >= i64::MIN as f64 && t < i64::MAX as f64) {
                return Err("time value out of range".into());
            }
            Ok(str_val(fmt_epoch(t as i64)))
        },
    },
    ModuleFn {
        module: "time",
        name: "sleep",
        arity: 1,
        symbol: "lumen_time_sleep",

        eval: |a| {
            let ms = as_f(arg(a, 0)?)? as i64;
            if ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(ms as u64));
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "json",
        name: "stringify",
        arity: 1,
        symbol: "lumen_json_stringify",
        eval: |a| {
            let mut out = Vec::new();
            json_write(a.first().unwrap_or(&Value::Nil), 0, &mut out)?;
            Ok(str_val(out))
        },
    },
    ModuleFn {
        module: "json",
        name: "parse",
        arity: 1,
        symbol: "lumen_json_parse",
        eval: |a| {
            let s = data_arg(a, 0)?;
            let bytes = s.as_slice();
            let mut pos = 0usize;
            match json_val(bytes, &mut pos, 0, &mut false) {
                Some(v) => {
                    json_ws(bytes, &mut pos);
                    if pos == bytes.len() {
                        Ok(v)
                    } else {
                        Ok(Value::Nil)
                    }
                }
                None => Ok(Value::Nil),
            }
        },
    },
    ModuleFn {
        module: "cffi",
        name: "cbuf",
        arity: 1,
        symbol: "lumen_cbuf",
        eval: |a| {
            let n = int_of(arg(a, 0)?);
            if n < 0 {
                return Err("cbuf: size must be >= 0".into());
            }
            Ok(Value::CBuf(std::rc::Rc::new(std::cell::RefCell::new(
                vec![0u8; n as usize],
            ))))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "utf16_buf",
        arity: 1,
        symbol: "lumen_cffi_utf16_buf",
        eval: cffi_utf16_buf,
    },
    ModuleFn {
        module: "cffi",
        name: "utf16_read",
        arity: 1,
        symbol: "lumen_cffi_utf16_read",
        eval: cffi_utf16_read,
    },
    ModuleFn {
        module: "cffi",
        name: "len",
        arity: 1,
        symbol: "lumen_cbuf_len",
        eval: |a| {
            let buffer = cbuf_of(arg(a, 0)?)?;
            let bytes = buffer
                .try_borrow()
                .map_err(|_| "cffi.len: cbuf is pinned by an active native call")?;
            Ok(Value::Int(bytes.len() as i64))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "addr",
        arity: 1,
        symbol: "lumen_cbuf_addr",
        eval: |a| {
            let b = cbuf_of(arg(a, 0)?)?;
            let data = b
                .try_borrow()
                .map_err(|_| "cffi.addr: cbuf is pinned by an active native call")?;
            let ptr = data.as_ptr() as i64;
            Ok(Value::Int(ptr))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "set_i8",
        arity: 3,
        symbol: "lumen_cset_i8",
        eval: |a| {
            let x = c_word(arg(a, 2)?, "set_i8", "a number")? as i8;
            cset(a, 1, "set_i8", |s| s.copy_from_slice(&x.to_le_bytes()))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "set_i16",
        arity: 3,
        symbol: "lumen_cset_i16",
        eval: |a| {
            let x = c_word(arg(a, 2)?, "set_i16", "a number")? as i16;
            cset(a, 2, "set_i16", |s| s.copy_from_slice(&x.to_le_bytes()))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "set_i32",
        arity: 3,
        symbol: "lumen_cset_i32",
        eval: |a| {
            let x = c_word(arg(a, 2)?, "set_i32", "a number")? as i32;
            cset(a, 4, "set_i32", |s| s.copy_from_slice(&x.to_le_bytes()))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "set_i64",
        arity: 3,
        symbol: "lumen_cset_i64",
        eval: |a| {
            let x = c_word(arg(a, 2)?, "set_i64", "a number or buffer")?;
            cset(a, 8, "set_i64", |s| s.copy_from_slice(&x.to_le_bytes()))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "set_ptr",
        arity: 3,
        symbol: "lumen_cset_ptr",
        eval: |a| {
            let x = c_word(arg(a, 2)?, "set_ptr", "a number or buffer")?;
            cset(a, 8, "set_ptr", |s| s.copy_from_slice(&x.to_le_bytes()))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "set_f32",
        arity: 3,
        symbol: "lumen_cset_f32",
        eval: |a| {
            let x = c_float(arg(a, 2)?, "set_f32")? as f32;
            cset(a, 4, "set_f32", |s| s.copy_from_slice(&x.to_le_bytes()))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "set_f64",
        arity: 3,
        symbol: "lumen_cset_f64",
        eval: |a| {
            let x = c_float(arg(a, 2)?, "set_f64")?;
            cset(a, 8, "set_f64", |s| s.copy_from_slice(&x.to_le_bytes()))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "get_i8",
        arity: 2,
        symbol: "lumen_cget_i8",
        eval: |a| {
            let (b, _) = cget_bytes(a, 1, "get_i8")?;
            Ok(Value::Int(i8::from_le_bytes([b[0]]) as i64))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "get_i16",
        arity: 2,
        symbol: "lumen_cget_i16",
        eval: |a| {
            let (b, _) = cget_bytes(a, 2, "get_i16")?;
            Ok(Value::Int(i16::from_le_bytes([b[0], b[1]]) as i64))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "get_i32",
        arity: 2,
        symbol: "lumen_cget_i32",
        eval: |a| {
            let (b, _) = cget_bytes(a, 4, "get_i32")?;
            Ok(Value::Int(
                i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as i64
            ))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "get_i64",
        arity: 2,
        symbol: "lumen_cget_i64",
        eval: |a| {
            let (b, _) = cget_bytes(a, 8, "get_i64")?;
            let mut x = [0u8; 8];
            x.copy_from_slice(&b);
            Ok(Value::Int(i64::from_le_bytes(x)))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "get_ptr",
        arity: 2,
        symbol: "lumen_cget_ptr",
        eval: |a| {
            let (b, _) = cget_bytes(a, 8, "get_ptr")?;
            let mut x = [0u8; 8];
            x.copy_from_slice(&b);
            Ok(Value::Int(i64::from_le_bytes(x)))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "get_f32",
        arity: 2,
        symbol: "lumen_cget_f32",
        eval: |a| {
            let (b, _) = cget_bytes(a, 4, "get_f32")?;
            Ok(Value::Float(
                f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64
            ))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "get_f64",
        arity: 2,
        symbol: "lumen_cget_f64",
        eval: |a| {
            let (b, _) = cget_bytes(a, 8, "get_f64")?;
            let mut x = [0u8; 8];
            x.copy_from_slice(&b);
            Ok(Value::Float(f64::from_le_bytes(x)))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "vcall",
        arity: 4,
        symbol: "lumen_com_vcall",
        eval: |a| {
            let obj = int_of(arg(a, 0)?);
            let slot = int_of(arg(a, 1)?);
            let args: Vec<u8> = match arg(a, 2)? {
                Value::CBuf(b) => b.borrow().clone(),
                Value::Nil => Vec::new(),
                _ => return Err("vcall: args must be a cbuf or nil".into()),
            };
            let ret_kind = int_of(arg(a, 3)?);
            com_vcall(obj, slot, &args, ret_kind)
        },
    },
    ModuleFn {
        module: "cffi",
        name: "peek_i64",
        arity: 1,
        symbol: "lumen_peek_i64",
        eval: |a| {
            let addr = c_word(arg(a, 0)?, "peek_i64", "an address")?;
            Ok(Value::Int(unsafe { *(addr as usize as *const i64) }))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "poke_i64",
        arity: 2,
        symbol: "lumen_poke_i64",
        eval: |a| {
            let addr = c_word(arg(a, 0)?, "poke_i64", "an address")?;
            let v = c_word(arg(a, 1)?, "poke_i64", "a number or buffer")?;
            unsafe { *(addr as usize as *mut i64) = v };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "cffi",
        name: "peek_i32",
        arity: 1,
        symbol: "lumen_peek_i32",
        eval: |a| {
            let addr = c_word(arg(a, 0)?, "peek_i32", "an address")?;
            Ok(Value::Int(unsafe { *(addr as usize as *const i32) } as i64))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "poke_i32",
        arity: 2,
        symbol: "lumen_poke_i32",
        eval: |a| {
            let addr = c_word(arg(a, 0)?, "poke_i32", "an address")?;
            let v = c_word(arg(a, 1)?, "poke_i32", "a number")? as i32;
            unsafe { *(addr as usize as *mut i32) = v };
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "cffi",
        name: "peek_i16",
        arity: 1,
        symbol: "lumen_peek_i16",
        eval: |a| {
            let addr = c_word(arg(a, 0)?, "peek_i16", "an address")?;
            Ok(Value::Int(unsafe { *(addr as usize as *const i16) } as i64))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "str_ptr",
        arity: 1,
        symbol: "lumen_str_ptr",
        eval: |a| match arg(a, 0)? {
            Value::Str(s) => Ok(Value::Int(crate::c_text::address(s))),
            _ => Ok(Value::Int(0)),
        },
    },
    ModuleFn {
        module: "cffi",
        name: "guid",
        arity: 1,
        symbol: "lumen_guid",
        eval: |a| {
            let s = match arg(a, 0)? {
                Value::Str(s) => s.to_string(),
                _ => return Err("guid: expected a string".into()),
            };

            let nibs: Vec<u8> = s
                .chars()
                .filter_map(|c| c.to_digit(16).map(|d| d as u8))
                .collect();
            if nibs.len() != 32 {
                return Err("guid: expected 32 hex digits".into());
            }
            let mut b = [0u8; 16];
            for i in 0..16 {
                b[i] = (nibs[i * 2] << 4) | nibs[i * 2 + 1];
            }

            let d = vec![
                b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9], b[10], b[11], b[12],
                b[13], b[14], b[15],
            ];
            Ok(Value::CBuf(std::rc::Rc::new(std::cell::RefCell::new(d))))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "callback",
        arity: 1,
        symbol: "lumen_cb_register",
        eval: |a| match (arg(a, 0)?, a.get(1)) {
            (v @ Value::Func(..), None) => {
                #[cfg(any(windows, unix))]
                {
                    crate::ffi_callbacks::register(v.clone(), None)
                }
                #[cfg(not(any(windows, unix)))]
                {
                    let _ = v;
                    Err("callback: C callbacks require Windows, Unix, or a compiled program".into())
                }
            }
            (v @ Value::Func(..), Some(Value::Str(signature))) => {
                #[cfg(any(windows, unix))]
                {
                    crate::ffi_callbacks::register(v.clone(), Some(&signature.text()))
                }
                #[cfg(not(any(windows, unix)))]
                {
                    let _ = (v, signature);
                    Err("callback: interpreted callbacks require Windows or Unix".into())
                }
            }
            (Value::Func(..), Some(_)) => Err("callback: signature must be a string".into()),
            _ => Err("callback: first argument must be a function".into()),
        },
    },
    ModuleFn {
        module: "cffi",
        name: "callback_f64",
        arity: 1,
        symbol: "lumen_cb_register_f64",
        eval: |_| {
            Err(
                "callback_f64: floating-point callbacks are supported only by compiled programs"
                    .into(),
            )
        },
    },
    ModuleFn {
        module: "cffi",
        name: "callback_free",
        arity: 1,
        symbol: "lumen_cffi_callback_free",
        eval: |a| match arg(a, 0)? {
            Value::Int(p) => {
                #[cfg(any(windows, unix))]
                {
                    Ok(Value::Bool(crate::ffi::free_callback(*p)))
                }
                #[cfg(not(any(windows, unix)))]
                {
                    let _ = p;
                    Ok(Value::Bool(false))
                }
            }
            _ => Err("callback_free: pointer must be int".into()),
        },
    },
    ModuleFn {
        module: "cffi",
        name: "callback_stats",
        arity: 1,
        symbol: "lumen_cffi_callback_stats",
        eval: |a| {
            let Value::Int(pointer) = arg(a, 0)? else {
                return Err("callback_stats: pointer must be int".into());
            };
            #[cfg(any(windows, unix))]
            {
                let Some(stats) = crate::ffi_callbacks::stats(*pointer) else {
                    return Err("callback_stats: unknown callback pointer".into());
                };
                Ok(Value::Map(crate::interp::lumen_map(vec![
                    (
                        Value::text("active"),
                        Value::Bool(stats.active),
                    ),
                    (
                        Value::text("in_flight"),
                        Value::Int(stats.in_flight as i64),
                    ),
                    (
                        Value::text("rejected_calls"),
                        Value::Int(stats.rejected_calls as i64),
                    ),
                    (
                        Value::text("rejection_reason"),
                        stats
                            .rejection_reason
                            .map_or(Value::Nil, Value::text),
                    ),
                ])))
            }
            #[cfg(not(any(windows, unix)))]
            {
                let _ = pointer;
                Err("callback_stats: callbacks require Windows or Unix".into())
            }
        },
    },
    ModuleFn {
        module: "cffi",
        name: "callback_error",
        arity: 0,
        symbol: "lumen_cffi_callback_error",
        eval: |_| {
            #[cfg(any(windows, unix))]
            {
                Ok(crate::ffi::take_callback_error()
                    .map_or(Value::Nil, Value::text))
            }
            #[cfg(not(any(windows, unix)))]
            {
                Ok(Value::Nil)
            }
        },
    },
    ModuleFn {
        module: "cffi",
        name: "callback_error_clear",
        arity: 0,
        symbol: "lumen_cffi_callback_error_clear",
        eval: |_| {
            #[cfg(any(windows, unix))]
            {
                let _ = crate::ffi::take_callback_error();
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "cffi",
        name: "dlopen",
        arity: 1,
        symbol: "lumen_cffi_dlopen",
        eval: |a| {
            let _path = str_arg(a, 0)?;
            #[cfg(any(windows, unix))]
            {
                Ok(Value::Int(crate::ffi::dlopen(&_path)))
            }
            #[cfg(not(any(windows, unix)))]
            Ok(Value::Int(0))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "dlsym",
        arity: 2,
        symbol: "lumen_cffi_dlsym",
        eval: |a| {
            let _lib = int_of(arg(a, 0)?);
            let _sym = str_arg(a, 1)?;
            #[cfg(any(windows, unix))]
            {
                Ok(Value::Int(crate::ffi::dlsym(_lib, &_sym)))
            }
            #[cfg(not(any(windows, unix)))]
            Ok(Value::Int(0))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "dlclose",
        arity: 1,
        symbol: "lumen_cffi_dlclose",
        eval: |a| {
            let _lib = int_of(arg(a, 0)?);
            #[cfg(any(windows, unix))]
            {
                Ok(Value::Bool(crate::ffi::dlclose(_lib)))
            }
            #[cfg(not(any(windows, unix)))]
            Ok(Value::Bool(false))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "dlerror",
        arity: 0,
        symbol: "lumen_cffi_dlerror",
        eval: |_| {
            #[cfg(any(windows, unix))]
            {
                Ok(str_val(crate::ffi::last_dl_error()))
            }
            #[cfg(not(any(windows, unix)))]
            Ok(str_val(String::new()))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "last_error",
        arity: 0,
        symbol: "lumen_cffi_last_error",
        eval: |_| {
            #[cfg(any(windows, unix))]
            {
                Ok(Value::Int(crate::ffi::last_os_error()))
            }
            #[cfg(not(any(windows, unix)))]
            {
                Ok(Value::Int(0))
            }
        },
    },
    ModuleFn {
        module: "cffi",
        name: "cstr_read",
        arity: 1,
        symbol: "lumen_cffi_cstr_read",
        eval: |a| {
            let addr = mem_addr(arg(a, 0)?, "cffi.cstr_read: ptr must be int")?;
            if addr == 0 {
                return Ok(str_val(String::new()));
            }
            let cstr = unsafe { std::ffi::CStr::from_ptr(addr as *const std::os::raw::c_char) };
            Ok(str_val(cstr.to_string_lossy().into_owned()))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "bytes_read",
        arity: 2,
        symbol: "lumen_cffi_bytes_read",
        eval: |a| {
            let addr = mem_addr(arg(a, 0)?, "cffi.bytes_read: ptr must be int")?;
            let n = int_of(arg(a, 1)?);
            if addr == 0 || n <= 0 {
                return Ok(str_val(String::new()));
            }
            let slice = unsafe { std::slice::from_raw_parts(addr as *const u8, n as usize) };
            Ok(str_val(slice))
        },
    },
    ModuleFn {
        module: "cffi",
        name: "call_raw",
        arity: 3,
        symbol: "lumen_cffi_call_raw",
        eval: |a| {
            let _fn_ptr = mem_addr(arg(a, 0)?, "cffi.call_raw: fn_ptr must be int")?;
            let _ret_kind =
                match arg(a, 2)? {
                    Value::Int(n) if (0..=3).contains(n) => *n,
                    Value::Int(_) => return Err(
                        "cffi.call_raw: ret_kind must be 0 (word), 1 (f64), 2 (f32), or 3 (void)"
                            .into(),
                    ),
                    _ => return Err("cffi.call_raw: ret_kind must be int".into()),
                };
            let Value::List(args) = arg(a, 1)? else {
                return Err(
                    "cffi.call_raw: args must be a list of integer or pointer words".into(),
                );
            };
            let args = args
                .try_borrow()
                .map_err(|_| "cffi.call_raw: args list is already borrowed")?;
            if args.len() > 16 {
                return Err("cffi.call_raw: max 16 arguments".into());
            }
            let argc = args.len();
            let mut words = [0i64; 16];
            for (index, value) in args.iter().enumerate() {
                let Value::Int(word) = value else {
                    return Err(if matches!(value, Value::Float(_)) {
                        "cffi.call_raw: floating-point arguments are unsupported; use typed extern declarations".into()
                    } else {
                        "cffi.call_raw: arguments must be integer or pointer words".into()
                    });
                };
                words[index] = *word;
            }
            drop(args);
            #[cfg(any(windows, unix))]
            {
                crate::ffi::call_raw_ptr(_fn_ptr as i64, &words[..argc], _ret_kind)
            }
            #[cfg(not(any(windows, unix)))]
            Err("cffi.call_raw unsupported on this interpreter platform".into())
        },
    },
];

/// `round(x, digits)`: to that many decimals, or to tens and hundreds with a
/// negative number. Half goes away from zero, as in `round(x)`. The C runtime
/// has the same steps in `lumen_round_digits`.
fn round_digits(value: &Value, digits: &Value) -> Result<Value, String> {
    let Value::Int(digits) = *digits else {
        return Err("round(): the number of digits must be an integer".into());
    };
    match *value {
        Value::Int(n) if digits >= 0 => Ok(Value::Int(n)),
        Value::Int(n) => round_integer(n, digits)
            .map(Value::Int)
            .ok_or_else(|| "round(): the result does not fit in an integer".into()),
        Value::Float(x) => Ok(Value::Float(round_float(x, digits))),
        _ => Err("round(): expected a number".into()),
    }
}

fn round_integer(n: i64, digits: i64) -> Option<i64> {
    // Below half of 10^20 every integer is 0.
    if digits < -19 {
        return Some(0);
    }
    let unit = 10i128.pow(-digits as u32);
    let (whole, rest) = (n as i128 / unit, n as i128 % unit);
    let up = if rest.abs() * 2 >= unit { n.signum() as i128 } else { 0 };
    i64::try_from((whole + up) * unit).ok()
}

fn round_float(x: f64, digits: i64) -> f64 {
    // A double from 2^53 on has no decimals, and none has more than 323 zeros
    // behind the point.
    let unchanged = digits >= 0 && (x.abs() >= 9007199254740992.0 || digits > 323);
    if !x.is_finite() || x == 0.0 || unchanged {
        return x;
    }
    if digits < 0 {
        let text = format!("{:.0}", x.trunc().abs());
        let zeros = digits.unsigned_abs() as usize;
        if zeros > text.len() {
            return 0.0f64.copysign(x);
        }
        let (kept, cut) = text.split_at(text.len() - zeros);
        // One more in front for the carry of 99 to 100.
        let mut kept: Vec<u8> = [b"0", kept.as_bytes()].concat();
        if cut.as_bytes()[0] >= b'5' {
            let last = kept.iter().rposition(|&d| d != b'9').unwrap_or(0);
            kept[last] += 1;
            kept[last + 1..].fill(b'0');
        }
        kept.resize(kept.len() + zeros, b'0');
        let rounded: f64 = String::from_utf8_lossy(&kept).parse().unwrap_or(x);
        return rounded.copysign(x);
    }
    // A double lies in the middle of two results if it is an odd number of
    // steps of 2^-(digits + 1). The next double decides that case, unless it is
    // further away than the result: then x is the double next to the result.
    let steps = x * 2f64.powi(digits as i32 + 1);
    let middle = steps.is_finite() && steps.fract() == 0.0 && steps % 2.0 != 0.0;
    let next = f64::from_bits(x.to_bits() + 1);
    if middle && (next - x).abs() >= 10f64.powf(-digits as f64) {
        return x;
    }
    format!("{:.*}", digits as usize, if middle { next } else { x }).parse().unwrap_or(x)
}
