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
    "errors",
    "gc",
    "faults",
    "objects",
    "text",
    "exports",
    "sockets",
    "calls",
    "strings",
    "format",
    "maps",
    "lists",
    "dispatch",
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
    "tensor",
    "collections",
    "decimal",
    "sort",
    "io",
    "json_encoding",
    "json_parse",
    "compress",
    "crypto",
    "datetime",
    "net",
    "web",
    "sqlite",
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
}
