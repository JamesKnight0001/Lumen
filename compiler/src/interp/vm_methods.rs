//! Builtins and collection methods shared with the VM.

use super::*;

impl Interp {
    pub(crate) fn vm_index(o: Value, i: Value) -> Result<Value, String> {
        match (o, i) {
            (Value::List(items), Value::Int(idx)) => items
                .borrow()
                .get(idx as usize)
                .cloned()
                .ok_or_else(|| "index out of range".into()),
            (Value::Str(s), Value::Int(idx)) => s
                .as_bytes()
                .get(idx as usize)
                .map(|&byte| {
                    Value::Str(Rc::new(unsafe { String::from_utf8_unchecked(vec![byte]) }))
                })
                .ok_or_else(|| "index out of range".into()),
            (Value::Map(entries), key) => entries
                .borrow()
                .get(&key)
                .ok_or_else(|| key_not_found(&key)),
            (Value::List(_), _) => Err("list index must be int".into()),
            (Value::Str(_), _) => Err("string index must be int".into()),
            _ => Err("bad index operation".into()),
        }
    }

    pub(crate) fn vm_set_index(o: Value, i: Value, val: Value) -> Result<(), String> {
        match (o, i) {
            (Value::List(items), Value::Int(idx)) => {
                let mut b = items.borrow_mut();
                let u = idx as usize;
                if u >= b.len() {
                    return Err("index out of range".into());
                }
                b[u] = val;
                Ok(())
            }
            (Value::Map(entries), key) => {
                entries.borrow_mut().set(key, val);
                Ok(())
            }
            (Value::List(_), _) => Err("list index must be int".into()),
            _ => Err("bad index assignment target".into()),
        }
    }

    pub(crate) fn vm_slice(o: Value, lo: Option<Value>, hi: Option<Value>) -> Result<Value, String> {
        let lo = match lo {
            None => None,
            Some(Value::Int(n)) => Some(n),
            Some(_) => return Err("slice bounds must be integers".into()),
        };
        let hi = match hi {
            None => None,
            Some(Value::Int(n)) => Some(n),
            Some(_) => return Err("slice bounds must be integers".into()),
        };
        match o {
            Value::List(items) => {
                let b = items.borrow();
                let len = b.len();
                let (a, z) = slice_bounds(lo.unwrap_or(0), hi.unwrap_or(len as i64), len);
                Ok(Value::new_list(b[a..z].to_vec()))
            }
            Value::Str(s) => {
                let bytes = s.as_bytes();
                let len = bytes.len();
                let (a, z) = slice_bounds(lo.unwrap_or(0), hi.unwrap_or(len as i64), len);
                Ok(Value::Str(Rc::new(
                    String::from_utf8_lossy(&bytes[a..z]).into_owned(),
                )))
            }
            _ => Err("can only slice a list or string".into()),
        }
    }

    pub(crate) fn vm_builtin(name: &str, argvals: &[Value]) -> Result<Option<Value>, String> {
        match name {
            "print" => {
                let parts: Vec<String> = argvals.iter().map(|v| format!("{}", v)).collect();
                println!("{}", parts.join(" "));
                Ok(Some(Value::Nil))
            }
            "len" => match argvals.first() {
                Some(Value::List(items)) => Ok(Some(Value::Int(items.borrow().len() as i64))),
                Some(Value::Map(entries)) => Ok(Some(Value::Int(entries.borrow().len() as i64))),
                Some(Value::Str(s)) => Ok(Some(Value::Int(s.len() as i64))),
                _ => Ok(None),
            },
            "str" => Ok(Some(Value::Str(Rc::new(format!(
                "{}",
                argvals.first().cloned().unwrap_or(Value::Nil)
            ))))),
            "int" => match argvals.first() {
                Some(Value::Float(x)) => {
                    // Same full-i64 saturation as the interpreter's own
                    // `int` (the VM calls this path); it used a stale 48-bit
                    // range and disagreed with every other engine.
                    let r = if x.is_nan() {
                        0
                    } else if *x >= 9223372036854775808.0 {
                        i64::MAX
                    } else if *x <= -9223372036854775808.0 {
                        i64::MIN
                    } else {
                        *x as i64
                    };
                    Ok(Some(Value::Int(r)))
                }
                Some(Value::Int(n)) => Ok(Some(Value::Int(*n))),
                Some(Value::Str(s)) => Ok(Some(Value::Int(
                    s.trim().parse().map_err(|_| "int() parse error")?,
                ))),
                _ => Ok(None),
            },
            "float" => match argvals.first() {
                Some(Value::Int(n)) => Ok(Some(Value::Float(*n as f64))),
                Some(Value::Float(x)) => Ok(Some(Value::Float(*x))),
                Some(Value::Str(s)) => Ok(Some(Value::Float(
                    s.trim().parse().map_err(|_| "float() parse error")?,
                ))),
                _ => Ok(None),
            },
            "ord" => match argvals.first() {
                Some(Value::Str(s)) => Ok(Some(Value::Int(s.bytes().next().unwrap_or(0) as i64))),
                _ => Ok(None),
            },
            "chr" => match argvals.first() {
                Some(Value::Int(n)) => Ok(Some(Value::Str(Rc::new(((*n as u8) as char).to_string())))),
                _ => Ok(None),
            },
            "is_digit" => match argvals.first() {
                Some(Value::Str(s)) => Ok(Some(Value::Bool(
                    s.bytes().next().is_some_and(|b| b.is_ascii_digit()),
                ))),
                _ => Ok(None),
            },
            "is_alpha" => match argvals.first() {
                Some(Value::Str(s)) => Ok(Some(Value::Bool(
                    s.bytes().next().is_some_and(|b| b.is_ascii_alphabetic()),
                ))),
                _ => Ok(None),
            },
            "is_space" => match argvals.first() {
                Some(Value::Str(s)) => Ok(Some(Value::Bool(
                    s.bytes().next().is_some_and(|b| b.is_ascii_whitespace()),
                ))),
                _ => Ok(None),
            },
            "input" => {
                use std::io::Write;
                if let Some(p) = argvals.first() {
                    print!("{}", p);
                    let _ = std::io::stdout().flush();
                }
                let mut line = String::new();
                if std::io::stdin().read_line(&mut line).unwrap_or(0) == 0 {
                    return Ok(Some(Value::Nil));
                }
                Ok(Some(Value::Str(Rc::new(
                    line.trim_end_matches(['\n', '\r']).to_string(),
                ))))
            }
            "abs" => match argvals.first() {
                Some(Value::Int(n)) => Ok(Some(Value::Int(n.wrapping_abs()))),
                Some(Value::Float(x)) => Ok(Some(Value::Float(x.abs()))),
                _ => Ok(None),
            },
            "likely" | "unlikely" => {
                let v = argvals.first().ok_or_else(|| format!("{name}() expects 1 argument"))?;
                Ok(Some(Value::Bool(v.truthy()?)))
            }
            "round" => match argvals.first() {
                Some(Value::Int(n)) => Ok(Some(Value::Int(*n))),
                Some(Value::Float(x)) => {
                    let r = if x.is_nan() {
                        0
                    } else if *x >= 9223372036854775808.0 {
                        i64::MAX
                    } else if *x <= -9223372036854775808.0 {
                        i64::MIN
                    } else {
                        x.round() as i64
                    };
                    Ok(Some(Value::Int(r)))
                }
                _ => Ok(None),
            },
            "type" => {
                let t = match argvals.first() {
                    Some(Value::Int(_)) => "i64",
                    Some(Value::Float(_)) => "f64",
                    Some(Value::Bool(_)) => "bool",
                    Some(Value::Str(_)) => "str",
                    Some(Value::List(_)) => "list",
                    Some(Value::Map(_)) => "map",
                    Some(Value::Func(..)) => "fn",
                    Some(Value::Struct { .. }) => "struct",
                    Some(Value::CBuf(_)) => "cbuf",
                    Some(Value::Nil) | None => "nil",
                };
                Ok(Some(Value::Str(Rc::new(t.to_string()))))
            }
            "assert" => {
                let ok = match argvals.first() {
                    Some(v) => v.truthy()?,
                    None => false,
                };
                if !ok {
                    return Err("assertion failed".into());
                }
                Ok(Some(Value::Nil))
            }
            "drop" => Ok(Some(Value::Nil)),
            "sum" | "min" | "max" => {
                if let Some(Value::List(items)) = argvals.first() {
                    let items = items.borrow();
                    if name == "sum" {
                        if items.iter().all(|v| matches!(v, Value::Int(_))) {
                            let s = items.iter().fold(0i64, |acc, v| {
                                let n = if let Value::Int(n) = v { *n } else { 0 };
                                acc.wrapping_add(n)
                            });
                            return Ok(Some(Value::Int(s)));
                        }
                        let s: f64 = items.iter().map(num_of).sum();
                        return Ok(Some(Value::Float(s)));
                    }
                    if items.is_empty() {
                        return Err(format!("{name}() of empty list"));
                    }
                    let mut best = items[0].clone();
                    for v in items.iter().skip(1) {
                        let take = if name == "min" {
                            num_of(v) < num_of(&best)
                        } else {
                            num_of(v) > num_of(&best)
                        };
                        if take {
                            best = v.clone();
                        }
                    }
                    return Ok(Some(best));
                }
                Ok(None)
            }
            "range" => Ok(Some(Self::eval_range_list(argvals)?)),
            "enumerate" => {
                if argvals.len() != 1 {
                    return Err("enumerate() expects 1 argument".into());
                }
                let Value::List(items) = &argvals[0] else {
                    return Err("enumerate() requires a list".into());
                };
                Ok(Some(Self::list_enumerate(&items.borrow())))
            }
            "zip" => {
                if argvals.len() != 2 {
                    return Err("zip() expects 2 arguments".into());
                }
                let (Value::List(a), Value::List(b)) = (&argvals[0], &argvals[1]) else {
                    return Err("zip() arguments must be lists".into());
                };
                Ok(Some(Self::list_zip(&a.borrow(), &b.borrow())))
            }
            _ => Ok(None),
        }
    }

    pub(crate) fn vm_collection_method(
        recv: &Value,
        name: &str,
        args: &[Value],
    ) -> Result<Option<Value>, String> {
        match recv {
            Value::List(items) => {
                check_method_arity("list", name, args.len())?;
                match name {
                    "len" => Ok(Some(Value::Int(items.borrow().len() as i64))),
                    "push" => {
                        let mut b = items.borrow_mut();
                        for v in args {
                            b.push(v.clone());
                        }
                        Ok(Some(Value::Nil))
                    }
                    "reverse" => {
                        items.borrow_mut().reverse();
                        Ok(Some(Value::Nil))
                    }
                    "sort" => {
                        let mut sort_err: Option<String> = None;
                        items.borrow_mut().sort_by(|a, b| match cmp_values(a, b) {
                            Ok(o) => o,
                            Err(e) => {
                                if sort_err.is_none() {
                                    sort_err = Some(e);
                                }
                                std::cmp::Ordering::Equal
                            }
                        });
                        if let Some(e) = sort_err {
                            return Err(e);
                        }
                        Ok(Some(Value::Nil))
                    }
                    "pop" => items
                        .borrow_mut()
                        .pop()
                        .map(Some)
                        .ok_or_else(|| "pop from empty list".into()),
                    "insert" => {
                        let idx = match args[0] {
                            Value::Int(n) => n as usize,
                            _ => return Err("insert index must be int".into()),
                        };
                        let mut b = items.borrow_mut();
                        if idx > b.len() {
                            return Err("insert index out of range".into());
                        }
                        b.insert(idx, args[1].clone());
                        Ok(Some(Value::Nil))
                    }
                    "contains" => {
                        let found = items.borrow().iter().any(|v| values_eq(v, &args[0]));
                        Ok(Some(Value::Bool(found)))
                    }
                    "index" => {
                        let idx = items
                            .borrow()
                            .iter()
                            .position(|v| values_eq(v, &args[0]))
                            .map(|p| p as i64)
                            .unwrap_or(-1);
                        Ok(Some(Value::Int(idx)))
                    }
                    "copy" => Ok(Some(crate::builtins::list_val(items.borrow().clone()))),
                    "extend" => {
                        let Value::List(other) = &args[0] else {
                            return Err("list.extend expects a list".into());
                        };
                        // Copy first: `xs.extend(xs)` borrows the same list.
                        let more = other.borrow().clone();
                        items.borrow_mut().extend(more);
                        Ok(Some(Value::Nil))
                    }
                    "clear" => {
                        items.borrow_mut().clear();
                        Ok(Some(Value::Nil))
                    }
                    "remove" => {
                        let pos = items.borrow().iter().position(|v| values_eq(v, &args[0]));
                        match pos {
                            Some(p) => {
                                items.borrow_mut().remove(p);
                                Ok(Some(Value::Nil))
                            }
                            None => Err("list.remove: value not in list".into()),
                        }
                    }
                    "count" => {
                        let n = items
                            .borrow()
                            .iter()
                            .filter(|v| values_eq(v, &args[0]))
                            .count() as i64;
                        Ok(Some(Value::Int(n)))
                    }
                    "join" => {
                        let sep = match &args[0] {
                            Value::Str(s) => s.as_str(),
                            _ => return Err("join separator must be a string".into()),
                        };
                        Ok(Some(Value::Str(Rc::new(join_values(&items.borrow(), sep)))))
                    }
                    "chunk" => Ok(Some(Self::list_chunk(&items.borrow(), &args[0])?)),
                    "zip" => {
                        let Value::List(other) = &args[0] else {
                            return Err("zip() arg must be list".into());
                        };
                        Ok(Some(Self::list_zip(&items.borrow(), &other.borrow())))
                    }
                    "enumerate" => Ok(Some(Self::list_enumerate(&items.borrow()))),
                    _ => Ok(None),
                }
            }
            Value::Map(entries) => {
                check_method_arity("map", name, args.len())?;
                match name {
                    "len" => Ok(Some(Value::Int(entries.borrow().len() as i64))),
                    "keys" => Ok(Some(Value::new_list(
                        entries.borrow().keys(),
                    ))),
                    "values" => Ok(Some(Value::new_list(
                        entries.borrow().values(),
                    ))),
                    "items" => {
                        let pairs: Vec<Value> = entries
                            .borrow()
                            .iter()
                            .map(|(k, v)| {
                                Value::new_list(vec![k.clone(), v.clone()])
                            })
                            .collect();
                        Ok(Some(Value::new_list(pairs)))
                    }
                    "has" | "contains" => Ok(Some(Value::Bool(entries.borrow().has(&args[0])))),
                    "get" => Ok(Some(match entries.borrow().get(&args[0]) {
                        Some(v) => v,
                        None => args.get(1).cloned().unwrap_or(Value::Nil),
                    })),
                    "remove" => Ok(Some(
                        entries.borrow_mut().remove(&args[0]).unwrap_or(Value::Nil),
                    )),
                    _ => Ok(None),
                }
            }
            Value::Str(s) => {
                check_method_arity("string", name, args.len())?;
                let sarg = |idx: usize, who: &str| -> Result<&str, String> {
                    match args.get(idx) {
                        Some(Value::Str(v)) => Ok(v.as_str()),
                        _ => Err(format!("{who} arg must be a string")),
                    }
                };
                match name {
                    "len" => Ok(Some(Value::Int(s.len() as i64))),
                    "upper" => Ok(Some(Value::Str(Rc::new(s.to_ascii_uppercase())))),
                    "lower" => Ok(Some(Value::Str(Rc::new(s.to_ascii_lowercase())))),
                    "trim" => Ok(Some(Value::Str(Rc::new(
                        s.trim_matches([' ', '\t', '\n', '\r']).to_string(),
                    )))),
                    "lstrip" => Ok(Some(Value::Str(Rc::new(
                        s.trim_start_matches([' ', '\t', '\n', '\r']).to_string(),
                    )))),
                    "rstrip" => Ok(Some(Value::Str(Rc::new(
                        s.trim_end_matches([' ', '\t', '\n', '\r']).to_string(),
                    )))),
                    "starts_with" => Ok(Some(Value::Bool(s.starts_with(sarg(0, "starts_with")?)))),
                    "ends_with" => Ok(Some(Value::Bool(s.ends_with(sarg(0, "ends_with")?)))),
                    "contains" => Ok(Some(Value::Bool(s.contains(sarg(0, "contains")?)))),
                    "split" => {
                        let sep = sarg(0, "split")?;
                        let parts = if sep.is_empty() {
                            vec![Value::Str(Rc::new(s.to_string()))]
                        } else {
                            s.split(sep).map(|p| Value::Str(Rc::new(p.to_string()))).collect()
                        };
                        Ok(Some(Value::new_list(parts)))
                    }
                    "find" => {
                        let sub = sarg(0, "find")?;
                        let start = match args.get(1) {
                            None => 0,
                            Some(Value::Int(i)) => *i,
                            Some(_) => {
                                return Err("find start must be an int".into())
                            }
                        };
                        Ok(Some(Value::Int(str_find_from(s, sub, start))))
                    }
                    "rfind" => {
                        let sub = sarg(0, "rfind")?;
                        let idx = if sub.is_empty() {
                            s.len() as i64
                        } else {
                            s.rfind(sub).map(|i| i as i64).unwrap_or(-1)
                        };
                        Ok(Some(Value::Int(idx)))
                    }
                    "replace" => {
                        let old = sarg(0, "replace")?;
                        let new = sarg(1, "replace")?;
                        let out = if old.is_empty() {
                            s.to_string()
                        } else {
                            s.replace(old, new)
                        };
                        Ok(Some(Value::Str(Rc::new(out))))
                    }
                    "capitalize" => {
                        let mut out = String::with_capacity(s.len());
                        for (i, c) in s.chars().enumerate() {
                            out.push(if i == 0 {
                                c.to_ascii_uppercase()
                            } else {
                                c.to_ascii_lowercase()
                            });
                        }
                        Ok(Some(Value::Str(Rc::new(out))))
                    }
                    "swapcase" => {
                        let out: String = s
                            .chars()
                            .map(|c| {
                                if c.is_ascii_uppercase() {
                                    c.to_ascii_lowercase()
                                } else if c.is_ascii_lowercase() {
                                    c.to_ascii_uppercase()
                                } else {
                                    c
                                }
                            })
                            .collect();
                        Ok(Some(Value::Str(Rc::new(out))))
                    }
                    "count" => {
                        let sub = sarg(0, "count")?;
                        let n = if sub.is_empty() {
                            0
                        } else {
                            s.matches(sub).count() as i64
                        };
                        Ok(Some(Value::Int(n)))
                    }
                    "join" => {
                        let Value::List(items) = &args[0] else {
                            return Err("join arg must be a list".into());
                        };
                        Ok(Some(Value::Str(Rc::new(join_values(&items.borrow(), s)))))
                    }
                    "repeat" => {
                        let Value::Int(n) = args[0] else {
                            return Err("repeat arg must be an int".into());
                        };
                        let count = n.max(0) as usize;
                        Ok(Some(Value::Str(Rc::new(s.repeat(count)))))
                    }
                    "ljust" | "rjust" | "center" | "zfill" => {
                        let Value::Int(w) = args[0] else {
                            return Err("pad width must be an int".into());
                        };
                        let len = s.len() as i64;
                        if w <= len {
                            return Ok(Some(Value::Str(Rc::new(s.to_string()))));
                        }
                        let pad = (w - len) as usize;
                        let fill = if name == "zfill" { '0' } else { ' ' };
                        let (left, right) = match name {
                            "ljust" => (0, pad),
                            "center" => (pad / 2, pad - pad / 2),
                            _ => (pad, 0),
                        };
                        let mut out = String::with_capacity(w as usize);
                        for _ in 0..left {
                            out.push(fill);
                        }
                        out.push_str(s);
                        for _ in 0..right {
                            out.push(fill);
                        }
                        Ok(Some(Value::Str(Rc::new(out))))
                    }
                    "title" => {
                        // Bytes, not chars: only ASCII letters change, so the
                        // UTF-8 of other characters passes through.
                        let mut out: Vec<u8> = Vec::with_capacity(s.len());
                        let mut at_wstart = true;
                        for &b in s.as_bytes() {
                            let is_ws = matches!(b, b' ' | b'\t' | b'\n' | b'\r');
                            out.push(if at_wstart {
                                b.to_ascii_uppercase()
                            } else {
                                b.to_ascii_lowercase()
                            });
                            at_wstart = is_ws;
                        }
                        let out = String::from_utf8(out).expect("ASCII case change keeps UTF-8 valid");
                        Ok(Some(Value::Str(Rc::new(out))))
                    }
                    _ => Ok(None),
                }
            }
            _ => Ok(None),
        }
    }
}
