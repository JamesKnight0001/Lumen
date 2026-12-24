//! Folders of our own inside the temporary folder.
//!
//! Every user of a computer can write to the temporary folder. A program that
//! uses a name there which others can guess may run or read what they left
//! under it. So a name is random, and the folder is only ours if we made it.

use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};

/// 16 random hex digits.
pub fn random_name() -> Result<String> {
    let mut bytes = [0u8; 8];
    crate::builtins::fill_csprng(&mut bytes).map_err(Error::other)?;
    Ok(format!("{:016x}", u64::from_le_bytes(bytes)))
}

/// A new folder that only this user can open. It is deleted with the value.
pub struct PrivateDir(PathBuf);

impl PrivateDir {
    /// `<temporary folder>/<purpose>-<random name>`
    pub fn new(purpose: &str) -> Result<Self> {
        Self::create(&std::env::temp_dir(), || Ok(format!("{purpose}-{}", random_name()?)))
    }

    /// The first name whose folder is not there yet.
    fn create(parent: &Path, mut name: impl FnMut() -> Result<String>) -> Result<Self> {
        #[allow(unused_mut)]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        for _ in 0..100 {
            let dir = parent.join(name()?);
            match builder.create(&dir) {
                Ok(()) => return Ok(PrivateDir(dir)),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Err(Error::new(ErrorKind::AlreadyExists, "every name for a temporary folder is taken"))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// The folder, for a caller that deletes it itself.
    pub fn keep(mut self) -> PathBuf {
        std::mem::take(&mut self.0)
    }
}

impl Drop for PrivateDir {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_that_was_there_before_is_never_used() {
        let parent = PrivateDir::new("lumen-private-dir-test").unwrap();
        let planted = parent.path().join("taken");
        std::fs::create_dir(&planted).unwrap();
        std::fs::write(planted.join("runner.exe"), "planted").unwrap();

        let mut names = ["taken", "taken", "free"].into_iter();
        let dir = PrivateDir::create(parent.path(), || Ok(names.next().unwrap().to_string())).unwrap();
        assert_eq!(dir.path(), parent.path().join("free"));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777, 0o700);
        }
        assert!(PrivateDir::create(parent.path(), || Ok("taken".to_string())).is_err());
        assert!(PrivateDir::create(&parent.path().join("missing"), || Ok("a".to_string())).is_err());

        let gone = dir.path().to_path_buf();
        drop(dir);
        assert!(!gone.exists());
        assert!(planted.join("runner.exe").exists());
    }

    #[test]
    fn names_do_not_repeat() {
        let names: std::collections::HashSet<String> = (0..64).map(|_| random_name().unwrap()).collect();
        assert_eq!(names.len(), 64);
    }
}
