//! Modules of Python, C and JavaScript, and the module of Lumen that does the
//! same.

/// What to import instead of `name`, which was not found.
pub(crate) fn instead_of(name: &str) -> Option<&'static str> {
    Some(match name {
        "random" => "rand",
        "re" => "regex",
        "requests" | "urllib" | "httpx" | "aiohttp" | "flask" | "axios" => "http",
        "socket" => "net",
        "websocket" | "websockets" => "ws",
        "threading" => "thread",
        "multiprocessing" => "parallel",
        "subprocess" => "proc",
        "asyncio" => "async",
        "sqlite3" => "sqlite",
        "hashlib" | "secrets" | "hmac" => "crypto",
        "base64" | "binascii" | "struct" => "bytes",
        "zlib" | "gzip" => "compress",
        "heapq" => "heap",
        "collections" => "deque",
        "ctypes" => "cffi",
        "tomllib" => "toml",
        "logging" => "log",
        "argparse" | "getopt" => "cli",
        "pathlib" | "shutil" | "glob" => "fs",
        "sys" => "os",
        "numpy" | "torch" => "tensor",
        "stdio" | "stdlib" => "io",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_module_that_an_error_names_exists() {
        let names = include_str!("modules.rs").lines().filter_map(|l| l.trim().split_once("\" => \""));
        let names: Vec<&str> = names.map(|(_, to)| to.trim_end_matches("\",")).collect();
        assert!(names.len() > 20);
        for name in names {
            let known = crate::builtins::is_module(name) || crate::stdlib_lm::source(name).is_some();
            assert!(known || name == "async", "{name}");
        }
        assert_eq!(instead_of("random"), Some("rand"));
    }
}
