//! AST-validated, comment-preserving source formatter for Lumen (`lumen fmt`).
use crate::lexer::{Lexer, Tok, Token};
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FmtConfig {
    pub indent_width: usize,
    pub max_line_length: usize,
    pub trailing_newline: bool,
}

impl Default for FmtConfig {
    fn default() -> Self {
        FmtConfig {
            indent_width: 4,
            max_line_length: 100,
            trailing_newline: true,
        }
    }
}

impl FmtConfig {
    pub fn load_upwards(start: &Path) -> Self {
        let mut cur = if start.is_file() {
            start.parent().unwrap_or_else(|| Path::new(".")).to_path_buf()
        } else {
            start.to_path_buf()
        };
        if let Ok(c) = std::fs::canonicalize(&cur) {
            cur = c;
        }
        loop {
            let candidate = cur.join(".lumenfmt.toml");
            if let Ok(text) = std::fs::read_to_string(&candidate) {
                return Self::parse(&text);
            }
            if !cur.pop() {
                break;
            }
        }
        Self::default()
    }

    pub fn parse(text: &str) -> Self {
        let mut cfg = Self::default();
        for raw in text.lines() {
            let clean = raw.split('#').next().unwrap_or("").trim();
            if clean.is_empty() || clean.starts_with('[') {
                continue;
            }
            if let Some((k, v)) = clean.split_once('=') {
                let k = k.trim();
                let v = v.trim().trim_matches('"');
                match k {
                    "indent_width" => {
                        if let Ok(n) = v.parse::<usize>() {
                            cfg.indent_width = n.clamp(1, 16);
                        }
                    }
                    "max_line_length" => {
                        if let Ok(n) = v.parse::<usize>() {
                            cfg.max_line_length = n.clamp(40, 400);
                        }
                    }
                    "trailing_newline" => {
                        if v == "false" {
                            cfg.trailing_newline = false;
                        } else if v == "true" {
                            cfg.trailing_newline = true;
                        }
                    }
                    _ => {}
                }
            }
        }
        cfg
    }
}

pub fn format_source(src: &str) -> Result<String, String> {
    format_source_with_config(src, &FmtConfig::default())
}

pub fn format_source_with_config(src: &str, cfg: &FmtConfig) -> Result<String, String> {
    let norm = src.strip_prefix('\u{FEFF}').unwrap_or(src).replace("\r\n", "\n").replace('\r', "\n");
    // Refuse to format syntactically broken code so we never corrupt a file.
    crate::parse_program(&norm).map_err(|e| e.to_string())?;
    let scanned = Lexer::new(&norm).scan();
    if let Some(error) = scanned.error {
        return Err(format!("lex error: {error}"));
    }
    let all_tokens = scanned.tokens;
    let mut tokens = all_tokens.iter().peekable();

    let raw_lines: Vec<&str> = norm.split('\n').collect();
    // Lines that begin inside a string or a comment, and lines that end in a
    // string, by number.
    let marks = |spans: &[(usize, usize)], from: usize, to: usize| {
        let mut marks = vec![false; raw_lines.len() + 2];
        for (first, last) in spans {
            marks[first + from..last + to].fill(true);
        }
        marks
    };
    let starts_in_string = marks(&scanned.string_lines, 1, 1);
    let ends_in_string = marks(&scanned.string_lines, 0, 0);
    let starts_in_comment = marks(&scanned.comment_lines, 1, 1);

    let mut out_lines: Vec<String> = Vec::with_capacity(raw_lines.len());
    let mut blocks = vec![Block::default()];
    // The level of the last line that starts with a token, and whether the
    // statement on it goes on.
    let mut last_level = 0;
    let mut goes_on = false;
    let mut blank_run: usize = 0;
    let unit = " ".repeat(cfg.indent_width);

    for (number, raw) in (1..).zip(&raw_lines) {
        let expanded = expand_leading_tabs(raw, cfg.indent_width);
        let trimmed_end = if ends_in_string[number] {
            expanded.as_str()
        } else {
            expanded.trim_end_matches([' ', '\t'])
        };
        let trimmed = trimmed_end.trim_start_matches([' ', '\u{c}']);
        let col = trimmed_end.len() - trimmed.len();

        if starts_in_string[number] {
            let same = if ends_in_string[number] { raw } else { raw.trim_end_matches([' ', '\t']) };
            out_lines.push(same.to_string());
        } else if starts_in_comment[number] {
            out_lines.push(trimmed_end.to_string());
        } else if trimmed.is_empty() {
            let outside = blocks.len() == 1 && blocks[0].brackets == 0;
            if blank_run < if outside { 2 } else { 1 } && !out_lines.is_empty() {
                out_lines.push(String::new());
            }
            blank_run += 1;
            continue;
        } else {
            while let Some(t) = tokens.next_if(|t| is_layout(&t.tok) && t.line <= number) {
                goes_on = false;
                Block::enter(&mut blocks, &t.tok, col, last_level);
            }
            let block = blocks.last().copied().unwrap_or_default();
            let level = if tokens.peek().is_some_and(|t| t.line == number || ends_in_string[number]) {
                // A `,` after the block of a function stands like a bracket.
                let closers = usize::from(trimmed.starts_with(','))
                    + trimmed.chars().take_while(|c| matches!(c, ')' | ']' | '}')).count();
                last_level = block.level
                    + match block.brackets.saturating_sub(closers) {
                        0 => usize::from(goes_on && closers == 0),
                        depth => depth,
                    };
                last_level
            } else {
                comment_level(&blocks, col)
            };
            out_lines.push(format!("{}{trimmed}", unit.repeat(level)));
        }
        blank_run = 0;
        while let Some(t) = tokens.next_if(|t| t.line == number) {
            goes_on = !is_layout(&t.tok);
            Block::enter(&mut blocks, &t.tok, col, last_level);
        }
    }

    while out_lines.last().is_some_and(|l| l.is_empty()) {
        out_lines.pop();
    }
    let mut result = out_lines.join("\n");
    if cfg.trailing_newline && !result.is_empty() {
        result.push('\n');
    }

    // Formatting must not change what the program means.
    let formatted = Lexer::new(&result)
        .tokenize()
        .map_err(|e| format!("formatter internal error: {e}"))?;
    if !same_program(&all_tokens, &formatted) {
        return Err("formatter internal error: the result is another program; the file is unchanged".to_string());
    }
    Ok(result)
}

fn expand_leading_tabs(line: &str, indent_width: usize) -> String {
    let mut out = String::new();
    let mut in_lead = true;
    let tab_spaces = " ".repeat(indent_width);
    for ch in line.chars() {
        if in_lead && (ch == '\t' || ch == ' ') {
            if ch == '\t' {
                out.push_str(&tab_spaces);
            } else {
                out.push(' ');
            }
        } else {
            in_lead = false;
            out.push(ch);
        }
    }
    out
}

fn comment_level(blocks: &[Block], column: usize) -> usize {
    match blocks.last() {
        Some(block) if column > block.column => block.level + 1,
        _ => blocks.iter().rfind(|b| b.column <= column).map_or(0, |b| b.level),
    }
}

/// An indented block around the current line.
#[derive(Clone, Copy, Default)]
struct Block {
    /// Its indentation in the source.
    column: usize,
    /// Its indentation in the result, in steps.
    level: usize,
    /// The brackets that are open in it.
    brackets: usize,
}

impl Block {
    /// Note a token of a line that starts at `column`. `level` is the one of
    /// the line before it.
    fn enter(blocks: &mut Vec<Block>, tok: &Tok, column: usize, level: usize) {
        let Some(block) = blocks.last_mut() else { return };
        match tok {
            Tok::Indent => {
                // Inside brackets the line with the `fn` counts.
                let around = if block.brackets > 0 { level } else { block.level };
                blocks.push(Block {
                    column,
                    level: around + 1,
                    brackets: 0,
                });
            }
            Tok::Dedent => {
                blocks.pop();
            }
            Tok::LParen | Tok::LBracket | Tok::LBrace => block.brackets += 1,
            Tok::RParen | Tok::RBracket | Tok::RBrace => block.brackets = block.brackets.saturating_sub(1),
            _ => {}
        }
    }
}

/// Whether the tokens differ in their places only. A file may lack the end of
/// its last line.
fn same_program(a: &[Token], b: &[Token]) -> bool {
    let relevant = |tokens: &[Token]| -> Vec<Tok> {
        let next = tokens.iter().skip(1).map(|t| &t.tok).chain([&Tok::Eof]);
        let ends = |tok: &Tok, next: &Tok| *tok == Tok::Newline && matches!(next, Tok::Dedent | Tok::Eof);
        tokens.iter().zip(next).filter(|(t, next)| !ends(&t.tok, next)).map(|(t, _)| t.tok.clone()).collect()
    };
    relevant(a) == relevant(b)
}

fn is_layout(tok: &Tok) -> bool {
    matches!(tok, Tok::Newline | Tok::Indent | Tok::Dedent | Tok::Eof)
}

fn collect_lm_files(root: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if root.is_file() {
        out.push(root.to_path_buf());
        return Ok(());
    }
    if !root.exists() {
        return Err(format!("path does not exist: {}", root.display()));
    }
    let rd = std::fs::read_dir(root)
        .map_err(|e| format!("cannot read directory {}: {e}", root.display()))?;
    let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        if matches!(
            name.as_str(),
            ".git" | "target" | ".lumen_cache" | "node_modules" | "venv" | "lumen_modules"
        ) {
            continue;
        }
        let p = entry.path();
        if p.is_dir() {
            collect_lm_files(&p, out)?;
        } else if p.extension().and_then(|s| s.to_str()) == Some("lm") {
            out.push(p);
        }
    }
    Ok(())
}

pub fn run_fmt(args: &[String]) -> Result<(), String> {
    let mut check = false;
    let mut use_stdin = false;
    let mut paths: Vec<PathBuf> = Vec::new();
    for a in args {
        if a == "--check" {
            check = true;
        } else if a == "--stdin" {
            use_stdin = true;
        } else if a == "--help" || a == "-h" {
            println!("usage: lumen fmt [paths...] [--check] [--stdin]");
            return Ok(());
        } else {
            paths.push(PathBuf::from(a));
        }
    }
    if use_stdin {
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .map_err(|e| format!("cannot read stdin: {e}"))?;
        let cfg = FmtConfig::load_upwards(Path::new("."));
        let formatted = format_source_with_config(&buf, &cfg)?;
        if check {
            if formatted != buf.replace("\r\n", "\n") {
                return Err("stdin needs formatting".into());
            }
            return Ok(());
        }
        print!("{formatted}");
        return Ok(());
    }
    if paths.is_empty() {
        paths.push(PathBuf::from("."));
    }

    let mut files = Vec::new();
    for p in &paths {
        collect_lm_files(p, &mut files)?;
    }
    if files.is_empty() {
        println!("fmt: no .lm files found");
        return Ok(());
    }

    let mut unformatted = Vec::new();
    let mut changed_count = 0usize;
    for f in &files {
        let cfg = FmtConfig::load_upwards(f);
        let src = crate::file_lookup::read_text(f)
            .map_err(|e| format!("cannot read {}: {e}", f.display()))?;
        let formatted = format_source_with_config(&src, &cfg)
            .map_err(|e| format!("{}: {e}", f.display()))?;
        let norm_orig = src.replace("\r\n", "\n");
        if formatted != norm_orig {
            if check {
                println!("needs formatting: {}", f.display());
                unformatted.push(f.clone());
            } else {
                std::fs::write(f, formatted.as_bytes())
                    .map_err(|e| format!("cannot write {}: {e}", f.display()))?;
                changed_count += 1;
                println!("formatted {}", f.display());
            }
        }
    }

    if check {
        if !unformatted.is_empty() {
            return Err(format!(
                "{} file(s) need formatting",
                unformatted.len()
            ));
        }
        println!("fmt --check: {} file(s) clean", files.len());
    } else {
        println!(
            "fmt: formatted {} of {} file(s)",
            changed_count,
            files.len()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::format_source;

    #[test]
    fn functions_in_brackets_strings_and_continued_lines_keep_their_meaning() {
        let source = "\
fn main():
  let s = \"\"\"a
   b \x20
\"\"\"
  r.on(\"x\", fn(a):
      if a: return 1

      # note
      return {
        \"k\": a,
      }
  , 2)
  if s \\
   and s:
     xs
       .map(f)
";
        let want = "\
fn main():
    let s = \"\"\"a
   b \x20
\"\"\"
    r.on(\"x\", fn(a):
        if a: return 1

        # note
        return {
            \"k\": a,
        }
    , 2)
    if s \\
        and s:
        xs
            .map(f)
";
        assert_eq!(super::format_source(source).unwrap(), want);
        assert_eq!(super::format_source(want).unwrap(), want);
    }

    #[test]
    fn idempotent_and_preserves_comments_and_raw_strings() {
        let input = "\
fn add(a: int, b: int) -> int:
  # keep comment
  if a > 0:
    let pat = r\"C:\\\\Users\\\\test\"
    return a + b
  return b
";
        let f1 = format_source(input).unwrap();
        let f2 = format_source(&f1).unwrap();
        assert_eq!(f1, f2, "formatter must be idempotent");
        assert!(f1.contains("    # keep comment"));
        assert!(f1.contains("        let pat = r\"C:\\\\Users\\\\test\""));
        assert!(f1.contains("        return a + b"));
    }

    #[test]
    fn nested_brackets_mixed_indent_block_comments_and_config() {
        let input = "\
fn build_matrix() -> int:
\t let x = foo( #[ inline note ]#
\t   [1,
\t    2],
\t   bar(3)
\t )
\t return x
";
        let f1 = format_source(input).unwrap();
        let f2 = format_source(&f1).unwrap();
        assert_eq!(f1, f2);
        assert!(f1.contains("    let x = foo( #[ inline note ]#"));
        assert!(f1.contains("            2],"));
        assert!(f1.contains("    )\n") || f1.contains("        )\n"));

        let cfg = super::FmtConfig::parse("indent_width = 2\ntrailing_newline = false\n");
        let small = super::format_source_with_config("fn f():\n    return 1\n", &cfg).unwrap();
        assert_eq!(small, "fn f():\n  return 1");
    }
}
