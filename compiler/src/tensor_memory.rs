//! The memory of tensors, for the interpreter and the VM. The runtime has the
//! same rules in `lumen_rt/tensor_memory.c`.
//!
//! The memory of the machine is the limit for one tensor. The allocator is not
//! asked first: Linux may promise more than there is, and end the process when
//! it uses the memory.

use std::sync::OnceLock;

/// The bytes of memory of this machine, or the address space where the system
/// does not say.
fn machine_memory() -> u64 {
    static BYTES: OnceLock<u64> = OnceLock::new();
    *BYTES.get_or_init(|| physical_memory().filter(|&b| b > 0).unwrap_or(u64::MAX).min(isize::MAX as u64))
}

#[cfg(windows)]
fn physical_memory() -> Option<u64> {
    #[repr(C)]
    struct MemoryStatus {
        length: u32,
        load: u32,
        physical: u64,
        rest: [u64; 6],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalMemoryStatusEx(status: *mut MemoryStatus) -> i32;
    }
    let mut status = MemoryStatus { length: std::mem::size_of::<MemoryStatus>() as u32, load: 0, physical: 0, rest: [0; 6] };
    // SAFETY: `status` has the layout and the length that the call expects.
    let known = unsafe { GlobalMemoryStatusEx(&mut status) } != 0;
    known.then_some(status.physical)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn physical_memory() -> Option<u64> {
    use std::ffi::{c_int, c_long};
    // The values of _SC_PAGESIZE and _SC_PHYS_PAGES in <unistd.h>.
    const PAGE_SIZE: c_int = if cfg!(target_os = "linux") { 30 } else { 29 };
    const PAGES: c_int = if cfg!(target_os = "linux") { 85 } else { 200 };
    extern "C" {
        fn sysconf(name: c_int) -> c_long;
    }
    // SAFETY: `sysconf` takes any number and has no other effect.
    let (pages, size) = unsafe { (sysconf(PAGES), sysconf(PAGE_SIZE)) };
    u64::try_from(pages).ok()?.checked_mul(u64::try_from(size).ok()?)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn physical_memory() -> Option<u64> {
    None
}

fn too_large(who: &str) -> String {
    format!(
        "{who}: the tensor is larger than the {} bytes of memory of this machine; use a smaller shape",
        machine_memory()
    )
}

/// The number of elements in a tensor with these dimensions and `size` bytes
/// per element, or an error when it does not fit in the machine.
pub(crate) fn count(shape: &[usize], size: usize, who: &str) -> Result<usize, String> {
    let most = (machine_memory() / size as u64) as usize;
    if shape.iter().any(|&d| d > most) {
        return Err(too_large(who));
    }
    if shape.contains(&0) {
        return Ok(0);
    }
    shape
        .iter()
        .try_fold(1usize, |n, &d| n.checked_mul(d).filter(|&n| n <= most))
        .ok_or_else(|| too_large(who))
}

/// An empty buffer with room for `n` elements.
pub(crate) fn buffer<T>(n: usize, who: &str) -> Result<Vec<T>, String> {
    let size = std::mem::size_of::<T>();
    if n as u64 > machine_memory() / size as u64 {
        return Err(too_large(who));
    }
    let mut data = Vec::new();
    data.try_reserve_exact(n).map_err(|_| no_memory(n * size, who))?;
    Ok(data)
}

fn no_memory(bytes: usize, who: &str) -> String {
    format!("{who}: not enough free memory for a tensor of {bytes} bytes")
}

/// `n` elements from `values`, which must have that many.
pub(crate) fn collect<T>(n: usize, values: impl Iterator<Item = T>, who: &str) -> Result<Vec<T>, String> {
    let mut data = buffer(n, who)?;
    data.extend(values.take(n));
    Ok(data)
}

/// A number whose bytes may all be zero.
pub(crate) trait Number: Copy {}
impl Number for f32 {}
impl Number for f64 {}

/// `n` zeros, which take no memory before they are used.
pub(crate) fn zeros<T: Number>(n: usize, who: &str) -> Result<Vec<T>, String> {
    if n as u64 > machine_memory() / std::mem::size_of::<T>() as u64 {
        return Err(too_large(who));
    }
    if n == 0 {
        return Ok(Vec::new());
    }
    let layout = std::alloc::Layout::array::<T>(n).map_err(|_| too_large(who))?;
    // SAFETY: the layout is the one of a vector with the capacity `n`, its size
    // is not zero, and the bytes of a `Number` may be zero.
    unsafe {
        let start = std::alloc::alloc_zeroed(layout) as *mut T;
        if start.is_null() {
            return Err(no_memory(layout.size(), who));
        }
        Ok(Vec::from_raw_parts(start, n, n))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shape_must_fit_in_the_memory_of_the_machine() {
        let most = (machine_memory() / 4) as usize;
        assert_eq!(count(&[most], 4, "t"), Ok(most));
        assert_eq!(count(&[], 4, "t"), Ok(1));
        assert_eq!(count(&[3, 0, most], 4, "t"), Ok(0));
        for shape in [&[most + 1][..], &[most, 2], &[0, most + 1], &[1 << 32, 1 << 32], &[1 << 21, 1 << 21, 1 << 22]] {
            let error = count(shape, 4, "t").unwrap_err();
            assert!(error.starts_with("t: the tensor is larger than the "), "{shape:?}: {error}");
        }
        assert!(count(&[most], 8, "t").is_err());
        assert!(buffer::<f64>(most, "t").is_err());
        assert!(zeros::<f64>(most, "t").is_err());
    }

    #[test]
    fn zeros_have_the_length_that_was_asked_for() {
        assert_eq!(zeros::<f32>(3, "t").unwrap(), [0.0; 3]);
        assert_eq!(zeros::<f64>(0, "t").unwrap().len(), 0);
    }
}
