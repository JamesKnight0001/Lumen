//! Strings that C reads by their address (`cffi.str_ptr`) under `lumen run`.
//!
//! C needs a NUL at the end, which `LStr` does not have. So C gets a copy with
//! one, which stays for as long as the string itself lives, as in a native
//! program.

use crate::lstr::LStr;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};

/// The last copies stay even if their strings are gone: the string of
/// `f(cffi.str_ptr(a + b), cffi.str_ptr(c + d))` is, when `f` starts.
const RECENT: u64 = 64;

struct Copy {
    string: Weak<LStr>,
    text: Box<[u8]>,
    number: u64,
}

#[derive(Default)]
struct Copies {
    // By the address of the string. The `Weak` keeps the address from being
    // used again.
    by_string: HashMap<usize, Copy>,
    made: u64,
    clean_at: usize,
}

thread_local! {
    static COPIES: RefCell<Copies> = RefCell::default();
}

/// The address of the text of `string`, with a NUL after it.
pub fn address(string: &Rc<LStr>) -> i64 {
    COPIES.with(|copies| {
        let mut copies = copies.borrow_mut();
        let key = Rc::as_ptr(string) as usize;
        if let Some(copy) = copies.by_string.get(&key) {
            if copy.string.strong_count() > 0 {
                return copy.text.as_ptr() as i64;
            }
        }
        copies.made += 1;
        let number = copies.made;
        if copies.by_string.len() >= copies.clean_at {
            copies.by_string.retain(|_, copy| copy.string.strong_count() > 0 || copy.number + RECENT > number);
            copies.clean_at = 2 * copies.by_string.len() + RECENT as usize;
        }
        let mut text = Vec::with_capacity(string.len() + 1);
        text.extend_from_slice(string.as_bytes());
        text.push(0);
        let copy = Copy { string: Rc::downgrade(string), text: text.into_boxed_slice(), number };
        let at = copy.text.as_ptr() as i64;
        copies.by_string.insert(key, copy);
        at
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(at: i64) -> Vec<u8> {
        unsafe { std::ffi::CStr::from_ptr(at as *const std::ffi::c_char) }.to_bytes().to_vec()
    }

    #[test]
    fn copies_live_as_long_as_their_strings_and_no_longer() {
        let kept: Vec<_> = (0..200).map(|i| Rc::new(LStr::from(format!("kept {i}")))).collect();
        let places: Vec<_> = kept.iter().map(address).collect();
        for i in 0..5000 {
            let passing = Rc::new(LStr::from(format!("passing {i}")));
            assert_eq!(read(address(&passing)), passing.as_bytes());
        }
        for (string, at) in kept.iter().zip(&places) {
            assert_eq!((address(string), read(*at).as_slice()), (*at, string.as_bytes()));
        }
        let held = COPIES.with(|c| c.borrow().by_string.len());
        assert!(held < 600, "{held} copies for 200 strings");
    }
}
