//! AST-validated, comment-preserving source formatter for Lumen (`lumen fmt`).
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
    let norm = src.strip_prefix('\u{FEFF}').unwrap_or(src).replace("\r\n", "\n");
    let pre_normalized: String = norm
        .split('\n')
        .map(|l| expand_leading_tabs(l, cfg.indent_width))
        .collect::<Vec<_>>()
        .join("\n");
    // Refuse to format syntactically broken code so we never corrupt a file.
    crate::parse_program(&pre_normalized).map_err(|e| e.to_string())?;

    let raw_lines: Vec<&str> = pre_normalized.split('\n').collect();

    let mut out_lines: Vec<String> = Vec::with_capacity(raw_lines.len());
    let mut indent_stack: Vec<usize> = vec![0];
    let mut bracket_stack: Vec<char> = Vec::new();
    let mut in_block_comment = false;
    let mut blank_run: usize = 0;
    let unit = " ".repeat(cfg.indent_width);

    for raw in raw_lines {
        let expanded = expand_leading_tabs(raw, cfg.indent_width);
        let trimmed_end = expanded.trim_end_matches([' ', '\t']);

        if in_block_comment {
            out_lines.push(trimmed_end.to_string());
            if trimmed_end.contains("]#") {
                in_block_comment = false;
            }
            blank_run = 0;
            continue;
        }

        let trimmed = trimmed_end.trim_start_matches(' ');
        let col = expanded.len() - trimmed.len();

        if trimmed.is_empty() {
            let max_blanks = if indent_stack.len() <= 1 && bracket_stack.is_empty() {
                2
            } else {
                1
            };
            if blank_run < max_blanks && !out_lines.is_empty() {
                out_lines.push(String::new());
            }
            blank_run += 1;
            continue;
        }
        blank_run = 0;

        if let Some(after) = trimmed.strip_prefix("#[") {
            let level = comment_level(&indent_stack, col);
            out_lines.push(format!("{}{trimmed}", unit.repeat(level)));
            if !after.contains("]#") {
                in_block_comment = true;
            }
            continue;
        }

        if trimmed.starts_with('#') {
            let level = comment_level(&indent_stack, col);
            out_lines.push(format!("{}{trimmed}", unit.repeat(level)));
            continue;
        }

        if !bracket_stack.is_empty() {
            let base = indent_stack.len().saturating_sub(1);
            let leading_closes = trimmed
                .chars()
                .take_while(|c| matches!(c, ')' | ']' | '}'))
                .count();
            let depth_here = bracket_stack.len().saturating_sub(leading_closes);
            let level = base + if trimmed.starts_with([')', ']', '}']) && depth_here == 0 {
                0
            } else {
                depth_here.max(1)
            };
            out_lines.push(format!("{}{trimmed}", unit.repeat(level)));
            in_block_comment = scan_paren_and_block(trimmed, &mut bracket_stack);
            continue;
        }

        let cur = *indent_stack.last().unwrap_or(&0);
        if col > cur {
            indent_stack.push(col);
        } else if col < cur {
            while indent_stack.len() > 1 && *indent_stack.last().unwrap() > col {
                indent_stack.pop();
            }
        }
        let level = indent_stack.len().saturating_sub(1);
        out_lines.push(format!("{}{trimmed}", unit.repeat(level)));

        in_block_comment = scan_paren_and_block(trimmed, &mut bracket_stack);
    }

    while out_lines.last().is_some_and(|l| l.is_empty()) {
        out_lines.pop();
    }
    let mut result = out_lines.join("\n");
    if cfg.trailing_newline && !result.is_empty() {
        result.push('\n');
    }

    // Sanity check that formatting preserved parseability.
    crate::parse_program(&result)
        .map_err(|e| format!("formatter internal error (parse mismatch): {e}"))?;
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

fn comment_level(indent_stack: &[usize], raw_col: usize) -> usize {
    if raw_col > *indent_stack.last().unwrap_or(&0) {
        return indent_stack.len();
    }
    if let Some(pos) = indent_stack.iter().rposition(|&w| w <= raw_col) {
        pos
    } else {
        indent_stack.len().saturating_sub(1)
    }
}

fn scan_paren_and_block(line: &str, stack: &mut Vec<char>) -> bool {
    let b = line.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'#' {
            if i + 1 < b.len() && b[i + 1] == b'[' {
                i += 2;
                let mut closed = false;
                while i + 1 < b.len() {
                    if b[i] == b']' && b[i + 1] == b'#' {
                        i += 2;
                        closed = true;
                        break;
                    }
                    i += 1;
                }
                if !closed {
                    return true;
                }
                continue;
            }
            break;
        }
        if b[i] == b'"' || b[i] == b'\'' {
            let raw = i > 0 && (b[i - 1] == b'r' || b[i - 1] == b'R');
            let q = b[i];
            i += 1;
            while i < b.len() {
                if !raw && b[i] == b'\\' {
                    i += 2;
                    continue;
                }
                if b[i] == q {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        match b[i] {
            b'(' | b'[' | b'{' => stack.push(b[i] as char),
            b')' | b']' | b'}' => {
                stack.pop();
            }
            _ => {}
        }
        i += 1;
    }
    false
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
        let src = std::fs::read_to_string(f)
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
