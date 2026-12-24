//! Same-thread callback slots for interpreted and VM execution.
//!
//! Callback code is reached only through statically compiled C ABI thunks.
//! The registry never creates executable memory. A callback pointer remains
//! valid as a thunk forever; freeing it deactivates its slot and quarantines
//! that slot before it may be reused.
use crate::interp::Value;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};
use std::thread::ThreadId;

pub type CallbackRunner = fn(*mut (), &Value, &[Value]) -> Result<Value, String>;
// The static callback pool is split by word ABI shape. Non-void callbacks
// have one shape per arity, with a parallel set for void returns. The x64
// register ABI lets integer, boolean, and pointer words share each thunk.
const SIGNATURE_CLASSES: usize = 18;
const SLOTS_PER_CLASS: usize = 64;
const TOTAL_SLOTS: usize = SIGNATURE_CLASSES * SLOTS_PER_CLASS;
const MAX_CALLBACK_DEPTH: usize = 64;
const VOID_CLASS_OFFSET: usize = 9;

#[derive(Clone)]
struct LocalRoot {
    generation: u64,
    engine_generation: u64,
    callable: Value,
    params: Vec<CallbackKind>,
    result: CallbackKind,
}

struct Slot {
    generation: u64,
    active: bool,
    owner_thread: Option<ThreadId>,
    engine_generation: u64,
    in_flight: usize,
    rejected_calls: std::sync::atomic::AtomicUsize,
    rejection_reason: Option<String>,
}

impl Slot {
    fn new() -> Self {
        Self {
            generation: 0,
            active: false,
            owner_thread: None,
            engine_generation: 0,
            in_flight: 0,
            rejected_calls: std::sync::atomic::AtomicUsize::new(0),
            rejection_reason: None,
        }
    }
}

struct Registry {
    slots: Vec<Slot>,
    free: [VecDeque<usize>; SIGNATURE_CLASSES],
    quarantine: [VecDeque<usize>; SIGNATURE_CLASSES],
}

impl Registry {
    fn new() -> Self {
        let slots = (0..TOTAL_SLOTS).map(|_| Slot::new()).collect::<Vec<_>>();
        let mut free: [VecDeque<usize>; SIGNATURE_CLASSES] =
            std::array::from_fn(|_| VecDeque::new());
        for (arity, slots) in free.iter_mut().enumerate() {
            for local in 0..SLOTS_PER_CLASS {
                slots.push_back(arity * SLOTS_PER_CLASS + local);
            }
        }
        Self {
            slots,
            free,
            quarantine: std::array::from_fn(|_| VecDeque::new()),
        }
    }

    fn allocate(&mut self, signature_class: usize, engine_generation: u64) -> Option<(usize, u64)> {
        // A native caller may retain any callback address indefinitely. Since
        // static thunks encode only their slot (not a generation), reusing an
        // address would let a stale pointer invoke a later registration.
        // Retired slots therefore remain quarantined for process lifetime.
        let index = self.free[signature_class].pop_front()?;
        let slot = &mut self.slots[index];
        slot.generation = slot.generation.wrapping_add(1).max(1);
        slot.active = true;
        slot.owner_thread = Some(std::thread::current().id());
        slot.engine_generation = engine_generation;
        slot.in_flight = 0;
        slot.rejected_calls
            .store(0, std::sync::atomic::Ordering::Relaxed);
        slot.rejection_reason = None;
        Some((index, slot.generation))
    }

    fn retire(&mut self, index: usize) {
        let slot = &mut self.slots[index];
        slot.active = false;
        if slot.in_flight == 0 {
            slot.owner_thread = None;
            self.quarantine[index / SLOTS_PER_CLASS].push_back(index);
        }
    }

    fn finish_call(&mut self, index: usize, generation: u64) {
        let Some(slot) = self.slots.get_mut(index) else {
            return;
        };
        if slot.generation != generation {
            return;
        }
        slot.in_flight = slot.in_flight.saturating_sub(1);
        if !slot.active && slot.in_flight == 0 {
            slot.owner_thread = None;
            self.quarantine[index / SLOTS_PER_CLASS].push_back(index);
        }
    }
}

fn registry() -> &'static Mutex<Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(Registry::new()))
}

thread_local! {
    static ROOTS: RefCell<Vec<Option<LocalRoot>>> = RefCell::new(vec![None; TOTAL_SLOTS]);
    #[allow(clippy::missing_const_for_thread_local)] // clippy 1.100 reports const initializers
    static CURRENT_ENGINE: Cell<u64> = const { Cell::new(0) };
    #[allow(clippy::missing_const_for_thread_local)] // clippy 1.100 reports const initializers
    static CURRENT_HOOK: Cell<Option<(*mut (), CallbackRunner, u64)>> = const { Cell::new(None) };
    #[allow(clippy::missing_const_for_thread_local)] // clippy 1.100 reports const initializers
    static CALLBACK_DEPTH: Cell<usize> = const { Cell::new(0) };
    #[allow(clippy::missing_const_for_thread_local)] // clippy 1.100 reports const initializers
    static EXTERN_CALL_DEPTH: Cell<usize> = const { Cell::new(0) };
    #[allow(clippy::missing_const_for_thread_local)] // clippy 1.100 reports const initializers
    static CALLBACK_ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
}

static NEXT_ENGINE_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub struct EngineGuard {
    generation: u64,
    previous: u64,
}

pub fn enter_engine() -> EngineGuard {
    let generation = NEXT_ENGINE_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let previous = CURRENT_ENGINE.with(|engine| {
        let previous = engine.get();
        engine.set(generation);
        previous
    });
    EngineGuard {
        generation,
        previous,
    }
}

impl Drop for EngineGuard {
    fn drop(&mut self) {
        invalidate_engine(self.generation);
        CURRENT_ENGINE.with(|engine| engine.set(self.previous));
    }
}

fn invalidate_engine(generation: u64) {
    let mut callback_pointers = Vec::new();
    if let Ok(mut reg) = registry().lock() {
        let mut retired = Vec::new();
        for (index, slot) in reg.slots.iter_mut().enumerate() {
            if slot.active && slot.engine_generation == generation {
                slot.active = false;
                callback_pointers.push(thunk_pointer(
                    index / SLOTS_PER_CLASS,
                    index % SLOTS_PER_CLASS,
                ));
                if slot.in_flight == 0 {
                    slot.owner_thread = None;
                    retired.push(index);
                }
            }
        }
        for index in retired {
            let signature_class = index / SLOTS_PER_CLASS;
            reg.quarantine[signature_class].push_back(index);
        }
    }
    ROOTS.with(|roots| {
        if let Ok(mut roots) = roots.try_borrow_mut() {
            for root in roots.iter_mut() {
                if root
                    .as_ref()
                    .is_some_and(|root| root.engine_generation == generation)
                {
                    *root = None;
                }
            }
        }
    });
    for pointer in callback_pointers {
        crate::ffi::release_callback_library_pins(pointer);
    }
}

pub struct HookGuard {
    previous: Option<(*mut (), CallbackRunner, u64)>,
}

pub fn enter_scope(ctx: *mut (), runner: CallbackRunner) -> HookGuard {
    let generation = CURRENT_ENGINE.with(Cell::get);
    let previous = CURRENT_HOOK.with(|hook| {
        let previous = hook.get();
        hook.set(Some((ctx, runner, generation)));
        previous
    });
    HookGuard { previous }
}

impl Drop for HookGuard {
    fn drop(&mut self) {
        CURRENT_HOOK.with(|hook| hook.set(self.previous));
    }
}

fn set_error(message: String) {
    CALLBACK_ERROR.with(|error| {
        if let Ok(mut error) = error.try_borrow_mut() {
            if error.is_none() {
                *error = Some(message);
            }
        }
    });
}

pub fn take_error() -> Option<String> {
    CALLBACK_ERROR.with(|error| error.borrow_mut().take())
}
pub fn clear_error() {
    CALLBACK_ERROR.with(|error| *error.borrow_mut() = None);
}

/// Clear callback errors once at the beginning of an outer native call.
/// Reentrant calls made by a Lumen callback share the outer call's error slot.
pub struct ExternCallGuard;

pub fn enter_extern_call() -> ExternCallGuard {
    EXTERN_CALL_DEPTH.with(|depth| {
        if depth.get() == 0 {
            clear_error();
        }
        depth.set(depth.get().saturating_add(1));
    });
    ExternCallGuard
}

impl Drop for ExternCallGuard {
    fn drop(&mut self) {
        EXTERN_CALL_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

pub struct CallbackStats {
    pub active: bool,
    pub in_flight: usize,
    pub rejected_calls: usize,
    pub rejection_reason: Option<String>,
}

pub fn stats(pointer: i64) -> Option<CallbackStats> {
    let index = find_slot(pointer as usize)?;
    let reg = registry().lock().ok()?;
    let slot = reg.slots.get(index)?;
    if slot.generation == 0 {
        return None;
    }
    Some(CallbackStats {
        active: slot.active,
        in_flight: slot.in_flight,
        rejected_calls: slot
            .rejected_calls
            .load(std::sync::atomic::Ordering::Relaxed),
        rejection_reason: slot.rejection_reason.clone(),
    })
}

pub fn free(pointer: i64) -> bool {
    let Some(index) = find_slot(pointer as usize) else {
        return false;
    };
    let thread = std::thread::current().id();
    let generation = {
        let Ok(mut reg) = registry().lock() else {
            return false;
        };
        let Some(slot) = reg.slots.get(index) else {
            return false;
        };
        if !slot.active || slot.owner_thread.as_ref() != Some(&thread) {
            return false;
        }
        let generation = slot.generation;
        reg.retire(index);
        generation
    };
    ROOTS.with(|roots| {
        if let Ok(mut roots) = roots.try_borrow_mut() {
            if roots[index]
                .as_ref()
                .is_some_and(|root| root.generation == generation)
            {
                roots[index] = None;
            }
        }
    });
    crate::ffi::release_callback_library_pins(pointer as usize);
    true
}

pub fn register(callable: Value, signature: Option<&str>) -> Result<Value, String> {
    let inferred = match &callable {
        // The first parameters of a closure hold what it captured.
        Value::Func(def, captures) => def.params.len() - captures.len(),
        _ => return Err("callback: argument must be a function".into()),
    };
    let engine_generation = CURRENT_ENGINE.with(Cell::get);
    if engine_generation == 0 {
        return Err("callback: registration requires a running interpreter or VM".into());
    }
    let (params, result) = match signature {
        Some(signature) => parse_signature(signature)?,
        None => (
            vec![
                CallbackKind::Integer {
                    bits: 64,
                    signed: true
                };
                inferred
            ],
            CallbackKind::Integer {
                bits: 64,
                signed: true,
            },
        ),
    };
    if params.len() != inferred {
        return Err(format!(
            "callback: signature has {} arguments but function accepts {inferred}",
            params.len()
        ));
    }
    let arity = params.len();
    if arity > 8 {
        return Err("callback: functions may accept at most 8 arguments".into());
    }
    let signature_class = callback_signature_class(&params, result).ok_or_else(|| {
        "callback: unsupported ABI signature; use integer, boolean, or pointer arguments and an integer, boolean, pointer, or void result".to_string()
    })?;
    let index = ROOTS.with(|roots| {
        let mut roots = roots.try_borrow_mut().map_err(|_| "callback: callback roots are busy")?;
        let (index, generation) = registry().lock().map_err(|_| "callback: callback registry is unavailable")?
            .allocate(signature_class, engine_generation).ok_or_else(|| {
                format!(
                    "callback: lifetime registration limit reached (64 callbacks) for {}; retired thunk addresses cannot be reused safely",
                    signature_class_name(signature_class)
                )
            })?;
        roots.get_mut(index).ok_or("callback: invalid slot")?
            .replace(LocalRoot { generation, engine_generation, callable, params, result });
        Ok::<usize, String>(index)
    })?;
    Ok(Value::Int(
        thunk_pointer(signature_class, index % SLOTS_PER_CLASS) as i64,
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CallbackKind {
    Integer { bits: u8, signed: bool },
    Pointer,
    Boolean,
    Void,
}

fn callback_signature_class(params: &[CallbackKind], result: CallbackKind) -> Option<usize> {
    if params.len() > 8
        || !params.iter().all(|param| {
            matches!(
                param,
                CallbackKind::Integer { .. } | CallbackKind::Pointer | CallbackKind::Boolean
            )
        })
    {
        return None;
    }
    match result {
        CallbackKind::Void => Some(VOID_CLASS_OFFSET + params.len()),
        CallbackKind::Integer { .. } | CallbackKind::Pointer | CallbackKind::Boolean => {
            Some(params.len())
        }
    }
}

fn signature_class_name(class: usize) -> &'static str {
    match class {
        0..=8 => {
            "integer, boolean, or pointer result with 0-8 integer, boolean, or pointer arguments"
        }
        9..=17 => "void result with 0-8 integer, boolean, or pointer arguments",
        _ => "unknown callback ABI signature",
    }
}

fn parse_signature(signature: &str) -> Result<(Vec<CallbackKind>, CallbackKind), String> {
    let signature = signature.trim();
    let open = signature
        .find('(')
        .ok_or("callback: signature must be result(arg, ...)")?;
    if !signature.ends_with(')') {
        return Err("callback: signature must end with ')'".into());
    }
    let result = parse_kind(signature[..open].trim(), true)?;
    let args = &signature[open + 1..signature.len() - 1];
    let params = if args.trim().is_empty() {
        Vec::new()
    } else {
        args.split(',')
            .map(|part| parse_kind(part.trim(), false))
            .collect::<Result<Vec<_>, _>>()?
    };
    Ok((params, result))
}

fn parse_kind(name: &str, result: bool) -> Result<CallbackKind, String> {
    match name {
        "void" | "nil" if result => Ok(CallbackKind::Void),
        "ptr" => Ok(CallbackKind::Pointer),
        "i8" | "c_schar" => Ok(CallbackKind::Integer {
            bits: 8,
            signed: true,
        }),
        "u8" | "c_uchar" => Ok(CallbackKind::Integer {
            bits: 8,
            signed: false,
        }),
        "i16" | "c_short" => Ok(CallbackKind::Integer {
            bits: 16,
            signed: true,
        }),
        "u16" | "c_ushort" => Ok(CallbackKind::Integer {
            bits: 16,
            signed: false,
        }),
        "i32" | "c_int" => Ok(CallbackKind::Integer {
            bits: 32,
            signed: true,
        }),
        "u32" | "c_uint" => Ok(CallbackKind::Integer {
            bits: 32,
            signed: false,
        }),
        "i64" | "int" | "isize" | "ssize_t" => Ok(CallbackKind::Integer {
            bits: 64,
            signed: true,
        }),
        "u64" | "usize" | "size_t" => Ok(CallbackKind::Integer {
            bits: 64,
            signed: false,
        }),
        "c_long" => Ok(CallbackKind::Integer {
            bits: if cfg!(windows) { 32 } else { 64 },
            signed: true,
        }),
        "c_ulong" => Ok(CallbackKind::Integer {
            bits: if cfg!(windows) { 32 } else { 64 },
            signed: false,
        }),
        "bool" => Ok(CallbackKind::Boolean),
        "f32" | "f64" | "float" | "double" | "c_float" | "c_double" => {
            Err("callback: floating-point callback signatures are unsupported".into())
        }
        _ => Err(format!("callback: unsupported signature type '{name}'")),
    }
}

struct InFlight {
    index: usize,
    generation: u64,
}
impl Drop for InFlight {
    fn drop(&mut self) {
        if let Ok(mut reg) = registry().lock() {
            reg.finish_call(self.index, self.generation);
        }
    }
}

struct DepthGuard;
impl Drop for DepthGuard {
    fn drop(&mut self) {
        CALLBACK_DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

fn dispatch(index: usize, args: &[i64]) -> i64 {
    let current_thread = std::thread::current().id();
    let (generation, engine_generation) = {
        let Ok(mut reg) = registry().lock() else {
            return 0;
        };
        let Some(slot) = reg.slots.get_mut(index) else {
            return 0;
        };
        if !slot.active {
            slot.rejected_calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            slot.rejection_reason =
                Some("callback slot is inactive or its engine has stopped".into());
            return 0;
        }
        if slot.owner_thread.as_ref() != Some(&current_thread) {
            slot.rejected_calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            slot.rejection_reason =
                Some("callback arrived on a thread other than its registration thread".into());
            return 0;
        }
        let engine_generation = CURRENT_ENGINE.with(Cell::get);
        if engine_generation == 0 || engine_generation != slot.engine_generation {
            slot.rejected_calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            slot.rejection_reason = Some("callback engine generation is no longer active".into());
            return 0;
        }
        slot.in_flight += 1;
        (slot.generation, slot.engine_generation)
    };
    let _in_flight = InFlight { index, generation };
    let depth_ok = CALLBACK_DEPTH.with(|depth| {
        if depth.get() >= MAX_CALLBACK_DEPTH {
            false
        } else {
            depth.set(depth.get() + 1);
            true
        }
    });
    if !depth_ok {
        set_error(format!(
            "callback: re-entry depth exceeded {MAX_CALLBACK_DEPTH}"
        ));
        return 0;
    }
    let _depth = DepthGuard;
    let root = ROOTS.with(|roots| {
        roots
            .try_borrow()
            .ok()?
            .get(index)?
            .as_ref()
            .filter(|root| {
                root.generation == generation && root.engine_generation == engine_generation
            })
            .cloned()
    });
    let Some(root) = root else {
        set_error("callback: registered function is no longer rooted".into());
        return 0;
    };
    let hook = CURRENT_HOOK.with(Cell::get);
    let Some((ctx, runner, hook_generation)) = hook else {
        set_error("callback: no active Lumen execution context".into());
        return 0;
    };
    if hook_generation != engine_generation {
        set_error("callback: callback engine context mismatch".into());
        return 0;
    }
    let values = args
        .iter()
        .copied()
        .zip(&root.params)
        .map(|(word, kind)| {
            if *kind == CallbackKind::Boolean {
                return Value::Bool((word as u8) != 0);
            }
            let normalized = match kind {
                CallbackKind::Integer { bits, signed } if *bits < 64 => {
                    let mask = (1u64 << *bits) - 1;
                    let value = (word as u64) & mask;
                    if *signed {
                        ((value << (64 - *bits)) as i64) >> (64 - *bits)
                    } else {
                        value as i64
                    }
                }
                _ => word,
            };
            Value::Int(normalized)
        })
        .collect::<Vec<_>>();
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        runner(ctx, &root.callable, &values)
    })) {
        Ok(Ok(Value::Int(value))) => normalize_result(value, root.result),
        Ok(Ok(Value::Bool(value))) => normalize_result(i64::from(value), root.result),
        Ok(Ok(Value::Nil)) if matches!(root.result, CallbackKind::Void | CallbackKind::Pointer) => {
            0
        }
        Ok(Ok(Value::Nil)) => {
            set_error("callback: returned nil for a non-void scalar signature".into());
            0
        }
        Ok(Ok(_)) if root.result == CallbackKind::Void => 0,
        Ok(Ok(_)) => {
            set_error(
                "callback: returned a value incompatible with its scalar or pointer signature"
                    .into(),
            );
            0
        }
        Ok(Err(error)) => {
            set_error(error);
            0
        }
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .map(|s| (*s).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "non-string Rust panic payload".to_string());
            set_error(format!("panic in callback: {message}"));
            0
        }
    }
}

/// Return the stable arity and return class encoded by a static callback thunk.
/// Retired thunk addresses keep their original class for stale-call handling.
pub fn raw_signature(pointer: i64) -> Option<(usize, bool)> {
    let index = find_slot(pointer as usize)?;
    let class = index / SLOTS_PER_CLASS;
    if class < VOID_CLASS_OFFSET {
        Some((class, false))
    } else {
        Some((class - VOID_CLASS_OFFSET, true))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RawCallbackResult {
    Word(i64),
    Void,
}

/// Invoke a callback through `cffi.call_raw` after its raw ABI class has been
/// validated against the requested return kind and argument count.
pub fn invoke_raw(pointer: i64, args: &[i64]) -> Option<RawCallbackResult> {
    let index = find_slot(pointer as usize)?;
    let result = dispatch(index, args);
    if index / SLOTS_PER_CLASS >= VOID_CLASS_OFFSET {
        Some(RawCallbackResult::Void)
    } else {
        Some(RawCallbackResult::Word(result))
    }
}

/// Pin every active callback against the explicit dynamic library used by a
/// raw call. Hold the registry lock until the association is recorded so a
/// concurrent callback_free cannot miss and leak the pin.
pub fn pin_active_callbacks_for_library(library_handle: i64) -> Result<(), String> {
    let reg = registry()
        .lock()
        .map_err(|_| "cffi.call_raw: callback registry is unavailable".to_string())?;
    let pointers = reg
        .slots
        .iter()
        .enumerate()
        .filter(|(_, slot)| slot.active)
        .map(|(index, _)| thunk_pointer(index / SLOTS_PER_CLASS, index % SLOTS_PER_CLASS))
        .collect::<Vec<_>>();
    crate::ffi::pin_callback_libraries(library_handle, &pointers)?;
    drop(reg);
    Ok(())
}

fn normalize_result(value: i64, kind: CallbackKind) -> i64 {
    match kind {
        CallbackKind::Boolean => i64::from(value != 0),
        CallbackKind::Integer { bits, signed } if bits < 64 => {
            let mask = (1u64 << bits) - 1;
            let value = (value as u64) & mask;
            if signed {
                ((value << (64 - bits)) as i64) >> (64 - bits)
            } else {
                value as i64
            }
        }
        _ => value,
    }
}

fn thunk_pointer(signature_class: usize, local: usize) -> usize {
    match signature_class {
        0 => THUNKS_0[local] as usize,
        1 => THUNKS_1[local] as usize,
        2 => THUNKS_2[local] as usize,
        3 => THUNKS_3[local] as usize,
        4 => THUNKS_4[local] as usize,
        5 => THUNKS_5[local] as usize,
        6 => THUNKS_6[local] as usize,
        7 => THUNKS_7[local] as usize,
        8 => THUNKS_8[local] as usize,
        9 => THUNKS_VOID_0[local] as usize,
        10 => THUNKS_VOID_1[local] as usize,
        11 => THUNKS_VOID_2[local] as usize,
        12 => THUNKS_VOID_3[local] as usize,
        13 => THUNKS_VOID_4[local] as usize,
        14 => THUNKS_VOID_5[local] as usize,
        15 => THUNKS_VOID_6[local] as usize,
        16 => THUNKS_VOID_7[local] as usize,
        17 => THUNKS_VOID_8[local] as usize,
        _ => 0,
    }
}

fn find_slot(pointer: usize) -> Option<usize> {
    for signature_class in 0..SIGNATURE_CLASSES {
        for local in 0..SLOTS_PER_CLASS {
            if thunk_pointer(signature_class, local) == pointer {
                return Some(signature_class * SLOTS_PER_CLASS + local);
            }
        }
    }
    None
}

macro_rules! indices {
    ($function:ident) => {
        [
            $function::<0>,
            $function::<1>,
            $function::<2>,
            $function::<3>,
            $function::<4>,
            $function::<5>,
            $function::<6>,
            $function::<7>,
            $function::<8>,
            $function::<9>,
            $function::<10>,
            $function::<11>,
            $function::<12>,
            $function::<13>,
            $function::<14>,
            $function::<15>,
            $function::<16>,
            $function::<17>,
            $function::<18>,
            $function::<19>,
            $function::<20>,
            $function::<21>,
            $function::<22>,
            $function::<23>,
            $function::<24>,
            $function::<25>,
            $function::<26>,
            $function::<27>,
            $function::<28>,
            $function::<29>,
            $function::<30>,
            $function::<31>,
            $function::<32>,
            $function::<33>,
            $function::<34>,
            $function::<35>,
            $function::<36>,
            $function::<37>,
            $function::<38>,
            $function::<39>,
            $function::<40>,
            $function::<41>,
            $function::<42>,
            $function::<43>,
            $function::<44>,
            $function::<45>,
            $function::<46>,
            $function::<47>,
            $function::<48>,
            $function::<49>,
            $function::<50>,
            $function::<51>,
            $function::<52>,
            $function::<53>,
            $function::<54>,
            $function::<55>,
            $function::<56>,
            $function::<57>,
            $function::<58>,
            $function::<59>,
            $function::<60>,
            $function::<61>,
            $function::<62>,
            $function::<63>,
        ]
    };
}

extern "C" fn thunk0<const I: usize>() -> i64 {
    dispatch(I, &[])
}
extern "C" fn thunk1<const I: usize>(a: i64) -> i64 {
    dispatch(I + SLOTS_PER_CLASS, &[a])
}
extern "C" fn thunk2<const I: usize>(a: i64, b: i64) -> i64 {
    dispatch(I + 2 * SLOTS_PER_CLASS, &[a, b])
}
extern "C" fn thunk3<const I: usize>(a: i64, b: i64, c: i64) -> i64 {
    dispatch(I + 3 * SLOTS_PER_CLASS, &[a, b, c])
}
extern "C" fn thunk4<const I: usize>(a: i64, b: i64, c: i64, d: i64) -> i64 {
    dispatch(I + 4 * SLOTS_PER_CLASS, &[a, b, c, d])
}
extern "C" fn thunk5<const I: usize>(a: i64, b: i64, c: i64, d: i64, e: i64) -> i64 {
    dispatch(I + 5 * SLOTS_PER_CLASS, &[a, b, c, d, e])
}
extern "C" fn thunk6<const I: usize>(a: i64, b: i64, c: i64, d: i64, e: i64, f: i64) -> i64 {
    dispatch(I + 6 * SLOTS_PER_CLASS, &[a, b, c, d, e, f])
}
extern "C" fn thunk7<const I: usize>(
    a: i64,
    b: i64,
    c: i64,
    d: i64,
    e: i64,
    f: i64,
    g: i64,
) -> i64 {
    dispatch(I + 7 * SLOTS_PER_CLASS, &[a, b, c, d, e, f, g])
}
extern "C" fn thunk8<const I: usize>(
    a: i64,
    b: i64,
    c: i64,
    d: i64,
    e: i64,
    f: i64,
    g: i64,
    h: i64,
) -> i64 {
    dispatch(I + 8 * SLOTS_PER_CLASS, &[a, b, c, d, e, f, g, h])
}

extern "C" fn thunk0_void<const I: usize>() {
    let _ = dispatch(I + 9 * SLOTS_PER_CLASS, &[]);
}
extern "C" fn thunk1_void<const I: usize>(a: i64) {
    let _ = dispatch(I + 10 * SLOTS_PER_CLASS, &[a]);
}
extern "C" fn thunk2_void<const I: usize>(a: i64, b: i64) {
    let _ = dispatch(I + 11 * SLOTS_PER_CLASS, &[a, b]);
}
extern "C" fn thunk3_void<const I: usize>(a: i64, b: i64, c: i64) {
    let _ = dispatch(I + 12 * SLOTS_PER_CLASS, &[a, b, c]);
}
extern "C" fn thunk4_void<const I: usize>(a: i64, b: i64, c: i64, d: i64) {
    let _ = dispatch(I + 13 * SLOTS_PER_CLASS, &[a, b, c, d]);
}
extern "C" fn thunk5_void<const I: usize>(a: i64, b: i64, c: i64, d: i64, e: i64) {
    let _ = dispatch(I + 14 * SLOTS_PER_CLASS, &[a, b, c, d, e]);
}
extern "C" fn thunk6_void<const I: usize>(a: i64, b: i64, c: i64, d: i64, e: i64, f: i64) {
    let _ = dispatch(I + 15 * SLOTS_PER_CLASS, &[a, b, c, d, e, f]);
}
extern "C" fn thunk7_void<const I: usize>(a: i64, b: i64, c: i64, d: i64, e: i64, f: i64, g: i64) {
    let _ = dispatch(I + 16 * SLOTS_PER_CLASS, &[a, b, c, d, e, f, g]);
}
extern "C" fn thunk8_void<const I: usize>(
    a: i64,
    b: i64,
    c: i64,
    d: i64,
    e: i64,
    f: i64,
    g: i64,
    h: i64,
) {
    let _ = dispatch(I + 17 * SLOTS_PER_CLASS, &[a, b, c, d, e, f, g, h]);
}

static THUNKS_0: [extern "C" fn() -> i64; SLOTS_PER_CLASS] = indices!(thunk0);
static THUNKS_1: [extern "C" fn(i64) -> i64; SLOTS_PER_CLASS] = indices!(thunk1);
static THUNKS_2: [extern "C" fn(i64, i64) -> i64; SLOTS_PER_CLASS] = indices!(thunk2);
static THUNKS_3: [extern "C" fn(i64, i64, i64) -> i64; SLOTS_PER_CLASS] = indices!(thunk3);
static THUNKS_4: [extern "C" fn(i64, i64, i64, i64) -> i64; SLOTS_PER_CLASS] = indices!(thunk4);
static THUNKS_5: [extern "C" fn(i64, i64, i64, i64, i64) -> i64; SLOTS_PER_CLASS] =
    indices!(thunk5);
static THUNKS_6: [extern "C" fn(i64, i64, i64, i64, i64, i64) -> i64; SLOTS_PER_CLASS] =
    indices!(thunk6);
static THUNKS_7: [extern "C" fn(i64, i64, i64, i64, i64, i64, i64) -> i64; SLOTS_PER_CLASS] =
    indices!(thunk7);
static THUNKS_8: [extern "C" fn(i64, i64, i64, i64, i64, i64, i64, i64) -> i64; SLOTS_PER_CLASS] =
    indices!(thunk8);
static THUNKS_VOID_0: [extern "C" fn(); SLOTS_PER_CLASS] = indices!(thunk0_void);
static THUNKS_VOID_1: [extern "C" fn(i64); SLOTS_PER_CLASS] = indices!(thunk1_void);
static THUNKS_VOID_2: [extern "C" fn(i64, i64); SLOTS_PER_CLASS] = indices!(thunk2_void);
static THUNKS_VOID_3: [extern "C" fn(i64, i64, i64); SLOTS_PER_CLASS] = indices!(thunk3_void);
static THUNKS_VOID_4: [extern "C" fn(i64, i64, i64, i64); SLOTS_PER_CLASS] = indices!(thunk4_void);
static THUNKS_VOID_5: [extern "C" fn(i64, i64, i64, i64, i64); SLOTS_PER_CLASS] =
    indices!(thunk5_void);
static THUNKS_VOID_6: [extern "C" fn(i64, i64, i64, i64, i64, i64); SLOTS_PER_CLASS] =
    indices!(thunk6_void);
static THUNKS_VOID_7: [extern "C" fn(i64, i64, i64, i64, i64, i64, i64); SLOTS_PER_CLASS] =
    indices!(thunk7_void);
static THUNKS_VOID_8: [extern "C" fn(i64, i64, i64, i64, i64, i64, i64, i64); SLOTS_PER_CLASS] =
    indices!(thunk8_void);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_parser_accepts_integer_pointer_and_void_contracts() {
        let (params, result) = parse_signature("i32(ptr, u64, c_long)").unwrap();
        assert_eq!(
            params,
            vec![
                CallbackKind::Pointer,
                CallbackKind::Integer {
                    bits: 64,
                    signed: false
                },
                CallbackKind::Integer {
                    bits: if cfg!(windows) { 32 } else { 64 },
                    signed: true
                }
            ]
        );
        assert_eq!(
            result,
            CallbackKind::Integer {
                bits: 32,
                signed: true
            }
        );
        assert_eq!(
            parse_signature("i8(u8, i8, ptr, bool)").unwrap(),
            (
                vec![
                    CallbackKind::Integer {
                        bits: 8,
                        signed: false
                    },
                    CallbackKind::Integer {
                        bits: 8,
                        signed: true
                    },
                    CallbackKind::Pointer,
                    CallbackKind::Boolean
                ],
                CallbackKind::Integer {
                    bits: 8,
                    signed: true
                }
            )
        );
        assert_eq!(
            parse_signature("void(c_uchar, c_short, c_ulong)")
                .unwrap()
                .1,
            CallbackKind::Void
        );
        assert_eq!(
            parse_signature("void()").unwrap(),
            (Vec::new(), CallbackKind::Void)
        );
        assert!(parse_signature("f64(i32)")
            .unwrap_err()
            .contains("floating-point"));
        assert!(parse_signature("i32(f64)")
            .unwrap_err()
            .contains("floating-point"));
    }

    #[test]
    fn static_word_thunks_accept_supported_integer_and_pointer_shapes() {
        let i64_type = CallbackKind::Integer {
            bits: 64,
            signed: true,
        };
        let i32_type = CallbackKind::Integer {
            bits: 32,
            signed: true,
        };
        assert_eq!(callback_signature_class(&[], i64_type), Some(0));
        assert_eq!(callback_signature_class(&[i64_type; 8], i64_type), Some(8));
        assert_eq!(
            callback_signature_class(&[i64_type; 8], CallbackKind::Void),
            Some(17)
        );
        assert_eq!(
            callback_signature_class(
                &[
                    CallbackKind::Integer {
                        bits: 8,
                        signed: false
                    },
                    CallbackKind::Integer {
                        bits: 8,
                        signed: true
                    },
                    CallbackKind::Pointer,
                    CallbackKind::Boolean
                ],
                CallbackKind::Integer {
                    bits: 8,
                    signed: true
                }
            ),
            Some(4)
        );
        assert_eq!(
            callback_signature_class(
                &[CallbackKind::Pointer, CallbackKind::Boolean],
                CallbackKind::Void
            ),
            Some(VOID_CLASS_OFFSET + 2)
        );
        assert_eq!(
            callback_signature_class(&[CallbackKind::Pointer], CallbackKind::Pointer),
            Some(1)
        );
        assert_eq!(
            callback_signature_class(&[CallbackKind::Void], i32_type),
            None
        );
        assert_eq!(callback_signature_class(&[i64_type; 9], i64_type), None);
    }

    fn observing_runner(ctx: *mut (), _callable: &Value, args: &[Value]) -> Result<Value, String> {
        let observed = unsafe { &*(ctx as *const RefCell<Vec<Value>>) };
        *observed.borrow_mut() = args.to_vec();
        Ok(Value::Int(255))
    }

    #[test]
    fn callbacks_normalize_declared_integer_and_boolean_widths() {
        let _engine = enter_engine();
        let observed = RefCell::new(Vec::new());
        let _scope = enter_scope(
            &observed as *const RefCell<Vec<Value>> as *mut (),
            observing_runner,
        );
        let Value::Int(callback) =
            register(callback_with_arity(4), Some("i8(u8, i8, ptr, bool)")).unwrap()
        else {
            unreachable!()
        };
        let call: extern "C" fn(i64, i64, i64, i64) -> i64 =
            unsafe { std::mem::transmute(callback as usize) };
        assert_eq!(call(0x1ff, -1, 0x1234, 0x100), -1);
        {
            let observed = observed.borrow();
            assert!(matches!(observed[0], Value::Int(255)));
            assert!(matches!(observed[1], Value::Int(-1)));
            assert!(matches!(observed[2], Value::Int(0x1234)));
            assert!(matches!(observed[3], Value::Bool(false)));
        }
        assert_eq!(call(0x1ff, -1, 0x1234, 0x101), -1);
        assert!(matches!(observed.borrow()[3], Value::Bool(true)));
        assert!(free(callback));
    }

    fn nil_runner(_ctx: *mut (), _callable: &Value, _args: &[Value]) -> Result<Value, String> {
        Ok(Value::Nil)
    }

    fn panicking_runner(
        _ctx: *mut (),
        _callable: &Value,
        _args: &[Value],
    ) -> Result<Value, String> {
        panic!("callback panic probe");
    }

    #[test]
    fn callback_panics_are_caught_at_the_native_boundary() {
        let _engine = enter_engine();
        let _scope = enter_scope(std::ptr::null_mut(), panicking_runner);
        clear_error();
        let Value::Int(callback) = register(callback_with_arity(0), Some("i64()")).unwrap() else {
            unreachable!()
        };
        let call: extern "C" fn() -> i64 = unsafe { std::mem::transmute(callback as usize) };
        assert_eq!(call(), 0);
        assert_eq!(
            take_error().as_deref(),
            Some("panic in callback: callback panic probe")
        );
        assert!(free(callback));
    }

    #[test]
    fn nil_callback_results_are_null_or_void_only() {
        let _engine = enter_engine();
        let _scope = enter_scope(std::ptr::null_mut(), nil_runner);
        clear_error();

        let Value::Int(integer_cb) = register(callback_with_arity(0), Some("i64()")).unwrap()
        else {
            unreachable!()
        };
        let integer_call: extern "C" fn() -> i64 =
            unsafe { std::mem::transmute(integer_cb as usize) };
        assert_eq!(integer_call(), 0);
        assert_eq!(
            take_error().as_deref(),
            Some("callback: returned nil for a non-void scalar signature")
        );
        assert!(free(integer_cb));

        let Value::Int(pointer_cb) = register(callback_with_arity(0), Some("ptr()")).unwrap()
        else {
            unreachable!()
        };
        let pointer_call: extern "C" fn() -> *mut std::ffi::c_void =
            unsafe { std::mem::transmute(pointer_cb as usize) };
        assert!(pointer_call().is_null());
        assert_eq!(take_error(), None);
        assert!(free(pointer_cb));

        let Value::Int(void_cb) = register(callback_with_arity(0), Some("void()")).unwrap() else {
            unreachable!()
        };
        let void_call: extern "C" fn() = unsafe { std::mem::transmute(void_cb as usize) };
        void_call();
        assert_eq!(take_error(), None);
        assert!(free(void_cb));
    }

    #[test]
    fn raw_callback_calls_preserve_word_and_void_return_classes() {
        let _engine = enter_engine();
        let _scope = enter_scope(std::ptr::null_mut(), constant_runner);
        let Value::Int(word_callback) = register(callback_with_arity(1), Some("i64(i64)")).unwrap()
        else {
            unreachable!()
        };
        assert_eq!(raw_signature(word_callback), Some((1, false)));
        assert_eq!(
            invoke_raw(word_callback, &[10]),
            Some(RawCallbackResult::Word(7))
        );
        assert!(free(word_callback));

        let Value::Int(void_callback) =
            register(callback_with_arity(1), Some("void(i64)")).unwrap()
        else {
            unreachable!()
        };
        assert_eq!(raw_signature(void_callback), Some((1, true)));
        assert_eq!(
            invoke_raw(void_callback, &[10]),
            Some(RawCallbackResult::Void)
        );
        assert!(free(void_callback));
    }

    #[test]
    fn typed_thunks_match_pointer_and_void_c_abis() {
        let _engine = enter_engine();
        let _scope = enter_scope(std::ptr::null_mut(), constant_runner);

        let Value::Int(pointer_cb) = register(callback_with_arity(1), Some("i64(ptr)")).unwrap()
        else {
            unreachable!()
        };
        let ptr_call: extern "C" fn(*mut std::ffi::c_void) -> i64 =
            unsafe { std::mem::transmute(pointer_cb as usize) };
        let probe = 0u8;
        assert_eq!(ptr_call((&probe as *const u8).cast_mut().cast()), 7);
        assert!(free(pointer_cb));

        let Value::Int(void_cb) = register(callback_with_arity(1), Some("void(i64)")).unwrap()
        else {
            unreachable!()
        };
        let void_call: extern "C" fn(i64) = unsafe { std::mem::transmute(void_cb as usize) };
        void_call(17);
        assert!(free(void_cb));

        let Value::Int(compare_cb) =
            register(callback_with_arity(2), Some("i32(ptr,ptr)")).unwrap()
        else {
            unreachable!()
        };
        let compare_call: extern "C" fn(*const std::ffi::c_void, *const std::ffi::c_void) -> i32 =
            unsafe { std::mem::transmute(compare_cb as usize) };
        assert_eq!(compare_call(std::ptr::null(), std::ptr::null()), 7);
        assert!(free(compare_cb));
    }

    #[test]
    fn each_signature_class_has_a_lifetime_cap_of_64_slots() {
        let mut reg = Registry::new();
        for _ in 0..SLOTS_PER_CLASS {
            let (index, _) = reg.allocate(2, 1).unwrap();
            reg.retire(index);
        }
        assert!(reg.allocate(2, 1).is_none());
    }

    #[test]
    fn retired_static_thunks_are_never_reassigned() {
        let mut reg = Registry::new();
        let (first, _) = reg.allocate(1, 7).unwrap();
        reg.retire(first);
        let (second, _) = reg.allocate(1, 8).unwrap();
        assert_ne!(first, second);
        assert!(!reg.slots[first].active);
    }

    fn zero_arg_callback() -> Value {
        Value::Func(
            std::rc::Rc::new(crate::ast::FnDef {
                name: "callback_registry_probe".into(),
                type_params: Vec::new(),
                params: Vec::new(),
                ret: crate::ast::Type::Nil,
                body: Vec::new(),
                exported: false,
                is_pub: false,
                is_method: false,
                is_unsafe: false,
                fallible: false,
                attrs: Vec::new(),
                abi: None,
                is_async: false,
                line: 0,
            }),
            std::rc::Rc::new(Vec::new()),
        )
    }

    fn callback_with_arity(arity: usize) -> Value {
        let Value::Func(def, captures) = zero_arg_callback() else {
            unreachable!()
        };
        let mut def = (*def).clone();
        def.params = (0..arity)
            .map(|index| crate::ast::Param {
                name: format!("arg{index}"),
                ty: crate::ast::Type::Unknown,
                default: None,
                is_restrict: false,
                is_rest: false,
            })
            .collect();
        Value::Func(std::rc::Rc::new(def), captures)
    }

    fn self_free_runner(ctx: *mut (), _callable: &Value, _args: &[Value]) -> Result<Value, String> {
        // The test keeps this cell in a stack local for the full dispatch.
        let pointer = unsafe { (&*(ctx as *const Cell<usize>)).get() } as i64;
        assert!(free(pointer));
        Ok(Value::Int(29))
    }

    fn constant_runner(_ctx: *mut (), _callable: &Value, _args: &[Value]) -> Result<Value, String> {
        Ok(Value::Int(7))
    }

    fn recursive_runner(ctx: *mut (), _callable: &Value, _args: &[Value]) -> Result<Value, String> {
        let index = unsafe { (&*(ctx as *const Cell<usize>)).get() };
        Ok(Value::Int(dispatch(index, &[])))
    }

    #[test]
    fn callback_recursion_is_capped_and_reported() {
        clear_error();
        let _engine = enter_engine();
        let index_cell = Cell::new(usize::MAX);
        let _scope = enter_scope(
            &index_cell as *const Cell<usize> as *mut (),
            recursive_runner,
        );
        let Value::Int(pointer) = register(zero_arg_callback(), None).unwrap() else {
            unreachable!()
        };
        let index = find_slot(pointer as usize).unwrap();
        index_cell.set(index);

        assert_eq!(dispatch(index, &[]), 0);
        assert_eq!(
            take_error().as_deref(),
            Some("callback: re-entry depth exceeded 64")
        );
        assert!(free(pointer));
    }

    #[test]
    fn self_free_waits_for_in_flight_call_and_stale_pointer_is_rejected() {
        let _engine = enter_engine();
        let pointer_context = Cell::new(0usize);
        let _scope = enter_scope(
            &pointer_context as *const Cell<usize> as *mut (),
            self_free_runner,
        );
        let Value::Int(pointer) = register(zero_arg_callback(), None).unwrap() else {
            unreachable!()
        };
        pointer_context.set(pointer as usize);
        let index = find_slot(pointer as usize).unwrap();

        assert_eq!(dispatch(index, &[]), 29);
        let after_self_free = stats(pointer).unwrap();
        assert!(!after_self_free.active);
        assert_eq!(after_self_free.in_flight, 0);
        assert_eq!(dispatch(index, &[]), 0);
        let stale = stats(pointer).unwrap();
        assert!(!stale.active);
        assert_eq!(stale.rejected_calls, 1);
        assert_eq!(
            stale.rejection_reason.as_deref(),
            Some("callback slot is inactive or its engine has stopped")
        );
        let mut reg = registry().lock().unwrap();
        let next = reg.allocate(0, 999).unwrap().0;
        assert_ne!(next, index);
        reg.retire(next);
    }

    #[test]
    fn callback_calls_from_another_thread_are_rejected_and_counted() {
        let _engine = enter_engine();
        let _scope = enter_scope(std::ptr::null_mut(), constant_runner);
        let Value::Int(pointer) = register(zero_arg_callback(), None).unwrap() else {
            unreachable!()
        };
        let index = find_slot(pointer as usize).unwrap();
        let result = std::thread::spawn(move || dispatch(index, &[]))
            .join()
            .unwrap();
        assert_eq!(result, 0);
        let rejected = stats(pointer).unwrap();
        assert!(rejected.active);
        assert_eq!(rejected.rejected_calls, 1);
        assert_eq!(
            rejected.rejection_reason.as_deref(),
            Some("callback arrived on a thread other than its registration thread")
        );
        assert!(free(pointer));
    }

    #[test]
    fn callback_error_clears_at_outer_extern_entry_but_survives_nested_calls() {
        clear_error();
        set_error("stale error".into());
        let outer = enter_extern_call();
        assert_eq!(take_error(), None);

        set_error("error from callback".into());
        let nested = enter_extern_call();
        drop(nested);
        assert_eq!(take_error().as_deref(), Some("error from callback"));

        set_error("next stale error".into());
        drop(outer);
        let next_outer = enter_extern_call();
        assert_eq!(take_error(), None);
        drop(next_outer);
    }
}
