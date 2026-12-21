//! Standard-library modules written in Lumen (LIB-01).
//!
//! Each module is compiled into the binary. A top-level `import <name>`
//! with no `<name>.lm` on the search path loads the embedded source, so a
//! project's own file of the same name still wins, as it does over native
//! modules. Diagnostics name the module `<stdlib>/<name>.lm`.

/// Directory shown for embedded modules in diagnostics and traces.
pub const VIRTUAL_DIR: &str = "<stdlib>";

static MODULES: &[(&str, &str)] = &[("csv", include_str!("../stdlib/csv.lm"))];

/// The embedded source of module `name`, if the stdlib has one.
pub fn source(name: &str) -> Option<&'static str> {
    MODULES.iter().find(|(n, _)| *n == name).map(|(_, s)| *s)
}

/// Names of every embedded module.
pub fn names() -> impl Iterator<Item = &'static str> {
    MODULES.iter().map(|(n, _)| *n)
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_embedded_module_parses() {
        for name in super::names() {
            let src = super::source(name).expect("listed module has a source");
            crate::parse_program(src).unwrap_or_else(|e| panic!("stdlib {name}.lm: {e:?}"));
        }
    }
}
