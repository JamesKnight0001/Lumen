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
            let id = handle_of(arg(a, 0)?, "deque: handle must be an int")?;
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
            let id = handle_of(arg(a, 0)?, "deque: handle must be an int")?;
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
            l1_deque_op(handle_of(arg(a, 0)?, "deque: handle must be an int")?, |dq| {
                dq.pop_front().unwrap_or(Value::Nil)
            })
        },
    },
    ModuleFn {
        module: "deque",
        name: "pop_back",
        arity: 1,
        symbol: "lumen_deque_pop_back",
        eval: |a| l1_deque_op(handle_of(arg(a, 0)?, "deque: handle must be an int")?, |dq| dq.pop_back().unwrap_or(Value::Nil)),
    },
    ModuleFn {
        module: "deque",
        name: "peek_front",
        arity: 1,
        symbol: "lumen_deque_peek_front",
        eval: |a| {
            l1_deque_op(handle_of(arg(a, 0)?, "deque: handle must be an int")?, |dq| {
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
            l1_deque_op(handle_of(arg(a, 0)?, "deque: handle must be an int")?, |dq| {
                dq.back().cloned().unwrap_or(Value::Nil)
            })
        },
    },
    ModuleFn {
        module: "deque",
        name: "len",
        arity: 1,
        symbol: "lumen_deque_len",
        eval: |a| l1_deque_op(handle_of(arg(a, 0)?, "deque: handle must be an int")?, |dq| Value::Int(dq.len() as i64)),
    },
    ModuleFn {
        module: "deque",
        name: "to_list",
        arity: 1,
        symbol: "lumen_deque_to_list",
        eval: |a| {
            l1_deque_op(handle_of(arg(a, 0)?, "deque: handle must be an int")?, |dq| {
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
            l1_deque_op(handle_of(arg(a, 0)?, "deque: handle must be an int")?, |dq| dq.clear())?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "deque",
        name: "free",
        arity: 1,
        symbol: "lumen_deque_free",
        eval: |a| {
            l1_deque_free(handle_of(arg(a, 0)?, "deque: handle must be an int")?);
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
        eval: |a| without_operators("push", a),
    },
    ModuleFn {
        module: "heap",
        name: "pop",
        arity: 1,
        symbol: "lumen_heap_pop",
        eval: |a| without_operators("pop", a),
    },
    ModuleFn {
        module: "heap",
        name: "peek",
        arity: 1,
        symbol: "lumen_heap_peek",
        eval: |a| {
            l1_heap_op(handle_of(arg(a, 0)?, "heap: handle must be an int")?, |h| {
                h.first().cloned().unwrap_or(Value::Nil)
            })
        },
    },
    ModuleFn {
        module: "heap",
        name: "len",
        arity: 1,
        symbol: "lumen_heap_len",
        eval: |a| l1_heap_op(handle_of(arg(a, 0)?, "heap: handle must be an int")?, |h| Value::Int(h.len() as i64)),
    },
    ModuleFn {
        module: "heap",
        name: "to_list",
        arity: 1,
        symbol: "lumen_heap_to_list",
        eval: |a| without_operators("to_list", a),
    },
    ModuleFn {
        module: "heap",
        name: "free",
        arity: 1,
        symbol: "lumen_heap_free",
        eval: |a| {
            l1_heap_free(handle_of(arg(a, 0)?, "heap: handle must be an int")?);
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
            let id = bb_handle(arg(a, 0)?)?;
            l1_bb_op(id, |_| ())?;
            let b = want_int(arg(a, 1)?, "bytes.buf_push: byte")?;
            l1_bb_op(id, |v| v.push(b as u8))?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "bytes",
        name: "buf_push_bytes",
        arity: 2,
        symbol: "lumen_bytes_buf_push_bytes",
        eval: |a| {
            let id = bb_handle(arg(a, 0)?)?;
            l1_bb_op(id, |_| ())?;
            let bs = val_bytes(arg(a, 1)?, "bytes.buf_push_bytes")?;
            l1_bb_op(id, |v| v.extend_from_slice(&bs))?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "bytes",
        name: "buf_get",
        arity: 2,
        symbol: "lumen_bytes_buf_get",
        eval: |a| {
            let id = bb_handle(arg(a, 0)?)?;
            l1_bb_op(id, |_| ())?;
            let idx = want_int(arg(a, 1)?, "bytes.buf_get: index")?;
            l1_bb_op(id, |v| {
                usize::try_from(idx)
                    .ok()
                    .and_then(|i| v.get(i))
                    .map(|&b| Value::Int(b as i64))
                    .ok_or_else(|| "bytes.buf_get: index out of range".to_string())
            })?
        },
    },
    ModuleFn {
        module: "bytes",
        name: "buf_set",
        arity: 3,
        symbol: "lumen_bytes_buf_set",
        eval: |a| {
            let id = bb_handle(arg(a, 0)?)?;
            let len = l1_bb_op(id, |v| v.len())?;
            let idx = want_int(arg(a, 1)?, "bytes.buf_set: index")?;
            let i = usize::try_from(idx)
                .ok()
                .filter(|&i| i < len)
                .ok_or("bytes.buf_set: index out of range")?;
            let b = want_int(arg(a, 2)?, "bytes.buf_set: byte")?;
            l1_bb_op(id, |v| {
                if let Some(slot) = v.get_mut(i) {
                    *slot = b as u8;
                }
            })?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "bytes",
        name: "buf_len",
        arity: 1,
        symbol: "lumen_bytes_buf_len",
        eval: |a| l1_bb_op(bb_handle(arg(a, 0)?)?, |v| Value::Int(v.len() as i64)),
    },
    ModuleFn {
        module: "bytes",
        name: "buf_to_bytes",
        arity: 1,
        symbol: "lumen_bytes_buf_to_bytes",
        eval: |a| {
            l1_bb_op(bb_handle(arg(a, 0)?)?, |v| {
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
            l1_bb_op(bb_handle(arg(a, 0)?)?, |v| {
                str_val(v.as_slice())
            })
        },
    },
    ModuleFn {
        module: "bytes",
        name: "buf_clear",
        arity: 1,
        symbol: "lumen_bytes_buf_clear",
        eval: |a| {
            l1_bb_op(bb_handle(arg(a, 0)?)?, |v| v.clear())?;
            Ok(Value::Nil)
        },
    },
    ModuleFn {
        module: "bytes",
        name: "buf_free",
        arity: 1,
        symbol: "lumen_bytes_buf_free",
        eval: |a| {
            l1_bb_free(bb_handle(arg(a, 0)?)?);
            Ok(Value::Nil)
        },
    },
    // ---- bigint.* -----------------------------------------------------------
    ModuleFn {
        module: "bigint",
        name: "from_int",
        arity: 1,
        symbol: "lumen_bigint_from_int",
        eval: |a| Ok(str_val(want_int(arg(a, 0)?, "bigint.from_int: the value")?.to_string())),
    },
    ModuleFn {
        module: "bigint",
        name: "to_int",
        arity: 1,
        symbol: "lumen_bigint_to_int",
        eval: |a| {
            big_arg(a, 0, "bigint.to_int")?
                .parse::<i64>()
                .map(Value::Int)
                .map_err(|_| "bigint.to_int: the number does not fit in an int".into())
        },
    },
    ModuleFn {
        module: "bigint",
        name: "from_hex",
        arity: 1,
        symbol: "lumen_bigint_from_hex",
        eval: |a| Ok(str_val(l1_big_from_hex(&hex_arg(a, 0)?))),
    },
    ModuleFn {
        module: "bigint",
        name: "to_hex",
        arity: 1,
        symbol: "lumen_bigint_to_hex",
        eval: |a| Ok(str_val(l1_big_to_hex(&big_arg(a, 0, "bigint.to_hex")?))),
    },
    ModuleFn {
        module: "bigint",
        name: "add",
        arity: 2,
        symbol: "lumen_bigint_add",
        eval: |a| Ok(str_val(l1_big_add(&big_arg(a, 0, "bigint.add")?, &big_arg(a, 1, "bigint.add")?))),
    },
    ModuleFn {
        module: "bigint",
        name: "sub",
        arity: 2,
        symbol: "lumen_bigint_sub",
        eval: |a| Ok(str_val(l1_big_sub(&big_arg(a, 0, "bigint.sub")?, &big_arg(a, 1, "bigint.sub")?))),
    },
    ModuleFn {
        module: "bigint",
        name: "mul",
        arity: 2,
        symbol: "lumen_bigint_mul",
        eval: |a| Ok(str_val(l1_big_mul(&big_arg(a, 0, "bigint.mul")?, &big_arg(a, 1, "bigint.mul")?))),
    },
    ModuleFn {
        module: "bigint",
        name: "div",
        arity: 2,
        symbol: "lumen_bigint_div",
        eval: |a| l1_big_div(&big_arg(a, 0, "bigint.div")?, &big_arg(a, 1, "bigint.div")?).map(str_val),
    },
    ModuleFn {
        module: "bigint",
        name: "mod",
        arity: 2,
        symbol: "lumen_bigint_mod",
        eval: |a| l1_big_mod(&big_arg(a, 0, "bigint.mod")?, &big_arg(a, 1, "bigint.mod")?).map(str_val),
    },
    ModuleFn {
        module: "bigint",
        name: "pow",
        arity: 2,
        symbol: "lumen_bigint_pow",
        eval: |a| {
            let base = big_arg(a, 0, "bigint.pow")?;
            let exponent = want_int(arg(a, 1)?, "bigint.pow: the exponent")?;
            // 0 and 1 stay small. `collections.c` has the same rule.
            let digits = base.trim_start_matches(['-', '+']).trim_start_matches('0');
            if digits != "1" && exponent.saturating_mul(digits.len() as i64) > 1_000_000 {
                return Err("bigint.pow: the result is too large: the digits of the base times the exponent must be at most 1000000".into());
            }
            Ok(str_val(l1_big_pow(&base, exponent)))
        },
    },
    ModuleFn {
        module: "bigint",
        name: "cmp",
        arity: 2,
        symbol: "lumen_bigint_cmp",
        eval: |a| Ok(Value::Int(l1_big_cmp(&big_arg(a, 0, "bigint.cmp")?, &big_arg(a, 1, "bigint.cmp")?))),
    },
    ModuleFn {
        module: "bigint",
        name: "abs",
        arity: 1,
        symbol: "lumen_bigint_abs",
        eval: |a| Ok(str_val(l1_big_abs(&big_arg(a, 0, "bigint.abs")?))),
    },
    ModuleFn {
        module: "bigint",
        name: "neg",
        arity: 1,
        symbol: "lumen_bigint_neg",
        eval: |a| Ok(str_val(l1_big_neg(&big_arg(a, 0, "bigint.neg")?))),
    },
    // ---- decimal.* ----------------------------------------------------------
    ModuleFn {
        module: "decimal",
        name: "add",
        arity: 2,
        symbol: "lumen_decimal_add",
        eval: |a| Ok(str_val(l1_dec_add(&dec_arg(a, 0, "decimal.add")?, &dec_arg(a, 1, "decimal.add")?))),
    },
    ModuleFn {
        module: "decimal",
        name: "sub",
        arity: 2,
        symbol: "lumen_decimal_sub",
        eval: |a| Ok(str_val(l1_dec_sub(&dec_arg(a, 0, "decimal.sub")?, &dec_arg(a, 1, "decimal.sub")?))),
    },
    ModuleFn {
        module: "decimal",
        name: "mul",
        arity: 2,
        symbol: "lumen_decimal_mul",
        eval: |a| Ok(str_val(l1_dec_mul(&dec_arg(a, 0, "decimal.mul")?, &dec_arg(a, 1, "decimal.mul")?))),
    },
    ModuleFn {
        module: "decimal",
        name: "div",
        arity: 2,
        symbol: "lumen_decimal_div",
        eval: |a| l1_dec_div(&dec_arg(a, 0, "decimal.div")?, &dec_arg(a, 1, "decimal.div")?, 28, "decimal.div").map(str_val),
    },
    ModuleFn {
        module: "decimal",
        name: "div_scale",
        arity: 3,
        symbol: "lumen_decimal_div_scale",
        eval: |a| {
            l1_dec_div(
                &dec_arg(a, 0, "decimal.div_scale")?,
                &dec_arg(a, 1, "decimal.div_scale")?,
                want_int(arg(a, 2)?, "decimal.div_scale: scale")?.max(0) as usize,
                "decimal.div_scale",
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
                &dec_arg(a, 0, "decimal.round")?,
                want_int(arg(a, 1)?, "decimal.round: scale")?.max(0) as usize,
            )))
        },
    },
    ModuleFn {
        module: "decimal",
        name: "cmp",
        arity: 2,
        symbol: "lumen_decimal_cmp",
        eval: |a| Ok(Value::Int(l1_dec_cmp(&dec_arg(a, 0, "decimal.cmp")?, &dec_arg(a, 1, "decimal.cmp")?))),
    },
    ModuleFn {
        module: "decimal",
        name: "abs",
        arity: 1,
        symbol: "lumen_decimal_abs",
        eval: |a| Ok(str_val(l1_dec_abs(&dec_arg(a, 0, "decimal.abs")?))),
    },
    ModuleFn {
        module: "decimal",
        name: "neg",
        arity: 1,
        symbol: "lumen_decimal_neg",
        eval: |a| Ok(str_val(l1_dec_neg(&dec_arg(a, 0, "decimal.neg")?))),
    },
    ModuleFn {
        module: "decimal",
        name: "to_float",
        arity: 1,
        symbol: "lumen_decimal_to_float",
        eval: |a| dec_to_float(arg(a, 0)?).map(Value::Float),
    },
];
