//! File lookups for one compilation. A large project imports the same modules
//! from many places, and each import tries several paths. Asking the system
//! for each of them took longer than parsing all modules.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

thread_local! {
    static UNSAVED: RefCell<HashMap<PathBuf, String>> = RefCell::default();
}

/// While the result lives, imports on this thread read `texts` (by canonical
/// path) instead of the files. An editor checks what it has not saved.
pub fn use_unsaved(texts: HashMap<PathBuf, String>) -> impl Drop {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            UNSAVED.with(|u| u.borrow_mut().clear());
        }
    }
    UNSAVED.with(|u| *u.borrow_mut() = texts);
    Reset
}

/// The text of a source file, unsaved or from the disk.
pub fn read_source(path: &Path) -> std::io::Result<String> {
    match UNSAVED.with(|u| u.borrow().get(path).cloned()) {
        Some(text) => Ok(text),
        None => read_text(path),
    }
}

/// The text of a file. The error for other bytes than UTF-8 says where they
/// are, and how to fix the file.
pub fn read_text(path: &Path) -> std::io::Result<String> {
    String::from_utf8(std::fs::read(path)?).map_err(|e| {
        let (at, bytes) = (e.utf8_error().valid_up_to(), e.as_bytes());
        let message = if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
            "it is UTF-16 text; save it as UTF-8".to_string()
        } else {
            let before = String::from_utf8_lossy(&bytes[..at]);
            let line = before.matches('\n').count() + 1;
            let column = before.rsplit('\n').next().unwrap_or_default().chars().count() + 1;
            let byte = bytes[at];
            format!("the byte 0x{byte:02X} at line {line}, column {column} is not UTF-8 text; save the file as UTF-8")
        };
        std::io::Error::new(std::io::ErrorKind::InvalidData, message)
    })
}

/// The canonical path of an unsaved file that is not on the disk yet.
fn unsaved_only(path: &Path) -> Option<PathBuf> {
    if UNSAVED.with(|u| u.borrow().is_empty()) || path.exists() {
        return None;
    }
    let full = std::fs::canonicalize(path.parent()?).ok()?.join(path.file_name()?);
    UNSAVED.with(|u| u.borrow().contains_key(&full)).then_some(full)
}

/// After this many lookups in a directory, it is listed. Before that, a small
/// script does not pay for listing a directory with many files.
const LIST_AFTER: usize = 8;

struct Entry {
    name: String,
    is_plain_file: bool,
}

enum Directory {
    Asked(usize),
    /// By name in lower case, because some file systems ignore case.
    Listed(Rc<HashMap<String, Entry>>),
}

/// What is known about a path without asking the system for it.
enum Known {
    PlainFile,
    Missing,
    Unsure,
}

#[derive(Default)]
pub struct Files {
    directories: RefCell<HashMap<PathBuf, Directory>>,
    canonical: RefCell<HashMap<PathBuf, PathBuf>>,
}

impl Files {
    pub fn is_file(&self, path: &Path) -> bool {
        match self.look(path) {
            Known::PlainFile => true,
            Known::Missing => unsaved_only(path).is_some(),
            Known::Unsure => path.is_file() || unsaved_only(path).is_some(),
        }
    }

    /// `std::fs::canonicalize`, but remembers what it found.
    pub fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf> {
        if let Some(found) = self.canonical.borrow().get(path) {
            return Ok(found.clone());
        }
        // Only the directory of a plain file can contain links.
        let found = match (self.look(path), path.parent(), path.file_name()) {
            (Known::PlainFile, Some(dir), Some(name)) => self.canonicalize(dir)?.join(name),
            _ => match unsaved_only(path) {
                Some(full) => full,
                None => std::fs::canonicalize(path)?,
            },
        };
        self.canonical
            .borrow_mut()
            .insert(path.to_path_buf(), found.clone());
        Ok(found)
    }

    fn look(&self, path: &Path) -> Known {
        let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else {
            return Known::Unsure;
        };
        // Other names can be equal in ways that only the file system knows.
        if dir.as_os_str().is_empty() || !name.is_ascii() {
            return Known::Unsure;
        }
        let Some(entries) = self.list(dir) else {
            return Known::Unsure;
        };
        match entries.get(&name.to_ascii_lowercase()) {
            Some(e) if e.is_plain_file && e.name == name => Known::PlainFile,
            Some(_) => Known::Unsure,
            None => Known::Missing,
        }
    }

    /// The entries of `dir`, or `None` if it was not asked for often enough or
    /// cannot be listed.
    fn list(&self, dir: &Path) -> Option<Rc<HashMap<String, Entry>>> {
        let mut directories = self.directories.borrow_mut();
        let known = match directories.get_mut(dir) {
            Some(known) => known,
            None => directories
                .entry(dir.to_path_buf())
                .or_insert(Directory::Asked(0)),
        };
        match known {
            Directory::Listed(entries) => return Some(Rc::clone(entries)),
            Directory::Asked(times) => {
                *times += 1;
                if *times <= LIST_AFTER {
                    return None;
                }
            }
        }
        let entries = Rc::new(read(dir)?);
        *known = Directory::Listed(Rc::clone(&entries));
        Some(entries)
    }
}

fn read(dir: &Path) -> Option<HashMap<String, Entry>> {
    let listing = match std::fs::read_dir(dir) {
        Ok(listing) => listing,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(HashMap::new()),
        Err(_) => return None,
    };
    let mut entries: HashMap<String, Entry> = HashMap::new();
    for entry in listing {
        let entry = entry.ok()?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let is_plain_file = entry.file_type().ok()?.is_file();
        // Two names that differ only in case: let the system decide.
        entries
            .entry(name.to_ascii_lowercase())
            .and_modify(|e| e.is_plain_file = false)
            .or_insert(Entry { name, is_plain_file });
    }
    Some(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_do_not_change_when_a_directory_is_listed() {
        let dir = std::env::temp_dir().join(format!("lumen_lookup_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub.lm")).unwrap();
        for name in ["one.lm", "Two.lm", "é.lm"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        let files = Files::default();
        let names = ["one.lm", "ONE.lm", "two.lm", "Two.lm", "é.lm", "É.lm", "sub.lm", "none.lm", "no/x.lm"];
        for round in 0..4 {
            for name in names {
                let path = dir.join(name);
                assert_eq!(files.is_file(&path), path.is_file(), "{name}, round {round}");
                assert_eq!(
                    files.canonicalize(&path).ok(),
                    std::fs::canonicalize(&path).ok(),
                    "{name}, round {round}"
                );
            }
        }
        assert!(matches!(files.directories.borrow()[&dir], Directory::Listed(_)));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
