//! The event loop added to async programs.

use super::*;

// ─── Async Runtime Primitives (parsed Lumen AST) ────────────────────────────

pub(super) fn inject_async_runtime(out: &mut Vec<Item>) {
    let rt_src = r##"
struct TimerFut:
    deadline: i64
    __done: bool
    __result: any
    __error: any
    __line: i64
    __seen: bool

impl TimerFut:
    fn poll(self):
        if self.__done:
            return true
        if time.now() >= self.deadline:
            self.__done = true
            self.__result = nil
            return true
        return false

struct YieldFut:
    ticked: bool
    __done: bool
    __result: any
    __error: any
    __line: i64
    __seen: bool

impl YieldFut:
    fn poll(self):
        if self.__done:
            return true
        if not self.ticked:
            self.ticked = true
            return false
        self.__done = true
        self.__result = nil
        return true

struct JoinFut:
    fut: any
    __done: bool
    __result: any
    __error: any
    __line: i64
    __seen: bool

impl JoinFut:
    fn poll(self):
        if self.__done:
            return true
        if not self.fut.__done:
            if not self.fut.poll():
                return false
        self.__done = true
        self.__result = self.fut.__result
        self.__error = self.fut.__error
        self.__line = self.fut.__line
        # Who polls this awaits the task. The event loop polls the task itself.
        self.fut.__seen = true
        return true

struct GatherFut:
    futs: any
    __done: bool
    __result: any
    __error: any
    __line: i64
    __seen: bool

impl GatherFut:
    fn poll(self):
        if self.__done:
            return true
        let all_ok = true
        let n = len(self.futs)
        for i in 0..n:
            let f = self.futs[i]
            if not f.__done:
                if not f.poll():
                    all_ok = false
            if f.__done and f.__error != nil:
                self.__error = f.__error
                self.__line = f.__line
                f.__seen = true
                self.__done = true
                return true
        if not all_ok:
            return false
        let res = []
        for i in 0..n:
            res.push(self.futs[i].__result)
        self.__result = res
        self.__done = true
        return true

struct SelectFut:
    futs: any
    __done: bool
    __result: any
    __error: any
    __line: i64
    __seen: bool

impl SelectFut:
    fn poll(self):
        if self.__done:
            return true
        let n = len(self.futs)
        for i in 0..n:
            let f = self.futs[i]
            if not f.__done:
                f.poll()
            if f.__done:
                if f.__error != nil:
                    self.__error = f.__error
                    self.__line = f.__line
                    f.__seen = true
                else:
                    self.__result = [i, f.__result]
                self.__done = true
                return true
        return false

struct AcceptFut:
    sock: i64
    __done: bool
    __result: any
    __error: any
    __line: i64
    __seen: bool

impl AcceptFut:
    fn poll(self):
        if self.__done:
            return true
        let mask = net.poll(self.sock, 0)
        if (mask & 1) != 0:
            let c = net.accept(self.sock)
            if c >= 0:
                net.set_blocking(c, 0)
                self.__result = c
                self.__done = true
                return true
        return false

struct ConnectFut:
    host: str
    port: i64
    __done: bool
    __result: any
    __error: any
    __line: i64
    __seen: bool

impl ConnectFut:
    fn poll(self):
        if self.__done:
            return true
        let s = net.connect(self.host, self.port)
        if s >= 0:
            net.set_blocking(s, 0)
        self.__result = s
        self.__done = true
        return true

struct ReadFut:
    sock: i64
    max_bytes: i64
    __done: bool
    __result: any
    __error: any
    __line: i64
    __seen: bool

impl ReadFut:
    fn poll(self):
        if self.__done:
            return true
        let mask = net.poll(self.sock, 0)
        if (mask & 1) != 0:
            let chunk = net.recv(self.sock, self.max_bytes)
            if chunk == nil:
                let err = net.errno()
                if err == 10035 or err == 11 or err == 4:
                    return false
                self.__result = ""
                self.__done = true
                return true
            self.__result = chunk
            self.__done = true
            return true
        return false

struct WriteFut:
    sock: i64
    data: str
    offset: i64
    __done: bool
    __result: any
    __error: any
    __line: i64
    __seen: bool

impl WriteFut:
    fn poll(self):
        if self.__done:
            return true
        let total = len(self.data)
        if self.offset >= total:
            self.__result = self.offset
            self.__done = true
            return true
        let mask = net.poll(self.sock, 0)
        if (mask & 2) != 0:
            let rem = self.data[self.offset:]
            let n = net.send(self.sock, rem)
            if n > 0:
                self.offset = self.offset + n
                if self.offset >= total:
                    self.__result = self.offset
                    self.__done = true
                    return true
                return false
            elif n == 0:
                self.__result = self.offset
                self.__done = true
                return true
            else:
                let err = net.errno()
                if err == 10035 or err == 11 or err == 4:
                    return false
                self.__error = f"async.tcp_write failed: errno={err}"
                self.__done = true
                return true
        return false

fn async_rt_sleep_ms(ms: i64):
    return TimerFut(time.now() + ms, false, nil, nil, 0, false)

fn async_rt_yield_now():
    return YieldFut(false, false, nil, nil, 0, false)

fn async_rt_spawn(fut):
    return JoinFut(fut, false, nil, nil, 0, false)

fn async_rt_gather(futs):
    return GatherFut(futs, false, nil, nil, 0, false)

fn async_rt_select(futs):
    return SelectFut(futs, false, nil, nil, 0, false)

fn async_rt_tcp_listen(host: str, port: i64) -> i64:
    let s = net.listen(host, port)
    if s >= 0:
        net.set_blocking(s, 0)
    return s

fn async_rt_tcp_accept(sock: i64):
    return AcceptFut(sock, false, nil, nil, 0, false)

fn async_rt_tcp_connect(host: str, port: i64):
    return ConnectFut(host, port, false, nil, nil, 0, false)

fn async_rt_tcp_read(sock: i64, n: i64):
    return ReadFut(sock, n, false, nil, nil, 0, false)

fn async_rt_tcp_write(sock: i64, data: str):
    return WriteFut(sock, data, 0, false, nil, nil, 0, false)

# Writes the errors that nobody awaited within `wait` ms to stderr, and gives
# the tasks to look at again.
fn async_rt_report(failed, wait):
    let keep = []
    let now = time.now()
    for f in failed:
        if not f[0].__seen:
            if now - f[1] < wait:
                keep.push(f)
            else:
                async_report_error(f[0].__error, f[0].__line)
    return keep

fn async_rt_block_on(root):
    let tasks = []
    let failed = []
    while not root.poll():
        let newly = async_take_spawns()
        for t in newly:
            tasks.push(t)
        let keep = []
        let progressed = false
        for t in tasks:
            if not t.poll():
                keep.push(t)
            else:
                progressed = true
                if t.__error != nil:
                    failed.push([t, time.now()])
        tasks = keep
        let more = async_take_spawns()
        for t in more:
            tasks.push(t)
            progressed = true
        if len(failed) > 0:
            failed = async_rt_report(failed, 1000)
        if not progressed:
            time.sleep(1)
    async_rt_report(failed, 0)
    if root.__error != nil:
        raise root.__error
    return root.__result
"##;

    let mut rt_prog = crate::parse_program(rt_src).expect("async runtime source must parse");
    // Swap internal placeholder calls `async_take_spawns` -> `#async.take_spawns` and
    // prefix public runtime symbols with `#` so they never collide with user names.
    fn rename_rt_expr(e: &mut Expr) {
        match e {
            Expr::Ident(n) => match n.as_str() {
                "TimerFut" | "YieldFut" | "JoinFut" | "GatherFut" | "SelectFut"
                | "AcceptFut" | "ConnectFut" | "ReadFut" | "WriteFut" => {
                    *n = format!("__lm_{n}");
                }
                "async_rt_report" => *n = "__lm_async_report".into(),
                _ => {}
            },
            Expr::Call { callee, args } => {
                if let Expr::Ident(n) = &**callee {
                    if let "async_take_spawns" | "async_report_error" = n.as_str() {
                        let name = n["async_".len()..].to_string();
                        let mut args = std::mem::take(args);
                        args.iter_mut().for_each(rename_rt_expr);
                        *e = Expr::Method { obj: Box::new(Expr::Ident("#async".into())), name, args };
                        return;
                    }
                }
                rename_rt_expr(callee);
                for a in args.iter_mut() {
                    rename_rt_expr(a);
                }
            }
            Expr::Unary { expr, .. } | Expr::Field { obj: expr, .. } => rename_rt_expr(expr),
            Expr::Binary { lhs, rhs, .. }
            | Expr::Range { lo: lhs, hi: rhs }
            | Expr::Index {
                obj: lhs,
                index: rhs,
            } => {
                rename_rt_expr(lhs);
                rename_rt_expr(rhs);
            }
            Expr::Method { obj, args, .. } => {
                rename_rt_expr(obj);
                for a in args.iter_mut() {
                    rename_rt_expr(a);
                }
            }
            Expr::List(xs) => {
                for x in xs.iter_mut() {
                    rename_rt_expr(x);
                }
            }
            Expr::Slice { obj, lo, hi } => {
                rename_rt_expr(obj);
                if let Some(l) = lo {
                    rename_rt_expr(l);
                }
                if let Some(h) = hi {
                    rename_rt_expr(h);
                }
            }
            Expr::FStr(parts) => {
                for p in parts.iter_mut() {
                    if let FStrPart::Expr(pe) = p {
                        rename_rt_expr(pe);
                    }
                }
            }
            _ => {}
        }
    }
    fn rename_rt_stmt(s: &mut Stmt) {
        match s {
            Stmt::Let { value, .. }
            | Stmt::ExprStmt(value)
            | Stmt::Return(Some(value))
            | Stmt::Raise(value) => rename_rt_expr(value),
            Stmt::Assign { target, value } => {
                rename_rt_expr(target);
                rename_rt_expr(value);
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                rename_rt_expr(cond);
                then.iter_mut().for_each(rename_rt_stmt);
                for (c, b) in elifs.iter_mut() {
                    rename_rt_expr(c);
                    b.iter_mut().for_each(rename_rt_stmt);
                }
                if let Some(b) = els {
                    b.iter_mut().for_each(rename_rt_stmt);
                }
            }
            Stmt::While { cond, body } => {
                rename_rt_expr(cond);
                body.iter_mut().for_each(rename_rt_stmt);
            }
            Stmt::For { iter, body, .. } => {
                rename_rt_expr(iter);
                body.iter_mut().for_each(rename_rt_stmt);
            }
            _ => {}
        }
    }

    for item in rt_prog.iter_mut() {
        match item {
            Item::Struct(s) => {
                s.name = format!("__lm_{}", s.name);
                for m in s.methods.iter_mut() {
                    m.body.iter_mut().for_each(rename_rt_stmt);
                }
            }
            Item::Fn(f) => {
                if let Some(rest) = f.name.strip_prefix("async_rt_") {
                    f.name = format!("__lm_async_{rest}");
                }
                f.body.iter_mut().for_each(rename_rt_stmt);
                if f.name == "__lm_async_spawn" {
                    f.body.insert(
                        0,
                        Stmt::ExprStmt(Expr::Method {
                            obj: Box::new(Expr::Ident("#async".into())),
                            name: "push_spawn".into(),
                            args: vec![Expr::Ident("fut".into())],
                        }),
                    );
                }
            }
            _ => {}
        }
    }
    out.extend(rt_prog);
}
