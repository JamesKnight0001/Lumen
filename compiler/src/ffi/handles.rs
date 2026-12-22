//! Handles for libraries a program opens itself.

use super::*;

pub(super) fn set_dl_err(msg: String) {
    if let Ok(mut m) = last_dl_map().lock() {
        m.insert(std::thread::current().id(), msg);
    }
}

pub fn last_dl_error() -> String {
    last_dl_map()
        .lock()
        .ok()
        .and_then(|m| m.get(&std::thread::current().id()).cloned())
        .unwrap_or_default()
}

pub(super) const LIBRARY_HANDLE_KIND: u64 = 1;

pub(super) const SYMBOL_HANDLE_KIND: u64 = 2;

pub(super) const HANDLE_GENERATION_MASK: u32 = 0x0fff_ffff;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct HandleParts {
    pub(super) kind: u64,
    pub(super) index: usize,
    pub(super) generation: u32,
}

pub(super) fn encode_handle(kind: u64, index: usize, generation: u32) -> i64 {
    (((kind & 0xf) << 60)
        | (((generation & HANDLE_GENERATION_MASK) as u64) << 32)
        | (index as u64 + 1)) as i64
}

pub(super) fn decode_handle(handle: i64) -> Option<HandleParts> {
    if handle <= 0 {
        return None;
    }
    let raw = handle as u64;
    let slot = raw as u32;
    if slot == 0 {
        return None;
    }
    Some(HandleParts {
        kind: raw >> 60,
        index: (slot - 1) as usize,
        generation: ((raw >> 32) as u32) & HANDLE_GENERATION_MASK,
    })
}

pub(super) struct GenSlot<T> {
    pub(super) generation: u32,
    pub(super) value: Option<T>,
}

pub(super) struct DynamicLibrary {
    pub(super) module: usize,
    pub(super) active_calls: usize,
    pub(super) callback_pins: usize,
    pub(super) closing: bool,
}

pub(super) struct DynamicHandles {
    pub(super) libraries: Vec<GenSlot<DynamicLibrary>>,
    pub(super) free_libraries: Vec<usize>,
    pub(super) symbols: Vec<GenSlot<(i64, usize)>>,
    pub(super) free_symbols: Vec<usize>,
}

impl DynamicHandles {
    pub(super) fn new() -> Self {
        Self {
            libraries: Vec::new(),
            free_libraries: Vec::new(),
            symbols: Vec::new(),
            free_symbols: Vec::new(),
        }
    }

    pub(super) fn insert_library(&mut self, module: usize) -> i64 {
        let index = self.free_libraries.pop().unwrap_or_else(|| {
            self.libraries.push(GenSlot {
                generation: 1,
                value: None,
            });
            self.libraries.len() - 1
        });
        let slot = &mut self.libraries[index];
        slot.value = Some(DynamicLibrary {
            module,
            active_calls: 0,
            callback_pins: 0,
            closing: false,
        });
        encode_handle(LIBRARY_HANDLE_KIND, index, slot.generation)
    }

    pub(super) fn library(&self, handle: i64) -> Option<usize> {
        let parts = decode_handle(handle)?;
        if parts.kind != LIBRARY_HANDLE_KIND {
            return None;
        }
        let slot = self.libraries.get(parts.index)?;
        if slot.generation == parts.generation {
            slot.value
                .as_ref()
                .filter(|library| !library.closing)
                .map(|library| library.module)
        } else {
            None
        }
    }

    pub(super) fn insert_symbol(&mut self, library: i64, pointer: usize) -> i64 {
        let index = self.free_symbols.pop().unwrap_or_else(|| {
            self.symbols.push(GenSlot {
                generation: 1,
                value: None,
            });
            self.symbols.len() - 1
        });
        let slot = &mut self.symbols[index];
        slot.value = Some((library, pointer));
        encode_handle(SYMBOL_HANDLE_KIND, index, slot.generation)
    }

    pub(super) fn begin_library_call(&mut self, handle: i64) -> Option<DynamicCallLease> {
        let parts = decode_handle(handle)?;
        if parts.kind != LIBRARY_HANDLE_KIND {
            return None;
        }
        let slot = self.libraries.get_mut(parts.index)?;
        if slot.generation != parts.generation {
            return None;
        }
        let library = slot.value.as_mut()?;
        if library.closing {
            return None;
        }
        library.active_calls += 1;
        Some(DynamicCallLease {
            library_index: parts.index,
            library_handle: handle,
            pointer: library.module,
        })
    }

    pub(super) fn symbol(&self, handle: i64) -> Option<(i64, usize)> {
        let parts = decode_handle(handle)?;
        if parts.kind != SYMBOL_HANDLE_KIND {
            return None;
        }
        let slot = self.symbols.get(parts.index)?;
        if slot.generation != parts.generation {
            return None;
        }
        let (library, pointer) = slot.value.as_ref()?;
        self.library(*library)?;
        Some((*library, *pointer))
    }

    pub(super) fn begin_symbol_call(&mut self, handle: i64) -> Option<DynamicCallLease> {
        let (library_handle, pointer) = self.symbol(handle)?;
        let parts = decode_handle(library_handle)?;
        let library_slot = self.libraries.get_mut(parts.index)?;
        if library_slot.generation != parts.generation {
            return None;
        }
        let library = library_slot.value.as_mut()?;
        if library.closing {
            return None;
        }
        library.active_calls += 1;
        Some(DynamicCallLease {
            library_index: parts.index,
            library_handle,
            pointer,
        })
    }

    pub(super) fn end_symbol_call(&mut self, library_index: usize) -> Option<usize> {
        let slot = self.libraries.get_mut(library_index)?;
        let library = slot.value.as_mut()?;
        library.active_calls = library.active_calls.saturating_sub(1);
        if library.closing && library.active_calls == 0 && library.callback_pins == 0 {
            let module = slot.value.take()?.module;
            self.free_libraries.push(library_index);
            Some(module)
        } else {
            None
        }
    }

    pub(super) fn pin_callbacks(&mut self, handle: i64, count: usize) -> Option<usize> {
        if count == 0 {
            return None;
        }
        let parts = decode_handle(handle)?;
        if parts.kind != LIBRARY_HANDLE_KIND {
            return None;
        }
        let slot = self.libraries.get_mut(parts.index)?;
        if slot.generation != parts.generation {
            return None;
        }
        let library = slot.value.as_mut()?;
        if library.closing {
            return None;
        }
        library.callback_pins = library.callback_pins.checked_add(count)?;
        Some(parts.index)
    }

    pub(super) fn unpin_callbacks(&mut self, library_index: usize, count: usize) -> Option<usize> {
        let slot = self.libraries.get_mut(library_index)?;
        let library = slot.value.as_mut()?;
        library.callback_pins = library.callback_pins.saturating_sub(count);
        if library.closing && library.active_calls == 0 && library.callback_pins == 0 {
            let module = slot.value.take()?.module;
            self.free_libraries.push(library_index);
            Some(module)
        } else {
            None
        }
    }

    pub(super) fn remove_library(&mut self, handle: i64) -> Option<Option<usize>> {
        let parts = decode_handle(handle)?;
        if parts.kind != LIBRARY_HANDLE_KIND {
            return None;
        }
        let slot = self.libraries.get_mut(parts.index)?;
        if slot.generation != parts.generation {
            return None;
        }
        let library = slot.value.as_mut()?;
        if library.closing {
            return None;
        }
        library.closing = true;
        let module = if library.active_calls == 0 && library.callback_pins == 0 {
            Some(slot.value.take()?.module)
        } else {
            None
        };
        slot.generation = next_generation(slot.generation);
        if module.is_some() {
            self.free_libraries.push(parts.index);
        }
        for (index, symbol) in self.symbols.iter_mut().enumerate() {
            if symbol
                .value
                .as_ref()
                .is_some_and(|(library, _)| *library == handle)
            {
                symbol.value = None;
                symbol.generation = next_generation(symbol.generation);
                self.free_symbols.push(index);
            }
        }
        Some(module)
    }
}

pub(super) struct DynamicCallLease {
    pub(super) library_index: usize,
    pub(super) library_handle: i64,
    pub(super) pointer: usize,
}

impl Drop for DynamicCallLease {
    fn drop(&mut self) {
        let module = dynamic_handles()
            .lock()
            .ok()
            .and_then(|mut handles| handles.end_symbol_call(self.library_index));
        if let Some(module) = module {
            unsafe { close_typed_library(module as *mut c_void) };
        }
    }
}

pub(super) fn next_generation(current: u32) -> u32 {
    let next = (current.wrapping_add(1)) & HANDLE_GENERATION_MASK;
    if next == 0 {
        1
    } else {
        next
    }
}

pub(super) fn dynamic_handles() -> &'static std::sync::Mutex<DynamicHandles> {
    static HANDLES: std::sync::OnceLock<std::sync::Mutex<DynamicHandles>> =
        std::sync::OnceLock::new();
    HANDLES.get_or_init(|| std::sync::Mutex::new(DynamicHandles::new()))
}

pub(super) fn callback_library_pins(
) -> &'static std::sync::Mutex<std::collections::HashMap<usize, std::collections::HashSet<usize>>> {
    static PINS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<usize, std::collections::HashSet<usize>>>,
    > = std::sync::OnceLock::new();
    PINS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

pub(crate) fn pin_callback_libraries(
    library_handle: i64,
    callbacks: &[usize],
) -> Result<(), String> {
    if callbacks.is_empty() {
        return Ok(());
    }
    let parts = decode_handle(library_handle)
        .filter(|parts| parts.kind == LIBRARY_HANDLE_KIND)
        .ok_or_else(|| {
            "cffi.call_raw: invalid library handle while pinning callbacks".to_string()
        })?;
    let mut pins = callback_library_pins()
        .lock()
        .map_err(|_| "cffi.call_raw: callback library pin table is unavailable".to_string())?;
    let missing = callbacks
        .iter()
        .copied()
        .filter(|pointer| {
            !pins
                .get(pointer)
                .is_some_and(|libraries| libraries.contains(&parts.index))
        })
        .collect::<Vec<_>>();
    if missing.is_empty() {
        return Ok(());
    }
    let mut handles = dynamic_handles()
        .lock()
        .map_err(|_| "cffi.call_raw: dynamic handle table is unavailable".to_string())?;
    let index = handles
        .pin_callbacks(library_handle, missing.len())
        .ok_or_else(|| "cffi.call_raw: library closed while pinning callbacks".to_string())?;
    for pointer in missing {
        pins.entry(pointer).or_default().insert(index);
    }
    Ok(())
}

pub(crate) fn release_callback_library_pins(callback: usize) {
    let libraries = callback_library_pins()
        .lock()
        .ok()
        .and_then(|mut pins| pins.remove(&callback))
        .unwrap_or_default();
    if libraries.is_empty() {
        return;
    }
    let modules = dynamic_handles().lock().ok().map(|mut handles| {
        libraries
            .into_iter()
            .filter_map(|index| handles.unpin_callbacks(index, 1))
            .collect::<Vec<_>>()
    });
    if let Some(modules) = modules {
        for module in modules {
            unsafe { close_typed_library(module as *mut c_void) };
        }
    }
}
