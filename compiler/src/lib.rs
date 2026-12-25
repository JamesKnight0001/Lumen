//! Crate root for the Lumen compiler. Wires the front end together: lex,
//! parse, resolve imports, desugar, lambda-lift, then optionally optimize.
//! `compile` is the one entry point both backends (interp, codegen) consume.
#![allow(clippy::enum_variant_names)]
#![allow(clippy::doc_lazy_continuation)]
#![allow(clippy::doc_overindented_list_items)]

pub mod arity;
mod assertions;
pub mod ast;
pub mod async_lower;
pub mod bindgen;
pub mod builtin_names;
pub mod builtins;
mod c_text;
pub mod cabi;
mod call_args;
pub mod check;
mod casts;
pub mod codegen;
mod compound;
mod scope;
mod shadow;
pub mod unread_names;
pub mod unset;
pub mod prelude;
pub mod private_dir;
pub mod other_languages;
mod field_calls;
mod fn_values;
pub mod consts;
pub mod cycles;
pub mod defaults;
mod embed;
pub mod desugar;
mod debug_info;
pub mod dispatch;
pub mod docgen;
pub mod escape;
pub mod exports;
#[cfg(any(windows, unix))]
pub mod ffi;
pub mod file_lookup;
#[cfg(any(windows, unix))]
pub mod ffi_callbacks;
pub mod ffi_descriptor;
pub mod hints;
pub mod hosted_target;
pub mod fmt;
pub mod freestanding;
pub mod gpugen;
pub mod chunked;
pub mod http;
pub mod imports;
pub mod stdlib_lm;
mod int_ops;
pub mod interp;
pub mod library_arguments;
pub mod library_docs;
pub mod lexer;
pub mod lift;
mod lines;
pub mod llvm_units;
pub mod lstr;
pub mod llvm;
pub mod llvm_nogc;
pub mod llvmgen;
pub mod manifest;
pub mod mir;
pub mod mono;
pub(crate) mod nested_functions;
pub mod net;
pub mod nogc;
pub mod opt;
pub mod output;
mod parse;
pub mod parser;
mod variants;
pub mod pkg;
mod byte_pointers;
mod raw_bytes;
pub mod refs;
pub mod regex_engine;
pub mod raised;
pub mod runtime_source;
pub mod sha256;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod small_alloc;
pub mod stdlib_l2;
pub mod stdlib_l2b;
pub mod struct_abi;
mod machine_numbers;
mod struct_copies;
#[cfg(windows)]
mod windows_math;
mod task_errors;
mod tensor_memory;
pub mod tensor_nd;
pub mod toolchain;
pub mod typecheck;
pub mod types;
pub mod vm;
pub mod win_icon;
mod wrong_text;

use std::path::Path;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Differs between compilers with other sources, also with the same version.
pub const BUILD: &str = env!("LUMEN_BUILD");

#[derive(Debug, Clone)]
pub enum CompileError {
    Lex(String),

    Parse(String),

    Import(String),
    /// An undefined name, or a variable that cannot have a value yet.
    Name(String),
}

impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CompileError::Lex(m) => write!(f, "lex error: {m}"),
            CompileError::Parse(m) => write!(f, "parse error: {m}"),
            CompileError::Import(m) => write!(f, "import error: {m}"),
            CompileError::Name(m) => write!(f, "compile error: {m}"),
        }
    }
}

impl std::error::Error for CompileError {}

/// Source files of imported modules, so a line number can name its file.
/// An imported module's lines are numbered from `id << LINE_BITS`; the entry
/// file keeps plain line numbers (id 0). Every engine carries these encoded
/// numbers unchanged, and error reporting decodes them.
pub mod srcmap {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};
    pub const LINE_BITS: u32 = 20;

    #[derive(Default)]
    struct Sources {
        files: Vec<String>,
        /// The file the command names (file id 0); empty for `lumen -c`.
        entry: String,
        /// Module id (the `<id>` of `__lm_m<id>__`) to the name importers use.
        modules: BTreeMap<usize, String>,
    }

    /// The sources of the program that this process compiles or runs, which
    /// all its threads see.
    static PROGRAM: Mutex<Option<Arc<Mutex<Sources>>>> = Mutex::new(None);

    thread_local! {
        /// What the thread entered, the present one last.
        #[allow(clippy::missing_const_for_thread_local)] // clippy 1.100 reports const initializers
        static OWN: RefCell<Vec<Compilation>> = const { RefCell::new(Vec::new()) };
    }

    /// The sources of one compilation in a process that runs several at a time.
    /// A thread that works on it calls `enter` first.
    #[derive(Clone)]
    pub struct Compilation(Arc<Mutex<Sources>>);

    /// Until it goes, the thread works on a `Compilation`.
    pub struct Entered(());

    impl Compilation {
        pub fn start() -> Compilation {
            Compilation(Arc::default())
        }

        /// The one that this thread works on.
        pub fn current() -> Compilation {
            OWN.with(|own| own.borrow().last().cloned()).unwrap_or_else(|| {
                let mut program = PROGRAM.lock().unwrap_or_else(|e| e.into_inner());
                Compilation(program.get_or_insert_with(Arc::default).clone())
            })
        }

        pub fn enter(&self) -> Entered {
            OWN.with(|own| own.borrow_mut().push(self.clone()));
            Entered(())
        }
    }

    impl Drop for Entered {
        fn drop(&mut self) {
            OWN.with(|own| own.borrow_mut().pop());
        }
    }

    fn sources<R>(f: impl FnOnce(&mut Sources) -> R) -> R {
        let current = Compilation::current();
        let mut sources = current.0.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut sources)
    }

    /// Id (from 1) for `path`, registering it on first use.
    pub fn register(path: &str) -> u32 {
        sources(|s| {
            if let Some(i) = s.files.iter().position(|f| f == path) {
                return i as u32 + 1;
            }
            s.files.push(path.to_string());
            s.files.len() as u32
        })
    }

    /// First line number of file `id`.
    pub fn line_base(id: u32) -> usize {
        (id as usize) << LINE_BITS
    }

    /// `(Some(path), line)` for an imported file's line, `(None, line)` otherwise.
    pub fn decode(n: usize) -> (Option<String>, usize) {
        let id = n >> LINE_BITS;
        if id == 0 {
            return (None, n);
        }
        match sources(|s| s.files.get(id - 1).cloned()) {
            Some(p) => (Some(p), n & ((1usize << LINE_BITS) - 1)),
            None => (None, n),
        }
    }

    /// `msg` with ` (line N)` at its end, unless it already says its line.
    pub fn with_line(msg: String, line: usize) -> String {
        if line == 0 || msg.starts_with("line ") || msg.contains(" (line ") {
            return msg;
        }
        format!("{msg} (line {line})")
    }

    /// An error message for a person: internal module prefixes are gone, and
    /// the number of a line in an imported file becomes that file and line.
    pub fn readable(msg: &str) -> String {
        let msg = crate::imports::demangle_message(msg);
        let mut out = String::with_capacity(msg.len());
        let mut rest = msg.as_str();
        while let Some(i) = rest.find("line ") {
            let digits = rest[i + 5..].bytes().take_while(u8::is_ascii_digit).count();
            let (before, after) = rest.split_at(i + 5 + digits);
            match before[i + 5..].parse().map(decode) {
                Ok((Some(file), line)) => {
                    out.push_str(&format!("{}{} line {line}", &before[..i], display_path(&file)));
                }
                _ => out.push_str(before),
            }
            rest = after;
        }
        out.push_str(rest);
        out
    }

    /// Registered paths, in id order (id 1 first).
    pub fn files() -> Vec<String> {
        sources(|s| s.files.clone())
    }

    /// Record the entry file, by its canonical path when it has one, so it is
    /// displayed the way imported modules are.
    pub fn set_entry(path: &str) {
        let path = match std::fs::canonicalize(path) {
            Ok(p) => p.to_string_lossy().to_string(),
            Err(_) => path.to_string(),
        };
        sources(|s| s.entry = path);
    }

    /// The entry file's canonical path, or an empty text.
    pub(crate) fn entry_path() -> String {
        sources(|s| s.entry.clone())
    }

    /// The entry file's path, or `<command line>` when the source came from
    /// the command itself.
    pub fn entry() -> String {
        let path = entry_path();
        if path.is_empty() {
            "<command line>".to_string()
        } else {
            path
        }
    }

    /// A source path as shown in runtime errors: relative to the working
    /// directory when the file is inside it, with forward slashes and without
    /// Windows' `\\?\` prefix.
    pub fn display_path(p: &str) -> String {
        let p = plain(p);
        if let Some(cwd) = working_dir() {
            if let Some(rest) = p.strip_prefix(&format!("{cwd}/")) {
                return rest.to_string();
            }
        }
        p
    }

    fn plain(p: &str) -> String {
        p.strip_prefix(r"\\?\").unwrap_or(p).replace('\\', "/")
    }

    /// A directory in `plain` form, without a slash at the end.
    fn plain_dir(dir: std::path::PathBuf) -> String {
        let dir = std::fs::canonicalize(&dir).unwrap_or(dir);
        plain(&dir.to_string_lossy()).trim_end_matches('/').to_string()
    }

    fn working_dir() -> Option<String> {
        std::env::current_dir().ok().map(plain_dir)
    }

    /// Set by `lumen run` for the temporary build of a program it runs as
    /// native code: errors then name files as the other engines do.
    pub const FULL_PATHS_VAR: &str = "LUMEN_RUN_FULL_PATHS";

    /// The path an executable stores for a source file. It is `display_path`
    /// for a file in the working directory. Another file keeps its name and
    /// parent folder only, because a full path can reveal a user name to
    /// everyone who gets the executable (LANG-43).
    fn stored_path(p: &str) -> String {
        if std::env::var_os(FULL_PATHS_VAR).is_some() {
            return display_path(p);
        }
        let var = |names: &[&str]| names.iter().find_map(std::env::var_os).filter(|v| !v.is_empty());
        let home = var(&["USERPROFILE", "HOME"]).map(|h| plain_dir(h.into())).unwrap_or_default();
        let user = var(&["USERNAME", "USER"]).map(|u| u.to_string_lossy().into_owned()).unwrap_or_default();
        shorten(&plain(p), &working_dir().unwrap_or_default(), &home, &user)
    }

    /// `stored_path` for `plain` paths. Nothing up to and including a home
    /// directory is kept, even when the working directory is above it.
    fn shorten(p: &str, cwd: &str, home: &str, user: &str) -> String {
        let absolute = p.starts_with('/') || p.starts_with("UNC/") || p.as_bytes().get(1) == Some(&b':');
        if !absolute {
            return p.to_string(); // an embedded module or `<command line>`
        }
        let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
        let parts: Vec<&str> = p.split('/').collect();
        // The length of `dir` when p is inside it, else 0. "" is the root `/`.
        let inside = |dir: &str| {
            let d: Vec<&str> = dir.split('/').collect();
            let within = d.len() < parts.len() && d.iter().zip(&parts).all(|(a, b)| same(a, b));
            if within { d.len() } else { 0 }
        };
        // Another user's home directory counts too: the folder after `Users`
        // or `home` near the root (`C:/Users/x`, `/home/x`, `/mnt/c/Users/x`).
        let homes = ["users", "home", "documents and settings"];
        let other_home = parts.iter().take(4).position(|c| homes.iter().any(|h| same(c, h))).map_or(0, |i| i + 2);
        let private = inside(home).max(other_home);
        let file = parts.len() - 1;
        let base = inside(cwd);
        let start = if base > 0 && base >= private {
            base
        } else if file >= 2 && file > private && !same(parts[file - 1], user) {
            file - 1
        } else {
            file
        };
        parts[start..].join("/")
    }

    /// Text of a registered source file. Modules embedded in the compiler
    /// have no file on disk.
    pub fn source_text(path: &str) -> Option<String> {
        let embedded = path
            .strip_prefix(crate::stdlib_lm::VIRTUAL_DIR)
            .and_then(|p| p.strip_prefix('/'))
            .and_then(|p| p.strip_suffix(".lm"))
            .and_then(crate::stdlib_lm::source);
        match embedded {
            Some(text) => Some(text.to_string()),
            None => crate::file_lookup::read_source(std::path::Path::new(path)).ok(),
        }
    }

    /// What a native program needs to place a runtime error in one file.
    pub struct NativeFile {
        /// The path to show, and to read the source line from.
        pub path: String,
        /// The statement column of every line: one byte, 0 when it is unknown
        /// or above 255.
        pub columns: Vec<u8>,
        /// `text_hash` of the source.
        pub hash: u32,
    }

    /// The entry file (index 0) and each imported module (index = file id).
    pub fn native_table() -> Vec<NativeFile> {
        std::iter::once(entry())
            .chain(files())
            .map(|path| {
                let text = source_text(&path).unwrap_or_default();
                let columns = lines(&text)
                    .map(|l| u8::try_from(statement_column(l)).unwrap_or(0))
                    .collect();
                NativeFile { path: stored_path(&path), columns, hash: text_hash(&text) }
            })
            .collect()
    }

    /// The lines of a source text, which end as the lexer sees it: with LF,
    /// CR LF, or a CR alone.
    pub fn lines(text: &str) -> impl Iterator<Item = &str> {
        text.split_inclusive('\n').flat_map(|part| {
            let line = part.strip_suffix('\n').map_or(part, |l| l.strip_suffix('\r').unwrap_or(l));
            line.split('\r')
        })
    }

    /// 32-bit FNV-1a of a source text, with CRLF counted as LF. A native
    /// program compares it with the file on disk before it shows a source
    /// line; `lumen_src_scan` in lumen_rt.c computes the same value.
    pub fn text_hash(text: &str) -> u32 {
        text.replace("\r\n", "\n")
            .bytes()
            .fold(2_166_136_261, |h: u32, b| (h ^ u32::from(b)).wrapping_mul(16_777_619))
    }

    /// Column (from 1) of the statement that starts on `line`: its first
    /// non-blank character. Runtime errors know the line only.
    pub fn statement_column(line: &str) -> usize {
        line.len() - line.trim_start().len() + 1
    }

    /// Record the name importers use for module `id`.
    pub fn set_module_name(id: usize, name: &str) {
        sources(|s| s.modules.insert(id, name.to_string()));
    }

    /// A function's name as the source spells it, for stack traces: `pick` of
    /// an imported module `helper` is `helper.pick`, not `__lm_m1__pick`.
    /// A function written without a name is `<lambda>`.
    pub fn display_fn_name(name: &str) -> String {
        if name.ends_with(crate::lift::LIFTED_SUFFIX) {
            return "<lambda>".to_string();
        }
        let parts = name.strip_prefix("__lm_m").and_then(|rest| {
            let (id, own) = rest.split_once("__")?;
            Some((id.parse::<usize>().ok()?, own))
        });
        let Some((id, own)) = parts else {
            return name.to_string();
        };
        match sources(|s| s.modules.get(&id).cloned()) {
            Some(module) => format!("{module}.{own}"),
            None => own.to_string(),
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn trace_names_use_the_module_name() {
            // An id no import in this test process reaches.
            super::set_module_name(900_001, "helper");
            assert_eq!(super::display_fn_name("__lm_m900001__pick"), "helper.pick");
            assert_eq!(super::display_fn_name("__lm_m900002__pick"), "pick");
            assert_eq!(super::display_fn_name("__lm_mx__pick"), "__lm_mx__pick");
            assert_eq!(super::display_fn_name("main"), "main");
            assert_eq!(super::display_fn_name("__lambda_0.closure"), "<lambda>");
        }

        #[test]
        fn stored_paths_never_name_a_home_directory() {
            let win = |p, cwd| super::shorten(p, cwd, "C:/Users/ann", "ann");
            assert_eq!(win("C:/Users/ann/app/src/main.lm", "C:/Users/ann/app"), "src/main.lm");
            assert_eq!(win("C:/Users/ann/lib/src/util.lm", "C:/Users/ann/app"), "src/util.lm");
            assert_eq!(win("C:/Users/ann/util.lm", "C:/Users/ann/app"), "util.lm");
            assert_eq!(win("C:/Users/ann/util.lm", "C:/"), "util.lm");
            assert_eq!(win("C:/Users/ann/app/src/main.lm", "C:"), "src/main.lm");
            assert_eq!(win("c:/users/Ann/util.lm", "D:/work"), "util.lm");
            assert_eq!(win("C:/Users/bob/util.lm", "D:/work"), "util.lm");
            assert_eq!(win("D:/ann/util.lm", "D:/work"), "util.lm");
            assert_eq!(win("D:/util.lm", "D:/work"), "util.lm");
            assert_eq!(win("D:/worker/util.lm", "D:/work"), "worker/util.lm");
            assert_eq!(win("UNC/server/Users/bob/util.lm", "D:/work"), "util.lm");
            assert_eq!(win("<stdlib>/csv.lm", "D:/work"), "<stdlib>/csv.lm");
            let unix = |p, cwd| super::shorten(p, cwd, "/srv/ann", "ann");
            assert_eq!(unix("/srv/ann/app/main.lm", "/srv/ann/app"), "main.lm");
            assert_eq!(unix("/srv/ann/main.lm", "/srv"), "main.lm");
            assert_eq!(unix("/home/bob/lib/main.lm", "/opt"), "lib/main.lm");
            assert_eq!(unix("/mnt/c/Users/bob/main.lm", "/opt"), "main.lm");
            assert_eq!(unix("/opt/a/b/main.lm", "/opt"), "a/b/main.lm");
            assert_eq!(unix("/opt/a/main.lm", ""), "opt/a/main.lm");
        }

        #[test]
        fn text_hash_ignores_line_endings_only() {
            assert_eq!(super::text_hash(""), 0x811c_9dc5);
            assert_eq!(super::text_hash("a"), 0xe40c_292c); // published FNV-1a value
            assert_eq!(super::text_hash("a\r\nb\r\n"), super::text_hash("a\nb\n"));
            assert_ne!(super::text_hash("a\rb"), super::text_hash("a\nb"));
            assert_ne!(super::text_hash("a\nb"), super::text_hash("a\nb\n"));
        }

        #[test]
        fn lines_end_with_lf_or_cr() {
            let lines = |text| super::lines(text).collect::<Vec<_>>();
            assert_eq!(lines("a\nb\r\nc\rd"), ["a", "b", "c", "d"]);
            assert_eq!(lines("a\n\n"), ["a", ""]);
        }

        #[test]
        fn statement_columns_point_at_the_first_character() {
            assert_eq!(super::statement_column("    let y = 1"), 5);
            assert_eq!(super::statement_column("print(1)"), 1);
        }
    }
}

/// Parse an imported module whose lines are numbered from `line_base`.
pub fn parse_program(src: &str) -> Result<ast::Program, CompileError> {
    parse::parse(src, 0, false).map(|parsed| parsed.program)
}

// Parse + collect declaration name spans (tooling/LSP). Returns (program, decls).
pub fn parse_spanned(src: &str) -> Result<(ast::Program, Vec<ast::DeclSpan>), CompileError> {
    parse::parse(src, 0, true).map(|parsed| (parsed.program, parsed.names))
}

pub fn compile(src: &str, base_dir: &Path, optimize: bool) -> Result<ast::Program, CompileError> {
    compile_with_target(src, base_dir, optimize, 8, hosted_target::HostedTarget::host())
}

pub fn compile_with_ptr_size(
    src: &str,
    base_dir: &Path,
    optimize: bool,
    ptr_size: usize,
) -> Result<ast::Program, CompileError> {
    compile_with_target(
        src,
        base_dir,
        optimize,
        ptr_size,
        hosted_target::HostedTarget::host(),
    )
}

/// Compile for a hosted output target so target-selected modules such as `ui`
/// resolve to the backend that will be linked. `None` is used by freestanding
/// builds and keeps ordinary import resolution unchanged.
pub fn compile_with_target(
    src: &str,
    base_dir: &Path,
    optimize: bool,
    ptr_size: usize,
    target: Option<hosted_target::HostedTarget>,
) -> Result<ast::Program, CompileError> {
    let parse::Parsed { mut program, unknown_types, .. } = parse::parse(src, 0, false)?;
    embed::embed_files(&mut program, base_dir).map_err(CompileError::Import)?;
    let options = shadow::Options {
        entry: true,
        hosted: target.is_some(),
    };
    match target {
        Some(_) => prelude::add_import(&mut program, &Default::default()),
        None => prelude::refuse(&mut program).map_err(CompileError::Parse)?,
    }
    shadow::separate_names(&mut program, &options);
    imports::resolve_program_for_target(&mut program, base_dir, &builtins::is_module, target, &unknown_types)?;
    if target.is_some() {
        scope::resolve_program(&mut program)?;
    }
    typecheck::expand_type_aliases(&mut program).map_err(CompileError::Parse)?;
    if target.is_some() {
        field_calls::add_methods(&mut program);
    }
    call_args::expand_program(&mut program, &mut Default::default(), target.is_some())?;
    let generic = mono::monomorphize_program(&mut program, target.is_some()).map_err(CompileError::Parse)?;
    dedupe_fns(&mut program);
    builtin_names::rename_user_definitions(&mut program, &mut Default::default());
    typecheck::check_program(&mut program, target.is_some(), &generic.methods).map_err(CompileError::Parse)?;
    typecheck::forget_open_types(&mut program, generic.types).map_err(CompileError::Parse)?;
    typecheck::lower_enums(&mut program).map_err(CompileError::Parse)?;
    consts::expand_program_with_ptr_size(&mut program, ptr_size).map_err(CompileError::Parse)?;
    cabi::expand_layout_intrinsics_with_ptr_size(&mut program, ptr_size)
        .map_err(CompileError::Parse)?;

    if target.is_some() {
        fn_values::expand_program(&mut program, &Default::default())?;
    }
    defaults::expand_program(&mut program)?;
    let mode = match target {
        Some(_) => compound::Mode::Hosted,
        None => compound::Mode::Freestanding,
    };
    compound::expand_program(&mut program, mode);
    desugar::desugar_program(&mut program)?;
    stdlib_lm::hide_lines(&mut program);
    if nested_functions::any(&mut program) {
        lift::lift_stepping(&mut program);
    }
    async_lower::lower_program(&mut program)?;
    lift::lift_program(&mut program);
    unset::refuse_in_low_level(&program, target.is_none()).map_err(CompileError::Parse)?;
    if target.is_some() {
        check_low_level(&program)?;
    }
    if optimize {
        opt::optimize_program(&mut program, target.is_none());
    }
    Ok(program)
}

/// The rules of `@nogc` functions, which hold on every engine.
fn check_low_level(program: &ast::Program) -> Result<(), CompileError> {
    nogc::check_program(program).map_err(CompileError::Name)?;
    llvmgen::LlvmGen::check_low_level(program).map_err(CompileError::Name)
}

/// Compile a single interactive REPL submission through the full front end.
pub fn compile_repl_submission(
    src: &str,
    base_dir: &Path,
    extra_globals: std::collections::HashSet<String>,
    lifter: &mut lift::ReplLifter,
) -> Result<ast::Program, CompileError> {
    // An input with an error defines nothing.
    let known = (lifter.signatures.clone(), lifter.names.clone(), lifter.session.clone());
    let program = compile_submission(src, base_dir, extra_globals, lifter);
    if program.is_err() {
        (lifter.signatures, lifter.names, lifter.session) = known;
    }
    program
}

fn compile_submission(
    src: &str,
    base_dir: &Path,
    extra_globals: std::collections::HashSet<String>,
    lifter: &mut lift::ReplLifter,
) -> Result<ast::Program, CompileError> {
    let parsed = parse::parse_after(src, 0, false, Some(&lifter.session))?;
    let parse::Parsed { mut program, unknown_types, session, .. } = parsed;
    lifter.session = session;
    let mut submission = program.clone();
    lifter.add_imports(&mut program, base_dir);
    prelude::add_import(&mut program, &(&extra_globals | &lifter.defined));
    embed::embed_files(&mut program, base_dir).map_err(CompileError::Import)?;
    // The variables keep their names, which later inputs use.
    shadow::separate_names(&mut program, &shadow::Options { entry: false, hosted: true });
    let target = hosted_target::HostedTarget::host();
    imports::resolve_program_for_target(&mut program, base_dir, &builtins::is_module, target, &unknown_types)?;
    scope::resolve_submission(&mut program, &extra_globals)?;
    typecheck::expand_type_aliases(&mut program).map_err(CompileError::Parse)?;
    field_calls::add_methods(&mut program);
    call_args::expand_program(&mut program, &mut lifter.signatures, true)?;
    let generic = mono::monomorphize_submission(&mut program, &lifter.session.types).map_err(CompileError::Parse)?;
    builtin_names::rename_user_definitions(&mut program, &mut lifter.names);
    let types = typecheck::check_submission(&mut program, &generic.methods, &lifter.session).map_err(CompileError::Parse)?;
    lifter.session.keep_variables(&program, types);
    typecheck::forget_open_types(&mut program, generic.types).map_err(CompileError::Parse)?;
    typecheck::lower_enums(&mut program).map_err(CompileError::Parse)?;
    consts::expand_program(&mut program).map_err(CompileError::Parse)?;
    cabi::expand_layout_intrinsics(&mut program).map_err(CompileError::Parse)?;
    fn_values::expand_program(&mut program, &extra_globals)?;
    defaults::expand_program(&mut program)?;
    compound::expand_program(&mut program, compound::Mode::Repl);
    desugar::desugar_program(&mut program)?;
    stdlib_lm::hide_lines(&mut program);
    // The cells of the prompt last, so its functions are lifted only once.
    let stepping = nested_functions::any(&mut program);
    if stepping {
        lifter.lift_submission(&mut program, extra_globals);
        async_lower::lower_program(&mut program)?;
    } else {
        async_lower::lower_program(&mut program)?;
        lifter.lift_submission(&mut program, extra_globals);
    }
    unset::refuse_in_low_level(&program, false).map_err(CompileError::Parse)?;
    check_low_level(&program)?;
    lifter.keep_imports(&mut submission, base_dir);
    lifter.keep_statics(&mut program);
    Ok(program)
}

// Drop duplicate top-level functions, keeping the LAST definition of each name.
// The interpreter registers decls into a map (last wins), so two modules that
// both define `near` resolve to the later one; the compiled backends emit every
// definition and would hit duplicate-symbol errors. Deduping here makes all
// three backends agree. Only free functions collide this way - structs, methods,
// and externs are namespaced separately.
fn dedupe_fns(program: &mut ast::Program) {
    use std::collections::HashMap;
    // index of the last Item::Fn for each name
    let mut last: HashMap<String, usize> = HashMap::new();
    let mut first: HashMap<String, usize> = HashMap::new();
    for (i, item) in program.iter().enumerate() {
        if let ast::Item::Fn(f) = item {
            last.insert(f.name.clone(), i);
            first.entry(f.name.clone()).or_insert(i);
        }
    }
    for (name, lo) in &first {
        if last[name] != *lo {
            eprintln!(
                "warning: duplicate function '{name}' (last definition wins; LB-25)"
            );
        }
    }
    let mut i = 0;
    program.retain(|item| {
        let keep = match item {
            ast::Item::Fn(f) => last.get(&f.name) == Some(&i),
            _ => true,
        };
        i += 1;
        keep
    });
}
