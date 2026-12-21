//! Crate root for the Lumen compiler. Wires the front end together: lex,
//! parse, resolve imports, desugar, lambda-lift, then optionally optimize.
//! `compile` is the one entry point both backends (interp, codegen) consume.
#![allow(clippy::enum_variant_names)]
#![allow(clippy::doc_lazy_continuation)]
#![allow(clippy::doc_overindented_list_items)]

pub mod ast;
pub mod async_lower;
pub mod bindgen;
pub mod builtins;
pub mod cabi;
pub mod codegen;
pub mod consts;
pub mod cycles;
pub mod defaults;
pub mod desugar;
pub mod dispatch;
pub mod docgen;
pub mod escape;
pub mod exports;
#[cfg(any(windows, unix))]
pub mod ffi;
#[cfg(any(windows, unix))]
pub mod ffi_callbacks;
pub mod ffi_descriptor;
pub mod hosted_target;
pub mod fmt;
pub mod freestanding;
pub mod gpugen;
pub mod http;
pub mod imports;
pub mod stdlib_lm;
pub mod interp;
pub mod lexer;
pub mod lift;
pub mod llvm;
pub mod llvm_nogc;
pub mod llvmgen;
pub mod manifest;
pub mod mir;
pub mod mono;
pub mod net;
pub mod nogc;
pub mod opt;
pub mod parser;
pub mod pkg;
pub mod refs;
pub mod regex_engine;
pub mod sha256;
pub mod stdlib_l2;
pub mod stdlib_l2b;
pub mod tensor_nd;
pub mod toolchain;
pub mod typecheck;
pub mod types;
pub mod vm;

use std::path::Path;

#[derive(Debug, Clone)]
pub enum CompileError {
    Lex(String),

    Parse(String),

    Import(String),
}

impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CompileError::Lex(m) => write!(f, "lex error: {m}"),
            CompileError::Parse(m) => write!(f, "parse error: {m}"),
            CompileError::Import(m) => write!(f, "import error: {m}"),
        }
    }
}

impl std::error::Error for CompileError {}

/// Source files of imported modules, so a line number can name its file.
/// An imported module's lines are numbered from `id << LINE_BITS`; the entry
/// file keeps plain line numbers (id 0). Every engine carries these encoded
/// numbers unchanged, and error reporting decodes them.
pub mod srcmap {
    use std::sync::Mutex;
    pub const LINE_BITS: u32 = 20;
    static FILES: Mutex<Vec<String>> = Mutex::new(Vec::new());

    /// Id (from 1) for `path`, registering it on first use.
    pub fn register(path: &str) -> u32 {
        let mut files = FILES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = files.iter().position(|f| f == path) {
            return i as u32 + 1;
        }
        files.push(path.to_string());
        files.len() as u32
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
        let files = FILES.lock().unwrap_or_else(|e| e.into_inner());
        match files.get(id - 1) {
            Some(p) => (Some(p.clone()), n & ((1usize << LINE_BITS) - 1)),
            None => (None, n),
        }
    }

    /// Registered paths, in id order (id 1 first).
    pub fn files() -> Vec<String> {
        FILES.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// Parse an imported module whose lines are numbered from `line_base`.
pub fn parse_program_at(src: &str, line_base: usize) -> Result<ast::Program, CompileError> {
    let toks = lexer::Lexer::new(src)
        .with_line_base(line_base)
        .tokenize()
        .map_err(CompileError::Lex)?;
    parser::Parser::new(toks)
        .parse_program()
        .map_err(CompileError::Parse)
}

pub fn parse_program(src: &str) -> Result<ast::Program, CompileError> {
    let toks = lexer::Lexer::new(src)
        .tokenize()
        .map_err(CompileError::Lex)?;
    parser::Parser::new(toks)
        .parse_program()
        .map_err(CompileError::Parse)
}

// Parse + collect declaration name spans (tooling/LSP). Separate entry so the
// normal compile path stays byte-for-byte unchanged. Returns (program, decls).
pub fn parse_spanned(src: &str) -> Result<(ast::Program, Vec<ast::DeclSpan>), CompileError> {
    let toks = lexer::Lexer::new(src)
        .tokenize()
        .map_err(CompileError::Lex)?;
    let mut p = parser::Parser::new_spanned(toks);
    let prog = p.parse_program().map_err(CompileError::Parse)?;
    Ok((prog, p.take_decls()))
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
    let mut program = parse_program(src)?;
    imports::resolve_program_for_target(&mut program, base_dir, &builtins::is_module, target)?;
    typecheck::expand_type_aliases(&mut program).map_err(CompileError::Parse)?;
    mono::monomorphize_program(&mut program).map_err(CompileError::Parse)?;
    dedupe_fns(&mut program);
    typecheck::check_program(&program).map_err(CompileError::Parse)?;
    typecheck::lower_enums(&mut program).map_err(CompileError::Parse)?;
    consts::expand_program_with_ptr_size(&mut program, ptr_size).map_err(CompileError::Parse)?;
    cabi::expand_layout_intrinsics_with_ptr_size(&mut program, ptr_size)
        .map_err(CompileError::Parse)?;

    defaults::expand_program(&mut program)?;
    desugar::desugar_program(&mut program)?;
    async_lower::lower_program(&mut program)?;
    lift::lift_program(&mut program);
    if optimize {
        opt::optimize_program(&mut program);
    }
    Ok(program)
}

/// Compile a single interactive REPL submission through the full front end
/// (without global `typecheck::check_program`, which doesn't see prior REPL vars).
pub fn compile_repl_submission(
    src: &str,
    base_dir: &Path,
    extra_globals: std::collections::HashSet<String>,
    lifter: &mut lift::ReplLifter,
) -> Result<ast::Program, CompileError> {
    let mut program = parse_program(src)?;
    imports::resolve_program(&mut program, base_dir, &builtins::is_module)?;
    typecheck::expand_type_aliases(&mut program).map_err(CompileError::Parse)?;
    mono::monomorphize_program(&mut program).map_err(CompileError::Parse)?;
    typecheck::lower_enums(&mut program).map_err(CompileError::Parse)?;
    consts::expand_program(&mut program).map_err(CompileError::Parse)?;
    cabi::expand_layout_intrinsics(&mut program).map_err(CompileError::Parse)?;
    defaults::expand_program(&mut program)?;
    desugar::desugar_program(&mut program)?;
    async_lower::lower_program(&mut program)?;
    lifter.lift_submission(&mut program, extra_globals);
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
