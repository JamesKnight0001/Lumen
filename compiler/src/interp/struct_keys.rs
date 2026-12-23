//! Struct keys of maps and sets, for the VM and the tree interpreter.
//!
//! A struct with `__eq__` is found through the value its `__hash__` gave when
//! it was inserted, so a search asks `__eq__` only about stored keys with the
//! same hash. A struct without `__eq__` is found by identity. The map keeps
//! only slot numbers and integers here, never values.
//!
//! `__eq__` and `__hash__` are user code that may use or change the same map.
//! No borrow of the map is held while they run, and `version` tells a search
//! that its slots are stale.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::{LumenMap, Value};

/// How often a search starts again because a method changed the map.
const MAX_RESTARTS: u32 = 1000;

/// Where a stored struct key is listed.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Tag {
    /// Has `__eq__`; `__hash__` gave this value.
    Hashed(i64),
    /// Has `__eq__` but no `__hash__`: all such keys share one bucket.
    Unhashed,
    /// Has no `__eq__`: found by the address of its fields.
    Identity(usize),
    /// Added without calling user code (`set.add`, `set.union`, `group_by`).
    /// The next search of a struct key files it.
    Pending,
}

#[derive(Default)]
pub(super) struct StructIndex {
    tags: HashMap<usize, Tag>,
    buckets: HashMap<Tag, Vec<usize>>,
    /// Changes whenever a struct key is added, removed or moved.
    version: u64,
}

impl StructIndex {
    fn file(&mut self, slot: usize, tag: Tag) {
        self.tags.insert(slot, tag);
        self.buckets.entry(tag).or_default().push(slot);
    }

    fn unfile(&mut self, slot: usize) -> bool {
        let Some(tag) = self.tags.remove(&slot) else { return false };
        if let Some(bucket) = self.buckets.get_mut(&tag) {
            if let Some(at) = bucket.iter().position(|&s| s == slot) {
                bucket.swap_remove(at);
            }
            if bucket.is_empty() {
                self.buckets.remove(&tag);
            }
        }
        true
    }

    fn bucket(&self, tag: Tag) -> &[usize] {
        self.buckets.get(&tag).map_or(&[], Vec::as_slice)
    }

    pub(super) fn removed(&mut self, slot: usize) {
        if self.unfile(slot) {
            self.version += 1;
        }
    }

    /// The map closed its gaps: `moves` has (old slot, new slot) of every
    /// struct key.
    pub(super) fn moved(&mut self, moves: &[(usize, usize)]) {
        let mut old = std::mem::take(&mut self.tags);
        self.buckets.clear();
        for &(from, to) in moves {
            if let Some(tag) = old.remove(&from) {
                self.file(to, tag);
            }
        }
        self.version += 1;
    }
}

fn address(key: &Value) -> usize {
    match key {
        Value::Struct { fields, .. } => Rc::as_ptr(fields) as *const () as usize,
        _ => 0,
    }
}

impl LumenMap {
    /// A struct key was appended at `slot`.
    pub(super) fn added_struct(&mut self, slot: usize) {
        let index = self.structs.get_or_insert_with(Default::default);
        index.file(slot, Tag::Pending);
        index.version += 1;
    }

    fn struct_version(&self) -> u64 {
        self.structs.as_ref().map_or(0, |index| index.version)
    }

    fn key_at(&self, slot: usize) -> Option<&Value> {
        Some(&self.entries.get(slot)?.as_ref()?.0)
    }

    fn pending_key(&self) -> Option<(usize, Value)> {
        let slot = *self.structs.as_ref()?.bucket(Tag::Pending).last()?;
        Some((slot, self.key_at(slot)?.clone()))
    }

    fn refile(&mut self, slot: usize, tag: Tag) {
        if let Some(index) = &mut self.structs {
            index.unfile(slot);
            index.file(slot, tag);
        }
    }

    /// The stored keys that may equal `key`, in insertion order. `true` marks
    /// the key itself where it needs no `__eq__`.
    fn candidates(&self, own: Tag, key: &Value) -> Vec<(usize, Value, bool)> {
        let Some(index) = &self.structs else { return Vec::new() };
        let shared = match own {
            Tag::Identity(_) => Tag::Unhashed,
            other => other,
        };
        let same = index.bucket(Tag::Identity(address(key))).iter().map(|&s| (s, true));
        let mut slots: Vec<(usize, bool)> =
            index.bucket(shared).iter().map(|&s| (s, false)).chain(same).collect();
        slots.sort_unstable();
        slots
            .into_iter()
            .filter_map(|(s, identical)| Some((s, self.key_at(s)?.clone(), identical)))
            .collect()
    }
}

/// An engine that can run the methods of a map key. The map operations of the
/// language are here, so that both engines share them.
pub(crate) trait MapHost {
    /// Calls a method of a struct; `None` when it has no such method.
    fn key_method(&mut self, recv: Value, name: &str, args: Vec<Value>) -> Option<Result<Value, String>>;
    fn has_key_method(&mut self, recv: &Value, name: &str) -> bool;
    fn key_truthy(&mut self, v: &Value) -> Result<bool, String>;

    fn key_hash(&mut self, key: &Value) -> Result<Option<i64>, String> {
        match self.key_method(key.clone(), "__hash__", Vec::new()) {
            None => Ok(None),
            Some(result) => match result? {
                Value::Int(n) => Ok(Some(n)),
                _ => Err("__hash__ must return int".into()),
            },
        }
    }

    /// The slot of a struct key, and the tag to file it under if it is new.
    fn find_struct_key(
        &mut self,
        m: &Rc<RefCell<LumenMap>>,
        key: &Value,
    ) -> Result<(Option<usize>, StructTag), String> {
        let hash = self.key_hash(key)?;
        let own = if self.has_key_method(key, "__eq__") {
            hash.map_or(Tag::Unhashed, Tag::Hashed)
        } else {
            Tag::Identity(address(key))
        };
        // A key without __eq__ can still equal a stored key that has one.
        let probe = match own {
            Tag::Identity(_) => hash.map_or(own, Tag::Hashed),
            other => other,
        };
        let mut restarts = 0;
        'search: loop {
            if restarts > MAX_RESTARTS {
                return Err("__eq__ or __hash__ changed the map on every try to find a key: \
                            do not add or remove keys of a map in the methods of its keys"
                    .into());
            }
            restarts += 1;
            let pending = m.borrow().pending_key();
            if let Some((slot, stored)) = pending {
                let tag = if self.has_key_method(&stored, "__eq__") {
                    self.key_hash(&stored)?.map_or(Tag::Unhashed, Tag::Hashed)
                } else {
                    Tag::Identity(address(&stored))
                };
                let mut map = m.borrow_mut();
                let still_there = matches!(map.key_at(slot), Some(k) if address(k) == address(&stored));
                if still_there {
                    map.refile(slot, tag);
                    // Filing is progress, not a change by a method.
                    restarts -= 1;
                }
                continue;
            }
            let version = m.borrow().struct_version();
            let candidates = m.borrow().candidates(probe, key);
            for (slot, stored, identical) in candidates {
                let equal = identical || {
                    match self.key_method(stored, "__eq__", vec![key.clone()]) {
                        Some(result) => {
                            let answer = result?;
                            self.key_truthy(&answer)?
                        }
                        None => false,
                    }
                };
                if m.borrow().struct_version() != version {
                    continue 'search;
                }
                if equal {
                    return Ok((Some(slot), StructTag(own)));
                }
            }
            return Ok((None, StructTag(own)));
        }
    }

    fn map_find_slot(&mut self, m: &Rc<RefCell<LumenMap>>, key: &Value) -> Result<Option<usize>, String> {
        if !matches!(key, Value::Struct { .. }) {
            return Ok(m.borrow().pos(key));
        }
        Ok(self.find_struct_key(m, key)?.0)
    }

    fn map_get(&mut self, m: &Rc<RefCell<LumenMap>>, key: &Value) -> Result<Option<Value>, String> {
        Ok(match self.map_find_slot(m, key)? {
            Some(slot) => m.borrow().get_slot(slot),
            None => None,
        })
    }

    fn map_has(&mut self, m: &Rc<RefCell<LumenMap>>, key: &Value) -> Result<bool, String> {
        Ok(self.map_find_slot(m, key)?.is_some())
    }

    fn map_set(&mut self, m: &Rc<RefCell<LumenMap>>, key: Value, val: Value) -> Result<(), String> {
        if !matches!(key, Value::Struct { .. }) {
            m.borrow_mut().set(key, val);
            return Ok(());
        }
        let (slot, tag) = self.find_struct_key(m, &key)?;
        m.borrow_mut().set_struct_slot(slot, key, val, tag);
        Ok(())
    }

    fn map_remove(&mut self, m: &Rc<RefCell<LumenMap>>, key: &Value) -> Result<Option<Value>, String> {
        if !matches!(key, Value::Struct { .. }) {
            return Ok(m.borrow_mut().remove(key));
        }
        Ok(match self.map_find_slot(m, key)? {
            Some(slot) => m.borrow_mut().remove_slot(slot),
            None => None,
        })
    }
}

/// The tag of a searched key, opaque outside this module.
pub(crate) struct StructTag(Tag);

impl LumenMap {
    fn set_struct_slot(&mut self, slot: Option<usize>, key: Value, val: Value, tag: StructTag) {
        self.ordered_pairs.take();
        if let Some(i) = slot {
            if let Some(entry) = &mut self.entries[i] {
                entry.1 = val;
            }
        } else {
            let end = self.entries.len();
            self.entries.push(Some((key, val)));
            self.len += 1;
            self.added_struct(end);
            self.refile(end, tag.0);
        }
    }
}
