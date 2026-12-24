//! Which copies of top-level variables a statement can read, through the
//! functions that it calls.
use super::*;

/// Methods of lists, maps and strings that call no function of the program.
const QUIET_METHODS: &[&str] = &[
    "push", "pop", "len", "get", "has", "contains", "keys", "values", "items", "insert", "remove", "clear", "extend",
    "join", "split", "trim", "strip", "upper", "lower", "replace", "starts_with", "ends_with", "startswith", "endswith",
    "find", "append",
];

#[derive(Default, Clone, PartialEq)]
pub(super) struct Reads {
    names: HashSet<String>,
    /// It calls a function that is not known here.
    any: bool,
}

impl Reads {
    pub(super) fn contains(&self, copy: &str) -> bool {
        self.any || self.names.contains(copy)
    }

    fn add(&mut self, other: &Reads) {
        self.any |= other.any;
        self.names.extend(other.names.iter().cloned());
    }
}

#[derive(Default)]
pub(super) struct Reach {
    fns: HashMap<String, Reads>,
    /// By name only: the type of a receiver is not known.
    methods: HashMap<String, Reads>,
    /// What operators and `print` can call: methods such as `__add__`.
    always: Reads,
}

#[derive(Default)]
struct Scan {
    reads: Reads,
    fns: HashSet<String>,
    methods: HashSet<String>,
}

impl Reach {
    pub(super) fn of(prog: &mut Program, known: &Known) -> Self {
        let mut scans: Vec<(bool, String, Scan)> = Vec::new();
        for item in prog.iter_mut() {
            match item {
                Item::Fn(f) => scans.push((false, f.name.clone(), Scan::of(&mut f.body, known))),
                Item::Struct(s) => {
                    for m in &mut s.methods {
                        scans.push((true, m.name.clone(), Scan::of(&mut m.body, known)));
                    }
                }
                Item::Trait(t) => {
                    for m in &mut t.methods {
                        if let Some(b) = &mut m.default_body {
                            scans.push((true, m.name.clone(), Scan::of(b, known)));
                        }
                    }
                }
                _ => {}
            }
        }
        let mut reach = Reach::default();
        loop {
            let mut changed = false;
            for (is_method, name, scan) in &scans {
                let reads = reach.follow(scan);
                let map = if *is_method { &mut reach.methods } else { &mut reach.fns };
                let entry = map.entry(name.clone()).or_default();
                let before = entry.clone();
                entry.add(&reads);
                changed |= *entry != before;
            }
            if !changed {
                break;
            }
        }
        for (name, reads) in &reach.methods {
            if name.starts_with("__") {
                reach.always.add(reads);
            }
        }
        reach
    }

    fn follow(&self, scan: &Scan) -> Reads {
        let mut out = scan.reads.clone();
        scan.fns.iter().filter_map(|n| self.fns.get(n)).for_each(|r| out.add(r));
        scan.methods.iter().filter_map(|n| self.methods.get(n)).for_each(|r| out.add(r));
        out.add(&self.always);
        out
    }

    pub(super) fn of_stmt(&self, s: &mut Stmt, known: &Known) -> Reads {
        self.follow(&Scan::of(std::slice::from_mut(s), known))
    }
}

/// The copies that some function may read before the variable has a value.
pub(super) fn read_early(prog: &mut Program, known: &Known, copied: &BTreeSet<String>) -> HashSet<String> {
    let mut early: HashSet<String> = copied.iter().map(|n| copy_of(n)).collect();
    if early.is_empty() {
        return early;
    }
    let reach = Reach::of(prog, known);
    let mut read = Reads::default();
    // Statics get their values first.
    for item in prog.iter_mut() {
        if let Item::Static { value, .. } = item {
            let mut scan = Scan::default();
            scan.expr(value, known);
            read.add(&reach.follow(&scan));
        }
    }
    for item in prog.iter_mut() {
        let Item::Stmt(s) = item else { continue };
        read.add(&reach.of_stmt(s, known));
        if let Stmt::Assign { target: Expr::Ident(name), .. } = s {
            if !read.contains(name) {
                early.remove(name);
            }
        }
    }
    early
}

impl Scan {
    fn of(block: &mut [Stmt], known: &Known) -> Self {
        let mut scan = Scan::default();
        scan.block(block, known);
        scan
    }

    fn block(&mut self, block: &mut [Stmt], known: &Known) {
        for s in block {
            if let Stmt::Assign { target: Expr::Ident(_), value } = s {
                self.expr(value, known);
                continue;
            }
            for part in parts(s) {
                match part {
                    Part::Expr(e) => self.expr(e, known),
                    Part::Block(b) => self.block(b, known),
                }
            }
        }
    }

    fn expr(&mut self, e: &mut Expr, known: &Known) {
        match e {
            Expr::Ident(n) if n.starts_with(PREFIX) => {
                self.reads.names.insert(n.clone());
            }
            Expr::Ident(n) if known.fns.contains(n) => {
                self.fns.insert(n.clone());
            }
            Expr::Call { callee, args } => {
                match &mut **callee {
                    Expr::Ident(n) if known.contains(n) => {}
                    _ => self.reads.any = true,
                }
                self.expr(callee, known);
                args.iter_mut().for_each(|a| self.expr(a, known));
            }
            Expr::Method { obj, name, args } => {
                if known.methods.contains(name) {
                    self.methods.insert(name.clone());
                } else if !QUIET_METHODS.contains(&name.as_str()) && !matches!(&**obj, Expr::Ident(m) if m == "math") {
                    self.reads.any = true;
                }
                self.expr(obj, known);
                args.iter_mut().for_each(|a| self.expr(a, known));
            }
            Expr::Await(inner) => {
                self.reads.any = true;
                self.expr(inner, known);
            }
            Expr::Lambda { body, .. } => self.block(body, known),
            _ => children(e, &mut |c| self.expr(c, known)),
        }
    }
}
