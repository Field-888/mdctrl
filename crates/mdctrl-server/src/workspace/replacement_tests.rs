//! A workspace whose directory is replaced while it is initialized or opened.
//!
//! The replacement happens at every single look at the file system after the lock is held. Whatever
//! took the place of the workspace must stay as it is, down to the last byte and directory.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use mdctrl_protocol::ErrorInfo;

use super::open::{Host, open};
use super::testing::{Access, HookedFs};
use super::tests::{code, init, init_with};
use crate::assembly::StartupMode;
use crate::dispatch::report_to_error_info;
use crate::util::testing::TempDir;

/// Every directory, file and link below `root`. Directories have no content.
type Tree = BTreeMap<PathBuf, Option<Vec<u8>>>;

fn tree(root: &Path) -> Tree {
    fn visit(root: &Path, directory: &Path, found: &mut Tree) {
        for entry in fs::read_dir(directory).unwrap() {
            let entry = entry.unwrap();
            let (path, kind) = (entry.path(), entry.file_type().unwrap());
            let name = path.strip_prefix(root).unwrap().to_path_buf();
            if kind.is_dir() {
                found.insert(name, None);
                visit(root, &path, found);
            } else if kind.is_symlink() {
                let target = fs::read_link(&path).unwrap();
                found.insert(name, Some(target.into_os_string().into_encoded_bytes()));
            } else {
                found.insert(name, Some(fs::read(&path).unwrap()));
            }
        }
    }
    let mut found = Tree::new();
    visit(root, root, &mut found);
    found
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Replaced {
    Root,
    StateByDirectory,
    StateByLink,
    Lock,
    ConfigByLink,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Entry {
    Init,
    /// Repeats an initialization that has left temporary names, so that the cleanup removes them.
    InitAgain,
    Start(StartupMode),
}

/// Temporary name below the state directory.
const SECOND_NAME: &str = "config/local.toml.tmp-1-1";

/// Content of somebody else, with every directory that the workspace needs.
fn fill_state(state: &Path) {
    for name in ["history", "cache/tmp", "sessions", "config", "logs"] {
        fs::create_dir_all(state.join(name)).unwrap();
    }
    fs::write(state.join("lock"), "").unwrap();
    fs::write(state.join("server.json"), "{\"theirs\": true}").unwrap();
    fs::write(state.join(SECOND_NAME), "theirs").unwrap();
}

fn replace(kind: Replaced, root: &Path, away: &Path, outside: &Path) {
    let state = root.join(".mdctrl");
    match kind {
        Replaced::Root => {
            fs::rename(root, away.join("root")).unwrap();
            fill_state(&state);
            fs::write(root.join(".gitignore"), "mine").unwrap();
        }
        Replaced::StateByDirectory => {
            fs::rename(&state, away.join("state")).unwrap();
            fill_state(&state);
        }
        Replaced::StateByLink => {
            fs::rename(&state, away.join("state")).unwrap();
            symlink(outside, &state).unwrap();
        }
        Replaced::Lock => {
            fs::rename(state.join("lock"), away.join("lock")).unwrap();
            fs::write(state.join("lock"), "").unwrap();
        }
        Replaced::ConfigByLink => {
            let config = state.join("config");
            if config.exists() {
                fs::rename(&config, away.join("config")).unwrap();
            }
            symlink(outside.join("config"), &config).unwrap();
        }
    }
}

struct Attempt {
    result: Result<(), ErrorInfo>,
    /// Workspace and outside directory right after the replacement. `None` when it did not happen.
    replaced: Option<(Tree, Tree)>,
    root: PathBuf,
    parent: TempDir,
}

/// Runs an operation and replaces a part of the workspace at the look number `at` after the lock
/// was taken.
fn attempt(entry: Entry, kind: Replaced, at: usize) -> Attempt {
    let parent = TempDir::new();
    let root = parent.path().join("root");
    let (away, outside) = (parent.path().join("away"), parent.path().join("outside"));
    for directory in [&root, &away, &outside] {
        fs::create_dir(directory).unwrap();
    }
    fill_state(&outside);
    match entry {
        Entry::Init => fs::write(root.join(".gitignore"), "target").unwrap(),
        Entry::InitAgain => {
            init(&root).unwrap();
            let state = root.join(".mdctrl");
            fs::hard_link(state.join("config/local.toml"), state.join(SECOND_NAME)).unwrap();
        }
        Entry::Start(StartupMode::Full) => fs::write(root.join("mdctrl.toml"), "").unwrap(),
        Entry::Start(StartupMode::Inspect) => drop(init(&root).unwrap()),
    }
    let looks = AtomicUsize::new(0);
    let replaced = Arc::new(Mutex::new(None));
    let fs = {
        let (root, replaced) = (root.clone(), Arc::clone(&replaced));
        let (away, outside) = (away.clone(), outside.clone());
        let lock = Mutex::new(false);
        HookedFs::shared(move |access, path| {
            // Nobody asks for the lock file by its path before the lock is held.
            let mut is_locked = lock.lock().unwrap();
            *is_locked |= path.ends_with("lock");
            // A replacement directly before a change is the window that cannot be closed.
            if *is_locked && access != Access::Change && looks.fetch_add(1, Ordering::Relaxed) == at
            {
                replace(kind, &root, &away, &outside);
                *replaced.lock().unwrap() = Some((tree(&root), tree(&outside)));
            }
            Ok(())
        })
    };
    let host = Host {
        fs,
        ..Host::default()
    };
    let result = match entry {
        Entry::Init | Entry::InitAgain => init_with(&host, &root).map(drop),
        Entry::Start(mode) => open(&host, &root, mode)
            .map(drop)
            .map_err(report_to_error_info),
    };
    let replaced = replaced.lock().unwrap().take();
    Attempt {
        result,
        replaced,
        root,
        parent,
    }
}

fn assert_nothing_is_written_after(entry: Entry, kind: Replaced) {
    let mut at = 0;
    loop {
        let Attempt {
            result,
            replaced,
            root,
            parent,
        } = attempt(entry, kind, at);
        let Some((workspace, outside)) = replaced else {
            // Every look was tried, and without a replacement the operation succeeds.
            result.unwrap();
            assert!(!root.join(".mdctrl").join(SECOND_NAME).exists());
            assert!(at > 5, "{entry:?} looked only {at} times");
            return;
        };
        let place = format!("{entry:?}, {kind:?} at look {at}");
        assert_eq!(tree(&parent.path().join("outside")), outside, "{place}");
        if kind == Replaced::ConfigByLink {
            // The workspace itself is still the same one, so only its files are written.
            assert!(root.join(".mdctrl/config").is_symlink(), "{place}");
        } else {
            let (mut expected, mut found) = (workspace, tree(&root));
            if (entry, kind) == (Entry::InitAgain, Replaced::Lock) {
                // The last look before this deletion is at the file and not at the lock. In the same
                // directory it can only remove a second name of the same content.
                let name = Path::new(".mdctrl").join(SECOND_NAME);
                expected.remove(&name);
                found.remove(&name);
            }
            assert_eq!(found, expected, "{place}");
            assert_eq!(code(result), "workspace.state_invalid", "{place}");
        }
        // The lock is free again, and the original workspace can still be completed.
        if kind == Replaced::Root {
            init(&parent.path().join("away/root")).unwrap();
        }
        at += 1;
    }
}

const ENTRIES: [Entry; 4] = [
    Entry::Init,
    Entry::InitAgain,
    Entry::Start(StartupMode::Full),
    Entry::Start(StartupMode::Inspect),
];

#[test]
fn nothing_is_written_after_the_root_was_replaced() {
    for entry in ENTRIES {
        assert_nothing_is_written_after(entry, Replaced::Root);
    }
}

#[test]
fn nothing_is_written_after_the_state_directory_was_replaced() {
    for entry in ENTRIES {
        assert_nothing_is_written_after(entry, Replaced::StateByDirectory);
        assert_nothing_is_written_after(entry, Replaced::StateByLink);
    }
}

#[test]
fn nothing_is_written_after_the_lock_file_was_replaced() {
    for entry in ENTRIES {
        assert_nothing_is_written_after(entry, Replaced::Lock);
    }
}

#[test]
fn nothing_is_written_through_a_directory_that_became_a_link() {
    for entry in [
        Entry::Init,
        Entry::InitAgain,
        Entry::Start(StartupMode::Full),
    ] {
        assert_nothing_is_written_after(entry, Replaced::ConfigByLink);
    }
}
