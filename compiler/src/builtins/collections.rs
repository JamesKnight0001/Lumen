//! Builtin table: set, deque, heap, byte buffers, bigint and decimal.
use super::*;

pub(super) const TABLE: &[ModuleFn] = &[
    // ---- set.* --------------------------------------------------------------
    ModuleFn {
        module: "set",
        name: "new",
        arity: 0,
        symbol: "lumen_set_new",
        eval: |_| Ok(Value::Map(crate::interp::lumen_map(Vec::new()))),
    },
    ModuleFn {
        module: "set",
        name: "from_list",
        arity: 1,
        symbol: "lumen_set_from_list",
        eval: |a| {
            let Value::List(l) = arg(a, 0)? else {
                return Err("set.from_list: expected list".into());
            };
            let pairs = l
                .borrow()
                .iter()
                .cloned()
                .map(|k| (k, Value::Bool(true)))
                .collect();
            Ok(Value::Map(crate::interp::lumen_map(pairs)))
        },
    },
    ModuleFn {
        module: "set",
        name: "add",
        arity: 2,
        symbol: "lumen_set_add",
        eval: |a| {
            let Value::Map(m) = arg(a, 0)? else {
                return Err("set.add: expected set".into());
            };
            m.borrow_mut().set(arg(a, 1)?.clone(), Value::Bool(true));
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "set",
        name: "has",
        arity: 2,
        symbol: "lumen_set_has",
        eval: |a| {
            let Value::Map(m) = arg(a, 0)? else {
                return Err("set.has: expected set".into());
            };
            Ok(Value::Bool(m.borrow().get(arg(a, 1)?).is_some()))
        },
    },
    ModuleFn {
        module: "set",
        name: "remove",
        arity: 2,
        symbol: "lumen_set_remove",
        eval: |a| {
            let Value::Map(m) = arg(a, 0)? else {
                return Err("set.remove: expected set".into());
            };
            Ok(Value::Bool(m.borrow_mut().remove(arg(a, 1)?).is_some()))
        },
    },
    ModuleFn {
        module: "set",
        name: "len",
        arity: 1,
        symbol: "lumen_set_len",
        eval: |a| {
            let Value::Map(m) = arg(a, 0)? else {
                return Err("set.len: expected set".into());
            };
            Ok(Value::Int(m.borrow().len() as i64))
        },
    },
    ModuleFn {
        module: "set",
        name: "to_list",
        arity: 1,
        symbol: "lumen_set_to_list",
        eval: |a| {
            let Value::Map(m) = arg(a, 0)? else {
                return Err("set.to_list: expected set".into());
            };
            Ok(list_val(
                m.borrow().iter().map(|(k, _)| k.clone()).collect(),
            ))
        },
    },
    ModuleFn {
        module: "set",
        name: "union",
        arity: 2,
        symbol: "lumen_set_union",
        eval: |a| {
            let (Value::Map(ma), Value::Map(mb)) = (arg(a, 0)?, arg(a, 1)?) else {
                return Err("set.union: expected two sets".into());
            };
            let out = crate::interp::lumen_map(Vec::new());
            {
                let mut om = out.borrow_mut();
                for (k, _) in ma.borrow().iter() {
                    om.set(k.clone(), Value::Bool(true));
                }
                for (k, _) in mb.borrow().iter() {
                    om.set(k.clone(), Value::Bool(true));
                }
            }
            Ok(Value::Map(out))
        },
    },
    ModuleFn {
        module: "set",
        name: "intersect",
        arity: 2,
        symbol: "lumen_set_intersect",
        eval: |a| {
            let (Value::Map(ma), Value::Map(mb)) = (arg(a, 0)?, arg(a, 1)?) else {
                return Err("set.intersect: expected two sets".into());
            };
            let out = crate::interp::lumen_map(Vec::new());
            let b = mb.borrow();
            {
                let mut om = out.borrow_mut();
                for (k, _) in ma.borrow().iter() {
                    if b.get(k).is_some() {
                        om.set(k.clone(), Value::Bool(true));
                    }
                }
            }
            Ok(Value::Map(out))
        },
    },
    ModuleFn {
        module: "set",
        name: "diff",
        arity: 2,
        symbol: "lumen_set_diff",
        eval: |a| {
            let (Value::Map(ma), Value::Map(mb)) = (arg(a, 0)?, arg(a, 1)?) else {
                return Err("set.diff: expected two sets".into());
            };
            let out = crate::interp::lumen_map(Vec::new());
            let b = mb.borrow();
            {
                let mut om = out.borrow_mut();
                for (k, _) in ma.borrow().iter() {
                    if b.get(k).is_none() {
                        om.set(k.clone(), Value::Bool(true));
                    }
                }
            }
            Ok(Value::Map(out))
        },
    },
    ModuleFn {
        module: "set",
        name: "clear",
        arity: 1,
        symbol: "lumen_set_clear",
        eval: |a| {
            let Value::Map(m) = arg(a, 0)? else {
                return Err("set.clear: expected set".into());
            };
            let keys: Vec<Value> = m.borrow().iter().map(|(k, _)| k.clone()).collect();
            let mut bm = m.borrow_mut();
            for k in keys {
                bm.remove(&k);
            }
            Ok(Value::Nil)
        },
    },
    // ---- deque.* ------------------------------------------------------------
    ModuleFn {
        module: "deque",
        name: "new",
        arity: 0,
        symbol: "lumen_deque_new",
        eval: |_| Ok(Value::Int(l1_deque_new())),
    },
    ModuleFn {
        module: "deque",
        name: "push_front",
        arity: 2,
        symbol: "lumen_deque_push_front",
        eval: |a| {
            let id = int_of(arg(a, 0)?);
            let v = arg(a, 1)?.clone();
            l1_deque_op(id, |dq| dq.push_front(v))?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "deque",
        name: "push_back",
        arity: 2,
        symbol: "lumen_deque_push_back",
        eval: |a| {
            let id = int_of(arg(a, 0)?);
            let v = arg(a, 1)?.clone();
            l1_deque_op(id, |dq| dq.push_back(v))?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "deque",
        name: "pop_front",
        arity: 1,
        symbol: "lumen_deque_pop_front",
        eval: |a| {
            l1_deque_op(int_of(arg(a, 0)?), |dq| {
                dq.pop_front().unwrap_or(Value::Nil)
            })
        },
    },
    ModuleFn {
        module: "deque",
        name: "pop_back",
        arity: 1,
        symbol: "lumen_deque_pop_back",
        eval: |a| l1_deque_op(int_of(arg(a, 0)?), |dq| dq.pop_back().unwrap_or(Value::Nil)),
    },
    ModuleFn {
        module: "deque",
        name: "peek_front",
        arity: 1,
        symbol: "lumen_deque_peek_front",
        eval: |a| {
            l1_deque_op(int_of(arg(a, 0)?), |dq| {
                dq.front().cloned().unwrap_or(Value::Nil)
            })
        },
    },
    ModuleFn {
        module: "deque",
        name: "peek_back",
        arity: 1,
        symbol: "lumen_deque_peek_back",
        eval: |a| {
            l1_deque_op(int_of(arg(a, 0)?), |dq| {
                dq.back().cloned().unwrap_or(Value::Nil)
            })
        },
    },
    ModuleFn {
        module: "deque",
        name: "len",
        arity: 1,
        symbol: "lumen_deque_len",
        eval: |a| l1_deque_op(int_of(arg(a, 0)?), |dq| Value::Int(dq.len() as i64)),
    },
    ModuleFn {
        module: "deque",
        name: "to_list",
        arity: 1,
        symbol: "lumen_deque_to_list",
        eval: |a| {
            l1_deque_op(int_of(arg(a, 0)?), |dq| {
                list_val(dq.iter().cloned().collect())
            })
        },
    },
    ModuleFn {
        module: "deque",
        name: "clear",
        arity: 1,
        symbol: "lumen_deque_clear",
        eval: |a| {
            l1_deque_op(int_of(arg(a, 0)?), |dq| dq.clear())?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "deque",
        name: "free",
        arity: 1,
        symbol: "lumen_deque_free",
        eval: |a| {
            l1_deque_free(int_of(arg(a, 0)?));
            Ok(Value::Nil)
        },
    },
    // ---- heap.* -------------------------------------------------------------
    ModuleFn {
        module: "heap",
        name: "new",
        arity: 0,
        symbol: "lumen_heap_new",
        eval: |_| Ok(Value::Int(l1_heap_new())),
    },
    ModuleFn {
        module: "heap",
        name: "push",
        arity: 2,
        symbol: "lumen_heap_push",
        eval: |a| l1_heap_push(int_of(arg(a, 0)?), arg(a, 1)?.clone()),
    },
    ModuleFn {
        module: "heap",
        name: "pop",
        arity: 1,
        symbol: "lumen_heap_pop",
        eval: |a| l1_heap_pop(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "heap",
        name: "peek",
        arity: 1,
        symbol: "lumen_heap_peek",
        eval: |a| {
            l1_heap_op(int_of(arg(a, 0)?), |h| {
                h.first().cloned().unwrap_or(Value::Nil)
            })
        },
    },
    ModuleFn {
        module: "heap",
        name: "len",
        arity: 1,
        symbol: "lumen_heap_len",
        eval: |a| l1_heap_op(int_of(arg(a, 0)?), |h| Value::Int(h.len() as i64)),
    },
    ModuleFn {
        module: "heap",
        name: "to_list",
        arity: 1,
        symbol: "lumen_heap_to_list",
        eval: |a| l1_heap_to_list(int_of(arg(a, 0)?)),
    },
    ModuleFn {
        module: "heap",
        name: "free",
        arity: 1,
        symbol: "lumen_heap_free",
        eval: |a| {
            l1_heap_free(int_of(arg(a, 0)?));
            Ok(Value::Nil)
        },
    },
    // ---- bytes.buf_* --------------------------------------------------------
    ModuleFn {
        module: "bytes",
        name: "buf_new",
        arity: 0,
        symbol: "lumen_bytes_buf_new",
        eval: |_| Ok(Value::Int(l1_bb_new(Vec::new()))),
    },
    ModuleFn {
        module: "bytes",
        name: "buf_from",
        arity: 1,
        symbol: "lumen_bytes_buf_from",
        eval: |a| {
            Ok(Value::Int(l1_bb_new(val_bytes(
                arg(a, 0)?,
                "bytes.buf_from",
            )?)))
        },
    },
    ModuleFn {
        module: "bytes",
        name: "buf_push",
        arity: 2,
        symbol: "lumen_bytes_buf_push",
        eval: |a| {
            let b = (int_of(arg(a, 1)?) & 0xFF) as u8;
            l1_bb_op(int_of(arg(a, 0)?), |v| v.push(b))?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "bytes",
        name: "buf_push_bytes",
        arity: 2,
        symbol: "lumen_bytes_buf_push_bytes",
        eval: |a| {
            let bs = val_bytes(arg(a, 1)?, "bytes.buf_push_bytes")?;
            l1_bb_op(int_of(arg(a, 0)?), |v| v.extend_from_slice(&bs))?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "bytes",
        name: "buf_get",
        arity: 2,
        symbol: "lumen_bytes_buf_get",
        eval: |a| {
            let idx = int_of(arg(a, 1)?);
            l1_bb_op(int_of(arg(a, 0)?), |v| {
                if idx < 0 || (idx as usize) >= v.len() {
                    Err("bytes.buf_get: index out of range".to_string())
                } else {
                    Ok(Value::Int(v[idx as usize] as i64))
                }
            })?
        },
    },
    ModuleFn {
        module: "bytes",
        name: "buf_set",
        arity: 3,
        symbol: "lumen_bytes_buf_set",
        eval: |a| {
            let idx = int_of(arg(a, 1)?);
            let b = (int_of(arg(a, 2)?) & 0xFF) as u8;
            l1_bb_op(int_of(arg(a, 0)?), |v| {
                if idx < 0 || (idx as usize) >= v.len() {
                    Err("bytes.buf_set: index out of range".to_string())
                } else {
                    v[idx as usize] = b;
                    Ok(())
                }
            })??;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "bytes",
        name: "buf_len",
        arity: 1,
        symbol: "lumen_bytes_buf_len",
        eval: |a| l1_bb_op(int_of(arg(a, 0)?), |v| Value::Int(v.len() as i64)),
    },
    ModuleFn {
        module: "bytes",
        name: "buf_to_bytes",
        arity: 1,
        symbol: "lumen_bytes_buf_to_bytes",
        eval: |a| {
            l1_bb_op(int_of(arg(a, 0)?), |v| {
                list_val(v.iter().map(|&b| Value::Int(b as i64)).collect())
            })
        },
    },
    ModuleFn {
        module: "bytes",
        name: "buf_to_str",
        arity: 1,
        symbol: "lumen_bytes_buf_to_str",
        eval: |a| {
            l1_bb_op(int_of(arg(a, 0)?), |v| {
                str_val(String::from_utf8_lossy(v).into_owned())
            })
        },
    },
    ModuleFn {
        module: "bytes",
        name: "buf_clear",
        arity: 1,
        symbol: "lumen_bytes_buf_clear",
        eval: |a| {
            l1_bb_op(int_of(arg(a, 0)?), |v| v.clear())?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "bytes",
        name: "buf_free",
        arity: 1,
        symbol: "lumen_bytes_buf_free",
        eval: |a| {
            l1_bb_free(int_of(arg(a, 0)?));
            Ok(Value::Nil)
        },
    },
    // ---- bigint.* -----------------------------------------------------------
    ModuleFn {
        module: "bigint",
        name: "from_int",
        arity: 1,
        symbol: "lumen_bigint_from_int",
        eval: |a| Ok(str_val(int_of(arg(a, 0)?).to_string())),
    },
    ModuleFn {
        module: "bigint",
        name: "to_int",
        arity: 1,
        symbol: "lumen_bigint_to_int",
        eval: |a| Ok(Value::Int(str_arg(a, 0).trim().parse::<i64>().unwrap_or(0))),
    },
    ModuleFn {
        module: "bigint",
        name: "from_hex",
        arity: 1,
        symbol: "lumen_bigint_from_hex",
        eval: |a| Ok(str_val(l1_big_from_hex(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "bigint",
        name: "to_hex",
        arity: 1,
        symbol: "lumen_bigint_to_hex",
        eval: |a| Ok(str_val(l1_big_to_hex(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "bigint",
        name: "add",
        arity: 2,
        symbol: "lumen_bigint_add",
        eval: |a| Ok(str_val(l1_big_add(&str_arg(a, 0), &str_arg(a, 1)))),
    },
    ModuleFn {
        module: "bigint",
        name: "sub",
        arity: 2,
        symbol: "lumen_bigint_sub",
        eval: |a| Ok(str_val(l1_big_sub(&str_arg(a, 0), &str_arg(a, 1)))),
    },
    ModuleFn {
        module: "bigint",
        name: "mul",
        arity: 2,
        symbol: "lumen_bigint_mul",
        eval: |a| Ok(str_val(l1_big_mul(&str_arg(a, 0), &str_arg(a, 1)))),
    },
    ModuleFn {
        module: "bigint",
        name: "div",
        arity: 2,
        symbol: "lumen_bigint_div",
        eval: |a| l1_big_div(&str_arg(a, 0), &str_arg(a, 1)).map(str_val),
    },
    ModuleFn {
        module: "bigint",
        name: "mod",
        arity: 2,
        symbol: "lumen_bigint_mod",
        eval: |a| l1_big_mod(&str_arg(a, 0), &str_arg(a, 1)).map(str_val),
    },
    ModuleFn {
        module: "bigint",
        name: "pow",
        arity: 2,
        symbol: "lumen_bigint_pow",
        eval: |a| Ok(str_val(l1_big_pow(&str_arg(a, 0), int_of(arg(a, 1)?)))),
    },
    ModuleFn {
        module: "bigint",
        name: "cmp",
        arity: 2,
        symbol: "lumen_bigint_cmp",
        eval: |a| Ok(Value::Int(l1_big_cmp(&str_arg(a, 0), &str_arg(a, 1)))),
    },
    ModuleFn {
        module: "bigint",
        name: "abs",
        arity: 1,
        symbol: "lumen_bigint_abs",
        eval: |a| Ok(str_val(l1_big_abs(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "bigint",
        name: "neg",
        arity: 1,
        symbol: "lumen_bigint_neg",
        eval: |a| Ok(str_val(l1_big_neg(&str_arg(a, 0)))),
    },
    // ---- decimal.* ----------------------------------------------------------
    ModuleFn {
        module: "decimal",
        name: "add",
        arity: 2,
        symbol: "lumen_decimal_add",
        eval: |a| Ok(str_val(l1_dec_add(&str_arg(a, 0), &str_arg(a, 1)))),
    },
    ModuleFn {
        module: "decimal",
        name: "sub",
        arity: 2,
        symbol: "lumen_decimal_sub",
        eval: |a| Ok(str_val(l1_dec_sub(&str_arg(a, 0), &str_arg(a, 1)))),
    },
    ModuleFn {
        module: "decimal",
        name: "mul",
        arity: 2,
        symbol: "lumen_decimal_mul",
        eval: |a| Ok(str_val(l1_dec_mul(&str_arg(a, 0), &str_arg(a, 1)))),
    },
    ModuleFn {
        module: "decimal",
        name: "div",
        arity: 2,
        symbol: "lumen_decimal_div",
        eval: |a| l1_dec_div(&str_arg(a, 0), &str_arg(a, 1), 28).map(str_val),
    },
    ModuleFn {
        module: "decimal",
        name: "div_scale",
        arity: 3,
        symbol: "lumen_decimal_div_scale",
        eval: |a| {
            l1_dec_div(
                &str_arg(a, 0),
                &str_arg(a, 1),
                int_of(arg(a, 2)?).max(0) as usize,
            )
            .map(str_val)
        },
    },
    ModuleFn {
        module: "decimal",
        name: "round",
        arity: 2,
        symbol: "lumen_decimal_round",
        eval: |a| {
            Ok(str_val(l1_dec_round(
                &str_arg(a, 0),
                int_of(arg(a, 1)?).max(0) as usize,
            )))
        },
    },
    ModuleFn {
        module: "decimal",
        name: "cmp",
        arity: 2,
        symbol: "lumen_decimal_cmp",
        eval: |a| Ok(Value::Int(l1_dec_cmp(&str_arg(a, 0), &str_arg(a, 1)))),
    },
    ModuleFn {
        module: "decimal",
        name: "abs",
        arity: 1,
        symbol: "lumen_decimal_abs",
        eval: |a| Ok(str_val(l1_dec_abs(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "decimal",
        name: "neg",
        arity: 1,
        symbol: "lumen_decimal_neg",
        eval: |a| Ok(str_val(l1_dec_neg(&str_arg(a, 0)))),
    },
    ModuleFn {
        module: "decimal",
        name: "to_float",
        arity: 1,
        symbol: "lumen_decimal_to_float",
        eval: |a| {
            Ok(Value::Float(
                str_arg(a, 0).trim().parse::<f64>().unwrap_or(0.0),
            ))
        },
    },
];
