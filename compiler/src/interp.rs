//! Tree-walking interpreter for Lumen, and the semantic reference for the
//! language. Whatever this file does, the native backend must reproduce
//! exactly: integer wrap at 48 bits, capture ordering, strict truthiness,
//! and the tail-call trampoline all have to stay byte-identical across both.

use crate::ast::*;
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

// Value-position `range()` materializes a list. Keep the same safety cap as
// the native runtime (LB-26); `for` over a range is lazy and is not capped.
const MAX_RANGE_LEN: i64 = 16_777_216;

pub(crate) fn check_range_size(lo: i64, hi: i64) -> Result<(), String> {
    if hi <= lo {
        return Ok(());
    }
    let len = hi.checked_sub(lo).unwrap_or(i64::MAX);
    if len > MAX_RANGE_LEN {
        return Err(format!(
            "range too large ({len} elements; limit {MAX_RANGE_LEN}); use `for i in 0..n` for lazy iteration"
        ));
    }
    Ok(())
}

// A hashable projection of a scalar key. Mirrors the native runtime's val_hash
// (lumen_rt.c): a whole-valued finite float folds to its int form, so 1 and 1.0
// are the SAME key - matching `==` (which coerces int/float) and the native
// backend. Non-integral / non-finite floats hash by bits. Lists, maps and byte
// buffers hash by address because they compare by identity. NaN, structs and
// functions aren't indexed and fall back to a linear scan, which stays correct.
#[derive(PartialEq, Eq, Hash)]
enum MapKey {
    Int(i64),
    Float(u64), // raw bits of a finite, non-whole f64
    Str(Rc<String>),
    Bool(bool),
    Nil,
    // Address of a list, map, or byte buffer. Such keys match by identity,
    // like `==` and the native runtime. The map entry holds the key value,
    // so the address cannot be reused while the key is present (LANG-01).
    Ref(usize),
}

fn map_key(v: &Value) -> Option<MapKey> {
    match v {
        Value::Int(n) => Some(MapKey::Int(*n)),
        Value::Bool(b) => Some(MapKey::Bool(*b)),
        Value::Nil => Some(MapKey::Nil),
        Value::Str(s) => Some(MapKey::Str(s.clone())),
        Value::Float(x) => {
            if x.is_nan() {
                None // NaN never equals anything
            } else if x.is_finite() && x.floor() == *x && *x >= -9.2e18 && *x <= 9.2e18 {
                Some(MapKey::Int(*x as i64)) // whole float == the int (and -0.0 -> 0)
            } else {
                Some(MapKey::Float(x.to_bits()))
            }
        }
        Value::List(x) => Some(MapKey::Ref(Rc::as_ptr(x) as *const () as usize)),
        Value::Map(x) => Some(MapKey::Ref(Rc::as_ptr(x) as *const () as usize)),
        Value::CBuf(x) => Some(MapKey::Ref(Rc::as_ptr(x) as *const () as usize)),
        // Structs may define __eq__/__hash__; functions are rare keys. Both
        // use the linear scan, which applies the same equality as `==`.
        _ => None,
    }
}

// Scalar keys point to stable insertion-order slots. Removal releases the
// pair immediately. At half vacant, survivors compact in their old order.
#[derive(Default)]
pub struct LumenMap {
    entries: Vec<Option<(Value, Value)>>,
    len: usize,
    // Every slot below this bound contains an integer key equal to its position.
    integer_prefix: usize,
    index: HashMap<MapKey, usize>,
    // Embedders can request a contiguous slice. Language operations use iter().
    ordered_pairs: OnceCell<Vec<(Value, Value)>>,
}

impl LumenMap {
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    fn linear_pos(&self, key: &Value) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| matches!(entry, Some((k, _)) if values_eq(k, key)))
    }

    fn prefix_slot(&self, key: &Value) -> Option<usize> {
        let Value::Int(n) = key else { return None };
        let slot = usize::try_from(*n).ok()?;
        (slot < self.integer_prefix).then_some(slot)
    }

    pub(crate) fn pos(&self, key: &Value) -> Option<usize> {
        if let Some(slot) = self.prefix_slot(key) {
            return Some(slot);
        }
        match map_key(key) {
            Some(k) => self.index.get(&k).copied(),
            None => self.linear_pos(key),
        }
    }

    pub(crate) fn struct_keys(&self) -> Vec<(usize, Value)> {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| match e {
                Some((k @ Value::Struct { .. }, _)) => Some((i, k.clone())),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn get_slot(&self, slot: usize) -> Option<Value> {
        Some(self.entries.get(slot)?.as_ref()?.1.clone())
    }

    pub(crate) fn set_slot_or_push(&mut self, slot: Option<usize>, key: Value, val: Value) {
        self.ordered_pairs.take();
        if let Some(i) = slot {
            self.entries[i].as_mut().unwrap().1 = val;
        } else {
            self.entries.push(Some((key, val)));
            self.len += 1;
        }
    }

    pub(crate) fn remove_slot(&mut self, slot: usize) -> Option<Value> {
        self.ordered_pairs.take();
        let (key, value) = self.entries[slot].take()?;
        if let Some(k) = map_key(&key) {
            self.index.remove(&k);
        }
        self.integer_prefix = self.integer_prefix.min(slot);
        self.len -= 1;
        if self.len <= self.entries.len() / 2 {
            let mut next = 0;
            self.entries.retain(|entry| {
                let Some((key, _)) = entry else { return false };
                if let Some(k) = map_key(key) {
                    *self.index.get_mut(&k).unwrap() = next;
                }
                next += 1;
                true
            });
        }
        Some(value)
    }

    pub(crate) fn get(&self, key: &Value) -> Option<Value> {
        let i = self.pos(key)?;
        Some(self.entries[i].as_ref()?.1.clone())
    }

    pub(crate) fn has(&self, key: &Value) -> bool {
        self.pos(key).is_some()
    }

    // Insert or overwrite, preserving the original position on overwrite.
    pub(crate) fn set(&mut self, key: Value, val: Value) {
        self.ordered_pairs.take();
        if let Some(slot) = self.prefix_slot(&key) {
            self.entries[slot].as_mut().unwrap().1 = val;
            return;
        }
        let end = self.entries.len();
        let slot = match map_key(&key) {
            Some(k) => *self.index.entry(k).or_insert(end),
            None => self.linear_pos(&key).unwrap_or(end),
        };
        if slot == end {
            if end == self.integer_prefix && matches!(&key, Value::Int(n) if usize::try_from(*n) == Ok(end)) {
                self.integer_prefix += 1;
            }
            self.entries.push(Some((key, val)));
            self.len += 1;
        } else {
            self.entries[slot].as_mut().unwrap().1 = val;
        }
    }

    pub(crate) fn remove(&mut self, key: &Value) -> Option<Value> {
        let slot = match map_key(key) {
            Some(k) => self.index.remove(&k),
            None => self.linear_pos(key),
        }?;
        self.remove_slot(slot)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &(Value, Value)> {
        self.entries.iter().flatten()
    }

    pub(crate) fn keys(&self) -> Vec<Value> {
        let mut keys = Vec::with_capacity(self.len);
        keys.extend(self.iter().map(|(k, _)| k.clone()));
        keys
    }

    pub(crate) fn values(&self) -> Vec<Value> {
        let mut values = Vec::with_capacity(self.len);
        values.extend(self.iter().map(|(_, v)| v.clone()));
        values
    }

    /// Every key and value the map holds, including the copies in the
    /// cached pair list (the cycle collector counts them all as references).
    pub(crate) fn for_each_value(&self, f: &mut impl FnMut(&Value)) {
        for (k, v) in self.iter() {
            f(k);
            f(v);
        }
        if let Some(pairs) = self.ordered_pairs.get() {
            for (k, v) in pairs {
                f(k);
                f(v);
            }
        }
    }

    /// The live pairs in insertion order, materialized on the first request
    /// after a change.
    pub fn pairs(&self) -> &[(Value, Value)] {
        self.ordered_pairs
            .get_or_init(|| self.iter().cloned().collect())
    }
}

// Build a LumenMap from ordered pairs (later duplicate keys overwrite earlier,
// matching map-literal semantics). Public so builtins (json.parse) can build maps.
pub fn lumen_map(pairs: Vec<(Value, Value)>) -> Rc<RefCell<LumenMap>> {
    let mut m = LumenMap::default();
    for (k, v) in pairs {
        m.set(k, v);
    }
    let rc = Rc::new(RefCell::new(m));
    crate::cycles::track_map(&rc);
    rc
}

// Containers are created through these so the cycle collector can find
// cycles among them (crate::cycles).
impl Value {
    pub(crate) fn new_list(items: Vec<Value>) -> Value {
        let rc = Rc::new(RefCell::new(items));
        crate::cycles::track_list(&rc);
        Value::List(rc)
    }

    pub(crate) fn new_map(m: LumenMap) -> Value {
        let rc = Rc::new(RefCell::new(m));
        crate::cycles::track_map(&rc);
        Value::Map(rc)
    }

    /// `track` is `crate::cycles::struct_may_hold_containers` for the
    /// struct's definition.
    pub(crate) fn new_struct(name: Rc<str>, fields: Vec<(Rc<str>, Value)>, track: bool) -> Value {
        let rc = Rc::new(RefCell::new(fields));
        if track {
            crate::cycles::track_fields(&rc);
        }
        Value::Struct { name, fields: rc }
    }

    pub(crate) fn new_func(def: Rc<FnDef>, captured: Vec<Value>) -> Value {
        let rc = Rc::new(captured);
        crate::cycles::track_caps(&rc);
        Value::Func(def, rc)
    }
}

pub enum Value {
    Int(i64),
    Float(f64),
    Str(Rc<String>),
    Bool(bool),
    Nil,
    List(Rc<RefCell<Vec<Value>>>),
    Map(Rc<RefCell<LumenMap>>),

    Func(Rc<FnDef>, Rc<Vec<Value>>),
    Struct {
        // Shared so cloning a struct value is a reference-count bump, not a
        // heap allocation (PERF-05).
        name: Rc<str>,
        fields: LumenStructFields,
    },

    CBuf(Rc<RefCell<Vec<u8>>>),
}

pub type LumenStructFields = Rc<RefCell<Vec<(Rc<str>, Value)>>>;

// Clone is written out so copying a scalar inlines at every call site; the
// derived impl compiled to an out-of-line call, about 5% of a call-heavy VM
// run (PERF-10).
impl Clone for Value {
    #[inline(always)]
    fn clone(&self) -> Value {
        match *self {
            Value::Int(n) => Value::Int(n),
            Value::Float(x) => Value::Float(x),
            Value::Bool(b) => Value::Bool(b),
            Value::Nil => Value::Nil,
            _ => self.clone_heap(),
        }
    }
}

impl Value {
    #[inline(never)]
    fn clone_heap(&self) -> Value {
        match self {
            Value::Str(s) => Value::Str(s.clone()),
            Value::List(l) => Value::List(l.clone()),
            Value::Map(m) => Value::Map(m.clone()),
            Value::Func(d, c) => Value::Func(d.clone(), c.clone()),
            Value::Struct { name, fields } => Value::Struct {
                name: name.clone(),
                fields: fields.clone(),
            },
            Value::CBuf(b) => Value::CBuf(b.clone()),
            Value::Int(_) | Value::Float(_) | Value::Bool(_) | Value::Nil => unreachable!(),
        }
    }

    /// True for values that own no heap data, which need no drop.
    #[inline(always)]
    pub(crate) fn is_scalar(&self) -> bool {
        matches!(self, Value::Int(_) | Value::Float(_) | Value::Bool(_) | Value::Nil)
    }

    /// Store `v` in `slot`. Overwriting a scalar skips the out-of-line drop
    /// call that a plain assignment makes (PERF-10).
    #[inline(always)]
    pub(crate) fn store(slot: &mut Value, v: Value) {
        if slot.is_scalar() {
            // SAFETY: a scalar owns nothing, so not dropping it leaks nothing.
            unsafe { std::ptr::write(slot, v) }
        } else {
            *slot = v;
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Value::Int(n) => write!(f, "{}", n),
            Value::Float(x) => {
                if x.fract() == 0.0 && x.is_finite() {
                    write!(f, "{:.1}", x)
                } else {
                    write!(f, "{}", x)
                }
            }
            Value::Str(s) => write!(f, "{}", s),
            Value::Bool(b) => write!(f, "{}", b),
            Value::Nil => write!(f, "nil"),
            Value::List(items) => {
                let items = items.borrow();
                let parts: Vec<String> = items.iter().map(|v| v.repr()).collect();
                write!(f, "[{}]", parts.join(", "))
            }
            Value::Map(entries) => {
                let entries = entries.borrow();
                let parts: Vec<String> = entries
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k.repr(), v.repr()))
                    .collect();
                write!(f, "{{{}}}", parts.join(", "))
            }
            Value::Func(def, _) => {
                let name = def
                    .name
                    .strip_suffix(crate::lift::LIFTED_SUFFIX)
                    .unwrap_or(&def.name);
                write!(f, "<fn {name}>")
            }
            Value::Struct { name, fields } => {
                let fields = fields.borrow();
                let parts: Vec<String> = fields
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k, v.repr()))
                    .collect();
                write!(f, "{}({})", name, parts.join(", "))
            }
            Value::CBuf(b) => write!(f, "<cbuf {}>", b.borrow().len()),
        }
    }
}

impl Value {
    fn repr(&self) -> String {
        // Cap recursion at this depth for any nested collection rendering.
        // A self-referential list/map/struct (e.g. xs.push(xs)) would otherwise
        // recurse until the stack overflows. Beyond the depth, render `...` -
        // matching Python's behavior on recursive container output.
        self.repr_depth(0)
    }

    // Depth-aware rendering: container elements are rendered with depth+1; at or
    // past the limit `[...]`/`{...}`/`Struct(...)` collapse to `...`.
    pub(crate) const REPR_DEPTH_LIMIT: u32 = 64;

    fn repr_depth(&self, depth: u32) -> String {
        if depth >= Self::REPR_DEPTH_LIMIT {
            return "...".to_string();
        }
        match self {
            Value::Str(s) => format!("\"{}\"", s),
            Value::List(items) => {
                let items = items.borrow();
                let parts: Vec<String> = items.iter().map(|v| v.repr_depth(depth + 1)).collect();
                format!("[{}]", parts.join(", "))
            }
            Value::Map(entries) => {
                let entries = entries.borrow();
                let parts: Vec<String> = entries
                    .iter()
                    .map(|(k, v)| {
                        format!("{}: {}", k.repr_depth(depth + 1), v.repr_depth(depth + 1))
                    })
                    .collect();
                format!("{{{}}}", parts.join(", "))
            }
            Value::Struct { name, fields } => {
                let fields = fields.borrow();
                let parts: Vec<String> = fields
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k, v.repr_depth(depth + 1)))
                    .collect();
                format!("{}({})", name, parts.join(", "))
            }
            other => format!("{}", other),
        }
    }
    pub(crate) fn truthy(&self) -> Result<bool, String> {
        match self {
            Value::Bool(b) => Ok(*b),
            Value::Nil => Ok(false),
            // Strict truthiness: only bool and nil are valid conditions. Numbers,
            // strings, and collections are NOT coerced. The native backend rejects
            // them identically, so do not loosen this.
            _ => Err("condition must be a bool (Lumen has strict truthiness)".into()),
        }
    }
}

pub struct Interp {
    funcs: HashMap<String, Rc<FnDef>>,
    structs: HashMap<String, Rc<StructDef>>,
    // One shared copy of each struct name, handed to every value of that
    // struct so construction does not allocate the name (PERF-05).
    struct_names: RefCell<HashMap<String, Rc<str>>>,
    // Shared field-name strings per struct, so constructing a struct value
    // bumps reference counts instead of allocating a String per field.
    struct_fields: RefCell<HashMap<String, Rc<[Rc<str>]>>>,
    // struct name -> method name -> definition. Nested so lookups borrow
    // both names instead of cloning them on every call (PERF-03).
    methods: HashMap<String, HashMap<String, Rc<FnDef>>>,
    externs: HashMap<String, (String, String, ExternFn)>,
    globals: Rc<RefCell<HashMap<String, Value>>>,
    // Narrow `static` globals (name -> machine type) that stores wrap to.
    static_narrow: HashMap<String, &'static str>,
    closure_free_names: HashMap<String, Vec<String>>,

    current_line: u32,
    cabi: crate::cabi::CLayout,
    cur_types: HashMap<String, crate::ast::Type>,

    // Names the function we are currently inside (and its arity) so a `return f(...)`
    // to that same function can be recognized as a self tail-call. None outside any
    // self-recursive frame, e.g. inside methods where we do not trampoline.
    tail_fn: Option<(String, usize)>,

    // Active invoke/invoke_cap frames. Bounds non-tail recursion so runaway
    // recursion is a catchable error, not a process abort (ROB-2).
    call_depth: usize,

    // Function names of the active frames, oldest first. Used only to render a
    // runtime-error stack trace; tail calls reuse their frame.
    call_stack: Vec<String>,
    // Innermost-first frames captured when an error first crosses a call
    // boundary. Frames are popped during unwinding, so this must be recorded
    // at the point of failure, not after `run` returns.
    error_trace: Vec<String>,
    covered_lines: Option<std::collections::HashSet<u32>>,
}

// Matches CPython's default recursion limit. Non-tail recursion deeper than
// this raises a catchable "recursion too deep" error in the interpreter.
const INTERP_CALL_DEPTH_LIMIT: usize = 1000;

enum Flow {
    Normal,
    Return(Value),

    // Signals the trampoline in `invoke` to loop with new args instead of recursing,
    // so deep self-recursion runs in constant stack. Native lowers tail calls the
    // same way; both must agree on which calls qualify.
    TailCall(Vec<Value>),
    Break,
    Continue,
}

impl Default for Interp {
    fn default() -> Self {
        Self::new()
    }
}

// O10: assignments re-run every loop iteration, so re-inserting the name's
// String re-allocated the key each time. Update in place when the name exists;
// only the first store pays for the key.
fn store_var(map: &mut HashMap<String, Value>, name: &str, v: Value) {
    if let Some(slot) = map.get_mut(name) {
        *slot = v;
    } else {
        map.insert(name.to_string(), v);
    }
}

impl Interp {
    pub fn new() -> Self {
        Interp {
            funcs: HashMap::new(),
            structs: HashMap::new(),
            struct_names: RefCell::new(HashMap::new()),
            struct_fields: RefCell::new(HashMap::new()),
            methods: HashMap::new(),
            externs: HashMap::new(),
            globals: Rc::new(RefCell::new(HashMap::new())),
            static_narrow: HashMap::new(),
            closure_free_names: HashMap::new(),
            current_line: 0,
            cabi: crate::cabi::CLayout::default(),
            cur_types: HashMap::new(),
            tail_fn: None,
            call_depth: 0,
            call_stack: Vec::new(),
            error_trace: Vec::new(),
            covered_lines: None,
        }
    }

    /// Make an independent execution context for a native callback. The
    /// callback shares global values with the suspended interpreter, while
    /// its call stack, temporary environments, and caches remain separate.
    #[cfg(any(windows, unix))]
    fn callback_fork(&self) -> Self {
        Self {
            funcs: self.funcs.clone(),
            structs: self.structs.clone(),
            struct_names: RefCell::new(self.struct_names.borrow().clone()),
            struct_fields: RefCell::new(self.struct_fields.borrow().clone()),
            methods: self.methods.clone(),
            externs: self.externs.clone(),
            globals: Rc::clone(&self.globals),
            static_narrow: self.static_narrow.clone(),
            closure_free_names: self.closure_free_names.clone(),
            current_line: self.current_line,
            cabi: self.cabi.clone(),
            cur_types: self.cur_types.clone(),
            tail_fn: None,
            call_depth: 0,
            call_stack: Vec::new(),
            error_trace: Vec::new(),
            covered_lines: None,
        }
    }

    pub fn enable_line_coverage(&mut self) {
        self.covered_lines = Some(std::collections::HashSet::new());
    }

    pub fn take_covered_lines(&mut self) -> std::collections::HashSet<u32> {
        self.covered_lines.take().unwrap_or_default()
    }

    pub fn current_line(&self) -> u32 {
        self.current_line
    }

    /// Active call frames, innermost first, for diagnostics. The interpreter
    /// has no native return addresses, so names are the useful signal.
    pub fn trace(&self) -> Vec<String> {
        if !self.error_trace.is_empty() {
            return self.error_trace.clone();
        }
        self.call_stack.iter().rev().cloned().collect()
    }

    pub fn run(&mut self, prog: &Program) -> Result<(), String> {
        #[cfg(any(windows, unix))]
        let _engine_guard = crate::ffi_callbacks::enter_engine();
        self.closure_free_names.clear();
        self.error_trace.clear();
        self.cabi = crate::cabi::CLayout::from_program(prog)?;
        self.cur_types.clear();
        let mut top_stmts: Vec<Stmt> = Vec::new();
        // `static` items become interpreter globals, initialised in source
        // order before the top-level statements run.
        let mut statics: Vec<(String, Expr)> = Vec::new();

        for item in prog {
            match item {
                Item::Fn(f) => {
                    self.funcs.insert(f.name.clone(), Rc::new(f.clone()));
                }
                Item::Struct(s) => {
                    let entry = self.structs.entry(s.name.clone()).or_insert_with(|| {
                        Rc::new(StructDef {
                            name: s.name.clone(),
                            type_params: Vec::new(),
                            trait_name: None,
                            target_type_args: Vec::new(),
                            fields: Vec::new(),
                            methods: Vec::new(),
                            is_pub: s.is_pub,
                            repr_c: s.repr_c,
                            packed: s.packed,
                            align: s.align,
                            is_union: s.is_union,
                            attrs: s.attrs.clone(),
                        })
                    });
                    let mut merged = (**entry).clone();
                    if !s.fields.is_empty() {
                        merged.fields = s.fields.clone();
                    }
                    merged.repr_c = merged.repr_c || s.repr_c;
                    for m in &s.methods {
                        self.methods
                            .entry(s.name.clone())
                            .or_default()
                            .insert(m.name.clone(), Rc::new(m.clone()));
                    }
                    *entry = Rc::new(merged);
                }
                Item::ExternBlock(b) => {
                    for ef in &b.fns {
                        self.externs
                            .insert(ef.name.clone(), (b.lib.clone(), b.abi.clone(), ef.clone()));
                    }
                }
                Item::Static { name, value, ty, .. } => {
                    if let Some(t) = static_narrow_type(ty) {
                        self.static_narrow.insert(name.clone(), t);
                    }
                    statics.push((name.clone(), value.clone()));
                }
                Item::Import(_)
                | Item::Const { .. }
                | Item::Trait(_)
                | Item::Enum(_)
                | Item::TypeAlias { .. } => {}
                Item::Stmt(s) => top_stmts.push(s.clone()),
            }
        }

        // Top-level code may reference `main` in any expression position
        // (`print(main())`, `let f = main`, nested blocks), not only as the
        // exact statement `main()`. Suppress the automatic call if it does.
        let called_main = crate::refs::program_references_main(prog);
        let mut env: HashMap<String, Value> = HashMap::new();
        for (name, value) in &statics {
            let v = self.eval(value, &mut env)?;
            let v = match self.static_narrow.get(name.as_str()) {
                Some(ty) => narrow_static(ty, v),
                None => v,
            };
            self.globals.borrow_mut().insert(name.clone(), v);
        }
        for s in &top_stmts {
            match self.exec_stmt(s, &mut env)? {
                Flow::Normal => {}
                Flow::Return(_) => return Err("return outside function".into()),
                Flow::Break => return Err("break outside loop".into()),
                Flow::Continue => return Err("continue outside loop".into()),
                Flow::TailCall(_) => return Err("tail call outside function".into()),
            }
        }

        if !called_main && self.funcs.contains_key("main") {
            self.call_function("main", vec![])?;
        }
        Ok(())
    }

    pub fn register_decls(&mut self, prog: &Program) -> Vec<Stmt> {
        let mut stmts = Vec::new();
        let mut statics: Vec<(String, Expr)> = Vec::new();
        for item in prog {
            match item {
                Item::Fn(f) => {
                    if self.funcs.insert(f.name.clone(), Rc::new(f.clone())).is_some() {
                        self.closure_free_names.clear();
                    }
                }
                Item::Struct(s) => {
                    let entry = self.structs.entry(s.name.clone()).or_insert_with(|| {
                        Rc::new(StructDef {
                            name: s.name.clone(),
                            type_params: Vec::new(),
                            trait_name: None,
                            target_type_args: Vec::new(),
                            fields: Vec::new(),
                            methods: Vec::new(),
                            is_pub: s.is_pub,
                            repr_c: s.repr_c,
                            packed: s.packed,
                            align: s.align,
                            is_union: s.is_union,
                            attrs: s.attrs.clone(),
                        })
                    });
                    let mut merged = (**entry).clone();
                    if !s.fields.is_empty() {
                        merged.fields = s.fields.clone();
                    }
                    merged.repr_c = merged.repr_c || s.repr_c;
                    for m in &s.methods {
                        self.methods
                            .entry(s.name.clone())
                            .or_default()
                            .insert(m.name.clone(), Rc::new(m.clone()));
                    }
                    *entry = Rc::new(merged);
                }
                Item::ExternBlock(b) => {
                    for ef in &b.fns {
                        self.externs
                            .insert(ef.name.clone(), (b.lib.clone(), b.abi.clone(), ef.clone()));
                    }
                }
                Item::Static { name, value, ty, .. } => {
                    if let Some(t) = static_narrow_type(ty) {
                        self.static_narrow.insert(name.clone(), t);
                    }
                    statics.push((name.clone(), value.clone()));
                }
                Item::Import(_)
                | Item::Const { .. }
                | Item::Trait(_)
                | Item::Enum(_)
                | Item::TypeAlias { .. } => {}
                Item::Stmt(s) => stmts.push(s.clone()),
            }
        }
        // Each declared `static` is (re)initialised before the submission's
        // statements, through a global assignment.
        let mut out: Vec<Stmt> = statics
            .into_iter()
            .map(|(name, value)| Stmt::Assign { target: Expr::Ident(name), value })
            .collect();
        out.extend(stmts);
        out
    }

    pub fn repl_exec(
        &mut self,
        s: &Stmt,
        env: &mut HashMap<String, Value>,
    ) -> Result<Option<Value>, String> {
        if let Stmt::ExprStmt(e) = s {
            let v = self.eval(e, env)?;
            return Ok(Some(v));
        }
        self.exec_stmt(s, env)?;
        Ok(None)
    }

    fn exec_block(
        &mut self,
        stmts: &[Stmt],
        env: &mut HashMap<String, Value>,
    ) -> Result<Flow, String> {
        // Loop iterations and function bodies pass through here with no
        // container borrowed, so the cycle collector may run.
        crate::cycles::safepoint();
        for s in stmts {
            match self.exec_stmt(s, env)? {
                Flow::Normal => {}
                other => return Ok(other),
            }
        }
        Ok(Flow::Normal)
    }

    fn exec_stmt(&mut self, s: &Stmt, env: &mut HashMap<String, Value>) -> Result<Flow, String> {
        match s {
            Stmt::Let { name, ty, value, .. } => {
                let v = self.eval(value, env)?;
                if !matches!(ty, crate::ast::Type::Unknown) {
                    self.cur_types.insert(name.clone(), ty.clone());
                } else if let Expr::Cast { ty: cast_ty, .. } = value {
                    self.cur_types.insert(name.clone(), cast_ty.clone());
                } else {
                    self.cur_types.remove(name);
                }
                store_var(env, name, v);
                Ok(Flow::Normal)
            }
            Stmt::DerefAssign { ptr, value } => {
                let v = self.eval(value, env)?;
                let deref_expr = Expr::Deref(Box::new(ptr.clone()));
                if let Some(acc) = crate::cabi::resolve_access(&deref_expr, &self.cabi, &self.cur_types)? {
                    self.interp_write_caccess(&acc, v, env)?;
                    return Ok(Flow::Normal);
                }
                Err(
                    "dereference '*' requires a typed pointer (*T); use mem.write_* for untyped ptr"
                        .into(),
                )
            }
            Stmt::Assign { target, value } => {
                let v = self.eval(value, env)?;
                if matches!(target, Expr::Field { .. } | Expr::Index { .. }) {
                    if let Some(acc) = crate::cabi::resolve_access(target, &self.cabi, &self.cur_types)? {
                        self.interp_write_caccess(&acc, v, env)?;
                        return Ok(Flow::Normal);
                    }
                }
                match target {
                    Expr::Ident(n) => {
                        if let Some(slot) = env.get_mut(n) {
                            *slot = v;
                        } else {
                            let v = match self.static_narrow.get(n.as_str()) {
                                Some(ty) => narrow_static(ty, v),
                                None => v,
                            };
                            let mut globals = self.globals.borrow_mut();
                            if let Some(slot) = globals.get_mut(n) {
                                *slot = v;
                            } else {
                                globals.insert(n.clone(), v);
                            }
                        }
                    }
                    Expr::Field { obj, name } => {
                        let o = self.eval(obj, env)?;
                        if let Value::Struct { name: sname, fields } = o {
                            let mut fs = fields.borrow_mut();
                            if let Some(slot) = fs.iter_mut().find(|(k, _)| &**k == name.as_str()) {
                                slot.1 = v;
                            } else {
                                return Err(no_field_error(&sname, &fs, name));
                            }
                        } else {
                            return Err(format!("cannot set field '{}' on {}", name, o));
                        }
                    }
                    Expr::Index { obj, index } => {
                        let o = self.eval(obj, env)?;
                        let i = self.eval(index, env)?;
                        match (o, i) {
                            (Value::List(items), Value::Int(idx)) => {
                                let mut b = items.borrow_mut();
                                let idx = idx as usize;
                                if idx >= b.len() {
                                    return Err("index out of range".into());
                                }
                                b[idx] = v;
                            }
                            (Value::Map(entries), key) => {
                                self.map_set(&entries, key, v)?;
                            }
                            (s @ Value::Struct { .. }, key) => {
                                if let Some(res) = self.call_dunder(s, "__setitem__", vec![key, v]) {
                                    res?;
                                } else {
                                    return Err("bad index assignment".into());
                                }
                            }
                            _ => return Err("bad index assignment".into()),
                        }
                    }
                    _ => return Err("invalid assignment target".into()),
                }
                Ok(Flow::Normal)
            }
            Stmt::ExprStmt(e) => {
                self.eval(e, env)?;
                Ok(Flow::Normal)
            }
            Stmt::Return(opt) => {
                // Detect `return f(args)` where f is the enclosing self-recursive
                // function with matching arity, and turn it into a TailCall the
                // trampoline can loop on. Args are evaluated in the current frame
                // BEFORE rebinding params, matching native's eval-then-jump order.
                if let Some(Expr::Call { callee, args }) = opt {
                    if let (Some((tname, tarity)), Expr::Ident(n)) = (&self.tail_fn, &**callee) {
                        if n == tname && args.len() == *tarity {
                            let tname = tname.clone();

                            let saved = self.tail_fn.take();
                            let mut vals = Vec::with_capacity(args.len());
                            for a in args {
                                vals.push(self.eval(a, env)?);
                            }
                            self.tail_fn = saved;
                            let _ = tname;
                            return Ok(Flow::TailCall(vals));
                        }
                    }
                }
                let v = match opt {
                    Some(e) => self.eval(e, env)?,
                    None => Value::Nil,
                };
                Ok(Flow::Return(v))
            }
            Stmt::If {
                cond,
                then,
                elifs,
                els,
            } => {
                let before_types = self.cur_types.clone();
                let res = (|| -> Result<Flow, String> {
                    let cond_v = self.eval(cond, env)?;
                    if self.value_truthy(&cond_v)? {
                        return self.exec_block(then, env);
                    }
                    for (c, body) in elifs {
                        let cv = self.eval(c, env)?;
                        if self.value_truthy(&cv)? {
                            return self.exec_block(body, env);
                        }
                    }
                    if let Some(body) = els {
                        return self.exec_block(body, env);
                    }
                    Ok(Flow::Normal)
                })();
                self.cur_types
                    .retain(|k, v| before_types.get(k) == Some(&*v));
                res
            }
            Stmt::While { cond, body } => {
                let before_types = self.cur_types.clone();
                let res = (|| -> Result<Flow, String> {
                    loop {
                        let cv = self.eval(cond, env)?;
                        if !self.value_truthy(&cv)? {
                            break;
                        }
                        match self.exec_block(body, env)? {
                            Flow::Break => break,
                            Flow::Continue | Flow::Normal => {}
                            ret @ (Flow::Return(_) | Flow::TailCall(_)) => return Ok(ret),
                        }
                    }
                    Ok(Flow::Normal)
                })();
                self.cur_types
                    .retain(|k, v| before_types.get(k) == Some(&*v));
                res
            }
            Stmt::For { var, iter, body } => {
                let before_types = self.cur_types.clone();
                let res = (|| -> Result<Flow, String> {
                    // Range iteration is lazy here: `for i in 0..n` and
                    // `for i in range(n)` must not build an n-element Vec before
                    // the first iteration (LB-07 step 5, LB-26). Value-position
                    // range() still materializes and is capped in eval_iter.
                    let items: Box<dyn Iterator<Item = Value>> = match iter {
                        Expr::Range { lo, hi } => {
                            let lo = self.eval(lo, env)?;
                            let hi = self.eval(hi, env)?;
                            match (lo, hi) {
                                (Value::Int(a), Value::Int(b)) => {
                                    Box::new((a..b).map(Value::Int))
                                }
                                _ => return Err("range bounds must be ints".into()),
                            }
                        }
                        Expr::Call { callee, args }
                            if matches!(&**callee, Expr::Ident(n) if n == "range")
                                && (1..=3).contains(&args.len()) =>
                        {
                            let a0 = self.eval(&args[0], env)?;
                            let (lo, hi, step) = if args.len() == 1 {
                                match a0 {
                                    Value::Int(n) => (0i64, n, 1i64),
                                    _ => return Err("range() takes 1, 2, or 3 ints".into()),
                                }
                            } else if args.len() == 2 {
                                let a1 = self.eval(&args[1], env)?;
                                match (a0, a1) {
                                    (Value::Int(a), Value::Int(b)) => (a, b, 1i64),
                                    _ => return Err("range() takes 1, 2, or 3 ints".into()),
                                }
                            } else {
                                let a1 = self.eval(&args[1], env)?;
                                let a2 = self.eval(&args[2], env)?;
                                match (a0, a1, a2) {
                                    (Value::Int(a), Value::Int(b), Value::Int(s)) => (a, b, s),
                                    _ => return Err("range() takes 1, 2, or 3 ints".into()),
                                }
                            };
                            if step == 0 {
                                return Err("range(): step must not be zero".into());
                            }
                            let mut cur = lo;
                            Box::new(std::iter::from_fn(move || {
                                if (step > 0 && cur < hi) || (step < 0 && cur > hi) {
                                    let v = cur;
                                    cur = cur.wrapping_add(step);
                                    Some(Value::Int(v))
                                } else {
                                    None
                                }
                            }))
                        }
                        _ => {
                            let val = self.eval(iter, env)?;
                            if matches!(val, Value::Struct { .. }) {
                                let it = if let Some(res) =
                                    self.call_dunder(val.clone(), "__iter__", Vec::new())
                                {
                                    res?
                                } else {
                                    val
                                };
                                let has_step = matches!(
                                    &it,
                                    Value::Struct { name, .. }
                                        if self.has_method(name, "__lm_step")
                                );
                                let has_next = matches!(
                                    &it,
                                    Value::Struct { name, .. }
                                        if self.has_method(name, "__next__")
                                );
                                if has_step || has_next {
                                    loop {
                                        let next_item = if has_step {
                                            let res =
                                                self.call_dunder(it.clone(), "__lm_step", Vec::new()).unwrap()?;
                                            if !self.value_truthy(&res)? {
                                                break;
                                            }
                                            match &it {
                                                Value::Struct { fields, .. } => fields
                                                    .borrow()
                                                    .iter()
                                                    .find(|(k, _)| &**k == "__val")
                                                    .map(|(_, v)| v.clone())
                                                    .unwrap_or(Value::Nil),
                                                _ => unreachable!(),
                                            }
                                        } else {
                                            let v =
                                                self.call_dunder(it.clone(), "__next__", Vec::new()).unwrap()?;
                                            if matches!(v, Value::Nil) {
                                                break;
                                            }
                                            v
                                        };
                                        self.cur_types.remove(var);
                                        store_var(env, var, next_item);
                                        match self.exec_block(body, env)? {
                                            Flow::Break => break,
                                            Flow::Continue | Flow::Normal => {}
                                            ret @ (Flow::Return(_) | Flow::TailCall(_)) => {
                                                return Ok(ret)
                                            }
                                        }
                                    }
                                    return Ok(Flow::Normal);
                                }
                                return Err("for-loop target is not iterable".into());
                            }
                            let list_items = match val {
                                Value::List(items) => items.borrow().clone(),
                                Value::Map(entries) => entries.borrow().keys(),
                                Value::Str(s) => s
                                    .as_bytes()
                                    .iter()
                                    .map(|b| Value::Str(Rc::new((*b as char).to_string())))
                                    .collect(),
                                _ => return Err("for-loop target is not iterable".into()),
                            };
                            Box::new(list_items.into_iter())
                        }
                    };
                    for item in items {
                        self.cur_types.remove(var);
                        store_var(env, var, item);
                        match self.exec_block(body, env)? {
                            Flow::Break => break,
                            Flow::Continue | Flow::Normal => {}
                            ret @ (Flow::Return(_) | Flow::TailCall(_)) => return Ok(ret),
                        }
                    }
                    Ok(Flow::Normal)
                })();
                self.cur_types
                    .retain(|k, v| before_types.get(k) == Some(&*v));
                res
            }
            Stmt::Break => Ok(Flow::Break),
            Stmt::Continue => Ok(Flow::Continue),
            Stmt::Raise(e) => {
                let v = self.eval(e, env)?;
                Err(self.format_val(&v, true, 0)?)
            }
            Stmt::Try {
                body,
                catch_var,
                catch_body,
            } => {
                let before_types = self.cur_types.clone();
                let res = match self.exec_block(body, env) {
                    Ok(flow) => Ok(flow),
                    Err(msg) => {
                        self.cur_types = before_types.clone();
                        self.cur_types.remove(catch_var);
                        store_var(env, catch_var, Value::Str(Rc::new(msg)));
                        self.exec_block(catch_body, env)
                    }
                };
                self.cur_types
                    .retain(|k, v| before_types.get(k) == Some(&*v));
                res
            }
            Stmt::Unsafe(b) | Stmt::Defer(b) | Stmt::ErrDefer(b) => {
                self.exec_block(b, env)
            }
            Stmt::Yield(_) => Err("internal: unlowered yield in interpreter".into()),
            Stmt::SrcLine(n) => {
                self.current_line = *n;
                if let Some(cov) = &mut self.covered_lines {
                    cov.insert(*n);
                }
                Ok(Flow::Normal)
            }
        }
    }

    fn eval_iter(
        &mut self,
        e: &Expr,
        env: &mut HashMap<String, Value>,
    ) -> Result<Vec<Value>, String> {
        match e {
            Expr::Range { lo, hi } => {
                let lo = self.eval(lo, env)?;
                let hi = self.eval(hi, env)?;
                if let (Value::Int(a), Value::Int(b)) = (lo, hi) {
                    check_range_size(a, b)?;
                    Ok((a..b).map(Value::Int).collect())
                } else {
                    Err("range bounds must be ints".into())
                }
            }
            other => {
                let v = self.eval(other, env)?;
                match v {
                    Value::List(items) => Ok(items.borrow().clone()),

                    Value::Map(entries) => Ok(entries.borrow().keys()),

                    Value::Str(s) => Ok(s
                        .as_bytes()
                        .iter()
                        .map(|b| Value::Str(Rc::new((*b as char).to_string())))
                        .collect()),
                    _ => Err("for-loop target is not iterable".into()),
                }
            }
        }
    }

    fn function_value(
        &mut self,
        mut def: Rc<FnDef>,
        mut values: Vec<Value>,
        env: &HashMap<String, Value>,
    ) -> Value {
        // Bare assignments can establish interpreter globals after a factory
        // was defined. Take their values when that factory creates a closure.
        if !self.globals.borrow().is_empty() && def.name.ends_with(crate::lift::LIFTED_SUFFIX) {
            let names = self
                .closure_free_names
                .entry(def.name.clone())
                .or_insert_with(|| {
                    let mut free = Vec::new();
                    let mut pending = vec![def.as_ref()];
                    let mut seen = std::collections::HashSet::new();
                    while let Some(f) = pending.pop() {
                        if seen.insert(&f.name) {
                            for n in crate::lift::lifted_free_names(f) {
                                if let Some(inner) = self
                                    .funcs
                                    .get(&n)
                                    .filter(|_| n.ends_with(crate::lift::LIFTED_SUFFIX))
                                {
                                    pending.push(inner.as_ref());
                                } else if !free.contains(&n) {
                                    free.push(n);
                                }
                            }
                        }
                    }
                    free
                });
            let mut params = Vec::new();
            let mut implicit = Vec::new();
            for name in names {
                let global = self.globals.borrow().get(name).cloned();
                if let Some(global) = global.as_ref() {
                    if !self.funcs.contains_key(name) {
                        params.push(Param {
                            name: name.clone(),
                            ty: Type::Dynamic,
                            default: None,
                            is_restrict: false,
                        });
                        implicit.push(env.get(name).unwrap_or(global).clone());
                    }
                }
            }
            if !params.is_empty() {
                Rc::make_mut(&mut def).params.splice(0..0, params);
                implicit.append(&mut values);
                values = implicit;
            }
        }
        Value::new_func(def, values)
    }

    pub(crate) fn eval(&mut self, e: &Expr, env: &mut HashMap<String, Value>) -> Result<Value, String> {
        match e {
            Expr::Lambda { .. } => Err("internal: unlifted lambda in interpreter".into()),
            Expr::Await(_) => Err("internal: unlowered await in interpreter".into()),
            Expr::Closure { fn_name, captures } => {
                let def = self
                    .funcs
                    .get(fn_name)
                    .cloned()
                    .ok_or_else(|| format!("internal: unknown closure fn {}", fn_name))?;
                let mut caps = Vec::with_capacity(captures.len());
                // Captures are evaluated and stored in source order, and `invoke_cap`
                // later prepends them to the args in this same order. Native lays out the
                // closure environment identically, so this ordering is load-bearing.
                for c in captures {
                    caps.push(self.eval(c, env)?);
                }
                Ok(self.function_value(def, caps, env))
            }
            Expr::Int(n) => Ok(Value::Int(*n)),
            Expr::Float(x) => Ok(Value::Float(*x)),
            Expr::Str(s) => Ok(Value::Str(s.clone())),
            Expr::ByteStr(b) => Ok(Value::Str(Rc::new(String::from_utf8_lossy(b).into_owned()))),
            Expr::Utf16Str(_) | Expr::Zeroed | Expr::AddrOf(_) | Expr::InlineAsm { .. } => {
                Err("this low-level construct requires native compilation (`lumen build`)".into())
            }
            Expr::Cast { expr, ty } => {
                let v = self.eval(expr, env)?;
                match (&v, ty) {
                    (Value::Int(n), Type::Named(t)) if t == "f32" || t == "f64" || t == "float" => {
                        Ok(Value::Float(*n as f64))
                    }
                    (Value::Float(f), Type::Named(t))
                        if matches!(
                            t.as_str(),
                            "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64" | "int"
                        ) =>
                    {
                        Ok(Value::Int(*f as i64))
                    }
                    (Value::Int(n), Type::Named(t)) if t == "u8" => Ok(Value::Int((*n as u8) as i64)),
                    (Value::Int(n), Type::Named(t)) if t == "i8" => Ok(Value::Int((*n as i8) as i64)),
                    (Value::Int(n), Type::Named(t)) if t == "u16" => Ok(Value::Int((*n as u16) as i64)),
                    (Value::Int(n), Type::Named(t)) if t == "i16" => Ok(Value::Int((*n as i16) as i64)),
                    (Value::Int(n), Type::Named(t)) if t == "u32" => Ok(Value::Int((*n as u32) as i64)),
                    (Value::Int(n), Type::Named(t)) if t == "i32" => Ok(Value::Int((*n as i32) as i64)),
                    (Value::CBuf(b), Type::Ptr(_) | Type::FnPtr { .. }) => {
                        Ok(Value::Int(b.borrow().as_ptr() as i64))
                    }
                    _ => Ok(v),
                }
            }
            Expr::Bool(b) => Ok(Value::Bool(*b)),
            Expr::Nil => Ok(Value::Nil),
            Expr::SelfExpr => env
                .get("self")
                .cloned()
                .ok_or_else(|| "self not in scope".into()),
            Expr::Ident(n) => env
                .get(n)
                .cloned()
                .or_else(|| self.globals.borrow().get(n).cloned())
                .or_else(|| {
                    let f = self.funcs.get(n)?.clone();
                    Some(self.function_value(f, Vec::new(), env))
                })
                .ok_or_else(|| format!("undefined variable: {}", n)),
            Expr::FStr(parts) => {
                let mut s = String::new();
                for p in parts {
                    match p {
                        FStrPart::Lit(l) => s.push_str(l),
                        FStrPart::Expr(e) => {
                            let v = self.eval(e, env)?;
                            s.push_str(&self.format_val(&v, true, 0)?);
                        }
                    }
                }
                Ok(Value::Str(Rc::new(s)))
            }
            Expr::List(elems) => {
                let mut vs = Vec::new();
                for el in elems {
                    vs.push(self.eval(el, env)?);
                }
                Ok(Value::new_list(vs))
            }
            Expr::Map(entries) => {
                let map = lumen_map(Vec::new());
                for (k, v) in entries {
                    let kv = self.eval(k, env)?;
                    let vv = self.eval(v, env)?;
                    self.map_set(&map, kv, vv)?;
                }
                Ok(Value::Map(map))
            }
            Expr::Range { .. } => {
                let items = self.eval_iter(e, env)?;
                Ok(Value::new_list(items))
            }

            Expr::IfElse { cond, then, els } => {
                let cv = self.eval(cond, env)?;
                if self.value_truthy(&cv)? {
                    self.eval(then, env)
                } else {
                    self.eval(els, env)
                }
            }

            Expr::ListComp {
                elem,
                var,
                iter,
                cond,
            } => {
                let items = self.eval_iter(iter, env)?;
                let mut out = Vec::new();
                let saved = env.get(var).cloned();
                for item in items {
                    store_var(env, var, item);
                    let keep = match cond {
                        Some(c) => {
                            let cv = self.eval(c, env)?;
                            self.value_truthy(&cv)?
                        }
                        None => true,
                    };
                    if keep {
                        out.push(self.eval(elem, env)?);
                    }
                }

                match saved {
                    Some(v) => {
                        store_var(env, var, v);
                    }
                    None => {
                        env.remove(var);
                    }
                }
                Ok(Value::new_list(out))
            }
            Expr::Deref(_) => {
                if let Some(acc) = crate::cabi::resolve_access(e, &self.cabi, &self.cur_types)? {
                    return self.interp_read_caccess(&acc, env);
                }
                Err(
                    "dereference '*' requires a typed pointer (*T); use mem.read_* for untyped ptr"
                        .into(),
                )
            }
            Expr::SizeOf(_) | Expr::AlignOf(_) | Expr::OffsetOf { .. } => {
                let v = crate::cabi::eval_layout_intrinsic(e, &self.cabi, &HashMap::new())?
                    .ok_or_else(|| "unresolved layout intrinsic".to_string())?;
                Ok(Value::Int(v))
            }
            Expr::Unary { op, expr } => {
                let v = self.eval(expr, env)?;
                if matches!(op, UnOp::Neg) {
                    if let Some(res) = self.call_dunder(v.clone(), "__neg__", Vec::new()) {
                        return res;
                    }
                }
                if matches!(op, UnOp::BitNot) {
                    if let Some(res) = self.call_dunder(v.clone(), "__bitnot__", Vec::new()) {
                        return res;
                    }
                }
                if matches!(op, UnOp::Not) && matches!(v, Value::Struct { .. }) {
                    return Ok(Value::Bool(!self.value_truthy(&v)?));
                }
                match (op, v) {
                    (UnOp::Neg, Value::Int(n)) => Ok(Value::Int(n.wrapping_neg())),
                    (UnOp::Neg, Value::Float(x)) => Ok(Value::Float(-x)),
                    (UnOp::Not, Value::Bool(b)) => Ok(Value::Bool(!b)),
                    (UnOp::BitNot, Value::Int(n)) => Ok(Value::Int(!n)),
                    _ => Err("bad operand to unary operator".into()),
                }
            }
            Expr::Binary { op, lhs, rhs } => {
                // `and`/`or` short-circuit: the rhs is not evaluated when the lhs
                // already decides the result. Both sides still go through strict
                // truthy(), so non-bool operands are an error rather than coerced.
                if *op == BinOp::Coalesce {
                    let l = self.eval(lhs, env)?;
                    if !matches!(l, Value::Nil) {
                        return Ok(l);
                    }
                    return self.eval(rhs, env);
                }
                if *op == BinOp::And {
                    let l = self.eval(lhs, env)?;
                    if !self.value_truthy(&l)? {
                        return Ok(Value::Bool(false));
                    }
                    let rv = self.eval(rhs, env)?;
                    return Ok(Value::Bool(self.value_truthy(&rv)?));
                }
                if *op == BinOp::Or {
                    let l = self.eval(lhs, env)?;
                    if self.value_truthy(&l)? {
                        return Ok(Value::Bool(true));
                    }
                    let rv = self.eval(rhs, env)?;
                    return Ok(Value::Bool(self.value_truthy(&rv)?));
                }
                let l = self.eval(lhs, env)?;
                let r = self.eval(rhs, env)?;
                if let Some(res) = self.try_binary_dunder(*op, &l, &r) {
                    return res;
                }
                self.binop(*op, l, r)
            }
            Expr::Index { obj, index } => {
                if let Some(acc) = crate::cabi::resolve_access(e, &self.cabi, &self.cur_types)? {
                    return self.interp_read_caccess(&acc, env);
                }
                let o = self.eval(obj, env)?;
                let i = self.eval(index, env)?;
                match (o, i) {
                    (Value::List(items), Value::Int(idx)) => {
                        let b = items.borrow();
                        let idx = idx as usize;
                        b.get(idx)
                            .cloned()
                            .ok_or_else(|| "index out of range".into())
                    }
                    (Value::Str(s), Value::Int(idx)) => {
                        let b = s.as_bytes();
                        let i = idx as usize;
                        // Byte semantics (matches asm/llvm runtime). Slicing
                        // a multibyte UTF-8 string mid-sequence yields an
                        // invalid-UTF-8 fragment; we store it raw so print
                        // emits the exact byte the runtime emits. Safe in
                        // practice: the only ops that touch UTF-8 validity
                        // are equality + concatenation, both byte-faithful.
                        b.get(i)
                            .map(|&byte| {
                                Value::Str(Rc::new(unsafe {
                                    String::from_utf8_unchecked(vec![byte])
                                }))
                            })
                            .ok_or_else(|| "index out of range".into())
                    }
                    (Value::Map(entries), key) => self
                        .map_get(&entries, &key)?
                        .ok_or_else(|| key_not_found(&key)),
                    (s @ Value::Struct { .. }, key) => {
                        if let Some(res) = self.call_dunder(s, "__getitem__", vec![key]) {
                            res
                        } else {
                            Err("bad index operation".into())
                        }
                    }
                    (Value::List(_), _) => Err("list index must be int".into()),
                    (Value::Str(_), _) => Err("string index must be int".into()),
                    _ => Err("bad index operation".into()),
                }
            }
            Expr::Slice { obj, lo, hi } => {
                let o = self.eval(obj, env)?;

                let lo = match lo {
                    None => None,
                    Some(e) => match self.eval(e, env)? {
                        Value::Int(n) => Some(n),
                        _ => return Err("slice bounds must be integers".into()),
                    },
                };
                let hi = match hi {
                    None => None,
                    Some(e) => match self.eval(e, env)? {
                        Value::Int(n) => Some(n),
                        _ => return Err("slice bounds must be integers".into()),
                    },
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
                        let sub = String::from_utf8_lossy(&bytes[a..z]).into_owned();
                        Ok(Value::Str(Rc::new(sub)))
                    }
                    _ => Err("can only slice a list or string".into()),
                }
            }
            Expr::Field { obj, name } => {
                if let Some(acc) = crate::cabi::resolve_access(e, &self.cabi, &self.cur_types)? {
                    return self.interp_read_caccess(&acc, env);
                }
                let o = self.eval(obj, env)?;
                match o {
                    Value::Struct { name: sname, fields } => {
                        let fs = fields.borrow();
                        fs.iter()
                            .find(|(k, _)| &**k == name.as_str())
                            .map(|(_, v)| v.clone())
                            .ok_or_else(|| no_field_error(&sname, &fs, name))
                    }
                    other => Err(format!("cannot read field '{}' on {}", name, other)),
                }
            }
            Expr::Method { obj, name, args } => {
                if let Expr::Ident(modname) = &**obj {
                    if crate::builtins::is_module(modname)
                        && !env.contains_key(modname)
                        && !self.globals.borrow().contains_key(modname)
                    {
                        if modname == "parallel" && name == "for_range" && args.len() == 4 {
                            let lo = match self.eval(&args[0], env)? {
                                Value::Int(n) => n,
                                _ => return Err("parallel.for_range: start must be int".into()),
                            };
                            let hi = match self.eval(&args[1], env)? {
                                Value::Int(n) => n,
                                _ => return Err("parallel.for_range: end must be int".into()),
                            };
                            let func = self.eval(&args[2], env)?;
                            let ctx_val = self.eval(&args[3], env)?;
                            if let Value::Func(def, caps) = func {
                                if lo < hi {
                                    let user_arity = def.params.len().saturating_sub(caps.len());
                                    let call_args = if user_arity >= 3 {
                                        vec![Value::Int(lo), Value::Int(hi), ctx_val]
                                    } else {
                                        vec![Value::Int(lo), Value::Int(hi)]
                                    };
                                    self.invoke_cap(&def, call_args, &caps)?;
                                }
                                return Ok(Value::Nil);
                            }
                            return Err("parallel.for_range: raw function pointers require native compilation".into());
                        }
                        let mut a = Vec::new();
                        for arg in args {
                            a.push(self.eval(arg, env)?);
                        }
                        return match crate::builtins::lookup(modname, name) {
                            Some(f) => {
                                if !crate::builtins::accepts_arity(modname, name, f.arity, a.len()) {
                                    return Err(format!(
                                        "{}.{}: arity mismatch: expected {}, got {}",
                                        modname,
                                        name,
                                        if modname == "cffi" && name == "callback" { "1 or 2".to_string() } else { f.arity.to_string() },
                                        a.len()
                                    ));
                                }
                                #[cfg(any(windows, unix))]
                                if modname == "cffi" && name == "call_raw" {
                                    let callback_context = self.callback_fork();
                                    let _cb_guard = crate::ffi::enter_interp_cb_scope(
                                        &callback_context as *const Self as *mut (),
                                        Self::interp_cb_dispatch,
                                    );
                                    return (f.eval)(&a);
                                }
                                (f.eval)(&a)
                            }
                            None => Err(crate::builtins::unknown_module_fn(modname, name)),
                        };
                    }
                }
                let recv = self.eval(obj, env)?;
                if let Value::List(ref items) = recv {
                    check_method_arity("list", name, args.len())?;
                    match name.as_str() {
                        "len" => return Ok(Value::Int(items.borrow().len() as i64)),
                        "push" => {
                            for a in args {
                                let v = self.eval(a, env)?;
                                items.borrow_mut().push(v);
                            }
                            return Ok(Value::Nil);
                        }
                        "reverse" => {
                            items.borrow_mut().reverse();
                            return Ok(Value::Nil);
                        }
                        "sort" => {
                            // Compare like the compiled backends' num_cmp:
                            // numbers numerically, strings lexicographically,
                            // anything else an error (not a silent 0.0
                            // coercion that scrambles order) (LANG-2).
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
                            return Ok(Value::Nil);
                        }
                        "pop" => {
                            return items
                                .borrow_mut()
                                .pop()
                                .ok_or_else(|| "pop from empty list".into());
                        }
                        "insert" => {
                            let idx = match self.eval(&args[0], env)? {
                                Value::Int(n) => n as usize,
                                _ => return Err("insert index must be int".into()),
                            };
                            let v = self.eval(&args[1], env)?;
                            let mut b = items.borrow_mut();
                            if idx > b.len() {
                                return Err("insert index out of range".into());
                            }
                            b.insert(idx, v);
                            return Ok(Value::Nil);
                        }
                        "contains" => {
                            let target = self.eval(&args[0], env)?;
                            let found = items.borrow().iter().any(|v| values_eq(v, &target));
                            return Ok(Value::Bool(found));
                        }
                        "index" => {
                            let target = self.eval(&args[0], env)?;
                            let idx = items
                                .borrow()
                                .iter()
                                .position(|v| values_eq(v, &target))
                                .map(|p| p as i64)
                                .unwrap_or(-1);
                            return Ok(Value::Int(idx));
                        }
                        "count" => {
                            let target = self.eval(&args[0], env)?;
                            let n = items
                                .borrow()
                                .iter()
                                .filter(|v| values_eq(v, &target))
                                .count() as i64;
                            return Ok(Value::Int(n));
                        }
                        "join" => {
                            let sep = match self.eval(&args[0], env)? {
                                Value::Str(s) => s.to_string(),
                                _ => return Err("join separator must be a string".into()),
                            };
                            let parts: Vec<String> =
                                items.borrow().iter().map(|v| format!("{}", v)).collect();
                            return Ok(Value::Str(Rc::new(parts.join(&sep))));
                        }
                        // Real list methods, not syntax-only rewrites: `.map` and
                        // `.filter` must work on any list value (parameter, field,
                        // return) and not just a syntactically list-like receiver
                        // (P3-03). Iterate a snapshot so a callback that mutates
                        // the receiver sees the same sequence `for` does.
                        "map" => {
                            let f = self.eval(&args[0], env)?;
                            let snapshot: Vec<Value> = items.borrow().clone();
                            let mut out = Vec::with_capacity(snapshot.len());
                            for v in snapshot {
                                out.push(self.call_value(f.clone(), vec![v])?);
                            }
                            return Ok(Value::new_list(out));
                        }
                        "filter" => {
                            let f = self.eval(&args[0], env)?;
                            let snapshot: Vec<Value> = items.borrow().clone();
                            let mut out = Vec::new();
                            for v in snapshot {
                                let keep = self.call_value(f.clone(), vec![v.clone()])?;
                                if self.value_truthy(&keep)? {
                                    out.push(v);
                                }
                            }
                            return Ok(Value::new_list(out));
                        }
                        "reduce" => {
                            let mut acc = self.eval(&args[0], env)?;
                            let f = self.eval(&args[1], env)?;
                            let snapshot: Vec<Value> = items.borrow().clone();
                            for v in snapshot {
                                acc = self.call_value(f.clone(), vec![acc, v])?;
                            }
                            return Ok(acc);
                        }
                        "flat_map" => {
                            let f = self.eval(&args[0], env)?;
                            let snapshot: Vec<Value> = items.borrow().clone();
                            let mut out = Vec::new();
                            for v in snapshot {
                                let r = self.call_value(f.clone(), vec![v])?;
                                match r {
                                    Value::List(sub) => out.extend(sub.borrow().iter().cloned()),
                                    other => out.push(other),
                                }
                            }
                            return Ok(Value::new_list(out));
                        }
                        "any" => {
                            let f = self.eval(&args[0], env)?;
                            let snapshot: Vec<Value> = items.borrow().clone();
                            for v in snapshot {
                                let b = self.call_value(f.clone(), vec![v])?;
                                if self.value_truthy(&b)? {
                                    return Ok(Value::Bool(true));
                                }
                            }
                            return Ok(Value::Bool(false));
                        }
                        "all" => {
                            let f = self.eval(&args[0], env)?;
                            let snapshot: Vec<Value> = items.borrow().clone();
                            for v in snapshot {
                                let b = self.call_value(f.clone(), vec![v])?;
                                if !self.value_truthy(&b)? {
                                    return Ok(Value::Bool(false));
                                }
                            }
                            return Ok(Value::Bool(true));
                        }
                        "sort_by" => {
                            let f = self.eval(&args[0], env)?;
                            let snapshot: Vec<Value> = items.borrow().clone();
                            let mut keyed = Vec::with_capacity(snapshot.len());
                            for v in snapshot {
                                let k = self.call_value(f.clone(), vec![v.clone()])?;
                                keyed.push((k, v));
                            }
                            let mut sort_err: Option<String> = None;
                            keyed.sort_by(|(ka, _), (kb, _)| match cmp_values(ka, kb) {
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
                            *items.borrow_mut() = keyed.into_iter().map(|(_, v)| v).collect();
                            return Ok(Value::Nil);
                        }
                        "chunk" => {
                            let sz = self.eval(&args[0], env)?;
                            return Self::list_chunk(&items.borrow(), &sz);
                        }
                        "group_by" => {
                            let f = self.eval(&args[0], env)?;
                            let snapshot: Vec<Value> = items.borrow().clone();
                            let mut map = LumenMap::default();
                            for v in snapshot {
                                let k = self.call_value(f.clone(), vec![v.clone()])?;
                                if let Some(Value::List(grp)) = map.get(&k) {
                                    grp.borrow_mut().push(v);
                                } else {
                                    map.set(k, Value::new_list(vec![v]));
                                }
                            }
                            return Ok(Value::new_map(map));
                        }
                        "zip" => {
                            let other = match self.eval(&args[0], env)? {
                                Value::List(o) => o,
                                _ => return Err("zip() arg must be list".into()),
                            };
                            return Ok(Self::list_zip(&items.borrow(), &other.borrow()));
                        }
                        "enumerate" => {
                            return Ok(Self::list_enumerate(&items.borrow()));
                        }
                        "copy" | "extend" | "clear" | "remove" => {
                            let mut vals = Vec::with_capacity(args.len());
                            for a in args {
                                vals.push(self.eval(a, env)?);
                            }
                            if let Some(v) = Self::vm_collection_method(&recv, name, &vals)? {
                                return Ok(v);
                            }
                        }
                        _ => {}
                    }
                }
                if let Value::Map(ref entries) = recv {
                    check_method_arity("map", name, args.len())?;
                    match name.as_str() {
                        "len" => return Ok(Value::Int(entries.borrow().len() as i64)),
                        "keys" => {
                            let ks = entries.borrow().keys();
                            return Ok(Value::new_list(ks));
                        }
                        "values" => {
                            let vs = entries.borrow().values();
                            return Ok(Value::new_list(vs));
                        }
                        "items" => {
                            let pairs: Vec<Value> = entries
                                .borrow()
                                .iter()
                                .map(|(k, v)| {
                                    Value::new_list(vec![k.clone(), v.clone()])
                                })
                                .collect();
                            return Ok(Value::new_list(pairs));
                        }
                        "has" => {
                            let key = self.eval(&args[0], env)?;
                            return Ok(Value::Bool(self.map_has(entries, &key)?));
                        }
                        "contains" => {
                            let key = self.eval(&args[0], env)?;
                            return Ok(Value::Bool(self.map_has(entries, &key)?));
                        }
                        "get" => {
                            let key = self.eval(&args[0], env)?;
                            let hit = self.map_get(entries, &key)?;
                            return match hit {
                                Some(v) => Ok(v),
                                None => {
                                    if args.len() > 1 {
                                        self.eval(&args[1], env)
                                    } else {
                                        Ok(Value::Nil)
                                    }
                                }
                            };
                        }
                        "remove" => {
                            let key = self.eval(&args[0], env)?;
                            let removed = self.map_remove(entries, &key)?;
                            return Ok(removed.unwrap_or(Value::Nil));
                        }
                        _ => {}
                    }
                }
                if let Value::Str(ref s) = recv {
                    check_method_arity("string", name, args.len())?;
                    match name.as_str() {
                        "len" => return Ok(Value::Int(s.len() as i64)),
                        // Bytes-everywhere string model: casing is ASCII-only,
                        // matching lumen_str_upper/lower in the C runtime
                        // (LB-12). Non-ASCII bytes pass through unchanged.
                        "upper" => return Ok(Value::Str(Rc::new(s.to_ascii_uppercase()))),
                        "lower" => return Ok(Value::Str(Rc::new(s.to_ascii_lowercase()))),
                        "trim" => {
                            let t =
                                s.trim_matches(|c| c == ' ' || c == '\t' || c == '\n' || c == '\r');
                            return Ok(Value::Str(Rc::new(t.to_string())));
                        }
                        "starts_with" => {
                            let pre = match self.eval(&args[0], env)? {
                                Value::Str(n) => n,
                                _ => return Err("starts_with arg must be a string".into()),
                            };
                            return Ok(Value::Bool(s.starts_with(&*pre)));
                        }
                        "ends_with" => {
                            let suf = match self.eval(&args[0], env)? {
                                Value::Str(n) => n,
                                _ => return Err("ends_with arg must be a string".into()),
                            };
                            return Ok(Value::Bool(s.ends_with(&*suf)));
                        }
                        "contains" => {
                            let needle = match self.eval(&args[0], env)? {
                                Value::Str(n) => n,
                                _ => return Err("contains arg must be a string".into()),
                            };
                            return Ok(Value::Bool(s.contains(&*needle)));
                        }
                        "split" => {
                            let sep = match self.eval(&args[0], env)? {
                                Value::Str(n) => n,
                                _ => return Err("split arg must be a string".into()),
                            };
                            let parts: Vec<Value> = if sep.is_empty() {
                                vec![Value::Str(Rc::new(s.to_string()))]
                            } else {
                                s.split(&*sep)
                                    .map(|p| Value::Str(Rc::new(p.to_string())))
                                    .collect()
                            };
                            return Ok(Value::new_list(parts));
                        }
                        "find" => {
                            let sub = match self.eval(&args[0], env)? {
                                Value::Str(n) => n,
                                _ => return Err("find arg must be a string".into()),
                            };

                            let idx = if sub.is_empty() {
                                0
                            } else {
                                s.find(&*sub).map(|i| i as i64).unwrap_or(-1)
                            };
                            return Ok(Value::Int(idx));
                        }
                        "replace" => {
                            let old = match self.eval(&args[0], env)? {
                                Value::Str(n) => n,
                                _ => return Err("replace arg must be a string".into()),
                            };
                            let new = match self.eval(&args[1], env)? {
                                Value::Str(n) => n,
                                _ => return Err("replace arg must be a string".into()),
                            };
                            let result = if old.is_empty() {
                                s.to_string()
                            } else {
                                s.replace(&*old, &new)
                            };
                            return Ok(Value::Str(Rc::new(result)));
                        }
                        "lstrip" => {
                            let t = s.trim_start_matches(|c| {
                                c == ' ' || c == '\t' || c == '\n' || c == '\r'
                            });
                            return Ok(Value::Str(Rc::new(t.to_string())));
                        }
                        "rstrip" => {
                            let t = s.trim_end_matches(|c| {
                                c == ' ' || c == '\t' || c == '\n' || c == '\r'
                            });
                            return Ok(Value::Str(Rc::new(t.to_string())));
                        }
                        "capitalize" => {
                            let mut out = String::with_capacity(s.len());
                            for (i, c) in s.chars().enumerate() {
                                if i == 0 {
                                    out.push(c.to_ascii_uppercase());
                                } else {
                                    out.push(c.to_ascii_lowercase());
                                }
                            }
                            return Ok(Value::Str(Rc::new(out)));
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
                            return Ok(Value::Str(Rc::new(out)));
                        }
                        "count" => {
                            let sub = match self.eval(&args[0], env)? {
                                Value::Str(n) => n,
                                _ => return Err("count arg must be a string".into()),
                            };
                            let n = if sub.is_empty() {
                                0
                            } else {
                                s.matches(&*sub).count() as i64
                            };
                            return Ok(Value::Int(n));
                        }
                        "rfind" => {
                            let sub = match self.eval(&args[0], env)? {
                                Value::Str(n) => n,
                                _ => return Err("rfind arg must be a string".into()),
                            };
                            let idx = if sub.is_empty() {
                                s.len() as i64
                            } else {
                                s.rfind(&*sub).map(|i| i as i64).unwrap_or(-1)
                            };
                            return Ok(Value::Int(idx));
                        }
                        "ljust" | "rjust" | "center" | "zfill" => {
                            let w = match self.eval(&args[0], env)? {
                                Value::Int(n) => n,
                                _ => return Err("pad width must be an int".into()),
                            };
                            let fill = if name == "zfill" { '0' } else { ' ' };
                            let len = s.len() as i64;
                            if w <= len {
                                return Ok(Value::Str(Rc::new(s.to_string())));
                            }
                            let pad = (w - len) as usize;
                            let (left, right) = match name.as_str() {
                                "ljust" => (0, pad),
                                "center" => (pad / 2, pad - pad / 2),
                                _ => (pad, 0), // rjust, zfill
                            };
                            let mut out = String::with_capacity(w as usize);
                            for _ in 0..left {
                                out.push(fill);
                            }
                            out.push_str(s);
                            for _ in 0..right {
                                out.push(fill);
                            }
                            return Ok(Value::Str(Rc::new(out)));
                        }
                        "join" => {
                            if let Value::List(items) = self.eval(&args[0], env)? {
                                let parts: Vec<String> =
                                    items.borrow().iter().map(|v| format!("{}", v)).collect();
                                return Ok(Value::Str(Rc::new(parts.join(s))));
                            }
                            return Err("join arg must be a list".into());
                        }
                        "repeat" => {
                            let n = match self.eval(&args[0], env)? {
                                Value::Int(n) => n,
                                _ => return Err("repeat arg must be an int".into()),
                            };
                            let count = n.max(0) as usize;
                            let mut out = String::with_capacity(s.len() * count);
                            for _ in 0..count {
                                out.push_str(s);
                            }
                            return Ok(Value::Str(Rc::new(out)));
                        }
                        "title" => {
                            let bytes = s.as_bytes();
                            // Bytes, not chars: only ASCII letters change, so
                            // the UTF-8 of other characters passes through.
                            let mut out: Vec<u8> = Vec::with_capacity(s.len());
                            let mut at_wstart = true;
                            for &b in bytes {
                                let is_ws = b == b' ' || b == b'\t' || b == b'\n' || b == b'\r';
                                let c = if at_wstart {
                                    if b.is_ascii_lowercase() {
                                        b - 32
                                    } else {
                                        b
                                    }
                                } else if b.is_ascii_uppercase() {
                                    b + 32
                                } else {
                                    b
                                };
                                out.push(c);
                                at_wstart = is_ws;
                            }
                            let out = String::from_utf8(out).expect("ASCII case change keeps UTF-8 valid");
                            return Ok(Value::Str(Rc::new(out)));
                        }
                        _ => {}
                    }
                }

                if let Value::Struct { name: sname, .. } = &recv {
                    if let Some(m) = self.method(sname, name) {
                        let mut argvals = vec![recv.clone()];
                        for a in args {
                            argvals.push(self.eval(a, env)?);
                        }
                        // Method defaults are padded after dispatch because the
                        // defaults pass cannot know the receiver type. Defaults
                        // are evaluated at the call site, matching free calls.
                        for p in m.params.iter().skip(argvals.len()) {
                            match &p.default {
                                Some(d) => argvals.push(self.eval(d, env)?),
                                None => break,
                            }
                        }
                        return self.invoke(&m, argvals);
                    }
                }
                Err(self.no_method_error(&recv, name))
            }
            Expr::Call { callee, args } => {
                let name = match &**callee {
                    Expr::Ident(n) => n.clone(),
                    other => {
                        let callee_val = self.eval(other, env)?;
                        let mut argvals = Vec::new();
                        for a in args {
                            argvals.push(self.eval(a, env)?);
                        }
                        if let Value::Func(def, captured) = callee_val {
                            return self.invoke_cap(&def, argvals, &captured);
                        }
                        if let Some(res) = self.call_dunder(callee_val, "__call__", argvals) {
                            return res;
                        }
                        return Err("attempted to call a non-function value".into());
                    }
                };
                let mut argvals = Vec::new();
                for a in args {
                    argvals.push(self.eval(a, env)?);
                }

                match name.as_str() {
                    "print" => {
                        let mut parts = Vec::with_capacity(argvals.len());
                        for v in &argvals {
                            parts.push(self.format_val(v, true, 0)?);
                        }
                        println!("{}", parts.join(" "));
                        return Ok(Value::Nil);
                    }
                    "len" => {
                        if let Some(Value::List(items)) = argvals.first() {
                            return Ok(Value::Int(items.borrow().len() as i64));
                        }
                        if let Some(Value::Map(entries)) = argvals.first() {
                            return Ok(Value::Int(entries.borrow().len() as i64));
                        }
                        if let Some(Value::Str(s)) = argvals.first() {
                            return Ok(Value::Int(s.len() as i64));
                        }
                        if let Some(s @ Value::Struct { .. }) = argvals.first() {
                            if let Some(res) = self.call_dunder(s.clone(), "__len__", Vec::new()) {
                                return match res? {
                                    Value::Int(n) => Ok(Value::Int(n)),
                                    _ => Err("__len__ must return int".into()),
                                };
                            }
                        }
                    }
                    "str" => {
                        let v = argvals.first().cloned().unwrap_or(Value::Nil);
                        let s = self.format_val(&v, true, 0)?;
                        return Ok(Value::Str(Rc::new(s)));
                    }
                    "int" => match argvals.first() {
                        // Saturate into full signed 64-bit i64 so all engines agree.
                        Some(Value::Float(x)) => {
                            let r = if x.is_nan() {
                                0
                            } else if *x >= 9223372036854775808.0 {
                                i64::MAX
                            } else if *x <= -9223372036854775808.0 {
                                i64::MIN
                            } else {
                                *x as i64
                            };
                            return Ok(Value::Int(r));
                        }
                        Some(Value::Int(n)) => return Ok(Value::Int(*n)),
                        Some(Value::Str(s)) => {
                            return Ok(Value::Int(
                                s.trim().parse().map_err(|_| "int() parse error")?,
                            ))
                        }
                        _ => {}
                    },
                    "float" => match argvals.first() {
                        Some(Value::Int(n)) => return Ok(Value::Float(*n as f64)),
                        Some(Value::Float(x)) => return Ok(Value::Float(*x)),
                        Some(Value::Str(s)) => {
                            return Ok(Value::Float(
                                s.trim().parse().map_err(|_| "float() parse error")?,
                            ))
                        }
                        _ => {}
                    },

                    "ord" => {
                        if let Some(Value::Str(s)) = argvals.first() {
                            let b = s.bytes().next().unwrap_or(0);
                            return Ok(Value::Int(b as i64));
                        }
                    }

                    "chr" => {
                        if let Some(Value::Int(n)) = argvals.first() {
                            let c = (*n as u8) as char;
                            return Ok(Value::Str(Rc::new(c.to_string())));
                        }
                    }

                    "is_digit" => {
                        if let Some(Value::Str(s)) = argvals.first() {
                            let d = s
                                .bytes()
                                .next()
                                .map(|b| b.is_ascii_digit())
                                .unwrap_or(false);
                            return Ok(Value::Bool(d));
                        }
                    }

                    "is_alpha" => {
                        if let Some(Value::Str(s)) = argvals.first() {
                            let a = s
                                .bytes()
                                .next()
                                .map(|b| b.is_ascii_alphabetic())
                                .unwrap_or(false);
                            return Ok(Value::Bool(a));
                        }
                    }

                    "is_space" => {
                        if let Some(Value::Str(s)) = argvals.first() {
                            let w = s
                                .bytes()
                                .next()
                                .map(|b| b.is_ascii_whitespace())
                                .unwrap_or(false);
                            return Ok(Value::Bool(w));
                        }
                    }

                    "input" => {
                        use std::io::Write;
                        if let Some(p) = argvals.first() {
                            print!("{}", p);
                            let _ = std::io::stdout().flush();
                        }
                        let mut line = String::new();
                        let n = std::io::stdin().read_line(&mut line).unwrap_or(0);
                        if n == 0 {
                            return Ok(Value::Nil);
                        }
                        let trimmed = line.trim_end_matches(['\n', '\r']).to_string();
                        return Ok(Value::Str(Rc::new(trimmed)));
                    }
                    "abs" => match argvals.first() {
                        Some(Value::Int(n)) => return Ok(Value::Int(n.wrapping_abs())),
                        Some(Value::Float(x)) => return Ok(Value::Float(x.abs())),
                        _ => {}
                    },
                    "likely" | "unlikely" => {
                        let v = argvals.first().ok_or_else(|| format!("{name}() expects 1 argument"))?;
                        return Ok(Value::Bool(self.value_truthy(v)?));
                    }
                    "round" => match argvals.first() {
                        Some(Value::Int(n)) => return Ok(Value::Int(*n)),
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
                            return Ok(Value::Int(r));
                        }
                        _ => {}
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
                        return Ok(Value::Str(Rc::new(t.to_string())));
                    }
                    "assert" => {
                        let ok = match argvals.first() {
                            Some(v) => self.value_truthy(v)?,
                            None => false,
                        };
                        if !ok {
                            return Err("assertion failed".into());
                        }
                        return Ok(Value::Nil);
                    }

                    "drop" => {
                        return Ok(Value::Nil);
                    }
                    "sum" | "min" | "max" => {
                        if let Some(Value::List(items)) = argvals.first() {
                            let items = items.borrow();
                            if name == "sum" {
                                let all_int = items.iter().all(|v| matches!(v, Value::Int(_)));
                                if all_int {
                                    let s = items.iter().fold(0i64, |sum, v| {
                                        let n = if let Value::Int(n) = v { *n } else { 0 };
                                        sum.wrapping_add(n)
                                    });
                                    return Ok(Value::Int(s));
                                }
                                let s: f64 = items.iter().map(num_of).sum();
                                return Ok(Value::Float(s));
                            }
                            if items.is_empty() {
                                return Err(format!("{}() of empty list", name));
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
                            return Ok(best);
                        }
                    }
                    "range" => {
                        return Self::eval_range_list(&argvals);
                    }
                    "enumerate" => {
                        if argvals.len() != 1 {
                            return Err("enumerate() expects 1 argument".into());
                        }
                        let Value::List(items) = &argvals[0] else {
                            return Err("enumerate() requires a list".into());
                        };
                        return Ok(Self::list_enumerate(&items.borrow()));
                    }
                    "zip" => {
                        if argvals.len() != 2 {
                            return Err("zip() expects 2 arguments".into());
                        }
                        let (Value::List(a), Value::List(b)) = (&argvals[0], &argvals[1]) else {
                            return Err("zip() arguments must be lists".into());
                        };
                        return Ok(Self::list_zip(&a.borrow(), &b.borrow()));
                    }
                    _ => {}
                }

                if let Some(sd) = self.structs.get(&name).cloned() {
                    if argvals.len() > sd.fields.len() {
                        return Err(format!(
                            "too many arguments for struct '{}': it has {} field(s) but {} were given",
                            name,
                            sd.fields.len(),
                            argvals.len()
                        ));
                    }
                    let names = self.field_names(&sd);
                    let mut fields_vec: Vec<(Rc<str>, Value)> = Vec::with_capacity(names.len());
                    for (i, f) in names.iter().enumerate() {
                        fields_vec.push((f.clone(), argvals.get(i).cloned().unwrap_or(Value::Nil)));
                    }
                    return Ok(Value::new_struct(
                        self.rc_name(&name),
                        fields_vec,
                        crate::cycles::struct_may_hold_containers(&sd),
                    ));
                }

                if self.externs.contains_key(&name) {
                    if let Some((_, _, ef)) = self.externs.get(&name) {
                        if ef.is_variadic {
                            if argvals.len() < ef.params.len() {
                                return Err(format!(
                                    "{}: arity mismatch: expected at least {}, got {}",
                                    name,
                                    ef.params.len(),
                                    argvals.len()
                                ));
                            }
                        } else if argvals.len() != ef.params.len() {
                            return Err(format!(
                                "{}: arity mismatch: expected {}, got {}",
                                name,
                                ef.params.len(),
                                argvals.len()
                            ));
                        }
                    }
                    return self.call_extern(&name, &argvals);
                }

                if let Some(val) = env.get(&name).cloned() {
                    if let Value::Func(def, captured) = val {
                        return self.invoke_cap(&def, argvals, &captured);
                    }
                    if let Some(res) = self.call_dunder(val, "__call__", argvals.clone()) {
                        return res;
                    }
                }

                if let Some(f) = self.funcs.get(&name).cloned() {
                    return self.invoke(&f, argvals);
                }

                let global_val = { self.globals.borrow().get(&name).cloned() };
                if let Some(val) = global_val {
                    if let Value::Func(def, captured) = val {
                        return self.invoke_cap(&def, argvals, &captured);
                    }
                    if let Some(res) = self.call_dunder(val, "__call__", argvals.clone()) {
                        return res;
                    }
                }
                Err(format!("undefined function: {}", name))
            }
            Expr::NamedCall { callee, args } => {
                let name = match &**callee {
                    Expr::Ident(n) => n.clone(),
                    _ => return Err("named call requires a type name".into()),
                };
                let sd = self
                    .structs
                    .get(&name)
                    .cloned()
                    .ok_or_else(|| format!("no struct named '{}'", name))?;
                let mut provided: Vec<(String, Value)> = Vec::new();
                for (fname, fexpr) in args {
                    if !sd.fields.iter().any(|field| field.name == *fname) {
                        return Err(format!("no field '{}' on struct '{}'", fname, name));
                    }
                    if provided.iter().any(|(k, _)| k == fname) {
                        return Err(format!("duplicate field '{}' on struct '{}'", fname, name));
                    }
                    let v = self.eval(fexpr, env)?;
                    provided.push((fname.clone(), v));
                }

                let names = self.field_names(&sd);
                let mut fields_vec: Vec<(Rc<str>, Value)> = Vec::with_capacity(names.len());
                for f in names.iter() {
                    let v = provided
                        .iter()
                        .find(|(k, _)| k.as_str() == &**f)
                        .map(|(_, v)| v.clone())
                        .unwrap_or(Value::Nil);
                    fields_vec.push((f.clone(), v));
                }
                Ok(Value::new_struct(
                    self.rc_name(&name),
                    fields_vec,
                    crate::cycles::struct_may_hold_containers(&sd),
                ))
            }
            Expr::TypeApp { .. } => {
                Err("internal: unmonomorphized type application reached interpreter".into())
            }
        }
    }

    /// Field names of `sd` as shared strings, cached by struct name. A
    /// redefinition with different fields (a later REPL submission)
    /// replaces the cached entry.
    pub(crate) fn field_names(&self, sd: &StructDef) -> Rc<[Rc<str>]> {
        if let Some(f) = self.struct_fields.borrow().get(&sd.name) {
            if f.len() == sd.fields.len()
                && f.iter().zip(&sd.fields).all(|(a, b)| &**a == b.name.as_str())
            {
                return f.clone();
            }
        }
        let f: Rc<[Rc<str>]> = sd.fields.iter().map(|x| Rc::from(x.name.as_str())).collect();
        self.struct_fields.borrow_mut().insert(sd.name.clone(), f.clone());
        f
    }

    pub(crate) fn rc_name(&self, name: &str) -> Rc<str> {
        if let Some(n) = self.struct_names.borrow().get(name) {
            return n.clone();
        }
        let n: Rc<str> = Rc::from(name);
        self.struct_names.borrow_mut().insert(name.to_string(), n.clone());
        n
    }

    fn method(&self, sname: &str, mname: &str) -> Option<Rc<FnDef>> {
        self.methods.get(sname)?.get(mname).cloned()
    }

    fn has_method(&self, sname: &str, mname: &str) -> bool {
        self.methods.get(sname).is_some_and(|m| m.contains_key(mname))
    }

    fn invoke(&mut self, f: &FnDef, args: Vec<Value>) -> Result<Value, String> {
        if args.len() != f.params.len() {
            return Err(format!(
                "{}: arity mismatch: expected {}, got {}",
                f.name,
                f.params.len(),
                args.len()
            ));
        }
        // Bound non-tail recursion so runaway recursion surfaces as a normal
        // catchable error instead of aborting the process with a stack
        // overflow (ROB-2). Self tail-calls trampoline below and do NOT grow
        // this counter, so legitimate deep tail recursion is unaffected.
        if self.call_depth >= INTERP_CALL_DEPTH_LIMIT {
            return Err(format!(
                "recursion too deep (limit {})",
                INTERP_CALL_DEPTH_LIMIT
            ));
        }
        self.call_depth += 1;
        self.call_stack.push(f.name.clone());
        let r = self.invoke_inner(f, args);
        if r.is_err() && self.error_trace.is_empty() {
            self.error_trace = self.call_stack.iter().rev().cloned().collect();
        }
        self.call_stack.pop();
        self.call_depth -= 1;
        r
    }

    fn invoke_inner(&mut self, f: &FnDef, args: Vec<Value>) -> Result<Value, String> {
        let mut local: HashMap<String, Value> = HashMap::new();
        for (p, a) in f.params.iter().zip(args) {
            local.insert(p.name.clone(), a);
        }
        let mut frame_types = HashMap::new();
        for p in &f.params {
            if !matches!(p.ty, crate::ast::Type::Unknown) {
                frame_types.insert(p.name.clone(), p.ty.clone());
            }
        }
        let saved_types = std::mem::replace(&mut self.cur_types, frame_types);

        // Arm self tail-calls for plain functions only. Methods are excluded
        // (take() clears tail_fn) because dispatch there is not a simple self-jump.
        let saved = if f.is_method {
            self.tail_fn.take()
        } else {
            self.tail_fn.replace((f.name.clone(), f.params.len()))
        };
        // Trampoline: a TailCall rebinds params in place and loops instead of
        // recursing, so self-recursion uses O(1) Rust stack. This is the behavior
        // the native backend's tail-call lowering must match exactly.
        let result = loop {
            match self.exec_block(&f.body, &mut local) {
                Ok(Flow::TailCall(vals)) => {
                    local.clear();
                    for (p, a) in f.params.iter().zip(vals) {
                        local.insert(p.name.clone(), a);
                    }
                    self.cur_types.clear();
                    for p in &f.params {
                        if !matches!(p.ty, crate::ast::Type::Unknown) {
                            self.cur_types.insert(p.name.clone(), p.ty.clone());
                        }
                    }
                }
                Ok(Flow::Return(v)) => break Ok(v),
                Ok(_) => break Ok(Value::Nil),
                Err(e) => break Err(e),
            }
        };
        self.tail_fn = saved;
        self.cur_types = saved_types;
        result
    }

    fn invoke_cap(
        &mut self,
        f: &FnDef,
        args: Vec<Value>,
        captured: &Rc<Vec<Value>>,
    ) -> Result<Value, String> {
        let full_arity = captured.len() + args.len();
        if full_arity != f.params.len() {
            return Err(format!(
                "{}: arity mismatch: expected {}, got {}",
                f.name,
                f.params.len(),
                full_arity
            ));
        }
        // Same recursion bound as invoke (ROB-2); closures never trampoline.
        if self.call_depth >= INTERP_CALL_DEPTH_LIMIT {
            return Err(format!(
                "recursion too deep (limit {})",
                INTERP_CALL_DEPTH_LIMIT
            ));
        }
        self.call_depth += 1;
        self.call_stack.push(f.name.clone());
        let r = self.invoke_cap_inner(f, args, captured);
        if r.is_err() && self.error_trace.is_empty() {
            self.error_trace = self.call_stack.iter().rev().cloned().collect();
        }
        self.call_stack.pop();
        self.call_depth -= 1;
        r
    }

    fn invoke_cap_inner(
        &mut self,
        f: &FnDef,
        args: Vec<Value>,
        captured: &Rc<Vec<Value>>,
    ) -> Result<Value, String> {
        let mut local: HashMap<String, Value> = HashMap::new();
        // Captured values come first, then the call args, matching the order they
        // were collected in the Closure case above and how native lays out the frame.
        let full = captured.iter().cloned().chain(args);
        for (p, a) in f.params.iter().zip(full) {
            local.insert(p.name.clone(), a);
        }
        let mut frame_types = HashMap::new();
        for p in &f.params {
            if !matches!(p.ty, crate::ast::Type::Unknown) {
                frame_types.insert(p.name.clone(), p.ty.clone());
            }
        }
        let saved_types = std::mem::replace(&mut self.cur_types, frame_types);

        // No trampoline here: closures do not self tail-call, so clear tail_fn
        // for the duration so an inner `return f(...)` is not misread as one.
        let saved = self.tail_fn.take();
        let r = self.exec_block(&f.body, &mut local);
        self.tail_fn = saved;
        self.cur_types = saved_types;
        match r? {
            Flow::Return(v) => Ok(v),
            _ => Ok(Value::Nil),
        }
    }

    fn caccess_addr(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        env: &mut HashMap<String, Value>,
    ) -> Result<usize, String> {
        let bval = self.eval(&acc.base, env)?;
        let mut addr = match bval {
            Value::Int(n) => ((n as u64) & 0x0000_FFFF_FFFF_FFFF) as usize,
            // A repr(C) struct held by value (an extern result, or an export
            // argument) is a cbuf; access its storage, as native code does.
            Value::CBuf(ref b) => b.borrow_mut().as_mut_ptr() as usize,
            _ => return Err("typed pointer must hold an integer address".into()),
        };
        if addr == 0 {
            return Err("null pointer dereference".into());
        }
        let mut total_off: isize = acc.const_offset as isize;
        for (idx_e, stride) in &acc.dyn_terms {
            let idx = match self.eval(idx_e, env)? {
                Value::Int(n) => n as isize,
                _ => return Err("pointer/array index must be int".into()),
            };
            total_off = total_off.wrapping_add(idx.wrapping_mul(*stride as isize));
        }
        addr = ((addr as isize).wrapping_add(total_off)) as usize;
        Ok(addr)
    }

    fn interp_read_caccess(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        env: &mut HashMap<String, Value>,
    ) -> Result<Value, String> {
        use crate::cabi::CType;
        let addr = self.caccess_addr(acc, env)?;
        unsafe {
            macro_rules! rd {
                ($t:ty) => {
                    if acc.is_volatile {
                        std::ptr::read_volatile(addr as *const $t)
                    } else {
                        std::ptr::read_unaligned(addr as *const $t)
                    }
                };
            }
            if let Some((bit_pos, width)) = acc.bit_offset {
                let unit_bytes = if matches!(acc.ty, CType::Bool) {
                    1
                } else {
                    acc.ty.int_bytes()
                };
                let raw: u64 = match unit_bytes {
                    1 => rd!(u8) as u64,
                    2 => rd!(u16) as u64,
                    4 => rd!(u32) as u64,
                    _ => rd!(u64),
                };
                let mask = if width >= 64 {
                    u64::MAX
                } else {
                    (1u64 << width) - 1
                };
                let extracted = (raw >> bit_pos) & mask;
                if matches!(acc.ty, CType::Bool) {
                    return Ok(Value::Bool(extracted != 0));
                }
                let signed_v = if acc.ty.is_signed() && width > 0 && width < 64 {
                    let shift = 64 - width;
                    ((extracted << shift) as i64) >> shift
                } else {
                    extracted as i64
                };
                return Ok(Value::Int(signed_v));
            }
            Ok(match &acc.ty {
                CType::I8 => Value::Int(rd!(i8) as i64),
                CType::I16 => Value::Int(rd!(i16) as i64),
                CType::I32 => Value::Int(rd!(i32) as i64),
                CType::I64 => Value::Int(rd!(i64)),
                CType::U8 => Value::Int(rd!(u8) as i64),
                CType::U16 => Value::Int(rd!(u16) as i64),
                CType::U32 => Value::Int(rd!(u32) as i64),
                CType::U64 => Value::Int(rd!(u64) as i64),
                CType::F16 => Value::Float(crate::builtins::f16_bits_to_f32(rd!(u16)) as f64),
                CType::Bf16 => Value::Float(crate::builtins::bf16_bits_to_f32(rd!(u16)) as f64),
                CType::F32 => Value::Float(rd!(f32) as f64),
                CType::F64 => Value::Float(rd!(f64)),
                CType::Bool => Value::Bool(rd!(u8) != 0),
                CType::Ptr(_) | CType::FnPtr => {
                    let p = rd!(usize) as u64;
                    Value::Int(p as i64)
                }
                CType::Struct(_) | CType::Array(_, _) | CType::Slice(_) => {
                    return Err("cannot read C aggregate as scalar".into())
                }
            })
        }
    }

    fn interp_write_caccess(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        val: Value,
        env: &mut HashMap<String, Value>,
    ) -> Result<(), String> {
        use crate::cabi::CType;
        let addr = self.caccess_addr(acc, env)?;
        unsafe {
            macro_rules! wr {
                ($t:ty, $v:expr) => {
                    if acc.is_volatile {
                        std::ptr::write_volatile(addr as *mut $t, $v);
                    } else {
                        std::ptr::write_unaligned(addr as *mut $t, $v);
                    }
                };
            }
            if let Some((bit_pos, width)) = acc.bit_offset {
                let unit_bytes = if matches!(acc.ty, CType::Bool) {
                    1
                } else {
                    acc.ty.int_bytes()
                };
                let new_bits = if matches!(acc.ty, CType::Bool) {
                    if val.truthy()? { 1u64 } else { 0u64 }
                } else {
                    match &val {
                        Value::Int(n) => *n as u64,
                        Value::Bool(b) => *b as u64,
                        _ => return Err("expected int for C bitfield store".to_string()),
                    }
                };
                let cur: u64 = match unit_bytes {
                    1 => {
                        if acc.is_volatile {
                            std::ptr::read_volatile(addr as *const u8) as u64
                        } else {
                            std::ptr::read_unaligned(addr as *const u8) as u64
                        }
                    }
                    2 => {
                        if acc.is_volatile {
                            std::ptr::read_volatile(addr as *const u16) as u64
                        } else {
                            std::ptr::read_unaligned(addr as *const u16) as u64
                        }
                    }
                    4 => {
                        if acc.is_volatile {
                            std::ptr::read_volatile(addr as *const u32) as u64
                        } else {
                            std::ptr::read_unaligned(addr as *const u32) as u64
                        }
                    }
                    _ => {
                        if acc.is_volatile {
                            std::ptr::read_volatile(addr as *const u64)
                        } else {
                            std::ptr::read_unaligned(addr as *const u64)
                        }
                    }
                };
                let mask = if width >= 64 {
                    u64::MAX
                } else {
                    (1u64 << width) - 1
                };
                let shifted_mask = mask.wrapping_shl(bit_pos as u32);
                let updated = (cur & !shifted_mask) | ((new_bits & mask).wrapping_shl(bit_pos as u32));
                match unit_bytes {
                    1 => wr!(u8, updated as u8),
                    2 => wr!(u16, updated as u16),
                    4 => wr!(u32, updated as u32),
                    _ => wr!(u64, updated),
                }
                return Ok(());
            }
            let int_v = || match &val {
                Value::Int(n) => Ok(*n),
                _ => Err("expected int for C field/pointer store".to_string()),
            };
            let float_v = || match &val {
                Value::Float(f) => Ok(*f),
                Value::Int(n) => Ok(*n as f64),
                _ => Err("expected number for C float store".to_string()),
            };
            match &acc.ty {
                CType::I8 => wr!(i8, int_v()? as i8),
                CType::I16 => wr!(i16, int_v()? as i16),
                CType::I32 => wr!(i32, int_v()? as i32),
                CType::I64 => wr!(i64, int_v()?),
                CType::U8 => wr!(u8, int_v()? as u8),
                CType::U16 => wr!(u16, int_v()? as u16),
                CType::U32 => wr!(u32, int_v()? as u32),
                CType::U64 => wr!(u64, int_v()? as u64),
                CType::F16 => wr!(u16, crate::builtins::f32_to_f16_bits(float_v()? as f32)),
                CType::Bf16 => wr!(u16, crate::builtins::f32_to_bf16_bits(float_v()? as f32)),
                CType::F32 => wr!(f32, float_v()? as f32),
                CType::F64 => wr!(f64, float_v()?),
                CType::Bool => wr!(u8, if val.truthy()? { 1 } else { 0 }),
                CType::Ptr(_) | CType::FnPtr => {
                    let p = ((int_v()? as u64) & 0x0000_FFFF_FFFF_FFFF) as usize;
                    wr!(usize, p);
                }
                CType::Struct(_) | CType::Array(_, _) | CType::Slice(_) => {
                    return Err("cannot write C aggregate as scalar".into())
                }
            }
        }
        Ok(())
    }

    /// Call a first-class function value (named fn, lifted lambda, or closure,
    /// or a struct implementing `__call__`).
    fn call_value(&mut self, f: Value, args: Vec<Value>) -> Result<Value, String> {
        match f {
            Value::Func(def, captured) => {
                if captured.is_empty() {
                    self.invoke(&def, args)
                } else {
                    self.invoke_cap(&def, args, &captured)
                }
            }
            s @ Value::Struct { .. } => {
                if let Some(res) = self.call_dunder(s, "__call__", args) {
                    res
                } else {
                    Err("expected a function value".into())
                }
            }
            _ => Err("expected a function value".into()),
        }
    }

    fn value_truthy(&mut self, v: &Value) -> Result<bool, String> {
        match v {
            Value::Bool(b) => Ok(*b),
            Value::Nil => Ok(false),
            Value::Struct { .. } => {
                if let Some(res) = self.call_dunder(v.clone(), "__bool__", Vec::new()) {
                    match res? {
                        Value::Bool(b) => Ok(b),
                        _ => Err("__bool__ must return bool".into()),
                    }
                } else {
                    Err("condition must be a bool (Lumen has strict truthiness)".into())
                }
            }
            _ => Err("condition must be a bool (Lumen has strict truthiness)".into()),
        }
    }

    fn validate_map_key_hash(&mut self, k: &Value) -> Result<(), String> {
        if matches!(k, Value::Struct { .. }) {
            if let Some(res) = self.call_dunder(k.clone(), "__hash__", Vec::new()) {
                if !matches!(res?, Value::Int(_)) {
                    return Err("__hash__ must return int".into());
                }
            }
        }
        Ok(())
    }

    fn map_keys_eq(&mut self, a: &Value, b: &Value) -> Result<bool, String> {
        if matches!(a, Value::Struct { .. }) {
            if let Some(res) = self.call_dunder(a.clone(), "__eq__", vec![b.clone()]) {
                let rv = res?;
                return self.value_truthy(&rv);
            }
        }
        Ok(values_eq(a, b))
    }

    fn map_find_slot(&mut self, m: &Rc<RefCell<LumenMap>>, key: &Value) -> Result<Option<usize>, String> {
        self.validate_map_key_hash(key)?;
        if !matches!(key, Value::Struct { .. }) {
            return Ok(m.borrow().pos(key));
        }
        let cands = m.borrow().struct_keys();
        for (slot, k) in cands {
            if self.map_keys_eq(&k, key)? {
                return Ok(Some(slot));
            }
        }
        Ok(None)
    }

    fn map_get(&mut self, m: &Rc<RefCell<LumenMap>>, key: &Value) -> Result<Option<Value>, String> {
        Ok(match self.map_find_slot(m, key)? {
            Some(slot) => m.borrow().get_slot(slot),
            None => None,
        })
    }

    fn map_has(&mut self, m: &Rc<RefCell<LumenMap>>, key: &Value) -> Result<bool, String> {
        Ok(self.map_find_slot(m, key)?.is_some())
    }

    fn map_set(&mut self, m: &Rc<RefCell<LumenMap>>, key: Value, val: Value) -> Result<(), String> {
        if !matches!(key, Value::Struct { .. }) {
            m.borrow_mut().set(key, val);
            return Ok(());
        }
        let slot = self.map_find_slot(m, &key)?;
        m.borrow_mut().set_slot_or_push(slot, key, val);
        Ok(())
    }

    fn map_remove(&mut self, m: &Rc<RefCell<LumenMap>>, key: &Value) -> Result<Option<Value>, String> {
        if !matches!(key, Value::Struct { .. }) {
            return Ok(m.borrow_mut().remove(key));
        }
        Ok(match self.map_find_slot(m, key)? {
            Some(slot) => m.borrow_mut().remove_slot(slot),
            None => None,
        })
    }

    fn call_function(&mut self, name: &str, args: Vec<Value>) -> Result<Value, String> {
        let f = self
            .funcs
            .get(name)
            .cloned()
            .ok_or_else(|| format!("no function {}", name))?;
        self.invoke(&f, args)
    }

    fn value_in(&mut self, x: &Value, container: &Value) -> Result<bool, String> {
        match container {
            Value::List(items) => Ok(items.borrow().iter().any(|e| values_eq(e, x))),
            Value::Map(entries) => self.map_has(entries, x),
            Value::Str(hay) => match x {
                Value::Str(needle) => Ok(hay.contains(needle.as_str())),
                _ => Err("'in' on a string requires a string on the left".into()),
            },
            s @ Value::Struct { .. } => {
                if let Some(res) = self.call_dunder(s.clone(), "__contains__", vec![x.clone()]) {
                    let rv = res?;
                    self.value_truthy(&rv)
                } else {
                    Err("'in' requires a list, map, string, or __contains__ struct".into())
                }
            }
            _ => Err("'in' requires a list, map, or string on the right".into()),
        }
    }

    fn call_dunder(
        &mut self,
        recv: Value,
        method: &str,
        args: Vec<Value>,
    ) -> Option<Result<Value, String>> {
        let m = match &recv {
            Value::Struct { name, .. } => self.method(name, method)?,
            _ => return None,
        };
        let mut full = Vec::with_capacity(1 + args.len());
        full.push(recv);
        full.extend(args);
        Some(self.invoke(&m, full))
    }

    fn try_binary_dunder(
        &mut self,
        op: BinOp,
        l: &Value,
        r: &Value,
    ) -> Option<Result<Value, String>> {
        match op {
            BinOp::Add => self.call_dunder(l.clone(), "__add__", vec![r.clone()]),
            BinOp::Sub => self.call_dunder(l.clone(), "__sub__", vec![r.clone()]),
            BinOp::Mul => self.call_dunder(l.clone(), "__mul__", vec![r.clone()]),
            BinOp::Div => self.call_dunder(l.clone(), "__div__", vec![r.clone()]),
            BinOp::FloorDiv => self.call_dunder(l.clone(), "__floordiv__", vec![r.clone()]),
            BinOp::Mod => self.call_dunder(l.clone(), "__mod__", vec![r.clone()]),
            BinOp::Pow => self.call_dunder(l.clone(), "__pow__", vec![r.clone()]),
            BinOp::MatMul => self.call_dunder(l.clone(), "__matmul__", vec![r.clone()]),
            BinOp::BitAnd => self.call_dunder(l.clone(), "__bitand__", vec![r.clone()]),
            BinOp::BitOr => self.call_dunder(l.clone(), "__bitor__", vec![r.clone()]),
            BinOp::BitXor => self.call_dunder(l.clone(), "__bitxor__", vec![r.clone()]),
            BinOp::Shl => self.call_dunder(l.clone(), "__shl__", vec![r.clone()]),
            BinOp::Shr => self.call_dunder(l.clone(), "__shr__", vec![r.clone()]),
            BinOp::Eq => self.call_dunder(l.clone(), "__eq__", vec![r.clone()]).map(|res| {
                let rv = res?;
                Ok(Value::Bool(self.value_truthy(&rv)?))
            }),
            BinOp::Ne => {
                if let Some(res) = self.call_dunder(l.clone(), "__ne__", vec![r.clone()]) {
                    Some((|| {
                        let rv = res?;
                        Ok(Value::Bool(self.value_truthy(&rv)?))
                    })())
                } else {
                    self.call_dunder(l.clone(), "__eq__", vec![r.clone()]).map(|res| {
                        let rv = res?;
                        Ok(Value::Bool(!self.value_truthy(&rv)?))
                    })
                }
            }
            BinOp::Lt => self.call_dunder(l.clone(), "__lt__", vec![r.clone()]).map(|res| {
                let rv = res?;
                Ok(Value::Bool(self.value_truthy(&rv)?))
            }),
            BinOp::Gt => {
                if let Some(res) = self.call_dunder(l.clone(), "__gt__", vec![r.clone()]) {
                    Some((|| {
                        let rv = res?;
                        Ok(Value::Bool(self.value_truthy(&rv)?))
                    })())
                } else {
                    self.call_dunder(r.clone(), "__lt__", vec![l.clone()]).map(|res| {
                        let rv = res?;
                        Ok(Value::Bool(self.value_truthy(&rv)?))
                    })
                }
            }
            BinOp::Le => {
                if let Some(res) = self.call_dunder(l.clone(), "__le__", vec![r.clone()]) {
                    Some((|| {
                        let rv = res?;
                        Ok(Value::Bool(self.value_truthy(&rv)?))
                    })())
                } else {
                    self.call_dunder(r.clone(), "__lt__", vec![l.clone()]).map(|res| {
                        let rv = res?;
                        Ok(Value::Bool(!self.value_truthy(&rv)?))
                    })
                }
            }
            BinOp::Ge => {
                if let Some(res) = self.call_dunder(l.clone(), "__ge__", vec![r.clone()]) {
                    Some((|| {
                        let rv = res?;
                        Ok(Value::Bool(self.value_truthy(&rv)?))
                    })())
                } else {
                    self.call_dunder(l.clone(), "__lt__", vec![r.clone()]).map(|res| {
                        let rv = res?;
                        Ok(Value::Bool(!self.value_truthy(&rv)?))
                    })
                }
            }
            BinOp::In => self
                .call_dunder(r.clone(), "__contains__", vec![l.clone()])
                .map(|res| {
                    let rv = res?;
                    Ok(Value::Bool(self.value_truthy(&rv)?))
                }),
            BinOp::NotIn => self
                .call_dunder(r.clone(), "__contains__", vec![l.clone()])
                .map(|res| {
                    let rv = res?;
                    Ok(Value::Bool(!self.value_truthy(&rv)?))
                }),
            _ => None,
        }
    }

    fn format_val(&mut self, v: &Value, top: bool, depth: u32) -> Result<String, String> {
        if depth >= Value::REPR_DEPTH_LIMIT {
            return Ok("...".to_string());
        }
        match v {
            Value::Str(s) => {
                if top {
                    Ok(s.as_ref().clone())
                } else {
                    Ok(format!("\"{}\"", s))
                }
            }
            Value::List(items) => {
                let snap = items.borrow().clone();
                let mut parts = Vec::with_capacity(snap.len());
                for item in &snap {
                    parts.push(self.format_val(item, false, depth + 1)?);
                }
                Ok(format!("[{}]", parts.join(", ")))
            }
            Value::Map(entries) => {
                let snap: Vec<(Value, Value)> = entries
                    .borrow()
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                let mut parts = Vec::with_capacity(snap.len());
                for (k, val) in &snap {
                    let ks = self.format_val(k, false, depth + 1)?;
                    let vs = self.format_val(val, false, depth + 1)?;
                    parts.push(format!("{ks}: {vs}"));
                }
                Ok(format!("{{{}}}", parts.join(", ")))
            }
            Value::Struct { name, fields } => {
                if !top {
                    if let Some(res) = self.call_dunder(v.clone(), "__repr__", Vec::new()) {
                        return match res? {
                            Value::Str(s) => Ok(s.as_ref().clone()),
                            _ => Err("__repr__ must return str".into()),
                        };
                    }
                }
                if let Some(res) = self.call_dunder(v.clone(), "__str__", Vec::new()) {
                    return match res? {
                        Value::Str(s) => Ok(s.as_ref().clone()),
                        _ => Err("__str__ must return str".into()),
                    };
                }
                let snap = fields.borrow().clone();
                let mut parts = Vec::with_capacity(snap.len());
                for (k, val) in &snap {
                    let vs = self.format_val(val, false, depth + 1)?;
                    parts.push(format!("{k}: {vs}"));
                }
                Ok(format!("{name}({})", parts.join(", ")))
            }
            other => Ok(format!("{}", other)),
        }
    }

    pub(crate) fn binop(&mut self, op: BinOp, l: Value, r: Value) -> Result<Value, String> {
        use Value::*;
        Ok(match (op, l, r) {
            // Integer arithmetic wraps to 48 bits (wrap48 after a 64-bit wrapping op).
            // 48 bits is the NaN-box payload width, so every result must round-trip
            // through it identically on the native side. Never use checked/native +.
            (BinOp::Add, Int(a), Int(b)) => Int(a.wrapping_add(b)),
            (BinOp::Sub, Int(a), Int(b)) => Int(a.wrapping_sub(b)),
            (BinOp::Mul, Int(a), Int(b)) => Int(a.wrapping_mul(b)),
            (BinOp::MatMul, _, _) => {
                return Err("operator '@' requires a struct implementing __matmul__".into());
            }

            (BinOp::Pow, Int(a), Int(b)) => {
                if b >= 0 {
                    let mut acc: i64 = 1;
                    let mut base = a;
                    let mut e = b;
                    while e > 0 {
                        if e & 1 == 1 {
                            acc = acc.wrapping_mul(base);
                        }
                        e >>= 1;
                        if e > 0 {
                            base = base.wrapping_mul(base);
                        }
                    }
                    Int(acc)
                } else {
                    Float((a as f64).powf(b as f64))
                }
            }
            (BinOp::Div, Int(a), Int(b)) => {
                if b == 0 {
                    return Err("division by zero".into());
                }
                Int(a.wrapping_div(b))
            }
            (BinOp::FloorDiv, Int(a), Int(b)) => {
                if b == 0 {
                    return Err("division by zero".into());
                }
                if a == i64::MIN && b == -1 {
                    Int(i64::MIN)
                } else {
                    let q = a / b;
                    let r = a % b;
                    Int(if r != 0 && ((a ^ b) < 0) { q - 1 } else { q })
                }
            }
            (BinOp::Mod, Int(a), Int(b)) => {
                if b == 0 {
                    return Err("modulo by zero".into());
                }
                Int(a.wrapping_rem(b))
            }
            (BinOp::Add, Float(a), Float(b)) => Float(a + b),
            (BinOp::Sub, Float(a), Float(b)) => Float(a - b),
            (BinOp::Mul, Float(a), Float(b)) => Float(a * b),
            (BinOp::Pow, Float(a), Float(b)) => Float(a.powf(b)),
            (BinOp::Div, Float(a), Float(b)) => Float(a / b),
            (BinOp::FloorDiv, Float(a), Float(b)) => Float((a / b).floor()),
            (BinOp::Mod, Float(a), Float(b)) => Float(a % b),

            (op, Int(a), Float(b)) => return self.binop(op, Float(a as f64), Float(b)),
            (op, Float(a), Int(b)) => return self.binop(op, Float(a), Float(b as f64)),
            (BinOp::Add, Str(a), Str(b)) => Str(Rc::new(format!("{}{}", a, b))),
            (BinOp::Eq, a, b) => Bool(values_eq(&a, &b)),
            (BinOp::Ne, a, b) => Bool(!values_eq(&a, &b)),

            (BinOp::In, x, c) => Bool(self.value_in(&x, &c)?),
            (BinOp::NotIn, x, c) => Bool(!self.value_in(&x, &c)?),
            (BinOp::Lt, Int(a), Int(b)) => Bool(a < b),
            (BinOp::Le, Int(a), Int(b)) => Bool(a <= b),
            (BinOp::Gt, Int(a), Int(b)) => Bool(a > b),
            (BinOp::Ge, Int(a), Int(b)) => Bool(a >= b),
            (BinOp::Lt, Float(a), Float(b)) => Bool(a < b),
            (BinOp::Le, Float(a), Float(b)) => Bool(a <= b),
            (BinOp::Gt, Float(a), Float(b)) => Bool(a > b),
            (BinOp::Ge, Float(a), Float(b)) => Bool(a >= b),

            (BinOp::Lt, Str(a), Str(b)) => Bool(a < b),
            (BinOp::Le, Str(a), Str(b)) => Bool(a <= b),
            (BinOp::Gt, Str(a), Str(b)) => Bool(a > b),
            (BinOp::Ge, Str(a), Str(b)) => Bool(a >= b),
            (BinOp::BitAnd, Int(a), Int(b)) => Int(a & b),
            (BinOp::BitOr, Int(a), Int(b)) => Int(a | b),
            (BinOp::BitXor, Int(a), Int(b)) => Int(a ^ b),
            (BinOp::Shl, Int(a), Int(b)) => {
                if b < 0 {
                    return Err("negative shift count".into());
                }
                if b >= 64 {
                    Int(0)
                } else {
                    Int(((a as u64) << (b as u32)) as i64)
                }
            }
            (BinOp::Shr, Int(a), Int(b)) => {
                if b < 0 {
                    return Err("negative shift count".into());
                }
                if b >= 64 {
                    Int(if a < 0 { -1 } else { 0 })
                } else {
                    Int(a >> (b as u32))
                }
            }
            (op, _, _) => return Err(format!("unsupported operands for {:?}", op)),
        })
    }

    #[cfg(any(windows, unix))]
    fn call_extern(&mut self, name: &str, args: &[Value]) -> Result<Value, String> {
        let (library, abi, function) = self.externs.get(name).cloned().unwrap();
        // Native code can call back while this interpreter is suspended. The
        // callback runner uses a forked engine, never a mutable alias of self.
        let cabi = self.cabi.clone();
        let callback_context = self.callback_fork();
        let _cb_guard = crate::ffi::enter_interp_cb_scope(
            &callback_context as *const Self as *mut (),
            Self::interp_cb_dispatch,
        );
        crate::ffi::call_dll_with_abi_and_cabi(
            &cabi,
            &abi,
            &(library, function),
            args,
        )
    }
    #[cfg(not(any(windows, unix)))]
    fn call_extern(&mut self, _name: &str, _args: &[Value]) -> Result<Value, String> {
        Err("FFI is not supported on this platform".into())
    }

    #[cfg(any(windows, unix))]
    fn interp_cb_dispatch(
        ctx: *mut (),
        fn_val: &Value,
        args: &[Value],
    ) -> Result<Value, String> {
        // SAFETY: each native boundary stores a pointer to a separate immutable
        // fork that outlives its scope guard. A fresh mutable execution state
        // is created for every callback, including nested callbacks.
        let template = unsafe { &*(ctx as *const Interp) };
        let mut callback_interp = template.callback_fork();
        callback_interp.eval_cb_value(fn_val, args)
    }

    #[cfg(any(windows, unix))]
    fn eval_cb_value(&mut self, fn_val: &Value, args: &[Value]) -> Result<Value, String> {
        self.call_value(fn_val.clone(), args.to_vec())
    }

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
                    return Err("index assignment out of range".into());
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
                        let parts: Vec<String> =
                            items.borrow().iter().map(|v| format!("{}", v)).collect();
                        Ok(Some(Value::Str(Rc::new(parts.join(sep)))))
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
                        let idx = if sub.is_empty() {
                            0
                        } else {
                            s.find(sub).map(|i| i as i64).unwrap_or(-1)
                        };
                        Ok(Some(Value::Int(idx)))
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
                        let parts: Vec<String> =
                            items.borrow().iter().map(|v| format!("{}", v)).collect();
                        Ok(Some(Value::Str(Rc::new(parts.join(s)))))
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

pub(crate) fn slice_bounds(lo: i64, hi: i64, len: usize) -> (usize, usize) {
    let n = len as i64;
    let norm = |i: i64| -> i64 {
        let i = if i < 0 { i + n } else { i };
        i.clamp(0, n)
    };
    let a = norm(lo);
    let z = norm(hi);
    if a >= z {
        (a as usize, a as usize)
    } else {
        (a as usize, z as usize)
    }
}

pub(crate) fn values_eq(a: &Value, b: &Value) -> bool {
    use Value::*;
    match (a, b) {
        (Int(x), Int(y)) => x == y,
        (Float(x), Float(y)) => x == y,
        // Int/float coercion matches scalar == and map-key unification AND the
        // compiled backends' vals_eq (lumen_rt.c), so [1].contains(1.0) is true
        // everywhere (LANG-3).
        (Int(x), Float(y)) => *x as f64 == *y,
        (Float(x), Int(y)) => *x == *y as f64,
        (Str(x), Str(y)) => x == y,
        (Bool(x), Bool(y)) => x == y,
        (Nil, Nil) => true,
        // Reference values compare by identity, like the native runtime's
        // vals_eq pointer check: `a == a` holds, and two separately built
        // lists with the same items are different values (LANG-01).
        (List(x), List(y)) => Rc::ptr_eq(x, y),
        (Map(x), Map(y)) => Rc::ptr_eq(x, y),
        (CBuf(x), CBuf(y)) => Rc::ptr_eq(x, y),
        (Struct { fields: x, .. }, Struct { fields: y, .. }) => Rc::ptr_eq(x, y),
        (Func(fx, cx), Func(fy, cy)) => Rc::ptr_eq(fx, fy) && Rc::ptr_eq(cx, cy),
        _ => false,
    }
}

pub(crate) fn num_of(v: &Value) -> f64 {
    match v {
        Value::Int(n) => *n as f64,
        Value::Float(x) => *x,
        _ => 0.0,
    }
}

// Total order for sort(): numbers (int/float mixed) numerically, strings
// lexicographically, anything else an error.
pub(crate) fn cmp_values(a: &Value, b: &Value) -> Result<std::cmp::Ordering, String> {
    use Value::*;
    match (a, b) {
        (Int(x), Int(y)) => Ok(x.cmp(y)),
        (Str(x), Str(y)) => Ok(x.cmp(y)),
        (Int(_) | Float(_), Int(_) | Float(_)) => {
            Ok(num_of(a).partial_cmp(&num_of(b)).unwrap_or(std::cmp::Ordering::Equal))
        }
        _ => Err("sort requires all numbers or all strings".into()),
    }
}

enum MethodArity {
    Exact(usize),
    Between(usize, usize),
    AtLeast(usize),
}

impl Interp {
    pub(crate) fn eval_range_list(argvals: &[Value]) -> Result<Value, String> {
        let (lo, hi, st) = match argvals {
            [Value::Int(n)] => (0i64, *n, 1i64),
            [Value::Int(a), Value::Int(b)] => (*a, *b, 1i64),
            [Value::Int(a), Value::Int(b), Value::Int(s)] => (*a, *b, *s),
            _ => return Err("range() takes 1, 2, or 3 ints".into()),
        };
        if st == 0 {
            return Err("range(): step must not be zero".into());
        }
        let len: u64 = if st > 0 && lo < hi {
            (lo.abs_diff(hi) - 1) / (st as u64) + 1
        } else if st < 0 && lo > hi {
            (lo.abs_diff(hi) - 1) / st.unsigned_abs() + 1
        } else {
            0
        };
        if len > MAX_RANGE_LEN as u64 {
            return Err(format!(
                "range too large ({len} elements; limit {MAX_RANGE_LEN}); use `for i in 0..n` for lazy iteration"
            ));
        }
        let mut out = Vec::with_capacity(len as usize);
        let mut cur = lo;
        while (st > 0 && cur < hi) || (st < 0 && cur > hi) {
            out.push(Value::Int(cur));
            cur = cur.wrapping_add(st);
        }
        Ok(Value::new_list(out))
    }

    pub(crate) fn list_chunk(items: &[Value], sz: &Value) -> Result<Value, String> {
        let Value::Int(n) = sz else {
            return Err("chunk: size must be int".into());
        };
        if *n <= 0 {
            return Err("chunk(): size must be > 0".into());
        }
        let step = *n as usize;
        let out: Vec<Value> = items
            .chunks(step)
            .map(|c| Value::new_list(c.to_vec()))
            .collect();
        Ok(Value::new_list(out))
    }

    pub(crate) fn list_zip(a: &[Value], b: &[Value]) -> Value {
        let out: Vec<Value> = a
            .iter()
            .zip(b.iter())
            .map(|(x, y)| Value::new_list(vec![x.clone(), y.clone()]))
            .collect();
        Value::new_list(out)
    }

    pub(crate) fn list_enumerate(items: &[Value]) -> Value {
        let out: Vec<Value> = items
            .iter()
            .enumerate()
            .map(|(i, v)| {
                Value::new_list(vec![
                    Value::Int(i as i64),
                    v.clone(),
                ])
            })
            .collect();
        Value::new_list(out)
    }
}

const LIST_METHODS: &[&str] = &[
    "all", "any", "chunk", "clear", "contains", "copy", "count", "enumerate", "extend", "filter",
    "flat_map", "group_by", "index", "insert", "join", "len", "map", "pop", "push", "reduce",
    "remove", "reverse", "sort", "sort_by", "zip",
];
const MAP_METHODS: &[&str] = &["contains", "get", "has", "items", "keys", "len", "remove", "values"];
const STR_METHODS: &[&str] = &[
    "capitalize", "center", "contains", "count", "ends_with", "find", "join", "len", "ljust",
    "lower", "lstrip", "repeat", "replace", "rfind", "rjust", "rstrip", "split", "starts_with",
    "swapcase", "title", "trim", "upper", "zfill",
];

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1; b.len() + 1];
        for (j, cb) in b.iter().enumerate() {
            let sub = prev[j] + usize::from(ca != *cb);
            cur[j + 1] = sub.min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        prev = cur;
    }
    prev[b.len()]
}

/// The closest name within a small edit distance, for "did you mean" hints.
/// Error for reading a missing map key: `key not found: "name"`. String
/// keys are quoted so `"1"` and `1` read differently. Shared with the VM and
/// matched by the native runtime.
pub(crate) fn key_not_found(key: &Value) -> String {
    match key {
        Value::Str(s) => format!("key not found: \"{}\"", s),
        other => format!("key not found: {}", other),
    }
}

/// Error for a missing struct field, naming the struct and the closest
/// existing field when one is near. Shared by the interpreter and the VM.
pub(crate) fn no_field_error(sname: &str, fields: &[(Rc<str>, Value)], fname: &str) -> String {
    match closest_name(fname, fields.iter().map(|(k, _)| &**k)) {
        Some(h) => format!("struct '{sname}' has no field '{fname}'; did you mean '{h}'?"),
        None => format!("struct '{sname}' has no field '{fname}'"),
    }
}

/// Machine type of a `static` whose native storage is narrower than the
/// hosted engines' i64/f64: stores wrap or round to it, as in native builds.
pub(crate) fn static_narrow_type(ty: &Type) -> Option<&'static str> {
    match ty {
        Type::Named(n) => match n.as_str() {
            "u8" => Some("u8"),
            "u16" => Some("u16"),
            "u32" => Some("u32"),
            "i8" => Some("i8"),
            "i16" => Some("i16"),
            "i32" => Some("i32"),
            "f32" => Some("f32"),
            _ => None,
        },
        _ => None,
    }
}

/// A value stored into a narrow `static`, wrapped or rounded to its type.
pub(crate) fn narrow_static(ty: &str, v: Value) -> Value {
    match (ty, v) {
        ("u8", Value::Int(i)) => Value::Int(i as u8 as i64),
        ("u16", Value::Int(i)) => Value::Int(i as u16 as i64),
        ("u32", Value::Int(i)) => Value::Int(i as u32 as i64),
        ("i8", Value::Int(i)) => Value::Int(i as i8 as i64),
        ("i16", Value::Int(i)) => Value::Int(i as i16 as i64),
        ("i32", Value::Int(i)) => Value::Int(i as i32 as i64),
        ("f32", Value::Float(f)) => Value::Float(f as f32 as f64),
        (_, v) => v,
    }
}

pub(crate) fn closest_name<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let limit = if name.len() <= 4 { 1 } else { 2 };
    candidates
        .into_iter()
        .map(|c| (edit_distance(name, c), c))
        .filter(|(d, _)| *d <= limit)
        .min()
        .map(|(_, c)| c)
}

/// Hint for a misspelled built-in list, map or string method.
pub(crate) fn builtin_method_hint(recv: &Value, name: &str) -> Option<&'static str> {
    let known: &[&'static str] = match recv {
        Value::List(_) => LIST_METHODS,
        Value::Map(_) => MAP_METHODS,
        Value::Str(_) => STR_METHODS,
        _ => return None,
    };
    closest_name(name, known.iter().copied())
}

impl Interp {
    /// "no method" error that names the receiver's type and, when one is
    /// close, the method the program probably meant (LANG-05).
    fn no_method_error(&self, recv: &Value, name: &str) -> String {
        let (kind, known): (String, Vec<&str>) = match recv {
            Value::List(_) => ("list".into(), LIST_METHODS.to_vec()),
            Value::Map(_) => ("map".into(), MAP_METHODS.to_vec()),
            Value::Str(_) => ("str".into(), STR_METHODS.to_vec()),
            Value::Struct { name: sname, .. } => (
                format!("struct '{}'", sname),
                self.methods
                    .get(&**sname)
                    .map(|m| m.keys().map(|k| k.as_str()).collect())
                    .unwrap_or_default(),
            ),
            Value::Int(_) => ("int".into(), Vec::new()),
            Value::Float(_) => ("float".into(), Vec::new()),
            Value::Bool(_) => ("bool".into(), Vec::new()),
            Value::Nil => ("nil".into(), Vec::new()),
            Value::Func(..) => ("function".into(), Vec::new()),
            Value::CBuf(_) => ("byte buffer".into(), Vec::new()),
        };
        let mut msg = format!("no method '{}' on {}", name, kind);
        if let Some(hint) = closest_name(name, known.iter().copied()) {
            msg.push_str(&format!("; did you mean '{}'?", hint));
        } else if matches!(recv, Value::Nil) {
            msg.push_str("; the value is nil (check an optional or a missing return)");
        }
        msg
    }
}

pub(crate) fn check_method_arity(receiver: &str, name: &str, got: usize) -> Result<(), String> {
    let expected = match receiver {
        "list" => match name {
            "len" | "reverse" | "sort" | "pop" | "enumerate" | "copy" | "clear" => Some(MethodArity::Exact(0)),
            "push" => Some(MethodArity::AtLeast(0)),
            "insert" | "reduce" => Some(MethodArity::Exact(2)),
            "contains" | "index" | "count" | "join" | "map" | "filter" | "flat_map" | "any"
            | "all" | "sort_by" | "chunk" | "group_by" | "zip" | "extend" | "remove" => Some(MethodArity::Exact(1)),
            _ => None,
        },
        "map" => match name {
            "len" | "keys" | "values" | "items" => Some(MethodArity::Exact(0)),
            "has" | "contains" | "remove" => Some(MethodArity::Exact(1)),
            "get" => Some(MethodArity::Between(1, 2)),
            _ => None,
        },
        "string" => match name {
            "len" | "upper" | "lower" | "trim" | "lstrip" | "rstrip" | "capitalize"
            | "swapcase" | "title" => Some(MethodArity::Exact(0)),
            "starts_with" | "ends_with" | "contains" | "split" | "find" | "count" | "rfind"
            | "ljust" | "rjust" | "center" | "zfill" | "join" | "repeat" => {
                Some(MethodArity::Exact(1))
            }
            "replace" => Some(MethodArity::Exact(2)),
            _ => None,
        },
        _ => None,
    };

    let valid = match expected {
        None => true,
        Some(MethodArity::Exact(n)) => got == n,
        Some(MethodArity::Between(lo, hi)) => (lo..=hi).contains(&got),
        Some(MethodArity::AtLeast(n)) => got >= n,
    };
    if valid {
        return Ok(());
    }

    let expected = match expected {
        Some(MethodArity::Exact(n)) => format!("{n}"),
        Some(MethodArity::Between(lo, hi)) => format!("{lo} or {hi}"),
        Some(MethodArity::AtLeast(n)) => format!("at least {n}"),
        None => unreachable!("invalid method arity was already accepted"),
    };
    Err(format!(
        "method '{name}' on {receiver} expects {expected} argument(s), got {got}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(windows, unix))]
    #[test]
    fn callback_fork_uses_distinct_execution_state_with_shared_globals() {
        let active = Interp::new();
        active.globals.borrow_mut().insert("probe".into(), Value::Int(1));
        let callback = active.callback_fork();

        assert_ne!(
            &active as *const Interp as usize,
            &callback as *const Interp as usize,
            "callback execution must not point at the suspended interpreter",
        );
        assert!(Rc::ptr_eq(&active.globals, &callback.globals));
        callback.globals.borrow_mut().insert("probe".into(), Value::Int(2));
        assert!(matches!(active.globals.borrow().get("probe"), Some(Value::Int(2))));
    }

    #[test]
    fn ordered_map_removal_keeps_other_slots_until_compaction() {
        let mut map = LumenMap::default();
        for i in 0..8 {
            map.set(Value::Int(i), Value::Int(i));
        }
        let last = Value::Int(7);
        let original_slot = map.pos(&last);
        for i in 0..3 {
            map.remove(&Value::Int(i));
            assert_eq!(map.pos(&last), original_slot);
        }
        assert!(matches!(map.pairs().first(), Some((Value::Int(3), _))));
        map.remove(&Value::Int(3));
        assert_eq!(map.pos(&last), Some(3));
        assert!(matches!(map.pairs().first(), Some((Value::Int(4), _))));
        map.set(Value::Float(7.0), Value::Int(42));
        assert!(matches!(
            map.pairs().last(),
            Some((Value::Int(7), Value::Int(42)))
        ));
        map.set(Value::Int(0), Value::Nil);
        assert!(matches!(
            map.pairs().last(),
            Some((Value::Int(0), Value::Nil))
        ));
        assert_eq!(map.pairs().len(), 5);
    }

    #[test]
    fn logical_operators_return_bool_and_short_circuit() {
        let mut interp = Interp::new();
        let mut env = HashMap::new();
        let and = Expr::Binary {
            op: BinOp::And,
            lhs: Box::new(Expr::Bool(true)),
            rhs: Box::new(Expr::Bool(false)),
        };
        let or = Expr::Binary {
            op: BinOp::Or,
            lhs: Box::new(Expr::Bool(false)),
            rhs: Box::new(Expr::Bool(true)),
        };
        assert!(matches!(
            interp.eval(&and, &mut env).unwrap(),
            Value::Bool(false)
        ));
        assert!(matches!(
            interp.eval(&or, &mut env).unwrap(),
            Value::Bool(true)
        ));

        let short = Expr::Binary {
            op: BinOp::And,
            lhs: Box::new(Expr::Bool(false)),
            rhs: Box::new(Expr::Ident("undefined".into())),
        };
        assert!(matches!(
            interp.eval(&short, &mut env).unwrap(),
            Value::Bool(false)
        ));
    }

    #[test]
    fn function_and_closure_calls_validate_arity() {
        let direct = crate::compile(
            "fn f(x):\n    return x\nfn main():\n    f(1, 2)\n",
            std::path::Path::new("."),
            false,
        )
        .unwrap();
        let err = Interp::new().run(&direct).unwrap_err();
        assert!(err.contains("arity"), "unexpected error: {err}");

        let closure = crate::compile(
            "fn main():\n    let f = fn(x): x\n    f(1, 2)\n",
            std::path::Path::new("."),
            false,
        )
        .unwrap();
        let err = Interp::new().run(&closure).unwrap_err();
        assert!(err.contains("arity"), "unexpected error: {err}");
    }

    #[test]
    fn indirect_captured_closure_calls_validate_language_arity() {
        let program = crate::compile(
            "fn make(x):\n    return fn(y): x + y\nfn main():\n    let f = make(1)\n    f()\n",
            std::path::Path::new("."),
            false,
        )
        .unwrap();
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Interp::new().run(&program)));
        assert!(result.is_ok(), "closure arity failure must not panic");
        let err = result.unwrap().unwrap_err();
        assert!(err.contains("arity"), "unexpected error: {err}");
    }

    #[test]
    fn receiver_methods_reject_invalid_arity_without_panicking() {
        let cases = [
            "fn main():\n    let xs = []\n    xs.insert()\n",
            "fn main():\n    let xs = []\n    xs.contains()\n",
            "fn main():\n    let xs = []\n    xs.len(1)\n",
            "fn main():\n    let m = {}\n    m.get()\n",
            "fn main():\n    let m = {}\n    m.get(1, 2, 3)\n",
            "fn main():\n    let s = \"\"\n    s.starts_with()\n",
            "fn main():\n    let s = \"\"\n    s.replace(\"\")\n",
            "fn main():\n    let s = \"\"\n    s.replace(\"\", \"\", \"\")\n",
            "fn main():\n    let s = \"\"\n    s.ljust()\n",
        ];
        for src in cases {
            let program = crate::compile(src, std::path::Path::new("."), false).unwrap();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                Interp::new().run(&program)
            }));
            assert!(result.is_ok(), "invalid method arity must not panic: {src}");
            assert!(
                result.unwrap().is_err(),
                "invalid method arity must fail: {src}"
            );
        }
    }
}
