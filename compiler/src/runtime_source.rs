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
}
