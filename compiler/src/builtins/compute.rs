//! Builtin table: gpu and tensor.
use super::*;
use crate::tensor_memory::{collect, zeros};

/// There is no GPU here, but a wrong type raises as it does natively.
fn gpu_ints(args: &[Value], who: &str, positions: &[usize]) -> Result<(), String> {
    for &i in positions {
        want_int(arg(args, i)?, &format!("{who}: argument {}", i + 1))?;
    }
    Ok(())
}

pub(super) const TABLE: &[ModuleFn] = &[
    // ---- gpu.* (CUDA driver nvcuda.dll bridge in lumen_rt.c) ---------------
    ModuleFn {
        module: "gpu",
        name: "available",
        arity: 0,
        symbol: "lumen_gpu_available",
        eval: |_| Ok(Value::Bool(false)),
    },
    ModuleFn {
        module: "gpu",
        name: "device_count",
        arity: 0,
        symbol: "lumen_gpu_device_count",
        eval: |_| Ok(Value::Int(0)),
    },
    ModuleFn {
        module: "gpu",
        name: "device_name",
        arity: 1,
        symbol: "lumen_gpu_device_name",
        eval: |a| {
            gpu_ints(a, "gpu.device_name", &[0])?;
            Ok(Value::text(String::new()))
        },
    },
    ModuleFn {
        module: "gpu",
        name: "init",
        arity: 1,
        symbol: "lumen_gpu_init",
        eval: |a| {
            gpu_ints(a, "gpu.init", &[0])?;
            Ok(Value::Bool(false))
        },
    },
    ModuleFn {
        module: "gpu",
        name: "alloc",
        arity: 1,
        symbol: "lumen_gpu_alloc",
        eval: |a| {
            gpu_ints(a, "gpu.alloc", &[0])?;
            Ok(Value::Int(0))
        },
    },
    ModuleFn {
        module: "gpu",
        name: "free",
        arity: 1,
        symbol: "lumen_gpu_free",
        eval: |a| {
            gpu_ints(a, "gpu.free", &[0])?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "gpu",
        name: "copy_h2d",
        arity: 3,
        symbol: "lumen_gpu_copy_h2d",
        eval: |a| {
            gpu_ints(a, "gpu.copy_h2d", &[0, 1, 2])?;
            Ok(Value::Bool(false))
        },
    },
    ModuleFn {
        module: "gpu",
        name: "copy_d2h",
        arity: 3,
        symbol: "lumen_gpu_copy_d2h",
        eval: |a| {
            gpu_ints(a, "gpu.copy_d2h", &[0, 1, 2])?;
            Ok(Value::Bool(false))
        },
    },
    ModuleFn {
        module: "gpu",
        name: "memset",
        arity: 3,
        symbol: "lumen_gpu_memset",
        eval: |a| {
            gpu_ints(a, "gpu.memset", &[0, 1, 2])?;
            Ok(Value::Bool(false))
        },
    },
    ModuleFn {
        module: "gpu",
        name: "arg_clear",
        arity: 0,
        symbol: "lumen_gpu_arg_clear",
        eval: |_| Ok(Value::Nil),
    },
    ModuleFn {
        module: "gpu",
        name: "arg_buf",
        arity: 1,
        symbol: "lumen_gpu_arg_buf",
        eval: |a| {
            gpu_ints(a, "gpu.arg_buf", &[0])?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "gpu",
        name: "arg_i32",
        arity: 1,
        symbol: "lumen_gpu_arg_i32",
        eval: |a| {
            gpu_ints(a, "gpu.arg_i32", &[0])?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "gpu",
        name: "arg_i64",
        arity: 1,
        symbol: "lumen_gpu_arg_i64",
        eval: |a| {
            gpu_ints(a, "gpu.arg_i64", &[0])?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "gpu",
        name: "arg_f32",
        arity: 1,
        symbol: "lumen_gpu_arg_f32",
        eval: |a| {
            math_arg(a, 0, "gpu.arg_f32")?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "gpu",
        name: "arg_f64",
        arity: 1,
        symbol: "lumen_gpu_arg_f64",
        eval: |a| {
            math_arg(a, 0, "gpu.arg_f64")?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "gpu",
        name: "launch",
        arity: 7,
        symbol: "lumen_gpu_launch",
        eval: |_| Ok(Value::Bool(false)),
    },
    ModuleFn {
        module: "gpu",
        name: "sync",
        arity: 0,
        symbol: "lumen_gpu_sync",
        eval: |_| Ok(Value::Bool(false)),
    },
    ModuleFn {
        module: "gpu",
        name: "stream_create",
        arity: 0,
        symbol: "lumen_gpu_stream_create",
        eval: |_| Ok(Value::Int(0)),
    },
    ModuleFn {
        module: "gpu",
        name: "stream_destroy",
        arity: 1,
        symbol: "lumen_gpu_stream_destroy",
        eval: |a| {
            gpu_ints(a, "gpu.stream_destroy", &[0])?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "gpu",
        name: "stream_sync",
        arity: 1,
        symbol: "lumen_gpu_stream_sync",
        eval: |a| {
            gpu_ints(a, "gpu.stream_sync", &[0])?;
            Ok(Value::Bool(false))
        },
    },
    ModuleFn {
        module: "gpu",
        name: "set_stream",
        arity: 1,
        symbol: "lumen_gpu_set_stream",
        eval: |a| {
            gpu_ints(a, "gpu.set_stream", &[0])?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "gpu",
        name: "set_shared_mem",
        arity: 1,
        symbol: "lumen_gpu_set_shared_mem",
        eval: |a| {
            gpu_ints(a, "gpu.set_shared_mem", &[0])?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "gpu",
        name: "load_ptx",
        arity: 1,
        symbol: "lumen_gpu_load_ptx",
        eval: |_| Ok(Value::Int(0)),
    },
    ModuleFn {
        module: "gpu",
        name: "unload_module",
        arity: 1,
        symbol: "lumen_gpu_unload_module",
        eval: |a| {
            gpu_ints(a, "gpu.unload_module", &[0])?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "gpu",
        name: "set_module",
        arity: 1,
        symbol: "lumen_gpu_set_module",
        eval: |a| {
            gpu_ints(a, "gpu.set_module", &[0])?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "gpu",
        name: "alloc_pinned",
        arity: 1,
        symbol: "lumen_gpu_alloc_pinned",
        eval: |a| {
            gpu_ints(a, "gpu.alloc_pinned", &[0])?;
            Ok(Value::Int(0))
        },
    },
    ModuleFn {
        module: "gpu",
        name: "free_pinned",
        arity: 1,
        symbol: "lumen_gpu_free_pinned",
        eval: |a| {
            gpu_ints(a, "gpu.free_pinned", &[0])?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "gpu",
        name: "copy_h2d_async",
        arity: 3,
        symbol: "lumen_gpu_copy_h2d_async",
        eval: |_| Ok(Value::Bool(false)),
    },
    ModuleFn {
        module: "gpu",
        name: "copy_d2h_async",
        arity: 3,
        symbol: "lumen_gpu_copy_d2h_async",
        eval: |_| Ok(Value::Bool(false)),
    },
    ModuleFn {
        module: "gpu",
        name: "set_device",
        arity: 1,
        symbol: "lumen_gpu_set_device",
        eval: |a| {
            gpu_ints(a, "gpu.set_device", &[0])?;
            Ok(Value::Bool(false))
        },
    },
    ModuleFn {
        module: "gpu",
        name: "alloc_managed",
        arity: 1,
        symbol: "lumen_gpu_alloc_managed",
        eval: |a| {
            gpu_ints(a, "gpu.alloc_managed", &[0])?;
            Ok(Value::Int(0))
        },
    },
    ModuleFn {
        module: "gpu",
        name: "buf_ptr",
        arity: 1,
        symbol: "lumen_gpu_buf_ptr",
        eval: |a| {
            gpu_ints(a, "gpu.buf_ptr", &[0])?;
            Ok(Value::Int(0))
        },
    },
    ModuleFn {
        module: "gpu",
        name: "copy_d2d_async",
        arity: 3,
        symbol: "lumen_gpu_copy_d2d_async",
        eval: |_| Ok(Value::Bool(false)),
    },
    ModuleFn {
        module: "gpu",
        name: "event_create",
        arity: 0,
        symbol: "lumen_gpu_event_create",
        eval: |_| Ok(Value::Int(0)),
    },
    ModuleFn {
        module: "gpu",
        name: "event_record",
        arity: 1,
        symbol: "lumen_gpu_event_record",
        eval: |a| {
            gpu_ints(a, "gpu.event_record", &[0])?;
            Ok(Value::Bool(false))
        },
    },
    ModuleFn {
        module: "gpu",
        name: "event_sync",
        arity: 1,
        symbol: "lumen_gpu_event_sync",
        eval: |a| {
            gpu_ints(a, "gpu.event_sync", &[0])?;
            Ok(Value::Bool(false))
        },
    },
    ModuleFn {
        module: "gpu",
        name: "event_elapsed_ms",
        arity: 2,
        symbol: "lumen_gpu_event_elapsed_ms",
        eval: |a| {
            gpu_ints(a, "gpu.event_elapsed_ms", &[0, 1])?;
            Ok(Value::Float(0.0))
        },
    },
    ModuleFn {
        module: "gpu",
        name: "event_destroy",
        arity: 1,
        symbol: "lumen_gpu_event_destroy",
        eval: |a| {
            gpu_ints(a, "gpu.event_destroy", &[0])?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "gpu",
        name: "graph_begin",
        arity: 0,
        symbol: "lumen_gpu_graph_begin",
        eval: |_| Ok(Value::Bool(false)),
    },
    ModuleFn {
        module: "gpu",
        name: "graph_end",
        arity: 0,
        symbol: "lumen_gpu_graph_end",
        eval: |_| Ok(Value::Int(0)),
    },
    ModuleFn {
        module: "gpu",
        name: "graph_launch",
        arity: 1,
        symbol: "lumen_gpu_graph_launch",
        eval: |a| {
            gpu_ints(a, "gpu.graph_launch", &[0])?;
            Ok(Value::Bool(false))
        },
    },
    ModuleFn {
        module: "gpu",
        name: "graph_destroy",
        arity: 1,
        symbol: "lumen_gpu_graph_destroy",
        eval: |a| {
            gpu_ints(a, "gpu.graph_destroy", &[0])?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "gpu",
        name: "last_error",
        arity: 0,
        symbol: "lumen_gpu_last_error",
        eval: |_| Ok(Value::text(String::new())),
    },
    // ---- tensor.* -----------------------------------------------------------
    ModuleFn {
        module: "tensor",
        name: "zeros",
        arity: 2,
        symbol: "lumen_tensor_zeros",
        eval: |a| {
            let r = int_of(arg(a, 0)?).max(0) as usize;
            let c = int_of(arg(a, 1)?).max(0) as usize;
            let n = tensor_len(r, c, "tensor.zeros")?;
            alloc_tensor(r, c, zeros(n, "tensor.zeros")?)
        },
    },
    ModuleFn {
        module: "tensor",
        name: "ones",
        arity: 2,
        symbol: "lumen_tensor_ones",
        eval: |a| {
            let r = int_of(arg(a, 0)?).max(0) as usize;
            let c = int_of(arg(a, 1)?).max(0) as usize;
            let n = tensor_len(r, c, "tensor.ones")?;
            alloc_tensor(r, c, collect(n, std::iter::repeat(1.0), "tensor.ones")?)
        },
    },
    ModuleFn {
        module: "tensor",
        name: "full",
        arity: 3,
        symbol: "lumen_tensor_full",
        eval: |a| {
            let r = int_of(arg(a, 0)?).max(0) as usize;
            let c = int_of(arg(a, 1)?).max(0) as usize;
            let v = tensor_number(arg(a, 2)?, "tensor.full")?;
            let n = tensor_len(r, c, "tensor.full")?;
            alloc_tensor(r, c, collect(n, std::iter::repeat(v), "tensor.full")?)
        },
    },
    ModuleFn {
        module: "tensor",
        name: "from_list",
        arity: 3,
        symbol: "lumen_tensor_from_list",
        eval: |a| {
            let r = int_of(arg(a, 0)?).max(0) as usize;
            let c = int_of(arg(a, 1)?).max(0) as usize;
            let Value::List(xs) = arg(a, 2)? else {
                return Err("tensor.from_list: expected list".into());
            };
            let b = xs.borrow();
            let n = tensor_len(r, c, "tensor.from_list")?;
            if b.len() != n {
                return Err(format!(
                    "tensor.from_list: expected {} elements, got {}",
                    n,
                    b.len()
                ));
            }
            let mut data = crate::tensor_memory::buffer(n, "tensor.from_list")?;
            for v in b.iter() {
                data.push(tensor_number(v, "tensor.from_list")?);
            }
            alloc_tensor(r, c, data)
        },
    },
    ModuleFn {
        module: "tensor",
        name: "to_list",
        arity: 1,
        symbol: "lumen_tensor_to_list",
        eval: |a| {
            with_tensor(arg(a, 0)?, "tensor.to_list", |t| {
                Ok(list_val(
                    t.data.iter().map(|&v| Value::Float(v as f64)).collect(),
                ))
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "free",
        arity: 1,
        symbol: "lumen_tensor_free",
        eval: |a| {
            let addr = tensor_addr(arg(a, 0)?, "tensor.free")?;
            if addr != 0 && live_tensors().lock().unwrap().remove(&addr) {
                unsafe { drop(Box::from_raw(addr as *mut LumenTensor)) };
            }
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "tensor",
        name: "rows",
        arity: 1,
        symbol: "lumen_tensor_rows",
        eval: |a| with_tensor(arg(a, 0)?, "tensor.rows", |t| Ok(Value::Int(t.rows as i64))),
    },
    ModuleFn {
        module: "tensor",
        name: "cols",
        arity: 1,
        symbol: "lumen_tensor_cols",
        eval: |a| with_tensor(arg(a, 0)?, "tensor.cols", |t| Ok(Value::Int(t.cols as i64))),
    },
    ModuleFn {
        module: "tensor",
        name: "numel",
        arity: 1,
        symbol: "lumen_tensor_numel",
        eval: |a| {
            with_tensor(arg(a, 0)?, "tensor.numel", |t| {
                Ok(Value::Int(t.data.len() as i64))
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "data_ptr",
        arity: 1,
        symbol: "lumen_tensor_data_ptr",
        eval: |a| {
            with_tensor(arg(a, 0)?, "tensor.data_ptr", |t| {
                Ok(Value::Int(t.data.as_ptr() as usize as i64))
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "get",
        arity: 3,
        symbol: "lumen_tensor_get",
        eval: |a| {
            let r = int_of(arg(a, 1)?);
            let c = int_of(arg(a, 2)?);
            with_tensor(arg(a, 0)?, "tensor.get", |t| {
                if r < 0 || c < 0 || (r as usize) >= t.rows || (c as usize) >= t.cols {
                    return Err("tensor.get: index out of bounds".into());
                }
                Ok(Value::Float(
                    t.data[(r as usize) * t.cols + (c as usize)] as f64,
                ))
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "set",
        arity: 4,
        symbol: "lumen_tensor_set",
        eval: |a| {
            let r = int_of(arg(a, 1)?);
            let c = int_of(arg(a, 2)?);
            let v = tensor_number(arg(a, 3)?, "tensor.set")?;
            with_tensor(arg(a, 0)?, "tensor.set", |t| {
                if r < 0 || c < 0 || (r as usize) >= t.rows || (c as usize) >= t.cols {
                    return Err("tensor.set: index out of bounds".into());
                }
                t.data[(r as usize) * t.cols + (c as usize)] = v;
                Ok(Value::Nil)
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "add",
        arity: 2,
        symbol: "lumen_tensor_add",
        eval: |a| {
            with_tensor_pair(arg(a, 0)?, arg(a, 1)?, "tensor.add", |x, y| {
                if x.rows != y.rows || x.cols != y.cols {
                    return Err("tensor.add: shape mismatch".into());
                }
                let sums = x.data.iter().zip(&y.data).map(|(&u, &v)| u + v);
                let data = collect(x.data.len(), sums, "tensor.add")?;
                alloc_tensor(x.rows, x.cols, data)
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "sub",
        arity: 2,
        symbol: "lumen_tensor_sub",
        eval: |a| {
            with_tensor_pair(arg(a, 0)?, arg(a, 1)?, "tensor.sub", |x, y| {
                if x.rows != y.rows || x.cols != y.cols {
                    return Err("tensor.sub: shape mismatch".into());
                }
                let differences = x.data.iter().zip(&y.data).map(|(&u, &v)| u - v);
                let data = collect(x.data.len(), differences, "tensor.sub")?;
                alloc_tensor(x.rows, x.cols, data)
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "mul",
        arity: 2,
        symbol: "lumen_tensor_mul",
        eval: |a| {
            with_tensor_pair(arg(a, 0)?, arg(a, 1)?, "tensor.mul", |x, y| {
                if x.rows != y.rows || x.cols != y.cols {
                    return Err("tensor.mul: shape mismatch".into());
                }
                let products = x.data.iter().zip(&y.data).map(|(&u, &v)| u * v);
                let data = collect(x.data.len(), products, "tensor.mul")?;
                alloc_tensor(x.rows, x.cols, data)
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "scale",
        arity: 2,
        symbol: "lumen_tensor_scale",
        eval: |a| {
            let s = tensor_number(arg(a, 1)?, "tensor.scale")?;
            with_tensor(arg(a, 0)?, "tensor.scale", |x| {
                let data = collect(x.data.len(), x.data.iter().map(|&u| u * s), "tensor.scale")?;
                alloc_tensor(x.rows, x.cols, data)
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "matmul",
        arity: 2,
        symbol: "lumen_tensor_matmul",
        eval: |a| {
            with_tensor_pair(arg(a, 0)?, arg(a, 1)?, "tensor.matmul", |x, y| {
                if x.cols != y.rows {
                    return Err(format!(
                        "tensor.matmul: shape mismatch ({}x{} @ {}x{})",
                        x.rows, x.cols, y.rows, y.cols
                    ));
                }
                let (m, k, n) = (x.rows, x.cols, y.cols);
                let mut out = zeros::<f32>(tensor_len(m, n, "tensor.matmul")?, "tensor.matmul")?;
                for i in 0..m {
                    for p in 0..k {
                        let aip = x.data[i * k + p];
                        for j in 0..n {
                            out[i * n + j] += aip * y.data[p * n + j];
                        }
                    }
                }
                alloc_tensor(m, n, out)
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "transpose",
        arity: 1,
        symbol: "lumen_tensor_transpose",
        eval: |a| {
            with_tensor(arg(a, 0)?, "tensor.transpose", |x| {
                let mut out = zeros::<f32>(x.data.len(), "tensor.transpose")?;
                for i in 0..x.rows {
                    for j in 0..x.cols {
                        out[j * x.rows + i] = x.data[i * x.cols + j];
                    }
                }
                alloc_tensor(x.cols, x.rows, out)
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "relu",
        arity: 1,
        symbol: "lumen_tensor_relu",
        eval: |a| {
            with_tensor(arg(a, 0)?, "tensor.relu", |x| {
                let positive = x.data.iter().map(|&u| if u > 0.0 { u } else { 0.0 });
                let data = collect(x.data.len(), positive, "tensor.relu")?;
                alloc_tensor(x.rows, x.cols, data)
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "sigmoid",
        arity: 1,
        symbol: "lumen_tensor_sigmoid",
        eval: |a| {
            with_tensor(arg(a, 0)?, "tensor.sigmoid", |x| {
                let values = x.data.iter().map(|&u| 1.0f32 / (1.0f32 + (-u).exp()));
                let data = collect(x.data.len(), values, "tensor.sigmoid")?;
                alloc_tensor(x.rows, x.cols, data)
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "softmax",
        arity: 1,
        symbol: "lumen_tensor_softmax",
        eval: |a| {
            with_tensor(arg(a, 0)?, "tensor.softmax", |x| {
                let mut out = zeros::<f32>(x.data.len(), "tensor.softmax")?;
                for r in 0..x.rows {
                    let row = &x.data[r * x.cols..(r + 1) * x.cols];
                    let mx = row.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                    let mut sum = 0.0f32;
                    for (j, &v) in row.iter().enumerate() {
                        let e = (v - mx).exp();
                        out[r * x.cols + j] = e;
                        sum += e;
                    }
                    if sum != 0.0 {
                        for j in 0..x.cols {
                            out[r * x.cols + j] /= sum;
                        }
                    }
                }
                alloc_tensor(x.rows, x.cols, out)
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "sum",
        arity: 1,
        symbol: "lumen_tensor_sum",
        eval: |a| {
            with_tensor(arg(a, 0)?, "tensor.sum", |x| {
                let mut s = 0.0f64;
                for &v in &x.data {
                    s += v as f64;
                }
                Ok(Value::Float(s))
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "mean",
        arity: 1,
        symbol: "lumen_tensor_mean",
        eval: |a| {
            with_tensor(arg(a, 0)?, "tensor.mean", |x| {
                if x.data.is_empty() {
                    return Ok(Value::Float(0.0));
                }
                let mut s = 0.0f64;
                for &v in &x.data {
                    s += v as f64;
                }
                Ok(Value::Float(s / (x.data.len() as f64)))
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "dot",
        arity: 2,
        symbol: "lumen_tensor_dot",
        eval: |a| {
            with_tensor_pair(arg(a, 0)?, arg(a, 1)?, "tensor.dot", |x, y| {
                if x.data.len() != y.data.len() {
                    return Err("tensor.dot: length mismatch".into());
                }
                let mut s = 0.0f64;
                for (&u, &v) in x.data.iter().zip(&y.data) {
                    s += (u as f64) * (v as f64);
                }
                Ok(Value::Float(s))
            })
        },
    },
    ModuleFn {
        module: "tensor",
        name: "argmax",
        arity: 1,
        symbol: "lumen_tensor_argmax",
        eval: |a| {
            with_tensor(arg(a, 0)?, "tensor.argmax", |x| {
                if x.data.is_empty() {
                    return Ok(Value::Int(0));
                }
                let mut best_i = 0usize;
                let mut best_v = x.data[0];
                for (i, &v) in x.data.iter().enumerate().skip(1) {
                    if v > best_v {
                        best_v = v;
                        best_i = i;
                    }
                }
                Ok(Value::Int(best_i as i64))
            })
        },
    },
];
