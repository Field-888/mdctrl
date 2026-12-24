//! Git ignore rules of the workspace.
//!
//! The rules are read here and not by the walk of the `ignore` crate. The walk opens rule files in
//! every directory up to the root of the file system, reads them without a limit, and waits when
//! one of them is a pipe. Here only regular files of limited size are read, at most up to the root
//! of the repository. The syntax itself is still that of the crate.

use std::collections::HashMap;
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use ignore::Match;
use ignore::gitignore::{Gitignore, GitignoreBuilder};

use super::fs::FsMetadata;
use super::init::{GIT_IGNORE, MAX_RULE_BYTES};
use super::scan::FileStamp;

const GIT_DIR: &str = ".git";
const EXCLUDE_FILE: &str = "info/exclude";
/// Files that lead to the shared directory of a worktree contain one path.
const MAX_POINTER_BYTES: u64 = 64 * 1024;

/// Whether the Git rules of a directory can be used.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum GitRules {
    Usable,
    /// Some rules are not known. The others still apply.
    Unreadable,
    /// A pipe or device, which must not be opened.
    Blocking,
}

/// Compiled rules of one file.
#[derive(Debug)]
struct RuleFile {
    matcher: Gitignore,
    state: GitRules,
}

impl RuleFile {
    fn empty(state: GitRules) -> Arc<Self> {
        Arc::new(Self {
            matcher: Gitignore::empty(),
            state,
        })
    }
}

/// Directory to which the rules are relative, and the file that contains them. Several worktrees
/// share one `info/exclude`, and in each of them it applies to another directory.
type RuleKey = (PathBuf, PathBuf);
type RuleEntries = HashMap<RuleKey, (FileStamp, Arc<RuleFile>)>;

/// Rule files that were compiled since the last scan began.
#[derive(Debug, Default)]
pub(super) struct RuleCache(Mutex<RuleEntries>);

/// Rules of one directory.
struct Level {
    directory: PathBuf,
    ignore: Arc<RuleFile>,
    exclude: Arc<RuleFile>,
    is_repository: bool,
}

/// Rules on the way from the root of the repository to the current directory.
pub(super) struct GitScope {
    cache: Arc<RuleCache>,
    /// Outermost directory first. Empty when Git rules are not used.
    levels: Vec<Level>,
    /// Whether the repository around the workspace ignores the root or a directory above it. No rule
    /// further down can bring a file back then.
    is_root_ignored: bool,
    is_used: bool,
}

impl RuleCache {
    /// Forgets everything, so that a change without a new time or size counts for one scan at most.
    pub(super) fn clear(&self) {
        self.entries().clear();
    }

    fn entries(&self) -> std::sync::MutexGuard<'_, RuleEntries> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reads the rules in `path`, which are relative to `directory`.
    fn load(&self, directory: &Path, path: &Path, metadata: io::Result<Metadata>) -> Arc<RuleFile> {
        let metadata = match metadata {
            Ok(metadata) if metadata.is_dir() => return RuleFile::empty(GitRules::Usable),
            Ok(metadata) if !metadata.is_file() => return RuleFile::empty(GitRules::Blocking),
            Ok(metadata) => FsMetadata::from(metadata),
            Err(error) if is_missing(&error) => return RuleFile::empty(GitRules::Usable),
            Err(_) => return RuleFile::empty(GitRules::Unreadable),
        };
        let stamp = FileStamp::from(&metadata);
        let key = (directory.to_path_buf(), path.to_path_buf());
        if let Some((known, rules)) = self.entries().get(&key)
            && *known == stamp
        {
            return Arc::clone(rules);
        }
        let rules = match read_small(path, MAX_RULE_BYTES) {
            Ok(bytes) => Arc::new(compile(directory, &bytes)),
            Err(error) if is_missing(&error) => return RuleFile::empty(GitRules::Usable),
            Err(_) => return RuleFile::empty(GitRules::Unreadable),
        };
        self.entries().insert(key, (stamp, Arc::clone(&rules)));
        rules
    }
}

impl GitScope {
    /// Loads the rules that apply to the whole workspace. Without `is_used`, nothing is ignored.
    pub(super) fn new(cache: &Arc<RuleCache>, root: &Path, is_used: bool) -> Self {
        let mut scope = Self {
            cache: Arc::clone(cache),
            levels: Vec::new(),
            is_root_ignored: false,
            is_used,
        };
        if is_used {
            // Rules above the root belong to the workspace only if both are in the same repository.
            let height = root.ancestors().position(has_git).unwrap_or_default();
            let directories: Vec<_> = root.ancestors().take(height + 1).collect();
            for directory in directories.into_iter().rev() {
                if scope.is_ignored(directory, true) {
                    scope.is_root_ignored = true;
                    break;
                }
                scope.add(directory);
            }
        }
        scope
    }

    /// Returns whether Git ignores the workspace as a whole.
    pub(super) fn is_root_ignored(&self) -> bool {
        self.is_root_ignored
    }

    /// Worst state of all rules that are loaded.
    pub(super) fn state(&self) -> GitRules {
        let states = self
            .levels
            .iter()
            .flat_map(|level| [level.ignore.state, level.exclude.state]);
        states.max().unwrap_or(GitRules::Usable)
    }

    /// Adds the rules of a directory in the workspace and returns their state. Rules of directories
    /// that do not lead there are dropped.
    pub(super) fn enter(&mut self, directory: &Path) -> GitRules {
        if !self.is_used {
            return GitRules::Usable;
        }
        self.leave_for(directory);
        self.add(directory)
    }

    /// Returns whether Git ignores an entry whose parent directory was entered.
    pub(super) fn is_ignored(&mut self, path: &Path, is_directory: bool) -> bool {
        if self.is_root_ignored {
            return true;
        }
        self.leave_for(path);
        for level in self.levels.iter().rev() {
            match level.ignore.matcher.matched(path, is_directory) {
                Match::Ignore(_) => return true,
                Match::Whitelist(_) => return false,
                Match::None => {}
            }
            // Rules end at the border of a repository, whether the workspace is in one or not.
            // `info/exclude` comes last, because every `.gitignore` has precedence over it.
            if level.is_repository {
                let excluded = level.exclude.matcher.matched(path, is_directory);
                return excluded.is_ignore();
            }
        }
        false
    }

    fn leave_for(&mut self, path: &Path) {
        while let Some(level) = self.levels.last()
            && (path == level.directory || !path.starts_with(&level.directory))
        {
            self.levels.pop();
        }
    }

    fn add(&mut self, directory: &Path) -> GitRules {
        let path = directory.join(GIT_IGNORE);
        let metadata = path.symlink_metadata();
        // Git does not follow a symbolic link at this place.
        let is_link = metadata.as_ref().is_ok_and(Metadata::is_symlink);
        let ignore = if is_link {
            RuleFile::empty(GitRules::Usable)
        } else {
            self.cache.load(directory, &path, metadata)
        };
        let is_repository = has_git(directory);
        let exclude = match exclude_file(directory) {
            Ok(Some(path)) => self.cache.load(directory, &path, fs::metadata(&path)),
            Ok(None) => RuleFile::empty(GitRules::Usable),
            Err(state) => RuleFile::empty(state),
        };
        let state = ignore.state.max(exclude.state);
        self.levels.push(Level {
            directory: directory.to_path_buf(),
            ignore,
            exclude,
            is_repository,
        });
        state
    }
}

/// Finds `info/exclude` of the repository in a directory.
///
/// In a worktree or submodule `.git` is a file that names the actual directory. A worktree shares
/// the rules of its main repository.
fn exclude_file(directory: &Path) -> Result<Option<PathBuf>, GitRules> {
    let git = directory.join(GIT_DIR);
    let git = match fs::metadata(&git) {
        Ok(metadata) if metadata.is_dir() => git,
        Ok(_) => {
            let Some(place) = pointer(&git)? else {
                return Ok(None);
            };
            // The path is relative to the directory with the file.
            let Some(place) = place.strip_prefix("gitdir:") else {
                return Ok(None);
            };
            let own = directory.join(place.trim_start());
            match pointer(&own.join("commondir"))? {
                Some(common) => own.join(common),
                None => own,
            }
        }
        Err(error) if is_missing(&error) => return Ok(None),
        Err(_) => return Err(GitRules::Unreadable),
    };
    Ok(Some(git.join(EXCLUDE_FILE)))
}

/// Reads the first line of a small file. `None` when the file does not exist.
fn pointer(path: &Path) -> Result<Option<String>, GitRules> {
    match fs::metadata(path) {
        Ok(metadata) if !metadata.is_file() => return Err(GitRules::Blocking),
        Ok(_) => {}
        Err(error) if is_missing(&error) => return Ok(None),
        Err(_) => return Err(GitRules::Unreadable),
    }
    let bytes = read_small(path, MAX_POINTER_BYTES).map_err(|_| GitRules::Unreadable)?;
    let text = String::from_utf8(bytes).map_err(|_| GitRules::Unreadable)?;
    Ok(text.lines().next().map(str::to_owned))
}

/// Reads a file that was a regular file a moment ago. Fails above `limit` bytes.
fn read_small(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut bytes = Vec::new();
    if metadata.len() <= limit {
        file.take(limit + 1).read_to_end(&mut bytes)?;
        if u64::try_from(bytes.len()).is_ok_and(|length| length <= limit) {
            return Ok(bytes);
        }
    }
    Err(io::ErrorKind::FileTooLarge.into())
}

fn compile(directory: &Path, bytes: &[u8]) -> RuleFile {
    let mut builder = GitignoreBuilder::new(directory);
    let mut state = GitRules::Usable;
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    for line in bytes.split(|byte| *byte == b'\n') {
        match std::str::from_utf8(line.strip_suffix(b"\r").unwrap_or(line)) {
            // Git skips lines that it cannot parse.
            Ok(line) => {
                let _ = builder.add_line(None, line);
            }
            Err(_) if line.starts_with(b"#") => {}
            Err(_) => state = GitRules::Unreadable,
        }
    }
    match builder.build() {
        Ok(matcher) => RuleFile { matcher, state },
        Err(_) => RuleFile {
            matcher: Gitignore::empty(),
            state: GitRules::Unreadable,
        },
    }
}

fn has_git(directory: &Path) -> bool {
    directory.join(GIT_DIR).symlink_metadata().is_ok()
}

fn is_missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}
