//! The struct that keeps a paused function's variables.

use super::*;

impl Lowerer {
    pub(super) fn emit_generator_struct_and_stub(
        &mut self,
        f: &mut FnDef,
        struct_name: &str,
        cfg: &CfgBuilder,
    ) {
        let (frame_vars, mut blocks) = prepare_frame(f, cfg);

        let mut fields = vec![
            Field {
                name: "__state".into(),
                ty: Type::Unknown,
                is_volatile: false,
                bit_width: None,
                default: None,
            },
            Field {
                name: "__val".into(),
                ty: Type::Unknown,
                is_volatile: false,
                bit_width: None,
                default: None,
            },
        ];
        for v in &frame_vars {
            fields.push(Field {
                name: v.clone(),
                ty: Type::Unknown,
                is_volatile: false,
                bit_width: None,
                default: None,
            });
        }

        // Generate `#step(self) -> bool`
        let mut arms: Vec<(usize, Vec<Stmt>)> = Vec::new();
        for (id, blk) in blocks.drain(..).enumerate() {
            let mut arm_body = blk.stmts;
            match blk.term {
                Term::Goto(t) => {
                    arm_body.push(set_self_field("__state", Expr::Int(t as i64)));
                }
                Term::Branch {
                    cond,
                    then_bb,
                    else_bb,
                } => {
                    arm_body.push(Stmt::If {
                        cond,
                        then: vec![set_self_field("__state", Expr::Int(then_bb as i64))],
                        elifs: Vec::new(),
                        els: Some(vec![set_self_field("__state", Expr::Int(else_bb as i64))]),
                    });
                }
                Term::Yield { val, next_bb } => {
                    arm_body.push(set_self_field("__val", val));
                    arm_body.push(set_self_field("__state", Expr::Int(next_bb as i64)));
                    arm_body.push(Stmt::Return(Some(Expr::Bool(true))));
                }
                Term::Return(_) | Term::Done => {
                    arm_body.push(set_self_field("__state", Expr::Int(-1)));
                    arm_body.push(Stmt::Return(Some(Expr::Bool(false))));
                }
                Term::Await { .. } => unreachable!(),
            }
            if let Some((cvar, cbb)) = blk.catch {
                let err_tmp = "__lm_gen_err".to_string();
                arm_body = vec![Stmt::Try {
                    body: arm_body,
                    catch_var: err_tmp.clone(),
                    catch_body: vec![
                        set_self_field(&cvar, Expr::Ident(err_tmp)),
                        set_self_field("__state", Expr::Int(cbb as i64)),
                    ],
                }];
            }
            arms.push((id, arm_body));
        }

        let step_body = vec![Stmt::While {
            cond: Expr::Bool(true),
            body: vec![build_state_dispatch(
                arms,
                vec![Stmt::Return(Some(Expr::Bool(false)))],
            )],
        }];

        let step_fn = make_method("__lm_step", Vec::new(), step_body);
        let next_fn = make_method(
            "next",
            Vec::new(),
            vec![
                Stmt::If {
                    cond: Expr::Method {
                        obj: Box::new(Expr::SelfExpr),
                        name: "__lm_step".into(),
                        args: Vec::new(),
                    },
                    then: vec![Stmt::Return(Some(self_field("__val")))],
                    elifs: Vec::new(),
                    els: None,
                },
                Stmt::Return(Some(Expr::Nil)),
            ],
        );
        let done_fn = make_method(
            "done",
            Vec::new(),
            vec![Stmt::Return(Some(Expr::Binary {
                op: BinOp::Lt,
                lhs: Box::new(self_field("__state")),
                rhs: Box::new(Expr::Int(0)),
            }))],
        );
        let iter_fn = make_method("__iter__", Vec::new(), vec![Stmt::Return(Some(Expr::SelfExpr))]);
        let collect_fn = make_method(
            "collect",
            Vec::new(),
            vec![
                Stmt::Let {
                    name: "__lm_gc".into(),
                    mutable: true,
                    ty: Type::Unknown,
                    value: Expr::List(Vec::new()),
                },
                Stmt::While {
                    cond: Expr::Method {
                        obj: Box::new(Expr::SelfExpr),
                        name: "__lm_step".into(),
                        args: Vec::new(),
                    },
                    body: vec![Stmt::ExprStmt(Expr::Method {
                        obj: Box::new(Expr::Ident("__lm_gc".into())),
                        name: "push".into(),
                        args: vec![self_field("__val")],
                    })],
                },
                Stmt::Return(Some(Expr::Ident("__lm_gc".into()))),
            ],
        );

        self.extra_items.push(Item::Struct(StructDef {
            name: struct_name.into(),
            type_params: Vec::new(),
            trait_name: None,
            target_type_args: Vec::new(),
            fields,
            methods: vec![step_fn, next_fn, done_fn, iter_fn, collect_fn],
            is_pub: false,
            repr_c: false,
            is_union: false,
            packed: false,
            align: None,
            attrs: Vec::new(),
        }));

        // Stub generator function returning `#Gen_<name>(0, nil, params..., nils...)`
        let mut ctor_args = vec![Expr::Int(0), Expr::Nil];
        ctor_args.extend(init_frame_args(f, &frame_vars));
        f.body = vec![Stmt::Return(Some(Expr::Call {
            callee: Box::new(Expr::Ident(struct_name.into())),
            args: ctor_args,
        }))];
        f.ret = Type::Unknown;
    }

    pub(super) fn emit_async_struct_and_stub(
        &mut self,
        f: &mut FnDef,
        struct_name: &str,
        cfg: &CfgBuilder,
    ) {
        let (frame_vars, mut blocks) = prepare_frame(f, cfg);

        let mut fields = vec![
            Field {
                name: "__state".into(),
                ty: Type::Unknown,
                is_volatile: false,
                bit_width: None,
                default: None,
            },
            Field {
                name: "__done".into(),
                ty: Type::Unknown,
                is_volatile: false,
                bit_width: None,
                default: None,
            },
            Field {
                name: "__result".into(),
                ty: Type::Unknown,
                is_volatile: false,
                bit_width: None,
                default: None,
            },
            Field {
                name: "__error".into(),
                ty: Type::Unknown,
                is_volatile: false,
                bit_width: None,
                default: None,
            },
            Field {
                name: "__line".into(),
                ty: Type::Unknown,
                is_volatile: false,
                bit_width: None,
                default: None,
            },
            Field {
                name: "__seen".into(),
                ty: Type::Unknown,
                is_volatile: false,
                bit_width: None,
                default: None,
            },
            Field {
                name: "__sub".into(),
                ty: Type::Unknown,
                is_volatile: false,
                bit_width: None,
                default: None,
            },
        ];
        for v in &frame_vars {
            fields.push(Field {
                name: v.clone(),
                ty: Type::Unknown,
                is_volatile: false,
                bit_width: None,
                default: None,
            });
        }

        // First allocate resume states for each `Term::Await`.
        let mut next_state = blocks.len();
        let mut arms: Vec<(usize, Vec<Stmt>)> = Vec::new();
        for (id, blk) in blocks.drain(..).enumerate() {
            let catch_info = blk.catch.clone();
            let mut arm_body = blk.stmts;
            match blk.term {
                Term::Goto(t) => {
                    arm_body.push(set_self_field("__state", Expr::Int(t as i64)));
                }
                Term::Branch {
                    cond,
                    then_bb,
                    else_bb,
                } => {
                    arm_body.push(Stmt::If {
                        cond,
                        then: vec![set_self_field("__state", Expr::Int(then_bb as i64))],
                        elifs: Vec::new(),
                        els: Some(vec![set_self_field("__state", Expr::Int(else_bb as i64))]),
                    });
                }
                Term::Await {
                    fut,
                    dst,
                    next_bb,
                    catch_bb,
                } => {
                    let resume_state = next_state;
                    next_state += 1;
                    arm_body.push(set_self_field("__sub", fut));
                    arm_body.push(set_self_field("__state", Expr::Int(resume_state as i64)));

                    // Build resume state: wait for `self.__sub.poll()`, extract result/error.
                    let mut rbody = Vec::new();
                    rbody.push(Stmt::If {
                        cond: Expr::Unary {
                            op: UnOp::Not,
                            expr: Box::new(Expr::Method {
                                obj: Box::new(self_field("__sub")),
                                name: "poll".into(),
                                args: Vec::new(),
                            }),
                        },
                        then: vec![Stmt::Return(Some(Expr::Bool(false)))],
                        elifs: Vec::new(),
                        els: None,
                    });
                    let sub_field = |name: &str| Expr::Field { obj: Box::new(self_field("__sub")), name: name.into() };
                    let err_expr = sub_field("__error");
                    let mut err_then = match (catch_info.as_ref(), catch_bb) {
                        (Some((cvar, _)), Some(cbb)) => vec![
                            set_self_field(cvar, err_expr),
                            set_self_field("__sub", Expr::Nil),
                            set_self_field("__state", Expr::Int(cbb as i64)),
                        ],
                        _ => vec![
                            set_self_field("__error", err_expr),
                            set_self_field("__line", sub_field("__line")),
                            set_self_field("__sub", Expr::Nil),
                            set_self_field("__done", Expr::Bool(true)),
                            set_self_field("__state", Expr::Int(-1)),
                            Stmt::Return(Some(Expr::Bool(true))),
                        ],
                    };
                    // Whoever awaits a task has its error.
                    err_then.insert(0, Stmt::Assign { target: sub_field("__seen"), value: Expr::Bool(true) });
                    let mut ok_body = Vec::new();
                    if let Some(d) = dst {
                        ok_body.push(set_self_field(
                            &d,
                            Expr::Field {
                                obj: Box::new(self_field("__sub")),
                                name: "__result".into(),
                            },
                        ));
                    }
                    ok_body.push(set_self_field("__sub", Expr::Nil));
                    ok_body.push(set_self_field("__state", Expr::Int(next_bb as i64)));
                    rbody.push(Stmt::If {
                        cond: Expr::Binary {
                            op: BinOp::Ne,
                            lhs: Box::new(Expr::Field {
                                obj: Box::new(self_field("__sub")),
                                name: "__error".into(),
                            }),
                            rhs: Box::new(Expr::Nil),
                        },
                        then: err_then,
                        elifs: Vec::new(),
                        els: Some(ok_body),
                    });
                    arms.push((resume_state, rbody));
                }
                Term::Return(val) => {
                    arm_body.push(set_self_field("__result", val));
                    arm_body.push(set_self_field("__done", Expr::Bool(true)));
                    arm_body.push(set_self_field("__state", Expr::Int(-1)));
                    arm_body.push(Stmt::Return(Some(Expr::Bool(true))));
                }
                Term::Done => {
                    arm_body.push(set_self_field("__done", Expr::Bool(true)));
                    arm_body.push(set_self_field("__state", Expr::Int(-1)));
                    arm_body.push(Stmt::Return(Some(Expr::Bool(true))));
                }
                Term::Yield { .. } => unreachable!(),
            }
            if let Some((cvar, cbb)) = catch_info {
                let err_tmp = "__lm_fut_in_err".to_string();
                arm_body = vec![Stmt::Try {
                    body: arm_body,
                    catch_var: err_tmp.clone(),
                    catch_body: vec![
                        set_self_field(&cvar, Expr::Ident(err_tmp)),
                        set_self_field("__state", Expr::Int(cbb as i64)),
                    ],
                }];
            }
            arms.push((id, arm_body));
        }

        arms.sort_by_key(|(id, _)| *id);

        let poll_loop = Stmt::While {
            cond: Expr::Bool(true),
            body: vec![build_state_dispatch(
                arms,
                vec![
                    set_self_field("__done", Expr::Bool(true)),
                    Stmt::Return(Some(Expr::Bool(true))),
                ],
            )],
        };

        let poll_body = vec![
            Stmt::If {
                cond: self_field("__done"),
                then: vec![Stmt::Return(Some(Expr::Bool(true)))],
                elifs: Vec::new(),
                els: None,
            },
            Stmt::Try {
                body: vec![poll_loop],
                catch_var: "__lm_async_uncaught".into(),
                catch_body: vec![
                    set_self_field("__error", Expr::Ident("__lm_async_uncaught".into())),
                    set_self_field(
                        "__line",
                        Expr::Method {
                            obj: Box::new(Expr::Ident("#async".into())),
                            name: "error_line".into(),
                            args: Vec::new(),
                        },
                    ),
                    set_self_field("__done", Expr::Bool(true)),
                    set_self_field("__state", Expr::Int(-1)),
                    Stmt::Return(Some(Expr::Bool(true))),
                ],
            },
        ];

        let poll_fn = make_method("poll", Vec::new(), poll_body);
        self.extra_items.push(Item::Struct(StructDef {
            name: struct_name.into(),
            type_params: Vec::new(),
            trait_name: None,
            target_type_args: Vec::new(),
            fields,
            methods: vec![poll_fn],
            is_pub: false,
            repr_c: false,
            is_union: false,
            packed: false,
            align: None,
            attrs: Vec::new(),
        }));

        let mut ctor_args = vec![
            Expr::Int(0),
            Expr::Bool(false),
            Expr::Nil,
            Expr::Nil,
            Expr::Int(0),
            Expr::Bool(false),
            Expr::Nil,
        ];
        ctor_args.extend(init_frame_args(f, &frame_vars));
        f.body = vec![Stmt::Return(Some(Expr::Call {
            callee: Box::new(Expr::Ident(struct_name.into())),
            args: ctor_args,
        }))];
        f.is_async = false;
        f.ret = Type::Unknown;
    }
}

pub(super) fn prepare_frame(f: &FnDef, cfg: &CfgBuilder) -> (Vec<String>, Vec<Block>) {
    let mut frame_vars: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for p in &f.params {
        let field = if p.name == "self" && f.is_method {
            "__self".to_string()
        } else {
            p.name.clone()
        };
        if seen.insert(field.clone()) {
            frame_vars.push(field);
        }
    }
    for l in &cfg.locals {
        if seen.insert(l.clone()) {
            frame_vars.push(l.clone());
        }
    }

    let mut field_set: HashSet<String> = seen;
    let map_self = f.is_method;
    let blocks = cfg
        .blocks
        .iter()
        .map(|b| Block {
            stmts: b
                .stmts
                .iter()
                .map(|s| rewrite_stmt_to_frame(s, &mut field_set, map_self))
                .collect(),
            term: rewrite_term_to_frame(&b.term, &field_set, map_self),
            catch: b.catch.clone(),
        })
        .collect();
    (frame_vars, blocks)
}

pub(super) fn rewrite_term_to_frame(t: &Term, fields: &HashSet<String>, map_self: bool) -> Term {
    match t {
        Term::Goto(n) => Term::Goto(*n),
        Term::Branch {
            cond,
            then_bb,
            else_bb,
        } => Term::Branch {
            cond: rewrite_expr_to_frame(cond, fields, map_self),
            then_bb: *then_bb,
            else_bb: *else_bb,
        },
        Term::Yield { val, next_bb } => Term::Yield {
            val: rewrite_expr_to_frame(val, fields, map_self),
            next_bb: *next_bb,
        },
        Term::Await {
            fut,
            dst,
            next_bb,
            catch_bb,
        } => Term::Await {
            fut: rewrite_expr_to_frame(fut, fields, map_self),
            dst: dst.clone(),
            next_bb: *next_bb,
            catch_bb: *catch_bb,
        },
        Term::Return(e) => Term::Return(rewrite_expr_to_frame(e, fields, map_self)),
        Term::Done => Term::Done,
    }
}

pub(super) fn rewrite_stmt_to_frame(s: &Stmt, fields: &mut HashSet<String>, map_self: bool) -> Stmt {
    match s {
        Stmt::Let { name, value, .. } if fields.contains(name) => Stmt::Assign {
            target: self_field(name),
            value: rewrite_expr_to_frame(value, fields, map_self),
        },
        Stmt::Let {
            name,
            mutable,
            ty,
            value,
        } => {
            let v = rewrite_expr_to_frame(value, fields, map_self);
            Stmt::Let {
                name: name.clone(),
                mutable: *mutable,
                ty: ty.clone(),
                value: v,
            }
        }
        Stmt::Assign { target, value } => Stmt::Assign {
            target: rewrite_expr_to_frame(target, fields, map_self),
            value: rewrite_expr_to_frame(value, fields, map_self),
        },
        Stmt::DerefAssign { ptr, value } => Stmt::DerefAssign {
            ptr: rewrite_expr_to_frame(ptr, fields, map_self),
            value: rewrite_expr_to_frame(value, fields, map_self),
        },
        Stmt::ExprStmt(e) => Stmt::ExprStmt(rewrite_expr_to_frame(e, fields, map_self)),
        Stmt::Return(opt) => Stmt::Return(
            opt.as_ref()
                .map(|e| rewrite_expr_to_frame(e, fields, map_self)),
        ),
        Stmt::Raise(e) => Stmt::Raise(rewrite_expr_to_frame(e, fields, map_self)),
        Stmt::For { var, iter, body } => {
            let r_iter = rewrite_expr_to_frame(iter, fields, map_self);
            // Loop var & inner locals inside a synchronous `for` stay scoped locally, not on frame.
            let mut inner_fields = fields.clone();
            inner_fields.remove(var);
            let r_body = body
                .iter()
                .map(|st| {
                    if let Stmt::Let { name, .. } = st {
                        inner_fields.remove(name);
                    }
                    rewrite_stmt_to_frame(st, &mut inner_fields, map_self)
                })
                .collect();
            Stmt::For {
                var: var.clone(),
                iter: r_iter,
                body: r_body,
            }
        }
        Stmt::If {
            cond,
            then,
            elifs,
            els,
        } => Stmt::If {
            cond: rewrite_expr_to_frame(cond, fields, map_self),
            then: then
                .iter()
                .map(|st| rewrite_stmt_to_frame(st, fields, map_self))
                .collect(),
            elifs: elifs
                .iter()
                .map(|(c, b)| {
                    (
                        rewrite_expr_to_frame(c, fields, map_self),
                        b.iter()
                            .map(|st| rewrite_stmt_to_frame(st, fields, map_self))
                            .collect(),
                    )
                })
                .collect(),
            els: els.as_ref().map(|b| {
                b.iter()
                    .map(|st| rewrite_stmt_to_frame(st, fields, map_self))
                    .collect()
            }),
        },
        Stmt::While { cond, body } => Stmt::While {
            cond: rewrite_expr_to_frame(cond, fields, map_self),
            body: body
                .iter()
                .map(|st| rewrite_stmt_to_frame(st, fields, map_self))
                .collect(),
        },
        Stmt::Unsafe(b) => Stmt::Unsafe(
            b.iter()
                .map(|st| rewrite_stmt_to_frame(st, fields, map_self))
                .collect(),
        ),
        // Only a `try` inside a synchronous `for` is still a statement here.
        Stmt::Try { body, catch_var, catch_body } => {
            let body = body.iter().map(|st| rewrite_stmt_to_frame(st, fields, map_self)).collect();
            let mut handler_fields = fields.clone();
            handler_fields.remove(catch_var);
            Stmt::Try {
                body,
                catch_var: catch_var.clone(),
                catch_body: catch_body
                    .iter()
                    .map(|st| rewrite_stmt_to_frame(st, &mut handler_fields, map_self))
                    .collect(),
            }
        }
        other => other.clone(),
    }
}

pub(super) fn rewrite_expr_to_frame(e: &Expr, fields: &HashSet<String>, map_self: bool) -> Expr {
    match e {
        Expr::SelfExpr if map_self => self_field("__self"),
        Expr::Ident(n) if fields.contains(n) => self_field(n),
        Expr::Unary { op, expr } => Expr::Unary {
            op: *op,
            expr: Box::new(rewrite_expr_to_frame(expr, fields, map_self)),
        },
        Expr::Deref(inner) => Expr::Deref(Box::new(rewrite_expr_to_frame(inner, fields, map_self))),
        Expr::AddrOf(inner) => {
            Expr::AddrOf(Box::new(rewrite_expr_to_frame(inner, fields, map_self)))
        }
        Expr::Cast { expr, ty } => Expr::Cast {
            expr: Box::new(rewrite_expr_to_frame(expr, fields, map_self)),
            ty: ty.clone(),
        },
        Expr::Binary { op, lhs, rhs } => Expr::Binary {
            op: *op,
            lhs: Box::new(rewrite_expr_to_frame(lhs, fields, map_self)),
            rhs: Box::new(rewrite_expr_to_frame(rhs, fields, map_self)),
        },
        Expr::Range { lo, hi } => Expr::Range {
            lo: Box::new(rewrite_expr_to_frame(lo, fields, map_self)),
            hi: Box::new(rewrite_expr_to_frame(hi, fields, map_self)),
        },
        Expr::Index { obj, index } => Expr::Index {
            obj: Box::new(rewrite_expr_to_frame(obj, fields, map_self)),
            index: Box::new(rewrite_expr_to_frame(index, fields, map_self)),
        },
        Expr::Field { obj, name } => Expr::Field {
            obj: Box::new(rewrite_expr_to_frame(obj, fields, map_self)),
            name: name.clone(),
        },
        Expr::Call { callee, args } => Expr::Call {
            callee: Box::new(rewrite_expr_to_frame(callee, fields, map_self)),
            args: args
                .iter()
                .map(|a| rewrite_expr_to_frame(a, fields, map_self))
                .collect(),
        },
        Expr::NamedCall { callee, args } => Expr::NamedCall {
            callee: Box::new(rewrite_expr_to_frame(callee, fields, map_self)),
            args: args
                .iter()
                .map(|(k, a)| (k.clone(), rewrite_expr_to_frame(a, fields, map_self)))
                .collect(),
        },
        Expr::Method { obj, name, args } => Expr::Method {
            obj: Box::new(rewrite_expr_to_frame(obj, fields, map_self)),
            name: name.clone(),
            args: args
                .iter()
                .map(|a| rewrite_expr_to_frame(a, fields, map_self))
                .collect(),
        },
        Expr::List(xs) => Expr::List(
            xs.iter()
                .map(|x| rewrite_expr_to_frame(x, fields, map_self))
                .collect(),
        ),
        Expr::Map(kvs) => Expr::Map(
            kvs.iter()
                .map(|(k, v)| {
                    (
                        rewrite_expr_to_frame(k, fields, map_self),
                        rewrite_expr_to_frame(v, fields, map_self),
                    )
                })
                .collect(),
        ),
        Expr::IfElse { cond, then, els } => Expr::IfElse {
            cond: Box::new(rewrite_expr_to_frame(cond, fields, map_self)),
            then: Box::new(rewrite_expr_to_frame(then, fields, map_self)),
            els: Box::new(rewrite_expr_to_frame(els, fields, map_self)),
        },
        Expr::ListComp {
            elem,
            var,
            iter,
            cond,
        } => {
            let mut sub = fields.clone();
            sub.remove(var);
            Expr::ListComp {
                elem: Box::new(rewrite_expr_to_frame(elem, &sub, map_self)),
                var: var.clone(),
                iter: Box::new(rewrite_expr_to_frame(iter, fields, map_self)),
                cond: cond
                    .as_ref()
                    .map(|c| Box::new(rewrite_expr_to_frame(c, &sub, map_self))),
            }
        }
        Expr::Slice { obj, lo, hi } => Expr::Slice {
            obj: Box::new(rewrite_expr_to_frame(obj, fields, map_self)),
            lo: lo
                .as_ref()
                .map(|l| Box::new(rewrite_expr_to_frame(l, fields, map_self))),
            hi: hi
                .as_ref()
                .map(|h| Box::new(rewrite_expr_to_frame(h, fields, map_self))),
        },
        Expr::FStr(parts) => Expr::FStr(
            parts
                .iter()
                .map(|p| match p {
                    FStrPart::Expr(pe) => {
                        FStrPart::Expr(rewrite_expr_to_frame(pe, fields, map_self))
                    }
                    FStrPart::Lit(s) => FStrPart::Lit(s.clone()),
                })
                .collect(),
        ),
        Expr::Lambda { params, body } => {
            let mut sub = fields.clone();
            for p in params {
                sub.remove(p);
            }
            Expr::Lambda {
                params: params.clone(),
                body: body
                    .iter()
                    .map(|st| rewrite_stmt_to_frame(st, &mut sub, map_self))
                    .collect(),
            }
        }
        Expr::Closure { fn_name, captures } => Expr::Closure {
            fn_name: fn_name.clone(),
            captures: captures.iter().map(|c| rewrite_expr_to_frame(c, fields, map_self)).collect(),
        },
        _ => e.clone(),
    }
}
