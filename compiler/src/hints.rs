//! How to fix a common runtime error: the `= help:` line under its report.
//!
//! The runtime of native programs holds a copy of this table (`lumen_hints`
//! in lumen_rt.c), because it reports errors without the compiler. A test
//! below compares the two.

/// One hint. `text` is the whole message, or its start when `prefix` is set
/// because the message goes on with a value.
struct Hint {
    text: &'static str,
    prefix: bool,
    help: &'static str,
}

static HINTS: &[Hint] = &[
    Hint {
        text: "index out of range: -",
        prefix: true,
        help: "an index does not count from the end; the last item is xs[len(xs) - 1]",
    },
    Hint {
        text: "index out of range: ",
        prefix: true,
        help: "valid indexes run from 0 to len(xs) - 1; compare the index with len(xs) first",
    },
    Hint {
        text: "key not found: ",
        prefix: true,
        help: "m.get(key, default) returns the default for a missing key; m.has(key) tests for one",
    },
    Hint {
        text: "division by zero",
        prefix: false,
        help: "check that the divisor is not 0 before dividing",
    },
];

/// The hint for an uncaught runtime error with this message, if there is one.
pub fn runtime_hint(msg: &str) -> Option<&'static str> {
    // Builds find these names, so the native runtime has no such hints.
    for start in ["undefined variable: ", "undefined function: "] {
        if let Some(name) = msg.strip_prefix(start) {
            return crate::other_languages::undefined_name(name);
        }
    }
    HINTS
        .iter()
        .find(|h| if h.prefix { msg.starts_with(h.text) } else { msg == h.text })
        .map(|h| h.help)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hints_match_the_whole_message_or_its_prefix() {
        assert!(runtime_hint("index out of range: 3, but the list has 3 items").is_some());
        assert!(runtime_hint("insert index out of range").is_none());
        assert!(runtime_hint("index out of range today").is_none());
        assert!(runtime_hint("key not found: \"zz\"").is_some());
        assert!(runtime_hint("boom").is_none());
    }

    #[test]
    fn native_runtime_has_the_same_hints() {
        let runtime = crate::runtime_source::RUNTIME.replace("\r\n", "\n");
        let table = runtime
            .split_once("lumen_hints[] = {\n")
            .and_then(|(_, rest)| rest.split_once("};"))
            .map(|(table, _)| table)
            .expect("lumen_rt.c has a lumen_hints table");
        let want: String = HINTS
            .iter()
            .map(|h| format!("    {{{:?}, {}, {:?}}},\n", h.text, h.prefix as u8, h.help))
            .collect();
        assert_eq!(table, want, "lumen_hints in lumen_rt.c differs from HINTS in hints.rs");
    }
}
