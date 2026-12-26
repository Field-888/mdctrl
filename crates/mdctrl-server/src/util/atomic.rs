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

/// Gives a file another name on the same volume and makes that durable.
///
/// Fails with [`io::ErrorKind::AlreadyExists`] if the new name is taken. A file that another
/// program creates there between the check and the rename is lost, so this is for names that nobody
/// else uses.
pub(crate) fn rename_file(from: &Path, to: &Path) -> io::Result<()> {
    require_free(to)?;
    fs::rename(from, to)?;
    sync_directory(to);
    if from.parent() != to.parent() {
        sync_directory(from);
    }
    Ok(())
}

fn require_free(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(io::ErrorKind::AlreadyExists.into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Creates `path`. Fails with [`io::ErrorKind::AlreadyExists`] and changes nothing if any entry
/// with that name exists, also when it appears during the call.
///
/// The file appears with its whole content and never with a part of it. `fallback` decides what
/// happens on a file system without hard links.
pub(crate) fn create_file(path: &Path, bytes: &[u8], fallback: Fallback) -> io::Result<()> {
    let link = |from: &Path, to: &Path| fs::hard_link(from, to);
    create_with(path, bytes, fallback, link, &|| {})
}

/// How a file is created where hard links do not exist. Neither way is perfect there.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Fallback {
    /// Never overwrites a file of another program. The new file is empty for a moment, and stays
    /// empty when the process is interrupted then. For files that are valid when they are empty.
    Reserve,
    /// The file is never empty. A file that another program creates between the last check and the
    /// rename is lost. For files that nobody else creates.
    Rename,
}

/// [`create_file`] with a replaceable link operation. `step` is called whenever the names or
/// contents on disk have changed, so that a test can look at the state of an interruption.
pub(crate) fn create_with(
    path: &Path,
    bytes: &[u8],
    fallback: Fallback,
    link: impl FnOnce(&Path, &Path) -> io::Result<()>,
    step: &dyn Fn(),
) -> io::Result<()> {
    let temporary = TemporaryFile::write(temporary_path(path)?, bytes)?;
    step();
    match link(&temporary.0, path) {
        Ok(()) => {
            step();
            drop(temporary);
        }
        Err(error) if has_no_hard_links(&error) => match fallback {
            Fallback::Reserve => place_reserved(temporary, path, step)?,
            Fallback::Rename => place_by_rename(temporary, path)?,
        },
        Err(error) => return Err(error),
    }
    step();
    sync_directory(path);
    Ok(())
}

/// Recognizes a file system that cannot link. FAT reports a missing permission, and the right to
/// create files in the directory was proven by the temporary file.
fn has_no_hard_links(error: &io::Error) -> bool {
    const NOT_SUPPORTED_ON_LINUX: i32 = 95;
    const INVALID_FUNCTION_ON_WINDOWS: i32 = 1;
    matches!(
        error.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported | io::ErrorKind::TooManyLinks
    ) || match error.raw_os_error() {
        Some(NOT_SUPPORTED_ON_LINUX) => cfg!(target_os = "linux"),
        Some(INVALID_FUNCTION_ON_WINDOWS) => cfg!(windows),
        _ => false,
    }
}

/// Reserves the name with an empty file and then replaces that file with the complete one.
///
/// Another program that puts its own file there meanwhile keeps it. Only a write into the reserved
/// file between the last check and the replacement would be lost.
fn place_reserved(temporary: TemporaryFile, path: &Path, step: &dyn Fn()) -> io::Result<()> {
    let reserved = OpenOptions::new().write(true).create_new(true).open(path)?;
    let reserved = reserved.metadata()?;
    step();
    if !is_untouched(path, &reserved)? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    fs::rename(&temporary.0, path).inspect_err(|_| {
        if is_untouched(path, &reserved).unwrap_or_default() {
            let _ = fs::remove_file(path);
        }
    })?;
    temporary.forget();
    Ok(())
}

/// Renames the complete file if nothing has its name yet.
fn place_by_rename(temporary: TemporaryFile, path: &Path) -> io::Result<()> {
    require_free(path)?;
    fs::rename(&temporary.0, path)?;
    temporary.forget();
    Ok(())
}

/// Returns whether `path` is still the empty file that was reserved.
fn is_untouched(path: &Path, reserved: &fs::Metadata) -> io::Result<bool> {
    let found = fs::symlink_metadata(path)?;
    #[cfg(unix)]
    let is_same = {
        use std::os::unix::fs::MetadataExt;
        (found.dev(), found.ino()) == (reserved.dev(), reserved.ino())
    };
    #[cfg(not(unix))]
    let is_same = found.created().ok() == reserved.created().ok();
    Ok(is_same && found.is_file() && found.len() == 0)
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
        create_file(&path, b"one", Fallback::Reserve).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"one");
        let error = create_file(&path, b"two", Fallback::Reserve).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), b"one");
        replace_file(&path, b"three").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"three");
        assert_eq!(directory.names(), ["a.toml"]);
    }

    #[test]
    fn renaming_never_overwrites() {
        let directory = TempDir::new();
        let (from, to) = (directory.path().join("a"), directory.path().join("b"));
        fs::write(&from, b"one").unwrap();
        fs::write(&to, b"two").unwrap();
        let error = rename_file(&from, &to).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&to).unwrap(), b"two");
        fs::remove_file(&to).unwrap();
        rename_file(&from, &to).unwrap();
        assert_eq!(directory.names(), ["b"]);
        assert_eq!(fs::read(&to).unwrap(), b"one");
    }

    #[test]
    fn failed_writes_clean_up() {
        let directory = TempDir::new();
        let target = directory.path().join("taken");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("child"), b"x").unwrap();
        assert!(replace_file(&target, b"new").is_err());
        assert!(create_file(&target, b"new", Fallback::Reserve).is_err());
        assert!(replace_file(&directory.path().join("missing/a"), b"new").is_err());
        assert_eq!(directory.names(), ["taken"]);
        assert_eq!(fs::read(target.join("child")).unwrap(), b"x");
    }

    fn without_links(_: &Path, _: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    /// Whatever moment an interruption hits, the target is missing or complete. It is empty only
    /// where hard links do not exist, and only if the caller has allowed that.
    #[test]
    fn an_interruption_never_leaves_a_part_of_the_content() {
        let (missing, complete) = (None, Some(b"content".to_vec()));
        let empty = Some(Vec::new());
        for (has_links, fallback, expected) in [
            (
                true,
                Fallback::Reserve,
                vec![&missing, &complete, &complete],
            ),
            (true, Fallback::Rename, vec![&missing, &complete, &complete]),
            (false, Fallback::Reserve, vec![&missing, &empty, &complete]),
            (false, Fallback::Rename, vec![&missing, &complete]),
        ] {
            let directory = TempDir::new();
            let path = directory.path().join("a");
            let states = std::cell::RefCell::new(Vec::new());
            let look = || states.borrow_mut().push(fs::read(&path).ok());
            let link = |from: &Path, to: &Path| {
                if has_links {
                    fs::hard_link(from, to)
                } else {
                    without_links(from, to)
                }
            };
            create_with(&path, b"content", fallback, link, &look).unwrap();
            assert_eq!(states.take().iter().collect::<Vec<_>>(), expected);
            assert_eq!(directory.names(), ["a"]);
        }
    }

    #[test]
    fn a_rename_without_hard_links_keeps_what_exists() {
        let directory = TempDir::new();
        let path = directory.path().join("a");
        for content in ["", "mine"] {
            fs::write(&path, content).unwrap();
            let created = create_with(&path, b"new", Fallback::Rename, without_links, &|| {});
            assert_eq!(created.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
            assert_eq!(fs::read(&path).unwrap(), content.as_bytes());
            assert_eq!(directory.names(), ["a"]);
        }
    }

    #[test]
    fn creation_without_hard_links_never_overwrites() {
        let directory = TempDir::new();
        let path = directory.path().join("a");
        fs::write(&path, b"mine").unwrap();
        let error =
            create_with(&path, b"new", Fallback::Reserve, without_links, &|| {}).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path).unwrap(), b"mine");

        // Another program writes into the reserved file, or puts its own file there.
        for replaces in [false, true] {
            fs::remove_file(&path).unwrap();
            let intrude = || {
                if fs::read(&path).is_ok_and(|content| content.is_empty()) {
                    if replaces {
                        fs::rename(directory.write("other", b"theirs"), &path).unwrap();
                    } else {
                        fs::write(&path, b"theirs").unwrap();
                    }
                }
            };
            let error =
                create_with(&path, b"new", Fallback::Reserve, without_links, &intrude).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
            assert_eq!(fs::read(&path).unwrap(), b"theirs");
            assert_eq!(directory.names(), ["a"]);
        }
    }

    #[test]
    fn other_link_failures_are_reported_and_leave_nothing() {
        let directory = TempDir::new();
        let path = directory.path().join("a");
        for kind in [
            io::ErrorKind::StorageFull,
            io::ErrorKind::ReadOnlyFilesystem,
        ] {
            let fail = |_: &Path, _: &Path| Err(kind.into());
            let error = create_with(&path, b"new", Fallback::Reserve, fail, &|| {}).unwrap_err();
            assert_eq!(error.kind(), kind);
            assert_eq!(directory.names(), [""; 0]);
        }
    }

    #[test]
    fn exactly_one_concurrent_creator_wins() {
        let directory = TempDir::new();
        let path = directory.path().join("a");
        let wins: Vec<bool> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8_u8)
                .map(|id| {
                    let path = &path;
                    scope.spawn(move || create_file(path, &[id; 64], Fallback::Reserve).is_ok())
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
