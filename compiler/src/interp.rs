//! Tree-walking interpreter for Lumen, and the semantic reference for the
//! language. Whatever this file does, the native backend must reproduce
//! exactly: integer wrap at 48 bits, capture ordering, strict truthiness,
//! and the tail-call trampoline all have to stay byte-identical across both.

use crate::imports::source_name;
use crate::ast::*;
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::fmt;
use crate::lstr::LStr;
use std::rc::Rc;

mod statements;
mod expressions;
mod calls;
mod operators;
pub(crate) mod content_eq;
pub(crate) mod sequences;
mod struct_keys;
pub(crate) use struct_keys::MapHost;
pub(crate) use operators::{kind_name, unary_error};
pub(crate) mod iterate;
pub(crate) mod order;
mod string_methods;
mod vm_methods;
pub(crate) mod list_methods;
pub(crate) mod map_methods;
pub(crate) use string_methods::{is_string_method, string_method};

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
    Str(Rc<LStr>),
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
    // Only maps that hold struct keys have it.
    structs: Option<Box<struct_keys::StructIndex>>,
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

    pub(crate) fn get_slot(&self, slot: usize) -> Option<Value> {
        Some(self.entries.get(slot)?.as_ref()?.1.clone())
    }

    pub(crate) fn remove_slot(&mut self, slot: usize) -> Option<Value> {
        self.ordered_pairs.take();
        let (key, value) = self.entries[slot].take()?;
        if let Some(k) = map_key(&key) {
            self.index.remove(&k);
        }
        if let Some(structs) = &mut self.structs {
            structs.removed(slot);
        }
        self.integer_prefix = self.integer_prefix.min(slot);
        self.len -= 1;
        if self.len <= self.entries.len() / 2 {
            let mut next = 0;
            let mut old = 0;
            let mut moves = Vec::new();
            self.entries.retain(|entry| {
                old += 1;
                let Some((key, _)) = entry else { return false };
                if let Some(k) = map_key(key) {
                    *self.index.get_mut(&k).unwrap() = next;
                } else if matches!(key, Value::Struct { .. }) {
                    moves.push((old - 1, next));
                }
                next += 1;
                true
            });
            if let Some(structs) = &mut self.structs {
                structs.moved(&moves);
            }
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
            let is_struct = matches!(key, Value::Struct { .. });
            self.entries.push(Some((key, val)));
            self.len += 1;
            if is_struct {
                self.added_struct(end);
            }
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

    /// The next key of a loop over the map. `state` starts at 0 and holds the
    /// slot to go on from below a count that grows with each added or removed
    /// key. `lumen_iter_next` keeps the same state.
    pub(crate) fn next_key(&self, state: &mut i64) -> Result<Option<Value>, String> {
        let changes = (2 * self.entries.len() - self.len) as u32;
        let slot = *state as u32 as usize;
        if slot > 0 && changes != (*state >> 32) as u32 {
            return Err("the map changed its size during the loop; loop over its `.keys()` to add or remove meanwhile".into());
        }
        let rest = self.entries.get(slot..).unwrap_or_default();
        Ok(rest.iter().enumerate().find_map(|(i, entry)| {
            let (key, _) = entry.as_ref()?;
            *state = (i64::from(changes) << 32) | (slot + i + 1) as i64;
            Some(key.clone())
        }))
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
    pub(crate) fn text(s: impl Into<LStr>) -> Value {
        Value::Str(Rc::new(s.into()))
    }
    pub(crate) fn byte(b: u8) -> Value {
        Value::text(vec![b])
    }
    /// Appends what `print` writes for this value. A string keeps its bytes.
    pub(crate) fn write_to(&self, out: &mut Vec<u8>) {
        use std::io::Write;
        match self {
            Value::Str(s) => out.extend_from_slice(s.as_bytes()),
            Value::List(_) | Value::Map(_) | Value::Struct { .. } => out.extend_from_slice(self.repr().as_bytes()),
            other => {
                let _ = write!(out, "{other}");
            }
        }
    }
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
    Str(Rc<LStr>),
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
                let parts: Vec<LStr> = items.iter().map(|v| v.repr()).collect();
                write!(f, "{}", LStr::listing("[", &parts, "]"))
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
                write!(f, "<fn {}>", source_name(name))
            }
            Value::Struct { name, fields } => {
                let fields = fields.borrow();
                let parts: Vec<String> = fields
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k, v.repr()))
                    .collect();
                write!(f, "{}({})", source_name(name), parts.join(", "))
            }
            Value::CBuf(b) => write!(f, "<cbuf {}>", b.borrow().len()),
        }
    }
}

impl Value {
    fn repr(&self) -> LStr {
        // Cap recursion at this depth for any nested collection rendering.
        // A self-referential list/map/struct (e.g. xs.push(xs)) would otherwise
        // recurse until the stack overflows. Beyond the depth, render `...` -
        // matching Python's behavior on recursive container output.
        self.repr_depth(0)
    }

    // Depth-aware rendering: container elements are rendered with depth+1; at or
    // past the limit `[...]`/`{...}`/`Struct(...)` collapse to `...`.
    pub(crate) const REPR_DEPTH_LIMIT: u32 = 64;

    fn repr_depth(&self, depth: u32) -> LStr {
        if depth >= Self::REPR_DEPTH_LIMIT {
            return "...".into();
        }
        match self {
            Value::Str(s) => s.quoted(),
            Value::List(items) => {
                let items = items.borrow();
                let parts: Vec<LStr> = items.iter().map(|v| v.repr_depth(depth + 1)).collect();
                LStr::listing("[", &parts, "]")
            }
            Value::Map(entries) => {
                let entries = entries.borrow();
                let parts: Vec<LStr> = entries
                    .iter()
                    .map(|(k, v)| {
                        LStr::entry(k.repr_depth(depth + 1), &v.repr_depth(depth + 1))
                    })
                    .collect();
                LStr::listing("{", &parts, "}")
            }
            Value::Struct { name, fields } => {
                let fields = fields.borrow();
                let parts: Vec<LStr> = fields
                    .iter()
                    .map(|(k, v)| LStr::entry(k.as_bytes(), &v.repr_depth(depth + 1)))
                    .collect();
                LStr::listing(&format!("{}(", source_name(name)), &parts, ")")
            }
            other => other.to_string().into(),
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
    raised: crate::lstr::Raised,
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
            raised: Default::default(),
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
            raised: Default::default(),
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
        let shown = |n: &String| crate::srcmap::display_fn_name(n);
        if !self.error_trace.is_empty() {
            return self.error_trace.iter().map(shown).collect();
        }
        self.call_stack.iter().rev().map(shown).collect()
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

    /// The C access `e` describes, or None for an ordinary Lumen access. A
    /// by-value C variable that holds a Lumen value is an ordinary access.
    fn c_access(
        &self,
        e: &Expr,
        env: &HashMap<String, Value>,
    ) -> Result<Option<crate::cabi::ResolvedCAccess>, String> {
        let holds_c = |root: Option<&str>| root.and_then(|n| env.get(n)).map_or(true, crate::cabi::is_c_memory);
        match crate::cabi::resolve_access(e, &self.cabi, &self.cur_types) {
            Ok(acc) => Ok(acc.filter(|a| holds_c(a.by_value_root()))),
            // An inner step such as `p.w` in `p.w[0]` names a C aggregate, but
            // it is a plain field when `p` holds a Lumen value.
            Err(_) if !holds_c(crate::cabi::access_root(e)) => Ok(None),
            Err(msg) => Err(msg),
        }
    }

    fn caccess_addr(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        env: &mut HashMap<String, Value>,
    ) -> Result<usize, String> {
        let base = self.eval(&acc.base, env)?;
        let mut idx = Vec::with_capacity(acc.dyn_terms.len());
        for (idx_e, _) in &acc.dyn_terms {
            idx.push(match self.eval(idx_e, env)? {
                Value::Int(n) => n,
                _ => return Err("pointer/array index must be int".into()),
            });
        }
        crate::cabi::access_addr(&base, acc, &idx)
    }

    fn interp_read_caccess(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        env: &mut HashMap<String, Value>,
    ) -> Result<Value, String> {
        let addr = self.caccess_addr(acc, env)?;
        // SAFETY: typed C access is the language's unsafe memory surface; the
        // address comes from a typed pointer the program declared.
        unsafe { crate::cabi::read_resolved(addr, acc) }
    }

    fn interp_write_caccess(
        &mut self,
        acc: &crate::cabi::ResolvedCAccess,
        val: Value,
        env: &mut HashMap<String, Value>,
    ) -> Result<(), String> {
        let addr = self.caccess_addr(acc, env)?;
        // SAFETY: as in `interp_read_caccess`.
        unsafe { crate::cabi::write_resolved(addr, acc, val) }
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

/// The equality of map keys, where lists, maps and structs count by identity,
/// like `keys_eq` in the native runtime. `==` is `content_eq::equal`.
pub(crate) fn values_eq(a: &Value, b: &Value) -> bool {
    use Value::*;
    match (a, b) {
        (Int(x), Int(y)) => x == y,
        (Float(x), Float(y)) => x == y,
        // Int/float coercion matches scalar == and map-key unification AND the
        // compiled backends' keys_eq (lumen_rt.c), so [1].contains(1.0) is true
        // everywhere (LANG-3).
        (Int(x), Float(y)) => *x as f64 == *y,
        (Float(x), Int(y)) => *x == *y as f64,
        (Str(x), Str(y)) => x == y,
        (Bool(x), Bool(y)) => x == y,
        (Nil, Nil) => true,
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
        let items = (0..len as i64).map(|k| Value::Int(lo.wrapping_add(k.wrapping_mul(st))));
        Ok(Value::new_list(items.collect()))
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

/// The methods of lists, maps and strings. The language server compares its
/// own tables with these three.
pub const LIST_METHODS: &[&str] = &[
    "all", "any", "chunk", "clear", "contains", "copy", "count", "enumerate", "extend", "filter",
    "flat_map", "group_by", "index", "insert", "join", "len", "map", "pop", "push", "reduce",
    "remove", "reverse", "sort", "sort_by", "zip",
];
pub const MAP_METHODS: &[&str] = &[
    "clear", "contains", "copy", "get", "has", "items", "keys", "len", "pop", "remove", "setdefault", "update",
    "values",
];
pub const STR_METHODS: &[&str] = &[
    "capitalize", "center", "contains", "count", "ends_with", "find", "join", "len", "ljust",
    "lower", "lstrip", "repeat", "replace", "rfind", "rjust", "rstrip", "split", "starts_with",
    "swapcase", "title", "trim", "upper", "words", "zfill", "partition", "rpartition", "rsplit", "splitlines", "chars", "char_count",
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
    let sname = source_name(sname);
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
                format!("struct '{}'", source_name(sname)),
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

pub(crate) fn join_values(items: &[Value], sep: &[u8]) -> LStr {
    let mut cap = sep.len() * items.len().saturating_sub(1);
    for v in items {
        if let Value::Str(s) = v {
            cap += s.len();
        }
    }
    let mut out = Vec::with_capacity(cap);
    for (i, v) in items.iter().enumerate() {
        if i > 0 {
            out.extend_from_slice(sep);
        }
        v.write_to(&mut out);
    }
    out.into()
}

pub(crate) fn check_method_arity(receiver: &str, name: &str, got: usize) -> Result<(), String> {
    let expected = match receiver {
        "list" => match name {
            "len" | "reverse" | "sort" | "enumerate" | "copy" | "clear" => Some(MethodArity::Exact(0)),
            "pop" => Some(MethodArity::Between(0, 1)),
            "push" => Some(MethodArity::AtLeast(0)),
            "insert" | "reduce" => Some(MethodArity::Exact(2)),
            "contains" | "index" | "count" | "join" | "map" | "filter" | "flat_map" | "any"
            | "all" | "sort_by" | "chunk" | "group_by" | "zip" | "extend" | "remove" => Some(MethodArity::Exact(1)),
            _ => None,
        },
        "map" => match name {
            "len" | "keys" | "values" | "items" => Some(MethodArity::Exact(0)),
            "has" | "contains" | "remove" | "update" => Some(MethodArity::Exact(1)),
            "clear" | "copy" => Some(MethodArity::Exact(0)),
            "pop" => Some(MethodArity::Between(1, 2)),
            "setdefault" => Some(MethodArity::Exact(2)),
            "get" => Some(MethodArity::Between(1, 2)),
            _ => None,
        },
        "string" => match name {
            "len" | "upper" | "lower" | "trim" | "lstrip" | "rstrip" | "capitalize"
            | "swapcase" | "title" | "words" | "splitlines" | "chars" | "char_count" => Some(MethodArity::Exact(0)),
            "find" => Some(MethodArity::Between(1, 2)),
            "split" | "rsplit" => Some(MethodArity::Between(1, 2)),
            "starts_with" | "ends_with" | "contains" | "count" | "rfind" | "partition" | "rpartition"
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
