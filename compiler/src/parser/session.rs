//! What an interactive session keeps from its earlier inputs. Each input is
//! compiled together with everything declared before it, so that it means the
//! same as in a file. Only its own statements run.
use super::enums::EnumMap;
use super::Parser;
use crate::ast::{Item, Program, Stmt, Type};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Default)]
pub struct Session {
    enums: EnumMap,
    /// Everything declared, without the statements and imports.
    items: Vec<Item>,
    /// The constants, those with a value that only the running program knows
    /// included.
    pub(crate) constants: HashSet<String>,
    /// The names in brackets of generic functions and types.
    type_params: Vec<String>,
    /// The known types of variables, and which of them are declared.
    pub(crate) types: HashMap<String, Type>,
    pub(crate) declared: HashSet<String>,
    /// The statics of earlier inputs, which have their values already.
    pub(crate) statics: HashSet<String>,
    /// All variables.
    pub(crate) variables: HashSet<String>,
}

fn name_of(item: &Item) -> Option<&str> {
    match item {
        Item::Fn(f) => Some(&f.name),
        Item::Struct(s) => Some(&s.name),
        Item::Enum(e) => Some(&e.name),
        Item::Trait(t) => Some(&t.name),
        Item::TypeAlias { name, .. } | Item::Const { name, .. } | Item::Static { name, .. } => Some(name),
        Item::Stmt(Stmt::Let { name, .. }) => Some(name),
        _ => None,
    }
}

impl Session {
    /// The enums, for a parser that reads the next input.
    pub(super) fn enums(&self) -> EnumMap {
        self.enums.clone()
    }

    pub(super) fn has_enum(&self, name: &str) -> bool {
        self.enums.contains_key(name)
    }

    /// A new meaning of `name` replaces the one it had.
    fn forget(&mut self, name: &str) {
        self.enums.remove(name);
        self.constants.remove(name);
        self.types.remove(name);
        self.declared.remove(name);
        self.variables.remove(name);
        self.items.retain(|item| name_of(item) != Some(name));
    }

    /// Put what the session has ahead of a new input. An `impl` block adds to
    /// a struct or an enum, and everything else that has a name replaces it.
    fn add_to(&mut self, input: Program) -> Program {
        for item in &input {
            match item {
                Item::Import(import) => {
                    let alias = |n: &String| import.name_aliases.iter().find(|(from, _)| from == n).map_or(n, |(_, to)| to).clone();
                    import.names.iter().map(alias).for_each(|n| self.forget(&n));
                    if import.names.is_empty() {
                        let last = import.module.rsplit('.').next().unwrap_or_default();
                        self.forget(import.alias.as_deref().unwrap_or(last));
                    }
                }
                Item::Struct(s) if s.fields.is_empty() && !s.methods.is_empty() => {}
                _ => {
                    if let Some(name) = name_of(item) {
                        self.forget(name);
                    }
                }
            }
        }
        let mut program = self.items.clone();
        self.statics = program.iter().filter(|i| matches!(i, Item::Static { .. })).filter_map(name_of).map(String::from).collect();
        program.extend(input);
        program
    }

    fn keep(&mut self, program: &[Item]) {
        self.items = program.iter().filter(|i| !matches!(i, Item::Stmt(_) | Item::Import(_))).cloned().collect();
    }

    /// What a checked input says about its variables. `types` has what the
    /// checker found out about them.
    pub(crate) fn keep_variables(&mut self, program: &[Item], mut types: HashMap<String, Type>) {
        for item in program {
            let (Item::Stmt(Stmt::Let { name, ty, .. }) | Item::Static { name, ty, .. }) = item else { continue };
            self.variables.insert(name.clone());
            if matches!(ty, Type::Unknown) {
                self.declared.remove(name);
            } else {
                self.declared.insert(name.clone());
            }
            if matches!(item, Item::Static { mutable: false, .. }) {
                self.constants.insert(name.clone());
            }
        }
        types.retain(|_, ty| !matches!(ty, Type::Unknown));
        self.types = types;
    }

    /// The input ended with an error, so its variables may not have the values
    /// that the checker expected.
    pub fn forget_values(&mut self) {
        let declared = &self.declared;
        self.types.retain(|name, _| declared.contains(name));
    }
}

impl Parser {
    /// Go on after the inputs of `session`.
    pub(crate) fn after(mut self, session: Session) -> Self {
        self.enums = session.enums();
        self.type_params.clone_from(&session.type_params);
        self.session = Some(session);
        self
    }

    /// The session with what this input adds, after `parse_program`.
    pub(crate) fn take_session(&mut self) -> Session {
        self.session.take().unwrap_or_default()
    }

    pub(super) fn with_earlier_items(&mut self, items: Program) -> Program {
        let Some(session) = &mut self.session else { return items };
        let constants: Vec<String> = items
            .iter()
            .filter(|item| matches!(item, Item::Const { .. }))
            .filter_map(|item| name_of(item).map(String::from))
            .collect();
        let program = session.add_to(items);
        session.constants.extend(constants);
        program
    }

    pub(super) fn keep_items(&mut self, program: &[Item]) {
        if let Some(session) = &mut self.session {
            session.enums = self.enums.clone();
            session.type_params.clone_from(&self.type_params);
            session.keep(program);
        }
    }
}
