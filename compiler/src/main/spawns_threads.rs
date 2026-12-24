//! Whether `lumen run` has to build a program because it starts threads.
use lumenc::ast::{Item, Program};
use std::collections::HashSet;

/// How `thread.spawn(..)` looks in the syntax tree, whichever file has it.
const SPAWN: &str = "Method { obj: Ident(\"thread\"), name: \"spawn\"";

/// Whether code that can run calls `thread.spawn`. A package may start threads
/// in a function that this program never calls.
pub(super) fn check(prog: &Program) -> bool {
    let mut waiting = Vec::new();
    let mut functions = Vec::new();
    for item in prog {
        match item {
            Item::Fn(f) => functions.push((f.name.clone(), format!("{f:?}"))),
            Item::Struct(s) => functions.extend(s.methods.iter().map(|m| (m.name.clone(), format!("{m:?}")))),
            Item::Import(_) | Item::ExternBlock(_) => {}
            other => waiting.push(format!("{other:?}")),
        }
    }
    let spawns = |text: &String| text.contains(SPAWN);
    if !waiting.iter().chain(functions.iter().map(|(_, text)| text)).any(spawns) {
        return false;
    }
    let mut seen = HashSet::from(["main".to_string()]);
    loop {
        if waiting.iter().any(spawns) {
            return true;
        }
        // Every name in the code, and every text, which may be one too many.
        for text in waiting.drain(..) {
            seen.extend(text.split('"').map(str::to_string));
        }
        // By name only, so a method of any struct counts.
        let (reached, rest): (Vec<_>, Vec<_>) = functions.into_iter().partition(|(name, _)| seen.contains(name));
        if reached.is_empty() {
            return false;
        }
        functions = rest;
        waiting = reached.into_iter().map(|(_, text)| text).collect();
    }
}
