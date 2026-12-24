//! Complete-or-absent file writes.
//!
//! A reader sees either the old or the new content, never a part of it. The temporary file is
//! created in the directory of the target, because a rename is atomic only within one volume.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Replaces `path`, or creates it when it is missing.
pub(crate) fn replace_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temporary = TemporaryFile::write(temporary_path(path)?, bytes)?;
    fs::rename(&temporary.0, path)?;
    temporary.forget();
    sync_directory(path);
    Ok(())
}

/// Creates `path`. Fails with [`io::ErrorKind::AlreadyExists`] and changes nothing if any entry
/// with that name exists, also when it appears during the call.
pub(crate) fn create_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temporary = TemporaryFile::write(temporary_path(path)?, bytes)?;
    match fs::hard_link(&temporary.0, path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Err(error),
        // Some file systems have no hard links.
        Err(_) => create_directly(path, bytes)?,
    }
    drop(temporary);
    sync_directory(path);
    Ok(())
}

/// Not atomic for readers, but never overwrites. A partial file of this call is removed.
fn create_directly(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let file = OpenOptions::new().write(true).create_new(true).open(path)?;
    write_and_sync(file, bytes).inspect_err(|_| {
        let _ = fs::remove_file(path);
    })
}

fn write_and_sync(mut file: File, bytes: &[u8]) -> io::Result<()> {
    file.write_all(bytes)?;
    file.sync_all()
}

/// Makes a new directory entry durable where the platform allows opening a directory.
fn sync_directory(path: &Path) {
    if let Some(parent) = path.parent()
        && let Ok(directory) = File::open(parent)
    {
        let _ = directory.sync_all();
    }
}

fn temporary_path(path: &Path) -> io::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the path has no file name"))?;
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut temporary = name.to_owned();
    temporary.push(format!(".tmp-{}-{number}", std::process::id()));
    Ok(path.with_file_name(temporary))
}

/// Removes the file on drop, so that no error path leaves it behind.
struct TemporaryFile(PathBuf);

impl TemporaryFile {
    fn write(path: PathBuf, bytes: &[u8]) -> io::Result<Self> {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let temporary = Self(path);
        write_and_sync(file, bytes)?;
        Ok(temporary)
    }

    fn forget(mut self) {
        self.0 = PathBuf::new();
    }
}

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::testing::TempDir;

    #[test]
    fn replacing_and_creating_leave_no_temporary_files() {
        let directory = TempDir::new();
        let path = directory.path().join("a.toml");
        create_file(&path, b"one").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"one");
        let error = create_file(&path, b"two").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), b"one");
        replace_file(&path, b"three").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"three");
        assert_eq!(directory.names(), ["a.toml"]);
    }

    #[test]
    fn failed_writes_clean_up() {
        let directory = TempDir::new();
        let target = directory.path().join("taken");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("child"), b"x").unwrap();
        assert!(replace_file(&target, b"new").is_err());
        assert!(create_file(&target, b"new").is_err());
        assert!(replace_file(&directory.path().join("missing/a"), b"new").is_err());
        assert_eq!(directory.names(), ["taken"]);
        assert_eq!(fs::read(target.join("child")).unwrap(), b"x");
    }

    #[test]
    fn direct_creation_never_overwrites() {
        let directory = TempDir::new();
        let path = directory.path().join("a");
        create_directly(&path, b"one").unwrap();
        assert!(create_directly(&path, b"two").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"one");
    }

    #[test]
    fn exactly_one_concurrent_creator_wins() {
        let directory = TempDir::new();
        let path = directory.path().join("a");
        let wins: Vec<bool> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8_u8)
                .map(|id| {
                    let path = &path;
                    scope.spawn(move || create_file(path, &[id; 64]).is_ok())
                })
                .collect();
            threads.into_iter().map(|t| t.join().unwrap()).collect()
        });
        assert_eq!(wins.iter().filter(|won| **won).count(), 1);
        let winner = u8::try_from(wins.iter().position(|won| *won).unwrap()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), [winner; 64]);
        assert_eq!(directory.names(), ["a"]);
    }
}
