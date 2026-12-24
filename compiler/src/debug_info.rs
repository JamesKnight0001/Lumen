//! Debug information for the LLVM generators (`lumen build -g`): source files,
//! function names, lines and local variables, as LLVM metadata. Clang writes
//! it as DWARF, and as CodeView for Windows.
//!
//! The generators mark each statement in the code they write with
//! `; dbg_line: N`. `annotate` turns the marks into a location for every
//! instruction.

use crate::ast::FnDef;
use crate::srcmap;
use std::collections::HashMap;
use std::fmt::Write;

const MARK: &str = "; dbg_line: ";

/// How a debugger reads the memory of a variable.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum DebugType {
    Signed(u32),
    Unsigned(u32),
    Float(u32),
    Bool,
    Pointer,
    /// A Lumen value of any kind, as `any`: see `lumen_rt/values.c`.
    Boxed,
    /// A struct or an array, as its bytes.
    Bytes(usize),
}

#[derive(Debug, Clone)]
pub(crate) struct DebugVar {
    pub(crate) name: String,
    /// The alloca that holds the variable.
    pub(crate) slot: String,
    pub(crate) line: usize,
    pub(crate) ty: DebugType,
}

#[derive(Debug, Clone)]
pub(crate) struct DebugInfo {
    pub(crate) is_windows: bool,
    /// Bits of a pointer of the target.
    pointer_bits: u32,
    entry: String,
    nodes: Vec<String>,
    files: HashMap<String, usize>,
    /// The file node of each function.
    functions: HashMap<usize, usize>,
    /// The parameters of a function whose variables are not declared yet.
    params: HashMap<usize, Vec<String>>,
    symbols: HashMap<String, usize>,
    types: HashMap<DebugType, usize>,
    /// A scope for code in a function that comes from another file.
    scopes: HashMap<(usize, usize), usize>,
    locations: HashMap<(usize, usize), usize>,
}

fn escaped(text: &str) -> String {
    text.replace('\\', "\\5C").replace('"', "\\22")
}

/// A line for the code that writes statements, see `annotate`.
pub(crate) fn mark(out: &mut String, line: usize) {
    let _ = writeln!(out, "  {MARK}{line}");
}

impl DebugInfo {
    pub(crate) fn new(entry: &str, is_windows: bool, pointer_bits: u32) -> Self {
        let mut info = DebugInfo {
            is_windows,
            pointer_bits,
            entry: entry.to_string(),
            nodes: vec![
                "distinct !DICompileUnit(language: DW_LANG_C99, file: !1, producer: \"Lumen\", \
                 isOptimized: false, runtimeVersion: 0, emissionKind: FullDebug)"
                    .to_string(),
            ],
            files: HashMap::new(),
            functions: HashMap::new(),
            params: HashMap::new(),
            symbols: HashMap::new(),
            types: HashMap::new(),
            scopes: HashMap::new(),
            locations: HashMap::new(),
        };
        info.file(entry);
        info.nodes.extend([
            "!DISubroutineType(types: !3)".to_string(),
            "!{null}".to_string(),
            "!{i32 2, !\"Dwarf Version\", i32 4}".to_string(),
            "!{i32 2, !\"Debug Info Version\", i32 3}".to_string(),
            "!{i32 2, !\"CodeView\", i32 1}".to_string(),
        ]);
        info
    }

    fn node(&mut self, text: String) -> usize {
        self.nodes.push(text);
        self.nodes.len() - 1
    }

    /// The node of a source file. Debuggers find the file by its full path,
    /// also when they run in another directory.
    fn file(&mut self, path: &str) -> usize {
        if let Some(&id) = self.files.get(path) {
            return id;
        }
        let mut full = path.replace('\\', "/");
        if !full.starts_with('<') && !std::path::Path::new(path).is_absolute() {
            if let Ok(dir) = std::env::current_dir() {
                full = format!("{}/{full}", dir.to_string_lossy().replace('\\', "/"));
            }
        }
        let full = full.trim_start_matches("//?/").replace("/./", "/");
        let (dir, name) = full.rsplit_once('/').unwrap_or((".", &full));
        let id = self.node(format!(
            "!DIFile(filename: \"{}\", directory: \"{}\")",
            escaped(name),
            escaped(dir)
        ));
        self.files.insert(path.to_string(), id);
        id
    }

    /// The file node and the line in that file of a line number of the compiler.
    fn place(&mut self, line: usize) -> (usize, usize) {
        let (path, line) = srcmap::decode(line);
        let entry = self.entry.clone();
        (self.file(path.as_deref().unwrap_or(&entry)), line.max(1))
    }

    /// The node of a function that the program calls `symbol`. `owner` is the
    /// struct of a method. The node does not name the symbol: gdb would show that
    /// instead of the name in the source. The code that enters the function
    /// belongs to the line of its name, so that a breakpoint at the first
    /// statement stops where the parameters are already in place.
    pub(crate) fn function(&mut self, f: &FnDef, owner: Option<&str>, symbol: &str) -> usize {
        let (file, line) = self.place(match f.line {
            0 => crate::llvmgen::first_src_line(&f.body),
            line => line as usize,
        });
        let name = srcmap::display_fn_name(&f.name);
        let shown = match (owner, name.as_str()) {
            (Some(owner), name) => format!("{}.{name}", crate::imports::source_name(owner)),
            (None, "__lumen_entry__") => "main".to_string(),
            (None, "<lambda>") => name,
            _ => crate::imports::source_name(&f.name).to_string(),
        };
        let id = self.node(format!(
            "distinct !DISubprogram(name: \"{}\", scope: !{file}, file: !{file}, \
             line: {line}, type: !2, scopeLine: {}, spFlags: DISPFlagDefinition, unit: !0)",
            escaped(&shown),
            if f.line == 0 { 0 } else { line }
        ));
        self.functions.insert(id, file);
        self.symbols.insert(symbol.to_string(), id);
        let params = f.params.iter().map(|p| crate::imports::source_name(&p.name).to_string());
        self.params.insert(id, params.collect());
        id
    }

    fn type_node(&mut self, ty: &DebugType) -> usize {
        if let Some(&id) = self.types.get(ty) {
            return id;
        }
        let basic = |name: String, bits: u32, encoding: &str| {
            format!("!DIBasicType(name: \"{name}\", size: {bits}, encoding: DW_ATE_{encoding})")
        };
        let text = match ty {
            DebugType::Signed(bits) => basic(format!("i{bits}"), *bits, "signed"),
            DebugType::Unsigned(bits) => basic(format!("u{bits}"), *bits, "unsigned"),
            DebugType::Float(bits) => basic(format!("f{bits}"), *bits, "float"),
            DebugType::Bool => basic("bool".into(), 8, "boolean"),
            DebugType::Pointer => format!(
                "!DIDerivedType(tag: DW_TAG_pointer_type, baseType: null, size: {})",
                self.pointer_bits
            ),
            DebugType::Boxed => {
                let word = self.type_node(&DebugType::Unsigned(64));
                let bits = self.node(format!(
                    "!DIDerivedType(tag: DW_TAG_member, name: \"bits\", baseType: !{word}, size: 64)"
                ));
                let members = self.node(format!("!{{!{bits}}}"));
                format!(
                    "!DICompositeType(tag: DW_TAG_structure_type, name: \"any\", file: !1, size: 64, \
                     elements: !{members}, identifier: \"lumen.any\")"
                )
            }
            DebugType::Bytes(size) => {
                let byte = self.type_node(&DebugType::Unsigned(8));
                let range = self.node(format!("!DISubrange(count: {size})"));
                let ranges = self.node(format!("!{{!{range}}}"));
                format!(
                    "!DICompositeType(tag: DW_TAG_array_type, baseType: !{byte}, size: {}, elements: !{ranges})",
                    size * 8
                )
            }
        };
        let id = self.node(text);
        self.types.insert(ty.clone(), id);
        id
    }

    /// The code that tells the debugger where the variables of a function are.
    /// It needs the declaration of `llvm.dbg.declare`.
    pub(crate) fn declare(&mut self, vars: &[DebugVar], function: usize) -> String {
        let mut out = String::new();
        let mut params = self.params.remove(&function).unwrap_or_default();
        for var in vars {
            let name = crate::imports::source_name(&var.name);
            // Names that a person cannot write belong to the compiler.
            if name.starts_with("__") || name.contains(|c| "#%<".contains(c)) {
                continue;
            }
            let (file, line) = self.place(var.line);
            let ty = self.type_node(&var.ty);
            // A parameter has its position. A later variable of the same name has none.
            let arg = match params.iter().position(|p| p == name) {
                Some(at) => {
                    params[at].clear();
                    format!("arg: {}, ", at + 1)
                }
                None => String::new(),
            };
            let id = self.node(format!(
                "!DILocalVariable(name: \"{}\", {arg}scope: !{function}, file: !{file}, line: {line}, type: !{ty})",
                escaped(name)
            ));
            let location = self.location(var.line, function);
            let _ = writeln!(
                out,
                "  call void @llvm.dbg.declare(metadata ptr {}, metadata !{id}, metadata !DIExpression()), !dbg !{location}",
                var.slot
            );
        }
        out
    }

    pub(crate) fn location(&mut self, line: usize, function: usize) -> usize {
        if let Some(&id) = self.locations.get(&(line, function)) {
            return id;
        }
        let (mut file, mut shown) = self.place(line);
        if line == 0 {
            // Code of the compiler: a debugger steps over it.
            (file, shown) = (self.functions.get(&function).copied().unwrap_or(file), 0);
        }
        let mut scope = function;
        if self.functions.get(&function) != Some(&file) {
            scope = match self.scopes.get(&(function, file)) {
                Some(&scope) => scope,
                None => {
                    let scope = self.node(format!(
                        "!DILexicalBlockFile(scope: !{function}, file: !{file}, discriminator: 0)"
                    ));
                    self.scopes.insert((function, file), scope);
                    scope
                }
            };
        }
        let id = self.node(format!("!DILocation(line: {shown}, column: 1, scope: !{scope})"));
        self.locations.insert((line, function), id);
        id
    }

    /// `ir`, a part of the body of a function, with a location for each
    /// instruction: the line of the last mark before it, at first `line`.
    pub(crate) fn annotate(&mut self, ir: &str, line: usize, function: usize) -> String {
        let mut out = String::with_capacity(ir.len() * 2);
        let mut line = line;
        // The cases of a `switch` are on lines of their own, up to `]`, and
        // so are the instructions of an assembly text, up to its quote.
        let mut in_switch = false;
        let mut in_text = false;
        for text in ir.lines() {
            let code = text.trim_start();
            let began_in_text = in_text;
            if in_text || !code.starts_with(';') {
                in_text ^= text.matches('"').count() % 2 == 1;
            }
            if in_text || began_in_text {
                out.push_str(text);
                if !in_text {
                    let _ = write!(out, ", !dbg !{}", self.location(line, function));
                }
                out.push('\n');
                continue;
            }
            if let Some(n) = code.strip_prefix(MARK) {
                line = n.trim().parse().unwrap_or(line);
                continue;
            }
            in_switch |= code.starts_with("switch ") && code.ends_with('[');
            let ends = !in_switch || code.starts_with(']');
            in_switch &= !ends;
            let label = code.ends_with(':') && !code.contains(' ');
            let plain = code.is_empty() || label || code.starts_with([';', '}']) || code.contains(" = alloca ");
            out.push_str(text);
            if ends && !plain && !code.contains("!dbg ") {
                let _ = write!(out, ", !dbg !{}", self.location(line, function));
            }
            out.push('\n');
        }
        out
    }

    /// `ir`, the whole entry `symbol` through which other code calls `f`, as a
    /// function on the line of `f`. LLVM often puts `f` into its entry, and
    /// would drop the lines of `f` if the entry had none. A debugger refuses a
    /// breakpoint at a name that two functions have, so `f` is `f.body` there.
    pub(crate) fn entry(&mut self, ir: &str, f: &FnDef, symbol: &str) -> String {
        let Some((head, body)) = ir.split_once(" {\n") else {
            return ir.to_string();
        };
        if let Some(&inner) = self.symbols.get(&format!("fs_{}", f.name)) {
            self.nodes[inner] = self.nodes[inner].replacen("\", scope: ", ".body\", scope: ", 1);
        }
        let function = self.function(f, None, symbol);
        let body = self.annotate(body, f.line as usize, function);
        format!("{head} !dbg !{function} {{\n{body}")
    }

    pub(crate) fn footer(&self, out: &mut String) {
        out.push_str("\n!llvm.dbg.cu = !{!0}\n");
        let flags = if self.is_windows { "!4, !5, !6" } else { "!4, !5" };
        let _ = writeln!(out, "!llvm.module.flags = !{{{flags}}}");
        for (i, node) in self.nodes.iter().enumerate() {
            let _ = writeln!(out, "!{i} = {node}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn annotated(ir: &str) -> (String, usize, usize) {
        let tokens = crate::lexer::Lexer::new("fn f():\n    return 0\n").tokenize().unwrap();
        let program = crate::parser::Parser::new(tokens).parse_program().unwrap();
        let Some(crate::ast::Item::Fn(f)) = program.first() else { panic!("no function") };
        let mut info = DebugInfo::new("a.lm", false, 64);
        let function = info.function(f, None, "lm_f");
        let (four, five) = (info.location(4, function), info.location(5, function));
        (info.annotate(ir, 3, function), four, five)
    }

    #[test]
    fn each_instruction_gets_the_line_of_its_statement() {
        let ir = "  %x = alloca i64\n  ; dbg_line: 4\n  store i32 9, ptr %x\nnext:\n  switch i64 %a, label %b [\n    i64 0, label %c\n  ]\n  ; dbg_line: 5\n  ret i64 0\n";
        let (got, four, five) = annotated(ir);
        assert_eq!(
            got,
            format!("  %x = alloca i64\n  store i32 9, ptr %x, !dbg !{four}\nnext:\n  switch i64 %a, label %b [\n    i64 0, label %c\n  ], !dbg !{four}\n  ret i64 0, !dbg !{five}\n")
        );
    }
    #[test]
    fn assembly_text_of_several_lines_stays_as_written() {
        let ir = "  ; dbg_line: 4\n  %f = call i64 asm sideeffect \"pushfq\n1: ; wait\n pop $0\", \"=r\"()\n  ret i64 0\n";
        let (got, four, _) = annotated(ir);
        assert_eq!(
            got,
            format!("  %f = call i64 asm sideeffect \"pushfq\n1: ; wait\n pop $0\", \"=r\"(), !dbg !{four}\n  ret i64 0, !dbg !{four}\n")
        );
    }
}
