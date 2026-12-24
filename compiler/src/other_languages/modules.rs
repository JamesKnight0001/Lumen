//! Functions of standard modules under the names of other languages.

/// A module, names that it does not have, and what has the job: a function of
/// the module, one of another module (`path.join`), or a sentence.
const FUNCTIONS: &[(&str, &str, &str)] = &[
    (
        "fs",
        "list_dir listdir readdir read_dir scandir ls readdirSync",
        "list",
    ),
    (
        "fs",
        "mkdir makedirs mkdirSync create_dir create_dir_all mkdirp",
        "mkdir_all",
    ),
    (
        "fs",
        "rmdir rmtree remove_dir remove_dir_all rm rimraf removedirs",
        "remove_all",
    ),
    (
        "fs",
        "read read_file readFile readFileSync read_to_string open load slurp ReadAllText",
        "read_text",
    ),
    (
        "fs",
        "write write_file writeFile writeFileSync save WriteAllText",
        "write_text",
    ),
    (
        "fs",
        "append append_file appendFile appendFileSync",
        "append_text",
    ),
    (
        "fs",
        "delete unlink unlinkSync remove_file delete_file",
        "remove",
    ),
    ("fs", "isfile isFile", "is_file"),
    ("fs", "isdir isDir is_directory isDirectory", "is_dir"),
    ("fs", "file_exists existsSync", "exists"),
    ("fs", "move mv renameSync", "rename"),
    ("fs", "copyfile copy_file copyFile copyFileSync cp", "copy"),
    ("fs", "getsize file_size filesize", "size"),
    ("fs", "tempdir tmpdir gettempdir", "temp_dir"),
    (
        "fs",
        "read_lines readlines lines",
        "write `fs.read_text(p).splitlines()`",
    ),
    (
        "fs",
        "touch",
        "write `fs.write_text(p, \"\")` for an empty file",
    ),
    ("fs", "join joinpath", "path.join"),
    ("fs", "getcwd cwd current_dir", "os.cwd"),
    (
        "os",
        "path",
        "the module is `path`: write `import path`, then `path.join(a, b)`",
    ),
    ("os", "getcwd current_dir pwd", "cwd"),
    ("cffi", "addressof address buf_ptr byref pointer", "addr"),
    ("cffi", "create_string_buffer create_buffer buffer alloc new", "cbuf"),
    ("cffi", "string string_at", "cstr_read"),
    ("cffi", "CDLL load_library LoadLibrary", "dlopen"),
    ("cffi", "GetLastError get_last_error errno", "last_error"),
    ("os", "argv", "user_args"),
    ("os", "env vars", "environ"),
    ("os", "get_env var", "getenv"),
    ("os", "set_env putenv", "setenv"),
    ("os", "list_dir readdir scandir ls", "listdir"),
    ("os", "makedirs mkdirp", "fs.mkdir_all"),
    ("os", "removedirs rmtree", "fs.remove_all"),
    ("os", "unlink delete", "remove"),
    ("os", "isfile", "is_file"),
    ("os", "isdir", "is_dir"),
    ("os", "name uname", "platform"),
    ("os", "popen", "exec"),
    ("os", "walk", "fs.walk"),
    ("os", "stat", "fs.stat"),
    ("os", "open", "fs.read_text"),
    ("os", "join", "path.join"),
    ("os", "cpu_count num_cpus", "thread.cpu_count"),
    ("os", "sleep", "time.sleep"),
    ("os", "kill", "proc.kill"),
    ("path", "exists", "fs.exists"),
    ("path", "isfile is_file", "fs.is_file"),
    ("path", "isdir is_dir", "fs.is_dir"),
    ("path", "getsize", "fs.size"),
    ("path", "isabs isAbsolute is_absolute", "is_abs"),
    ("path", "abspath realpath resolve absolute", "abs"),
    ("path", "normpath clean", "normalize"),
    ("path", "parent dir", "dirname"),
    ("path", "filename file_name name base", "basename"),
    ("path", "extname extension suffix", "ext"),
    ("path", "with_suffix with_extension", "with_ext"),
    (
        "path",
        "splitext",
        "write `path.with_ext(p, \"\")` and `path.ext(p)`",
    ),
    (
        "json",
        "loads load decode deserialize from_str parse_string unmarshal",
        "parse",
    ),
    (
        "json",
        "dumps dump encode serialize to_string marshal",
        "stringify",
    ),
    ("json", "to_string_pretty prettify", "pretty"),
    ("toml", "loads load decode", "parse"),
    ("toml", "dumps dump encode", "stringify"),
    ("csv", "reader loads read", "parse"),
    ("csv", "DictReader", "parse_records"),
    ("csv", "writer dumps write", "stringify"),
    ("csv", "DictWriter", "stringify_records"),
    ("time", "time time_ms millis unix Now", "now"),
    ("time", "sleep_ms Sleep delay wait", "sleep"),
    ("time", "strftime", "datetime.format"),
    ("time", "strptime", "datetime.parse"),
    (
        "time",
        "perf_counter perf_counter_ns monotonic monotonic_ns clock",
        "datetime.monotonic_ns",
    ),
    ("datetime", "now utcnow today time", "now_utc"),
    ("datetime", "strftime", "format"),
    ("datetime", "strptime fromisoformat", "parse"),
    ("datetime", "timestamp", "now_ms"),
    ("math", "PI", "pi"),
    ("math", "E", "e"),
    ("math", "fabs", "abs"),
    ("math", "power", "pow"),
    ("math", "ln", "log"),
    ("math", "radians to_radians", "rad"),
    ("math", "degrees to_degrees", "deg"),
    ("math", "average avg", "mean"),
    ("math", "dist", "hypot"),
    ("math", "random", "rand.float"),
    ("math", "isqrt", "write `int(math.sqrt(n))`"),
    ("math", "isclose", "write `math.abs(a - b) < 1e-9`"),
    ("math", "fsum sum", "write `sum(xs)`"),
    (
        "math",
        "prod product",
        "write `xs.reduce(1, fn(a, b) = a * b)`",
    ),
    ("rand", "randint randrange range integer nextInt", "int"),
    ("rand", "random uniform next", "float"),
    (
        "rand",
        "choice pick",
        "write `xs[rand.int(0, len(xs) - 1)]`",
    ),
    (
        "rand",
        "shuffle",
        "go through the places from the last and swap `xs[i]` with `xs[rand.int(0, i)]`",
    ),
    ("regex", "sub gsub", "write `regex.replace_all(pattern, text, with)`"),
    (
        "regex",
        "findall finditer matchAll match_all scan",
        "find_all",
    ),
    ("regex", "search", "find"),
    ("regex", "match fullmatch test matches", "is_match"),
    ("regex", "exec groups", "captures"),
    ("http", "fetch urlopen download", "get"),
    ("http", "put delete patch head", "request"),
    (
        "http",
        "listen serve createServer create_server",
        "server_listen",
    ),
    ("http", "quote urlencode", "url_encode"),
    ("http", "unquote", "url_decode"),
    ("url", "quote", "encode"),
    ("url", "unquote", "decode"),
    ("url", "urlencode", "query_build"),
    ("url", "parse_qs", "query_parse"),
    ("url", "urlparse", "parse"),
    ("thread", "Thread start create new run", "spawn"),
    ("thread", "sleep", "sleep_ms"),
    ("thread", "wait", "join"),
    ("thread", "yield_now", "yield"),
    ("thread", "get_ident current", "current_id"),
    ("thread", "Lock Mutex lock", "sync.mutex_new"),
    ("sync", "Lock Mutex mutex", "mutex_new"),
    ("sync", "channel Queue", "channel_new"),
    ("proc", "Popen start", "spawn"),
    ("proc", "call check_call execute", "run"),
    ("proc", "check_output capture getoutput", "output"),
    ("proc", "system exec", "shell"),
    ("proc", "terminate", "kill"),
    ("io", "readline readLine", "read_line"),
    ("io", "read_to_string readAll", "read_all"),
    ("io", "input", "write `input(prompt)`"),
    ("io", "println puts", "write `print(x)`"),
    ("uuid", "uuid4 new generate random", "v4"),
    ("uuid", "uuid7", "v7"),
    ("log", "warning", "warn"),
    ("log", "critical fatal exception", "error"),
    ("log", "setLevel basicConfig", "set_level"),
    ("crypto", "token_bytes randomBytes urandom", "random_bytes"),
    ("crypto", "token_hex", "random_hex"),
    ("crypto", "compare_digest", "ct_eq"),
    ("crypto", "hash", "sha256"),
    ("bytes", "encode", "from_str"),
    ("bytes", "decode", "to_str"),
    ("bytes", "b64encode", "b64_encode"),
    ("bytes", "b64decode", "b64_decode"),
    ("bytes", "hexlify hex", "to_hex"),
    ("bytes", "unhexlify fromhex", "from_hex"),
    ("sqlite", "connect", "open"),
    ("sqlite", "execute", "exec"),
    ("sqlite", "fetchall select", "query"),
    ("deque", "append push", "push_back"),
    ("deque", "appendleft", "push_front"),
    ("deque", "popleft shift", "pop_front"),
    ("deque", "pop", "pop_back"),
    ("deque", "size length", "len"),
    ("heap", "heappush", "push"),
    ("heap", "heappop", "pop"),
    ("heap", "top", "peek"),
    ("heap", "size length", "len"),
    ("set", "contains includes", "has"),
    ("set", "discard delete", "remove"),
    ("set", "intersection", "intersect"),
    ("set", "difference", "diff"),
    ("set", "size length", "len"),
];

/// Modules under other names.
const MODULES: &[(&str, &str)] = &[
    ("random", "rand"),
    ("re", "regex"),
    ("sys", "os"),
    ("shutil", "fs"),
    ("glob", "fs"),
    ("pathlib", "path"),
    ("threading", "thread"),
    ("subprocess", "proc"),
    ("child_process", "proc"),
    ("requests", "http"),
    ("urllib", "url"),
    ("logging", "log"),
    ("sqlite3", "sqlite"),
    ("hashlib", "crypto"),
    ("base64", "bytes"),
    ("heapq", "heap"),
    ("argparse", "cli"),
    ("asyncio", "async"),
    ("socket", "net"),
    ("ctypes", "cffi"),
];

/// What to write for `module.name`, which does not exist.
pub(crate) fn function(module: &str, name: &str) -> Option<String> {
    let has = |names: &str| names.split(' ').any(|n| n == name);
    let (_, _, fix) = FUNCTIONS
        .iter()
        .find(|(m, names, _)| *m == module && has(names))?;
    if fix.contains(' ') {
        return Some(fix.to_string());
    }
    let (other, own) = fix.split_once('.').unwrap_or((module, fix));
    let brackets = match crate::builtins::lookup(other, own) {
        _ if matches!(own, "pi" | "e") => "",
        Some(f) if f.arity == 0 => "()",
        _ => "(...)",
    };
    Some(match other == module {
        true => format!("write `{module}.{own}{brackets}`"),
        false => format!("write `import {other}`, then `{other}.{own}{brackets}`"),
    })
}

/// The standard module that has the job of the unknown module `name`.
pub(crate) fn module(name: &str) -> Option<&'static str> {
    MODULES
        .iter()
        .find(|(other, _)| *other == name)
        .map(|(_, own)| *own)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exists(module: &str, name: &str) -> bool {
        crate::builtins::lookup(module, name).is_some()
            || crate::stdlib_lm::source(module)
                .is_some_and(|s| s.contains(&format!("pub fn {name}(")))
    }

    #[test]
    fn every_name_is_missing_and_every_suggestion_exists() {
        for (module, names, fix) in FUNCTIONS {
            for name in names.split(' ') {
                assert!(!exists(module, name), "{module}.{name} exists");
                let rows = FUNCTIONS
                    .iter()
                    .filter(|(m, n, _)| m == module && n.split(' ').any(|n| n == name));
                assert_eq!(rows.count(), 1, "{module}.{name} stands twice");
            }
            if !fix.contains(' ') {
                let (m, f) = fix.split_once('.').unwrap_or((module, fix));
                assert!(exists(m, f), "{module}: {names}: no {m}.{f}");
            }
            // Calls of module functions in a sentence.
            for code in fix.split('`').skip(1).step_by(2) {
                for (at, _) in code.match_indices('.') {
                    let start = code[..at]
                        .rfind(|c: char| !c.is_alphanumeric())
                        .map_or(0, |i| i + 1);
                    let (m, rest) = (&code[start..at], &code[at + 1..]);
                    let f = rest
                        .split(|c: char| !c.is_alphanumeric() && c != '_')
                        .next()
                        .unwrap_or_default();
                    if crate::builtins::is_module(m) {
                        assert!(exists(m, f), "{module}: {names}: no {m}.{f} in {fix}");
                    }
                }
            }
        }
        for (other, own) in MODULES {
            assert!(
                !crate::builtins::is_module(other) && crate::stdlib_lm::source(other).is_none(),
                "{other}"
            );
            assert!(crate::builtins::is_module(own), "{own}");
        }
    }
}
