//! Files that look like workspace state but belong to someone else are never changed or used.

use std::fs;
use std::path::Path;

use super::open::Host;
use super::server_file::ServerState;
use super::testing::{Access, HookedFs};
use super::tests::{META, VALID_META, code, detail, files, init, init_with, start};
use crate::assembly::StartupMode;
use crate::logging::Log;
use crate::util::testing::TempDir;

/// Every name that an interrupted write can leave, with a beginning of what is written there.
pub(super) const LEFTOVERS: [(&str, &str); 5] = [
    ("mdctrl.toml.tmp-12-0", "# Shared mdctrl settings."),
    (".gitignore.tmp-12-3", ".mdc"),
    (
        ".mdctrl/meta.toml.tmp-9-1",
        "# Workspace identity, maintained by mdctrl. Do not edit.\nworkspace_id = \"ws-12",
    ),
    (
        ".mdctrl/server.json.tmp-9-1",
        "{\n  \"format\": 1,\n  \"inst",
    ),
    (
        ".mdctrl/config/local.toml.tmp-9-1",
        "# Local mdctrl settings for this machine.",
    ),
];

// Cleanup.

#[cfg(unix)]
#[test]
fn a_linked_state_directory_is_refused_before_anything_is_deleted() {
    use std::os::unix::fs::symlink;
    for name in ["history", "cache", "sessions", "config", "logs"] {
        let outside = TempDir::new();
        for (leftover, content) in LEFTOVERS {
            let name = Path::new(leftover).file_name().unwrap().to_str().unwrap();
            outside.write(name, content);
        }
        let before = files(outside.path());
        let directory = TempDir::new();
        directory.write("mdctrl.toml", "");
        directory.write(META, VALID_META);
        symlink(outside.path(), directory.path().join(".mdctrl").join(name)).unwrap();
        assert_eq!(code(init(directory.path())), "workspace.state_invalid");
        assert_eq!(files(outside.path()), before, "init with a linked {name}");
        assert_eq!(
            code(start(directory.path(), StartupMode::Full)),
            "workspace.state_invalid"
        );
        assert_eq!(files(outside.path()), before, "start with a linked {name}");
    }
}

/// Neither the name nor the content proves who wrote a file. All of these may belong to the user.
#[test]
fn files_that_are_only_named_or_filled_like_leftovers_survive() {
    let filled = TempDir::new();
    init(filled.path()).unwrap();
    for (name, beginning) in LEFTOVERS {
        let target = name.split_once(".tmp-").unwrap().0;
        let complete = match fs::read_to_string(filled.path().join(target)) {
            Ok(content) => content,
            Err(_) => format!("{beginning}ance_id\": \"1-2\"\n}}"),
        };
        let first = complete[..1].to_owned();
        let longer = format!("{complete}and my own notes\n");
        let other = format!("{beginning} but not the same");
        let contents = [
            "",
            "my own notes",
            &first,
            beginning,
            &other,
            &complete,
            &longer,
        ];
        let directory = TempDir::new();
        for (number, content) in contents.iter().enumerate() {
            directory.write(&format!("{target}.tmp-123-{number}"), content);
        }
        for name in [
            "tmp-x-0",
            "tmp-1",
            "tmp-1-",
            "tmp--1",
            "tmp-1-1-1",
            "tmp-1-1x",
        ] {
            directory.write(&format!("{target}.{name}"), beginning);
        }
        let before = files(directory.path());
        for _ in 0..2 {
            init(directory.path()).unwrap();
            for mode in [StartupMode::Inspect, StartupMode::Full] {
                start(directory.path(), mode).unwrap();
            }
        }
        let after = files(directory.path());
        for (name, content) in before {
            assert_eq!(after.get(&name), Some(&content), "{name:?}");
        }
    }
}

/// Only a second name of an installed file is removed, so no content is ever lost.
#[cfg(unix)]
#[test]
fn second_names_of_installed_files_are_removed_unless_there_are_others() {
    let targets = [
        "mdctrl.toml",
        ".gitignore",
        META,
        ".mdctrl/config/local.toml",
    ];
    for target in targets {
        for is_shared in [false, true] {
            let directory = TempDir::new();
            let id = init(directory.path()).unwrap().workspace_id;
            let before = files(directory.path());
            let (first, second) = (format!("{target}.tmp-4-0"), format!("{target}.tmp-5-12"));
            for name in [&first, &second] {
                fs::hard_link(directory.path().join(target), directory.path().join(name)).unwrap();
            }
            if is_shared {
                fs::hard_link(directory.path().join(target), directory.path().join("own")).unwrap();
            }
            if is_shared && target == META {
                assert_eq!(code(init(directory.path())), "workspace.state_invalid");
            } else {
                assert_eq!(init(directory.path()).unwrap().workspace_id, id);
            }
            let after = files(directory.path());
            assert_eq!(after.get(Path::new(target)), before.get(Path::new(target)));
            assert_eq!(after.len(), before.len() + if is_shared { 3 } else { 0 });
        }
    }
}

/// The second name, or the installed file, is exchanged between the first look and the deletion.
#[cfg(unix)]
#[test]
fn a_file_that_takes_a_temporary_name_during_the_cleanup_survives() {
    use std::os::unix::fs::MetadataExt;
    let name = "mdctrl.toml.tmp-4-0";
    for exchanged in [name, "mdctrl.toml"] {
        for at in 0.. {
            let directory = TempDir::new();
            init(directory.path()).unwrap();
            let target = directory.path().join(exchanged);
            fs::hard_link(
                directory.path().join("mdctrl.toml"),
                directory.path().join(name),
            )
            .unwrap();
            let content = fs::read(&target).unwrap();
            let looks = std::sync::atomic::AtomicUsize::new(0);
            let is_exchanged = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (path, done) = (target.clone(), is_exchanged.clone());
            let host = Host {
                fs: HookedFs::shared(move |access, found| {
                    use std::sync::atomic::Ordering::Relaxed;
                    // Every look at one of the two names, as long as both exist.
                    let is_look = access == Access::Metadata
                        && (found.ends_with(name) || found == path)
                        && fs::metadata(path.with_file_name(name)).is_ok_and(|it| it.nlink() == 2);
                    if is_look && looks.fetch_add(1, Relaxed) == at {
                        let other = path.with_file_name("other");
                        fs::write(&other, "my own notes")?;
                        fs::rename(&other, &path)?;
                        done.store(true, Relaxed);
                    }
                    Ok(())
                }),
                ..Host::default()
            };
            let _ = init_with(&host, directory.path());
            if !is_exchanged.load(std::sync::atomic::Ordering::Relaxed) {
                assert!(at > 1);
                break;
            }
            // Both contents still exist.
            assert_eq!(fs::read(&target).unwrap(), b"my own notes", "look {at}");
            let contents = files(directory.path());
            assert!(
                contents.values().any(|found| *found == content),
                "look {at}"
            );
        }
    }
}

/// A new file has two names for a moment. An interruption then must not look like an alias.
#[cfg(unix)]
#[test]
fn an_identity_with_its_unfinished_name_is_accepted_and_cleaned() {
    for mode in [StartupMode::Full, StartupMode::Inspect] {
        let directory = TempDir::new();
        let id = init(directory.path()).unwrap().workspace_id;
        let meta = directory.path().join(META);
        let unfinished = directory.path().join(".mdctrl/meta.toml.tmp-4-0");
        fs::hard_link(&meta, &unfinished).unwrap();
        let (_lock, opened) = start(directory.path(), mode).unwrap();
        assert_eq!(*opened.workspace.id(), id);
        // An inspection changes nothing.
        assert_eq!(unfinished.exists(), mode == StartupMode::Inspect);
        assert!(meta.exists());
        // A further name is an alias again.
        if mode == StartupMode::Inspect {
            fs::hard_link(&meta, directory.path().join("copy")).unwrap();
            drop((_lock, opened));
            assert_eq!(code(init(directory.path())), "workspace.state_invalid");
        }
    }
}

/// Whatever emptied the file, an identity that existed must not be exchanged for a new one.
/// `mdctrl status` looks at the identity before it takes the lock.
#[cfg(unix)]
#[test]
fn an_identity_is_accepted_while_another_process_finishes_its_creation() {
    let directory = TempDir::new();
    init(directory.path()).unwrap();
    let temporary = directory.path().join(".mdctrl/meta.toml.tmp-9-1");
    fs::hard_link(directory.path().join(META), &temporary).unwrap();
    let finished = temporary.clone();
    let host = Host {
        // The names were counted already, but not yet listed.
        fs: HookedFs::shared(move |access, path| {
            if access == Access::ReadDir && path.ends_with(".mdctrl") && finished.exists() {
                fs::remove_file(&finished)?;
            }
            Ok(())
        }),
        ..Host::default()
    };
    super::open::open(&host, directory.path(), StartupMode::Inspect).unwrap();
    assert!(!temporary.exists());
}

#[test]
fn an_emptied_identity_is_damaged_and_never_replaced() {
    for history in [None, Some("history.db"), Some("history.db.ready-7")] {
        let directory = TempDir::new();
        let id = init(directory.path()).unwrap().workspace_id;
        assert_eq!(init(directory.path()).unwrap().workspace_id, id);
        let meta = directory.path().join(META);
        let content = fs::read(&meta).unwrap();
        if let Some(name) = history {
            directory.write(&format!(".mdctrl/history/{name}"), "history");
        }
        for damaged in [&b""[..], b"\n", b"\0\0\0\0", &content[..20]] {
            fs::write(&meta, damaged).unwrap();
            let before = files(directory.path());
            assert_eq!(code(init(directory.path())), "workspace.state_invalid");
            for mode in [StartupMode::Full, StartupMode::Inspect] {
                let started = start(directory.path(), mode);
                assert_eq!(code(started), "workspace.state_invalid", "{mode:?}");
            }
            assert_eq!(files(directory.path()), before, "{history:?}");
        }
        // The user restores the file, and the workspace is the same as before.
        fs::write(&meta, content).unwrap();
        assert_eq!(init(directory.path()).unwrap().workspace_id, id);
    }
}

// Replaced root.

#[test]
fn a_server_file_follows_the_lock_and_works_again_after_the_root_is_back() {
    let parent = TempDir::new();
    let root = parent.path().join("root");
    let moved = parent.path().join("moved");
    fs::create_dir(&root).unwrap();
    init(&root).unwrap();
    let (_lock, mut opened) = start(&root, StartupMode::Full).unwrap();
    let (log, messages) = Log::recording();
    fs::rename(&root, &moved).unwrap();
    opened.server_file.write(ServerState::Serving, &log);
    assert_eq!(messages.lock().unwrap().len(), 1);
    assert!(!root.exists());
    fs::rename(&moved, &root).unwrap();
    opened.server_file.write(ServerState::Serving, &log);
    assert_eq!(messages.lock().unwrap().len(), 1);
    let file = root.join(".mdctrl/server.json");
    assert!(fs::read_to_string(&file).unwrap().contains("serving"));

    // Whoever holds a new lock file owns the state, although the directory is the same.
    #[cfg(unix)]
    {
        let lock = root.join(".mdctrl/lock");
        fs::rename(&lock, root.join(".mdctrl/old-lock")).unwrap();
        fs::write(&lock, "").unwrap();
        opened.server_file.write(ServerState::Draining, &log);
        assert!(opened.server_file.remove().is_err());
        assert!(fs::read_to_string(&file).unwrap().contains("serving"));
        fs::rename(root.join(".mdctrl/old-lock"), &lock).unwrap();
    }
    opened.server_file.remove().unwrap();
    assert!(!file.exists());
}

#[test]
fn a_server_never_writes_to_a_directory_that_took_the_place_of_its_root() {
    let parent = TempDir::new();
    let root = parent.path().join("root");
    let replace = |is_whole_root: bool| {
        let (from, to) = if is_whole_root {
            (root.clone(), parent.path().join("moved"))
        } else {
            (root.join(".mdctrl"), parent.path().join("moved-state"))
        };
        fs::rename(from, to).unwrap();
        fs::create_dir_all(root.join(".mdctrl")).unwrap();
        fs::write(root.join(".mdctrl/server.json"), "other server").unwrap();
        fs::write(root.join(".mdctrl/lock"), "").unwrap();
    };
    for is_whole_root in [true, false] {
        fs::create_dir(&root).unwrap();
        init(&root).unwrap();
        let (_lock, mut opened) = start(&root, StartupMode::Full).unwrap();
        replace(is_whole_root);
        let before = files(&root);
        opened
            .server_file
            .write(ServerState::Draining, &Log::default());
        assert_eq!(files(&root), before);
        assert!(opened.server_file.remove().is_err());
        assert_eq!(files(&root), before);
        fs::rename(&root, parent.path().join(format!("used-{is_whole_root}"))).unwrap();
    }
}

// `.gitignore`.

#[cfg(unix)]
#[test]
fn a_shared_git_ignore_is_never_extended() {
    let outside = TempDir::new();
    let target = outside.write("ignore", "target/\n");
    let directory = TempDir::new();
    fs::hard_link(&target, directory.path().join(".gitignore")).unwrap();
    let info = init(directory.path()).unwrap_err();
    assert_eq!(info.code.as_ref(), "workspace.not_writable");
    assert_eq!(
        detail(&info, "area"),
        Some(mdctrl_protocol::Value::String(".gitignore".into()))
    );
    assert_eq!(fs::read(&target).unwrap(), b"target/\n");
    // Nothing has to be added, so nothing is wrong with the link.
    fs::write(&target, ".mdctrl/\n").unwrap();
    init(directory.path()).unwrap();
    assert_eq!(fs::read(&target).unwrap(), b".mdctrl/\n");
}

/// Runs Git without the configuration of the user or of the machine.
pub(super) fn git(root: &Path, arguments: &[&str]) -> std::process::ExitStatus {
    std::process::Command::new("git")
        .args(arguments)
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        // A repository around the temporary directory has no part in the test.
        .env(
            "GIT_CEILING_DIRECTORIES",
            std::env::temp_dir().canonicalize().unwrap(),
        )
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
}

#[cfg(unix)]
#[test]
fn a_linked_git_ignore_is_refused_because_git_does_not_read_it() {
    use std::os::unix::fs::symlink;
    let outside = TempDir::new();
    let target = outside.write("ignore", ".mdctrl/\n");
    let directory = TempDir::new();
    assert!(git(directory.path(), &["init", "-q"]).success());
    symlink(&target, directory.path().join(".gitignore")).unwrap();
    let is_ignored = || git(directory.path(), &["check-ignore", "-q", ".mdctrl/x"]).success();
    fs::create_dir(directory.path().join(".mdctrl")).unwrap();
    assert!(!is_ignored());
    assert_eq!(code(init(directory.path())), "workspace.not_writable");
    assert_eq!(fs::read(&target).unwrap(), b".mdctrl/\n");
}

#[test]
fn git_ignores_the_state_after_an_initialization() {
    for before in [
        None,
        Some("target/"),
        Some("a\r\nb\r\n"),
        Some(".mdctrl\n!.mdctrl\n"),
    ] {
        let directory = TempDir::new();
        assert!(git(directory.path(), &["init", "-q"]).success());
        if let Some(before) = before {
            directory.write(".gitignore", before);
        }
        init(directory.path()).unwrap();
        for name in [".mdctrl/meta.toml", ".mdctrl/history/history.db"] {
            let status = git(directory.path(), &["check-ignore", "-q", name]);
            assert!(status.success(), "{name} with {before:?}");
        }
        let status = git(directory.path(), &["check-ignore", "-q", "mdctrl.toml"]);
        assert_eq!(status.code(), Some(1));
    }
}

#[test]
fn a_git_ignore_near_the_limit_can_be_initialized_again() {
    const LIMIT: usize = 1024 * 1024;
    let comment = |length: usize| format!("#{}\n", "x".repeat(length - 2));
    for length in [LIMIT - 1, LIMIT] {
        let directory = TempDir::new();
        directory.write(".gitignore", comment(length));
        for _ in 0..3 {
            init(directory.path()).unwrap();
            let content = fs::read(directory.path().join(".gitignore")).unwrap();
            assert_eq!(content, format!("{}.mdctrl/\n", comment(length)).as_bytes());
        }
    }
    // Every line end of an appended rule counts.
    let directory = TempDir::new();
    let open = format!("a\r\n#{}", "x".repeat(LIMIT - 4));
    assert_eq!(open.len(), LIMIT);
    directory.write(".gitignore", &open);
    for _ in 0..2 {
        init(directory.path()).unwrap();
        let content = fs::read(directory.path().join(".gitignore")).unwrap();
        assert_eq!(content, format!("{open}\r\n.mdctrl/\r\n").as_bytes());
    }
    // A larger file is neither read completely nor changed.
    let directory = TempDir::new();
    directory.write(".gitignore", comment(LIMIT + 1));
    assert_eq!(code(init(directory.path())), "workspace.not_writable");
    let content = fs::read(directory.path().join(".gitignore")).unwrap();
    assert_eq!(content.len(), LIMIT + 1);
}

// Identity.

#[cfg(unix)]
#[test]
fn two_workspaces_never_share_an_identity_through_an_alias() {
    use std::os::unix::fs::symlink;
    for is_hard_link in [true, false] {
        let first = TempDir::new();
        init(first.path()).unwrap();
        let second = TempDir::new();
        second.write("mdctrl.toml", "");
        fs::create_dir(second.path().join(".mdctrl")).unwrap();
        let (from, to) = (first.path().join(META), second.path().join(META));
        if is_hard_link {
            fs::hard_link(&from, &to).unwrap();
        } else {
            symlink(&from, &to).unwrap();
        }
        let before = fs::read(&from).unwrap();
        assert_eq!(code(init(second.path())), "workspace.state_invalid");
        for mode in [StartupMode::Full, StartupMode::Inspect] {
            let started = start(second.path(), mode);
            assert_eq!(code(started), "workspace.state_invalid", "{mode:?}");
        }
        assert_eq!(fs::read(&from).unwrap(), before);
        assert_eq!(fs::read(&to).unwrap(), before);
        // A copy of its own makes the second workspace usable again.
        fs::remove_file(&to).unwrap();
        init(second.path()).unwrap();
        assert_ne!(fs::read(&to).unwrap(), before);
    }
}

#[cfg(unix)]
#[test]
fn a_lock_with_a_second_name_is_refused() {
    let outside = TempDir::new();
    let target = outside.write("lock", "");
    let directory = TempDir::new();
    fs::create_dir(directory.path().join(".mdctrl")).unwrap();
    fs::hard_link(&target, directory.path().join(".mdctrl/lock")).unwrap();
    let info = init(directory.path()).unwrap_err();
    assert_eq!(info.code.as_ref(), "workspace.not_writable");
}
