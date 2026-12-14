//! Comment-preserving, idempotent source formatter for Lumen (`lumen fmt`).
use std::path::{Path, PathBuf};

pub fn format_source(src: &str) -> Result<String, String> {
    // Refuse to format syntactically broken code so we never corrupt a file.
    crate::parse_program(src).map_err(|e| e.to_string())?;

    let norm = src.strip_prefix('\u{FEFF}').unwrap_or(src).replace("\r\n", "\n");
    let raw_lines: Vec<&str> = norm.split('\n').collect();

    let mut out_lines: Vec<String> = Vec::with_capacity(raw_lines.len());
    let mut indent_stack: Vec<usize> = vec![0];
    let mut paren_depth: i32 = 0;
    let mut in_block_comment = false;
    let mut blank_run: usize = 0;

    for raw in raw_lines {
        let expanded = expand_leading_tabs(raw);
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
            let max_blanks = if indent_stack.len() <= 1 && paren_depth == 0 {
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
            out_lines.push(format!("{}{trimmed}", " ".repeat(level * 4)));
            if !after.contains("]#") {
                in_block_comment = true;
            }
            continue;
        }

        if trimmed.starts_with('#') {
            let level = comment_level(&indent_stack, col);
            out_lines.push(format!("{}{trimmed}", " ".repeat(level * 4)));
            continue;
        }

        if paren_depth > 0 {
            let base = indent_stack.len().saturating_sub(1);
            let cont = if trimmed.starts_with([')', ']', '}']) {
                base
            } else {
                base + 1
            };
            out_lines.push(format!("{}{trimmed}", " ".repeat(cont * 4)));
            let (dp, opened_block) = scan_paren_and_block(trimmed);
            paren_depth = (paren_depth + dp).max(0);
            in_block_comment = opened_block;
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
        out_lines.push(format!("{}{trimmed}", " ".repeat(level * 4)));

        let (dp, opened_block) = scan_paren_and_block(trimmed);
        paren_depth = (paren_depth + dp).max(0);
        in_block_comment = opened_block;
    }

    while out_lines.last().is_some_and(|l| l.is_empty()) {
        out_lines.pop();
    }
    let mut result = out_lines.join("\n");
    if !result.is_empty() {
        result.push('\n');
    }

    // Sanity check that formatting preserved parseability.
    crate::parse_program(&result)
        .map_err(|e| format!("formatter internal error (parse mismatch): {e}"))?;
    Ok(result)
}

fn expand_leading_tabs(line: &str) -> String {
    let mut out = String::new();
    let mut in_lead = true;
    for ch in line.chars() {
        if in_lead && ch == '\t' {
            out.push_str("    ");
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

fn scan_paren_and_block(line: &str) -> (i32, bool) {
    let b = line.as_bytes();
    let mut i = 0usize;
    let mut dp = 0i32;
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
                    return (dp, true);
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
            b'(' | b'[' | b'{' => dp += 1,
            b')' | b']' | b'}' => dp -= 1,
            _ => {}
        }
        i += 1;
    }
    (dp, false)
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
            ".git" | "target" | ".lumen_cache" | "node_modules" | "venv"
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
    let mut paths: Vec<PathBuf> = Vec::new();
    for a in args {
        if a == "--check" {
            check = true;
        } else if a == "--help" || a == "-h" {
            println!("usage: lumen fmt [paths...] [--check]");
            return Ok(());
        } else {
            paths.push(PathBuf::from(a));
        }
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
        let src = std::fs::read_to_string(f)
            .map_err(|e| format!("cannot read {}: {e}", f.display()))?;
        let formatted = format_source(&src)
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
}
