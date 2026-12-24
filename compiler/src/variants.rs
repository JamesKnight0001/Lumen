//! Errors about the variants of an enum. The parser finds them in one file, and
//! `call_args` and the type checker in a whole program.

pub(crate) fn unknown(owner: &str, name: &str, variants: &[&str]) -> String {
    format!("`{owner}` has no variant `{name}`; it has {}", variants.join(", "))
}

/// `fields` are the names of the values that the variant holds.
pub(crate) fn wrong_count(owner: &str, name: &str, fields: &[&str], given: usize) -> String {
    let named = fields.iter().all(|f| f.starts_with(char::is_alphabetic));
    let names = if named && !fields.is_empty() { format!(" ({})", fields.join(", ")) } else { String::new() };
    let values = if fields.len() == 1 { "value" } else { "values" };
    format!("`{owner}.{name}` takes {} {values}{names}, got {given}", fields.len())
}
