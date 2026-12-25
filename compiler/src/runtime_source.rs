//! The C runtime that native builds compile into every program.
//!
//! It is one translation unit kept in topic files under `runtime/lumen_rt/`.
//! `runtime/lumen_rt.c` includes the same files in the same order for C tests
//! and editors.

macro_rules! runtime_parts {
    ($($name:literal),* $(,)?) => {
        /// The whole runtime as one C file.
        pub const RUNTIME: &str = concat!($(include_str!(concat!("../runtime/lumen_rt/", $name, ".c"))),*);

        #[cfg(test)]
        const PARTS: &[&str] = &[$($name),*];
    };
}

runtime_parts![
    "values",
    "output",
    "math_windows",
    "errors",
    "int_overflow",
    "machine_numbers",
    "gc",
    "changes",
    "shared",
    "faults",
    "objects",
    "enum_values",
    "hash",
    "text",
    "task_errors",
    "exports",
    "sockets",
    "calls",
    "casts",
    "strings",
    "format",
    "maps",
    "equality",
    "lists",
    "container_keys",
    "sequences",
    "dispatch",
    "contracts",
    "raw_memory",
    "atomics",
    "parallel",
    "simd",
    "cuda",
    "fs",
    "bytes",
    "unicode",
    "regex",
    "process",
    "tensor_memory",
    "tensor",
    "big_mul",
    "big_div",
    "collections",
    "decimal",
    "sort",
    "io",
    "json_encoding",
    "json_parse",
    "compress",
    "tar_zip",
    "crypto",
    "datetime",
    "certificates",
    "net",
    "ws_tls",
    "net_tls",
    "web",
    "sqlite",
    "tensor_nd",
];

#[cfg(test)]
mod tests {
    #[test]
    fn the_c_file_includes_the_same_parts_in_order() {
        let included: Vec<&str> = include_str!("../runtime/lumen_rt.c")
            .lines()
            .filter_map(|l| l.strip_prefix("#include \"lumen_rt/")?.split(".c\"").next())
            .collect();
        assert_eq!(included, super::PARTS);
    }

    /// `rt_extract_bytes` records its copy, and a caught error releases every
    /// recorded buffer. After a plain `free` that would be the second time.
    #[test]
    fn copies_of_bytes_are_released_through_the_record() {
        let source = super::RUNTIME.replace("\r\n", "\n");
        for function in source.split("\n}\n") {
            for (at, _) in function.match_indices("=rt_extract_bytes(").chain(function.match_indices("= rt_extract_bytes(")) {
                let name = function[..at].trim_end().rsplit(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap();
                let freed = format!("free({name})");
                let plain = function.match_indices(&freed).any(|(i, _)| !function[..i].ends_with('_'));
                assert!(!plain, "use rt_scratch_free({name}) in\n{function}");
            }
        }
    }

    /// A program can catch an error and go on. A lock that is still taken then
    /// makes the next call that needs it wait forever.
    #[test]
    fn errors_are_not_raised_while_a_lock_is_held() {
        let source = super::RUNTIME.replace("\r\n", "\n");
        for function in source.split("\n}\n") {
            for (take, release) in [("lumen_lock_acq(", "lumen_lock_rel("), ("change_begin(", "change_end(")] {
                let Some(taken) = function.find(take) else { continue };
                let Some(released) = function.rfind(release) else { continue };
                let held = function.get(taken..released).unwrap_or("");
                for raising in ["lumen_die(", "lumen_require_"] {
                    assert!(
                        !held.contains(raising),
                        "use lumen_die_unlock or change_fail, or check before the lock, in\n{function}"
                    );
                }
            }
        }
    }

    /// The ASM backend calls every library function by the symbol in the
    /// table. A name that the runtime does not have fails only when a program
    /// that uses it is linked.
    #[test]
    fn the_runtime_has_every_library_function() {
        let source = super::RUNTIME.replace("\r\n", "\n");
        let mut words: std::collections::HashSet<String> =
            source.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').map(str::to_string).collect();
        // `#define READ(suffix, type)` with `lumen_read_##suffix(` makes a name of each `READ(u8, …)`.
        for define in source.split("#define ").skip(1) {
            let Some((name, rest)) = define.split_once('(') else { continue };
            let Some((prefix, _)) = rest.split_once("_##suffix(") else { continue };
            let prefix = prefix.rsplit(' ').next().unwrap_or("");
            for line in source.lines().filter_map(|l| l.strip_prefix(name)?.strip_prefix('(')) {
                words.insert(format!("{prefix}_{}", line.split(',').next().unwrap_or("")));
            }
        }
        let missing: Vec<&str> = crate::builtins::MODULE_FUNCS
            .iter()
            .map(|f| f.symbol)
            .filter(|s| !s.is_empty() && !words.contains(*s))
            .collect();
        assert!(missing.is_empty(), "missing in runtime/lumen_rt: {missing:?}");
    }
}
