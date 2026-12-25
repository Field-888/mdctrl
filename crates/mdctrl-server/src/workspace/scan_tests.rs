//! Boundary checks, scan rules and controlled reads on a real file system.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use mdctrl_core::EffectiveConfig;
use mdctrl_protocol::{CoverageReason, DocumentPath};

use super::anchor::Anchor;
use super::boundary_tests::git;
use super::fs::{Appending, Fs, FsEntry, FsFile, FsMetadata, RealFs};
use super::path::{Listings, Presence, WorkspaceHandle};
use super::read::{ReadOutcome, SourceBytes, UnreadableReason};
use super::rules::ScanRules;
use super::scan::{Absence, Coverage, ScanEntry, confirm, enumerate, find_listed};
use crate::dispatch::{CancelToken, report_to_error_info};
use crate::logging::Log;
use crate::model::MAX_DOCUMENT_BYTES;
use crate::util::testing::TempDir;
use crate::util::{Fallback, ManualClock, SystemClock};

fn path(text: &str) -> DocumentPath {
    DocumentPath::new(text).unwrap()
}

fn workspace() -> TempDir {
    let directory = TempDir::new();
    fs::create_dir(directory.path().join(".mdctrl")).unwrap();
    directory
}

fn anchor(root: &Path) -> Anchor {
    Anchor::without_lock(&RealFs, root).unwrap()
}

fn handle_with(
    directory: &TempDir,
    fs: Arc<dyn Fs>,
    change: impl FnOnce(&mut EffectiveConfig),
) -> WorkspaceHandle {
    let mut config = EffectiveConfig::default();
    change(&mut config);
    let rules = ScanRules::new(directory.path(), &config).unwrap();
    WorkspaceHandle::new(fs, anchor(directory.path()), rules)
}

fn handle(directory: &TempDir) -> WorkspaceHandle {
    handle_with(directory, Arc::new(RealFs), |_| {})
}

fn following(directory: &TempDir) -> WorkspaceHandle {
    handle_with(directory, Arc::new(RealFs), |config| {
        config.workspace.follow_symlinks = true;
    })
}

fn scan(workspace: &WorkspaceHandle) -> (Vec<String>, Coverage) {
    let mut found = Vec::new();
    let coverage = enumerate(workspace, &Log::default(), None, &mut |batch| {
        found.extend(batch.into_iter().map(|entry| entry.path.to_string()));
        true
    });
    (found, coverage.unwrap())
}

/// Paths of a scan without gaps. Every one of them can be opened, and nothing else.
fn listed(workspace: &WorkspaceHandle) -> Vec<String> {
    let (found, coverage) = scan(workspace);
    assert_eq!(coverage, Coverage::default());
    for name in &found {
        workspace.resolve(&path(name)).unwrap();
    }
    found
}

fn refusal(workspace: &WorkspaceHandle, name: &str) -> String {
    let info = report_to_error_info(workspace.resolve(&path(name)).unwrap_err());
    let text = serde_json::to_string(&info).unwrap();
    let root = workspace.root.to_str().unwrap();
    assert!(!text.contains(root), "{text}");
    info.code.to_string()
}

fn read(workspace: &WorkspaceHandle, name: &str) -> ReadOutcome {
    workspace
        .read(&path(name), MAX_DOCUMENT_BYTES, &SystemClock)
        .0
}

fn readable(outcome: ReadOutcome) -> SourceBytes {
    match outcome {
        ReadOutcome::Readable(bytes) => bytes,
        other => panic!("not readable: {other:?}"),
    }
}

// Rules.

#[test]
fn default_rules_ignore_the_case_of_the_extension_only() {
    let directory = workspace();
    for name in [
        "a.md",
        "B.MD",
        "c.Markdown",
        "docs/.hidden/d.md",
        ".md",
        "中文/说明.md",
    ] {
        directory.write(name, "");
    }
    for name in [
        "a.txt",
        "md",
        "a.md.bak",
        ".git/e.md",
        ".mdctrl/f.md",
        "x/.GIT/g.md",
    ] {
        directory.write(name, "");
    }
    fs::create_dir(directory.path().join("folder.md")).unwrap();
    let workspace = handle(&directory);
    assert_eq!(
        listed(&workspace).into_iter().collect::<BTreeSet<_>>(),
        [
            "a.md",
            "B.MD",
            "docs/.hidden/d.md",
            ".md",
            "中文/说明.md",
            "c.Markdown"
        ]
        .map(String::from)
        .into()
    );
    for name in [
        "a.txt",
        "folder.md",
        "missing.md",
        "docs/missing.md",
        "a.md/b.md",
    ] {
        assert_eq!(refusal(&workspace, name), "document.not_found", "{name}");
    }
}

#[test]
fn exclude_wins_and_prunes_directories() {
    let directory = workspace();
    for name in [
        "a.md",
        "docs/a.md",
        "docs/old/b.md",
        "docs/old/deep/c.md",
        "x/old/d.md",
        "!e.md",
    ] {
        directory.write(name, "");
    }
    let with = |include: &[&str], exclude: &[&str]| {
        let owned = |globs: &[&str]| globs.iter().map(|glob| (*glob).to_owned()).collect();
        let workspace = handle_with(&directory, Arc::new(RealFs), |config| {
            config.workspace.include = owned(include);
            config.workspace.exclude = owned(exclude);
        });
        listed(&workspace)
    };
    let all = ["**/*.md"];
    assert_eq!(
        with(&all, &["docs/old"]),
        ["!e.md", "a.md", "docs/a.md", "x/old/d.md"]
    );
    assert_eq!(with(&all, &["**/old/**"]), ["!e.md", "a.md", "docs/a.md"]);
    // A glob is relative to the root, and `*` does not cross a separator.
    assert_eq!(with(&["*.md"], &[]), ["!e.md", "a.md"]);
    assert_eq!(with(&["docs/*.md"], &[]), ["docs/a.md"]);
    // `!` has no meaning here, unlike in `.gitignore`.
    assert_eq!(with(&["!e.md"], &[]), ["!e.md"]);
    assert_eq!(with(&[], &[]), [""; 0]);
}

#[test]
fn invalid_globs_are_configuration_errors() {
    let directory = workspace();
    for glob in ["a[", "", "/", "{a"] {
        let mut config = EffectiveConfig::default();
        config.workspace.exclude = vec![glob.to_owned()];
        let report = ScanRules::new(directory.path(), &config).unwrap_err();
        let code = report.primary().code();
        assert_eq!(code.as_ref(), "workspace.config_invalid", "{glob}");
    }
}

#[test]
fn git_rules_apply_with_and_without_a_repository() {
    let directory = workspace();
    directory.write(".gitignore", "ignored/\n*.tmp.md\n!keep.tmp.md\n");
    directory.write("docs/.gitignore", "/local.md\n!../a.md\n");
    for name in [
        "a.md",
        "b.tmp.md",
        "keep.tmp.md",
        "ignored/c.md",
        "docs/local.md",
        "docs/sub/local.md",
        "excluded.md",
    ] {
        directory.write(name, "");
    }
    let visible = ["a.md", "docs/sub/local.md", "excluded.md", "keep.tmp.md"];
    assert_eq!(listed(&handle(&directory)), visible);
    assert_eq!(
        refusal(&handle(&directory), "ignored/c.md"),
        "document.not_found"
    );

    directory.write(".git/info/exclude", "excluded.md\n");
    directory.write(".git/HEAD", "ref: refs/heads/main\n");
    let visible = ["a.md", "docs/sub/local.md", "keep.tmp.md"];
    assert_eq!(listed(&handle(&directory)), visible);

    let everything = handle_with(&directory, Arc::new(RealFs), |config| {
        config.index.include_ignored = true;
    });
    assert_eq!(listed(&everything).len(), 7);
}

#[test]
fn rules_above_the_root_count_only_inside_the_same_repository() {
    let outer = TempDir::new();
    outer.write(".gitignore", "draft.md\n");
    outer.write("inner/.mdctrl/meta.toml", "");
    outer.write("inner/a.md", "");
    outer.write("inner/draft.md", "");
    let root = outer.path().join("inner");
    let list = || {
        let rules = ScanRules::new(&root, &EffectiveConfig::default()).unwrap();
        listed(&WorkspaceHandle::new(
            Arc::new(RealFs),
            anchor(&root),
            rules,
        ))
    };
    assert_eq!(list(), ["a.md", "draft.md"]);
    outer.write(".git/HEAD", "ref: refs/heads/main\n");
    assert_eq!(list(), ["a.md"]);
}

/// Returns whether Git ignores a file, asked from its own directory as a user would.
fn is_ignored_by_git(file: &Path) -> bool {
    let name = file.file_name().unwrap().to_str().unwrap();
    let arguments = ["check-ignore", "--no-index", "-q", "--", name];
    match git(file.parent().unwrap(), &arguments).code() {
        Some(0) => true,
        Some(1) => false,
        other => panic!("git cannot answer for {}: {other:?}", file.display()),
    }
}

/// Asks every part of the server whether a file is a document. All of them must agree.
fn is_document(workspace: &WorkspaceHandle, name: &str) -> bool {
    let is_listed = listed(workspace).contains(&name.to_owned());
    let outcome = read(workspace, name);
    let absence = confirm(workspace, vec![path(name)], &CancelToken::default());
    if is_listed {
        assert!(workspace.resolve(&path(name)).is_ok(), "{name}");
        assert!(matches!(outcome, ReadOutcome::Readable(_)), "{name}");
        assert_eq!(absence, Some(vec![(path(name), Absence::Listed)]));
    } else {
        assert_eq!(refusal(workspace, name), "document.not_found", "{name}");
        assert_eq!(outcome, ReadOutcome::Excluded, "{name}");
        assert_eq!(absence, Some(vec![(path(name), Absence::Unlisted)]));
    }
    is_listed
}

struct GitCase {
    title: &'static str,
    /// Directories with a repository. The empty name is the directory above the workspace.
    repositories: &'static [&'static str],
    rules: &'static [(&'static str, &'static str)],
    /// Workspace relative to the outer directory.
    root: &'static str,
    /// Documents relative to the workspace, and whether they are visible.
    documents: &'static [(&'static str, bool)],
}

const GIT_CASES: [GitCase; 11] = [
    GitCase {
        title: "the repository above ignores the root",
        repositories: &[""],
        rules: &[(".gitignore", "/docs/\n")],
        root: "docs",
        documents: &[("a.md", false), ("sub/b.md", false)],
    },
    GitCase {
        title: "the repository above ignores a parent of the root, which nothing can undo",
        repositories: &[""],
        rules: &[
            (".gitignore", "/outer/\n!/outer/docs/\n"),
            ("outer/.gitignore", "!*\n"),
            ("outer/docs/.gitignore", "!a.md\n"),
        ],
        root: "outer/docs",
        documents: &[("a.md", false)],
    },
    GitCase {
        title: "info/exclude ignores the root",
        repositories: &[""],
        rules: &[(".git/info/exclude", "docs\n")],
        root: "docs",
        documents: &[("a.md", false)],
    },
    GitCase {
        title: "a rule for the root is undone before the root",
        repositories: &[""],
        rules: &[(".gitignore", "/*\n!/docs/\n")],
        root: "docs",
        documents: &[("a.md", true)],
    },
    GitCase {
        title: "an ignored repository in between has rules of its own",
        repositories: &["", "outer"],
        rules: &[
            (".gitignore", "outer/\na.md\n"),
            ("outer/.gitignore", "b.md\n"),
        ],
        root: "outer/docs",
        documents: &[("a.md", true), ("b.md", false)],
    },
    GitCase {
        title: "the workspace is an ignored repository itself",
        repositories: &["", "docs"],
        rules: &[(".gitignore", "docs/\n")],
        root: "docs",
        documents: &[("a.md", true)],
    },
    GitCase {
        title: "a repository in a workspace without one",
        repositories: &["docs/nested"],
        rules: &[
            ("docs/.gitignore", "a.md\n"),
            ("docs/nested/.gitignore", "b.md\n"),
            ("docs/nested/.git/info/exclude", "c.md\n"),
        ],
        root: "docs",
        documents: &[
            ("nested/a.md", true),
            ("nested/b.md", false),
            ("nested/c.md", false),
            ("nested/deep/a.md", true),
            ("nested/deep/b.md", false),
        ],
    },
    GitCase {
        title: "a repository in a repository, next to ordinary directories",
        repositories: &["docs", "docs/m"],
        rules: &[
            ("docs/.gitignore", "a.md\n"),
            ("docs/.git/info/exclude", "b.md\n"),
            ("docs/m/.gitignore", "c.md\n"),
        ],
        root: "docs",
        documents: &[
            ("a.md", false),
            ("b.md", false),
            ("c.md", true),
            ("k/a.md", false),
            ("k/b.md", false),
            ("k/c.md", true),
            ("m/a.md", true),
            ("m/b.md", true),
            ("m/c.md", false),
            ("z/a.md", false),
            ("z/c.md", true),
        ],
    },
    GitCase {
        title: "every .gitignore precedes info/exclude",
        repositories: &["docs"],
        rules: &[
            ("docs/.git/info/exclude", "a.md\n!b.md\nc.md\n"),
            ("docs/.gitignore", "!a.md\nb.md\n"),
            ("docs/sub/.gitignore", "!b.md\n"),
        ],
        root: "docs",
        documents: &[
            ("a.md", true),
            ("b.md", false),
            ("c.md", false),
            ("sub/a.md", true),
            ("sub/b.md", true),
            ("sub/c.md", false),
        ],
    },
    GitCase {
        title: "a file in an excluded directory cannot come back",
        repositories: &["docs"],
        rules: &[
            ("docs/.gitignore", "old/\n!old/a.md\nnew/*\n!new/a.md\n"),
            ("docs/old/.gitignore", "!a.md\n"),
        ],
        root: "docs",
        documents: &[("old/a.md", false), ("new/a.md", true), ("new/b.md", false)],
    },
    GitCase {
        title: "rules between the repository and the root apply to the documents",
        repositories: &[""],
        rules: &[
            (".gitignore", "a.md\nb.md\n"),
            ("outer/.gitignore", "!b.md\n"),
            ("outer/docs/.gitignore", "c.md\n"),
        ],
        root: "outer/docs",
        documents: &[("a.md", false), ("b.md", true), ("c.md", false)],
    },
];

/// Git itself is the reference wherever a repository covers the document.
#[test]
fn documents_are_visible_exactly_when_git_does_not_ignore_them() {
    let mut wrong = Vec::new();
    for case in &GIT_CASES {
        let outer = TempDir::new();
        let root = outer.path().join(case.root);
        fs::create_dir_all(root.join(".mdctrl")).unwrap();
        for (name, _) in case.documents {
            outer.write(&format!("{}/{name}", case.root), "");
        }
        for name in case.repositories {
            assert!(git(&outer.path().join(name), &["init", "-q"]).success());
        }
        for (name, content) in case.rules {
            outer.write(name, content);
        }
        let open = |include_ignored: bool| {
            let mut config = EffectiveConfig::default();
            config.index.include_ignored = include_ignored;
            let rules = ScanRules::new(&root, &config).unwrap();
            WorkspaceHandle::new(Arc::new(RealFs), anchor(&root), rules)
        };
        let (workspace, everything) = (open(false), open(true));
        for (name, is_visible) in case.documents {
            let place = format!("{name}: {}", case.title);
            assert_eq!(!is_ignored_by_git(&root.join(name)), *is_visible, "{place}");
            assert!(is_document(&everything, name), "{place}");
            if is_document(&workspace, name) != *is_visible {
                wrong.push(place);
            }
        }
    }
    assert_eq!(wrong, [""; 0]);
}

/// The list must not depend on who starts the server. The rules come from the environment, so the
/// test runs itself again in a second process.
#[test]
fn global_git_rules_have_no_effect() {
    const WORKSPACE: &str = "MDCTRL_TEST_GLOBAL_RULES";
    if let Some(root) = std::env::var_os(WORKSPACE) {
        let root = PathBuf::from(root);
        let status = std::process::Command::new("git")
            .args(["check-ignore", "-q", "a.md"])
            .current_dir(&root)
            .status();
        assert!(status.unwrap().success(), "git does not know the rules");
        let rules = ScanRules::new(&root, &EffectiveConfig::default()).unwrap();
        let workspace = WorkspaceHandle::new(Arc::new(RealFs), anchor(&root), rules);
        assert!(is_document(&workspace, "a.md"));
        return;
    }
    let (home, directory) = (TempDir::new(), workspace());
    home.write("git/ignore", "*.md\n");
    directory.write("a.md", "");
    assert!(git(directory.path(), &["init", "-q"]).success());
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "workspace::scan_tests::global_git_rules_have_no_effect",
        ])
        .env(WORKSPACE, directory.path())
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path())
        .env_remove("GIT_CONFIG_GLOBAL")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && text.contains("1 passed"),
        "{text}"
    );
}

/// The rules of the workspace decide about the directory of a repository, and the repository about
/// what is in it.
#[test]
fn a_nested_repository_can_be_ignored_as_a_whole() {
    for has_repository in [true, false] {
        let directory = workspace();
        if has_repository {
            assert!(git(directory.path(), &["init", "-q"]).success());
        }
        directory.write(".gitignore", "vendor/\n");
        directory.write("vendor/a.md", "");
        assert!(git(&directory.path().join("vendor"), &["init", "-q"]).success());
        assert!(!is_document(&handle(&directory), "vendor/a.md"));
    }
}

#[test]
fn nested_workspaces_belong_to_themselves() {
    let directory = workspace();
    directory.write("a.md", "");
    directory.write("one/mdctrl.toml", "");
    directory.write("one/deep/b.md", "");
    directory.write("two/.mdctrl/meta.toml", "");
    directory.write("two/c.md", "");
    let workspace = handle(&directory);
    assert_eq!(listed(&workspace), ["a.md"]);
    for name in ["one/deep/b.md", "two/c.md"] {
        assert_eq!(refusal(&workspace, name), "path.rejected");
        assert_eq!(read(&workspace, name), ReadOutcome::Rejected);
    }
    fs::remove_file(directory.path().join("one/mdctrl.toml")).unwrap();
    fs::remove_dir_all(directory.path().join("two/.mdctrl")).unwrap();
    assert_eq!(listed(&workspace), ["a.md", "one/deep/b.md", "two/c.md"]);
}

#[test]
fn batches_are_bounded_and_can_stop_the_walk() {
    let directory = workspace();
    for number in 0..600 {
        directory.write(&format!("{number:03}.md"), "");
    }
    let workspace = handle(&directory);
    let mut sizes = Vec::new();
    let mut names = Vec::new();
    let mut collect = |batch: Vec<ScanEntry>| {
        sizes.push(batch.len());
        names.extend(batch.into_iter().map(|entry| entry.path));
        true
    };
    enumerate(&workspace, &Log::default(), None, &mut collect).unwrap();
    assert!(sizes.iter().all(|size| *size <= 256), "{sizes:?}");
    assert_eq!(names.len(), 600);
    assert!(names.is_sorted());

    let mut calls = 0;
    let stopped = enumerate(&workspace, &Log::default(), None, &mut |_| {
        calls += 1;
        false
    });
    assert_eq!((stopped, calls), (None, 1));
}

// Boundary.

#[test]
fn a_lost_root_is_not_an_empty_workspace() {
    let directory = TempDir::new();
    directory.write("root/.mdctrl/meta.toml", "");
    directory.write("root/a.md", "");
    let root = directory.path().join("root");
    let rules = ScanRules::new(&root, &EffectiveConfig::default()).unwrap();
    let workspace = WorkspaceHandle::new(Arc::new(RealFs), anchor(&root), rules);
    let assert_lost = || {
        let (found, coverage) = scan(&workspace);
        assert!(found.is_empty() && coverage.is_root_lost);
        let unknown = CoverageReason::ReadFailed;
        let presence = Listings::new(&workspace).presence(&path("a.md"));
        assert_eq!(presence, Presence::Unknown(unknown));
        assert_eq!(read(&workspace, "a.md"), ReadOutcome::Unknown(unknown));
    };
    fs::rename(&root, directory.path().join("moved")).unwrap();
    assert_lost();
    // An empty directory at the same place, such as a mount point without its volume.
    fs::create_dir(&root).unwrap();
    assert_lost();
    // Another workspace at the same place.
    fs::create_dir(root.join(".mdctrl")).unwrap();
    assert_lost();
}

#[test]
fn only_a_listing_proves_that_a_document_is_missing() {
    let directory = workspace();
    directory.write("docs/A.md", "");
    directory.write("file", "");
    let workspace = handle(&directory);
    for (name, expected) in [
        ("docs/A.md", Presence::Exists),
        ("docs/a.md", Presence::Missing),
        ("docs/A.md/x.md", Presence::Missing),
        ("gone/deep/x.md", Presence::Missing),
        ("file/x.md", Presence::Missing),
        ("docs", Presence::Missing),
    ] {
        let presence = Listings::new(&workspace).presence(&path(name));
        assert_eq!(presence, expected, "{name}");
    }
    assert_eq!(read(&workspace, "docs/a.md"), ReadOutcome::Missing);
}

#[test]
fn documents_that_the_walk_did_not_meet_are_explained() {
    let directory = workspace();
    directory.write("back.md", "");
    directory.write("excluded.txt", "");
    let workspace = handle(&directory);
    let explain = || {
        let paths = ["back.md", "excluded.txt", "gone.md"].map(path).into();
        let mut found = confirm(&workspace, paths, &CancelToken::default()).unwrap();
        found.sort_by(|one, other| one.0.cmp(&other.0));
        found
            .into_iter()
            .map(|(_, absence)| absence)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        explain(),
        [Absence::Listed, Absence::Unlisted, Absence::Deleted]
    );
    // The root is lost between the walk and the confirmation.
    fs::remove_dir(directory.path().join(".mdctrl")).unwrap();
    assert_eq!(explain(), [Absence::Unknown; 3]);

    let cancel = CancelToken::default();
    cancel.cancel();
    assert_eq!(confirm(&workspace, vec![path("a.md")], &cancel), None);
}

// Reading.

/// Requests, scans and background reads agree about which files are documents.
#[test]
fn a_file_that_the_rules_leave_out_is_not_read() {
    let directory = workspace();
    directory.write(".gitignore", "ignored/\nb.md\n");
    directory.write("rules/.gitignore", "/c.md\n");
    for name in ["a.md", "b.md", "ignored/a.md", "rules/c.md", "a.txt"] {
        directory.write(name, "text");
    }
    let workspace = handle(&directory);
    readable(read(&workspace, "a.md"));
    for name in ["b.md", "ignored/a.md", "rules/c.md", "a.txt"] {
        assert_eq!(refusal(&workspace, name), "document.not_found", "{name}");
        let outcome = read(&workspace, name);
        assert!(!matches!(outcome, ReadOutcome::Readable(_)), "{name}");
    }
    // The rules are read again when they change.
    directory.write(".gitignore", "a.md\n");
    assert!(!matches!(
        read(&workspace, "a.md"),
        ReadOutcome::Readable(_)
    ));
    readable(read(&workspace, "b.md"));
}

#[test]
fn a_file_that_needs_more_space_is_not_read() {
    let directory = workspace();
    directory.write("a.md", "12345");
    let handle = handle(&directory);
    let read = |space| handle.read(&path("a.md"), space, &SystemClock).0;
    assert_eq!(read(4), ReadOutcome::Larger);
    assert_eq!(readable(read(5)).size.0, 5);
}

#[test]
fn fingerprints_cover_the_raw_bytes() {
    let directory = workspace();
    let workspace = handle(&directory);
    let mut seen = BTreeSet::new();
    for text in ["# 标题\n", "\u{feff}# 标题\n", "# 标题\r\n", ""] {
        directory.write("a.md", text);
        let bytes = readable(read(&workspace, "a.md"));
        assert_eq!(&*bytes.text, text);
        assert_eq!(bytes.size.0, text.len() as u64);
        assert!(bytes.modified_at.is_some());
        let digest = bytes.fingerprint.as_str().strip_prefix("sha256:").unwrap();
        assert_eq!(digest.len(), 64);
        assert!(digest.bytes().all(|byte| byte.is_ascii_hexdigit()));
        seen.insert(digest.to_owned());
    }
    assert_eq!(seen.len(), 4);
}

#[test]
fn unreadable_documents_name_the_reason() {
    let directory = workspace();
    directory.write("invalid.md", [b'#', 0xff, 0xfe]);
    let limit = usize::try_from(MAX_DOCUMENT_BYTES).unwrap();
    directory.write("limit.md", vec![b'a'; limit]);
    directory.write("large.md", vec![b'a'; limit + 1]);
    let workspace = handle(&directory);
    let unreadable = ReadOutcome::Unreadable;
    assert_eq!(
        read(&workspace, "invalid.md"),
        unreadable(UnreadableReason::InvalidUtf8)
    );
    assert_eq!(
        read(&workspace, "large.md"),
        unreadable(UnreadableReason::SizeLimit)
    );
    assert_eq!(
        readable(read(&workspace, "limit.md")).size.0,
        MAX_DOCUMENT_BYTES
    );
}

/// When another program changes a file that is being read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Change {
    /// Writes to the file before it is opened.
    BeforeOpen,
    /// Renames a file of the same size over it before its metadata is taken.
    AfterOpen,
    /// Renames a file of the same size over it at the first read.
    AtFirstRead,
}

fn rename_a_copy_over(path: &Path) -> io::Result<()> {
    let next = path.with_extension("next");
    fs::copy(path, &next)?;
    fs::rename(next, path)
}

/// Changes a file, or how it looks, whenever it is opened or read.
struct Unsteady {
    change: Change,
    /// Opens that see a change.
    changes: usize,
    opened: AtomicUsize,
    links: Option<u64>,
}

struct UnsteadyFile {
    file: fs::File,
    links: Option<u64>,
    /// Replaced by another file of the same size at the first read.
    replace: Option<PathBuf>,
}

impl Read for UnsteadyFile {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if let Some(path) = self.replace.take() {
            rename_a_copy_over(&path)?;
        }
        self.file.read(buffer)
    }
}

impl FsFile for UnsteadyFile {
    fn metadata(&self) -> io::Result<FsMetadata> {
        Ok(FsMetadata {
            links: self.links,
            ..self.file.metadata()?.into()
        })
    }
}

impl Fs for Unsteady {
    fn open(&self, path: &Path) -> io::Result<Box<dyn FsFile>> {
        let round = self.opened.fetch_add(1, Ordering::Relaxed);
        let is_changing = round < self.changes;
        if is_changing && self.change == Change::BeforeOpen {
            fs::write(path, "x".repeat(round + 10))?;
        }
        let file = fs::File::open(path)?;
        let mut links = self.links;
        if is_changing && self.change == Change::AfterOpen {
            rename_a_copy_over(path)?;
            links = Some(0);
        }
        let is_replaced_later = is_changing && self.change == Change::AtFirstRead;
        Ok(Box::new(UnsteadyFile {
            file,
            links,
            replace: is_replaced_later.then(|| path.to_path_buf()),
        }))
    }
    fn metadata(&self, path: &Path, follow: bool) -> io::Result<FsMetadata> {
        RealFs.metadata(path, follow)
    }
    fn read_dir(&self, path: &Path) -> io::Result<Vec<FsEntry>> {
        RealFs.read_dir(path)
    }
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        RealFs.canonicalize(path)
    }
    fn create_dir(&self, _: &Path) -> io::Result<()> {
        panic!("a read must not change anything")
    }
    fn create_exclusive(&self, _: &Path, _: &[u8], _: Fallback) -> io::Result<()> {
        panic!("a read must not change anything")
    }
    fn replace(&self, _: &Path, _: &[u8]) -> io::Result<()> {
        panic!("a read must not change anything")
    }
    fn append(&self, _: &Path, _: &FsMetadata, _: &[u8]) -> io::Result<()> {
        panic!("a read must not change anything")
    }
    fn open_append(&self, _: &Path, _: Option<&FsMetadata>) -> io::Result<Appending> {
        panic!("a read must not change anything")
    }
    fn remove_file(&self, _: &Path) -> io::Result<()> {
        panic!("a read must not change anything")
    }
    fn rename(&self, _: &Path, _: &Path) -> io::Result<()> {
        panic!("a read must not change anything")
    }
}

#[test]
fn a_file_that_changes_while_it_is_read_is_tried_three_times() {
    for (change, changes, expected) in [
        (Change::BeforeOpen, 2, Some("x".repeat(11))),
        (Change::BeforeOpen, 3, None),
        (Change::AfterOpen, 2, Some("x".to_owned())),
        (Change::AfterOpen, 3, None),
        (Change::AtFirstRead, 2, Some("x".to_owned())),
        (Change::AtFirstRead, 3, None),
    ] {
        let directory = workspace();
        directory.write("a.md", "x");
        let fs = Arc::new(Unsteady {
            change,
            changes,
            opened: AtomicUsize::new(0),
            links: Some(1),
        });
        let workspace = handle_with(&directory, Arc::<Unsteady>::clone(&fs), |_| {});
        let outcome = read(&workspace, "a.md");
        match expected {
            Some(text) => assert_eq!(*readable(outcome).text, *text),
            None => assert_eq!(outcome, ReadOutcome::Unstable),
        }
        assert_eq!(fs.opened.load(Ordering::Relaxed), 3);
    }
}

#[test]
fn aliases_that_cannot_be_ruled_out_are_refused() {
    let directory = workspace();
    directory.write("a.md", "x");
    for links in [None, Some(2)] {
        let fs = Arc::new(Unsteady {
            change: Change::BeforeOpen,
            changes: 0,
            opened: AtomicUsize::new(0),
            links,
        });
        let workspace = handle_with(&directory, fs, |_| {});
        assert_eq!(read(&workspace, "a.md"), ReadOutcome::Rejected);
    }
}

#[test]
fn the_time_of_a_read_is_the_time_of_its_start() {
    let directory = workspace();
    directory.write("a.md", "x");
    let clock = ManualClock::new(1_234);
    clock.advance(Duration::from_millis(1));
    let (_, read_at) = handle(&directory).read(&path("a.md"), MAX_DOCUMENT_BYTES, &clock);
    assert_eq!(read_at.unix_millis().unwrap(), 1_235);
}

#[cfg(unix)]
mod unix {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::process::Command;

    use super::*;

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// Links to a file, a directory, itself, internal state, another workspace and the outside.
    fn linked() -> (TempDir, TempDir) {
        let outside = TempDir::new();
        outside.write("secret.md", "secret");
        let directory = workspace();
        directory.write("real/a.md", "a");
        directory.write(".mdctrl/internal.md", "internal");
        directory.write("nested/mdctrl.toml", "");
        directory.write("nested/n.md", "n");
        let link = |target: &Path, name: &str| {
            symlink(target, directory.path().join(name)).unwrap();
        };
        link(Path::new("real/a.md"), "file.md");
        link(Path::new("real"), "dir");
        link(Path::new(".."), "real/loop");
        link(Path::new(".mdctrl/internal.md"), "internal.md");
        link(Path::new(".mdctrl"), "state");
        link(Path::new("nested/n.md"), "nested.md");
        link(Path::new("nested"), "other");
        link(&outside.path().join("secret.md"), "secret.md");
        link(outside.path(), "outside");
        link(Path::new("nowhere.md"), "dangling.md");
        link(Path::new("self.md"), "self.md");
        (directory, outside)
    }

    #[test]
    fn links_are_skipped_unless_they_are_followed() {
        let (directory, _outside) = linked();
        let workspace = handle(&directory);
        assert_eq!(listed(&workspace), ["real/a.md"]);
        for name in [
            "file.md",
            "dir/a.md",
            "secret.md",
            "outside/secret.md",
            "state/internal.md",
        ] {
            assert_eq!(refusal(&workspace, name), "path.rejected", "{name}");
            assert_eq!(read(&workspace, name), ReadOutcome::Rejected, "{name}");
        }
    }

    #[test]
    fn followed_links_never_leave_the_workspace() {
        let (directory, _outside) = linked();
        let workspace = following(&directory);
        let (found, coverage) = scan(&workspace);
        assert_eq!(found, ["dir/a.md", "file.md", "real/a.md"]);
        // Whether the link to itself hides something cannot be known.
        let failed_regions = [(path("self.md"), CoverageReason::ReadFailed)].into();
        assert_eq!(
            coverage,
            Coverage {
                failed_regions,
                ..Coverage::default()
            }
        );
        for name in &found {
            workspace.resolve(&path(name)).unwrap();
            assert_eq!(&*readable(read(&workspace, name)).text, "a");
        }
        for name in [
            "secret.md",
            "outside/secret.md",
            "internal.md",
            "state/internal.md",
            "nested.md",
            "other/n.md",
        ] {
            assert_eq!(refusal(&workspace, name), "path.rejected", "{name}");
            assert_eq!(read(&workspace, name), ReadOutcome::Rejected, "{name}");
        }
        for name in ["dangling.md", "self.md"] {
            assert!(workspace.resolve(&path(name)).is_err(), "{name}");
            assert!(!matches!(read(&workspace, name), ReadOutcome::Readable(_)));
        }
    }

    #[test]
    fn hard_links_are_never_documents() {
        let directory = workspace();
        directory.write("a.md", "a");
        directory.write(".mdctrl/history/history.db", "internal");
        let internal = directory.path().join(".mdctrl/history/history.db");
        fs::hard_link(internal, directory.path().join("alias.md")).unwrap();
        for workspace in [handle(&directory), following(&directory)] {
            assert_eq!(listed(&workspace), ["a.md"]);
            assert_eq!(read(&workspace, "alias.md"), ReadOutcome::Rejected);
            assert_eq!(refusal(&workspace, "alias.md"), "path.rejected");
        }
    }

    /// Lets the first lookups of `a.md` end at a file that was just replaced.
    struct Replacing {
        lookups: usize,
        done: AtomicUsize,
    }

    impl Fs for Replacing {
        fn open(&self, path: &Path) -> io::Result<Box<dyn FsFile>> {
            RealFs.open(path)
        }
        fn metadata(&self, path: &Path, follow: bool) -> io::Result<FsMetadata> {
            let mut found = RealFs.metadata(path, follow)?;
            if path.ends_with("a.md") && self.done.fetch_add(1, Ordering::Relaxed) < self.lookups {
                found.links = Some(0);
            }
            Ok(found)
        }
        fn read_dir(&self, path: &Path) -> io::Result<Vec<FsEntry>> {
            RealFs.read_dir(path)
        }
        fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
            RealFs.canonicalize(path)
        }
        fn create_dir(&self, _: &Path) -> io::Result<()> {
            panic!("a lookup must not change anything")
        }
        fn create_exclusive(&self, _: &Path, _: &[u8], _: Fallback) -> io::Result<()> {
            panic!("a lookup must not change anything")
        }
        fn replace(&self, _: &Path, _: &[u8]) -> io::Result<()> {
            panic!("a lookup must not change anything")
        }
        fn append(&self, _: &Path, _: &FsMetadata, _: &[u8]) -> io::Result<()> {
            panic!("a lookup must not change anything")
        }
        fn open_append(&self, _: &Path, _: Option<&FsMetadata>) -> io::Result<Appending> {
            panic!("a lookup must not change anything")
        }
        fn remove_file(&self, _: &Path) -> io::Result<()> {
            panic!("a lookup must not change anything")
        }
        fn rename(&self, _: &Path, _: &Path) -> io::Result<()> {
            panic!("a lookup must not change anything")
        }
    }

    /// A file without a name was replaced or deleted. It is not a file with several names.
    #[test]
    fn a_document_that_is_just_being_replaced_stays_a_document() {
        let directory = workspace();
        directory.write("a.md", "a");
        directory.write("b.md", "b");
        let replacing = |lookups| {
            let done = AtomicUsize::new(0);
            handle_with(&directory, Arc::new(Replacing { lookups, done }), |_| {})
        };
        assert_eq!(listed(&replacing(2)), ["a.md", "b.md"]);
        // The first lookup belongs to the boundary check.
        replacing(3).resolve(&path("a.md")).unwrap();

        // It never rests. The scan must not claim that it has seen everything.
        let workspace = replacing(usize::MAX);
        let (found, coverage) = scan(&workspace);
        assert_eq!(found, ["b.md"]);
        let gaps: Vec<_> = coverage.failed_regions.into_iter().collect();
        assert_eq!(gaps, [(path("a.md"), CoverageReason::ReadFailed)]);
        assert_eq!(refusal(&workspace, "a.md"), "document.state_unknown");
    }

    #[test]
    fn pipes_do_not_block() {
        let directory = workspace();
        directory.write("a.md", "a");
        let pipe = directory.path().join("pipe.md");
        assert!(
            Command::new("mkfifo")
                .arg(&pipe)
                .status()
                .unwrap()
                .success()
        );
        symlink("pipe.md", directory.path().join("link.md")).unwrap();
        let workspace = following(&directory);
        assert_eq!(listed(&workspace), ["a.md"]);
        for name in ["pipe.md", "link.md"] {
            assert_eq!(read(&workspace, name), ReadOutcome::Rejected, "{name}");
        }
    }

    #[test]
    fn names_that_no_document_can_have_are_skipped() {
        let directory = workspace();
        directory.write("a.md", "");
        let invalid = OsStr::from_bytes(b"\xff\xfe.md");
        fs::write(directory.path().join(invalid), "").unwrap();
        let (log, messages) = Log::recording();
        let mut found = Vec::new();
        enumerate(&handle(&directory), &log, None, &mut |batch| {
            found.extend(batch);
            true
        });
        assert_eq!(found.len(), 1);
        assert_eq!(messages.lock().unwrap().len(), 1);
    }

    #[test]
    fn directories_without_access_are_gaps() {
        let directory = workspace();
        directory.write("a.md", "");
        directory.write("closed/b.md", "");
        directory.write("rules/.gitignore", "c.md\n");
        directory.write("rules/c.md", "");
        let closed = directory.path().join("closed");
        let rules = directory.path().join("rules/.gitignore");
        set_mode(&closed, 0);
        set_mode(&rules, 0);
        if fs::read_dir(&closed).is_ok() {
            // A privileged user can read everything.
            set_mode(&closed, 0o755);
            return;
        }
        let workspace = handle(&directory);
        let (found, coverage) = scan(&workspace);
        let presence = Listings::new(&workspace).presence(&path("closed/b.md"));
        let outcome = read(&workspace, "closed/b.md");
        let code = refusal(&workspace, "closed/b.md");
        set_mode(&closed, 0o755);
        set_mode(&rules, 0o644);
        let denied = CoverageReason::PermissionDenied;
        assert_eq!(found, ["a.md", "rules/c.md"]);
        assert_eq!(
            coverage.failed_regions,
            [
                (path("closed"), denied),
                (path("rules"), CoverageReason::RuleUnavailable)
            ]
            .into()
        );
        assert_eq!(presence, Presence::Unknown(denied));
        assert_eq!(outcome, ReadOutcome::Unknown(denied));
        assert_eq!(code, "document.state_unknown");
        assert_eq!(listed(&workspace), ["a.md", "closed/b.md"]);
    }

    #[test]
    fn a_directory_that_cannot_be_listed_is_a_gap() {
        let directory = workspace();
        directory.write("a.md", "");
        directory.write("closed/b.md", "");
        let closed = directory.path().join("closed");
        // The entries can be examined, but not listed.
        set_mode(&closed, 0o111);
        if fs::read_dir(&closed).is_ok() {
            return;
        }
        let (found, coverage) = scan(&handle(&directory));
        let listed = find_listed(&handle(&directory), &[path("closed/b.md")].into());
        set_mode(&closed, 0o755);
        assert_eq!(found, ["a.md"]);
        let failed_regions = [(path("closed"), CoverageReason::PermissionDenied)].into();
        assert_eq!(
            coverage,
            Coverage {
                failed_regions,
                ..Coverage::default()
            }
        );
        assert_eq!(listed, None);
    }

    #[test]
    fn rules_that_cannot_be_read_never_block_or_pass_unnoticed() {
        for is_root in [true, false] {
            let directory = workspace();
            directory.write("a.md", "");
            directory.write("docs/b.md", "");
            let name = if is_root {
                ".gitignore"
            } else {
                "docs/.gitignore"
            };
            let pipe = directory.path().join(name);
            assert!(
                Command::new("mkfifo")
                    .arg(&pipe)
                    .status()
                    .unwrap()
                    .success()
            );
            let (found, coverage) = scan(&handle(&directory));
            if is_root {
                assert_eq!(found, ["a.md", "docs/b.md"]);
                assert!(coverage.has_other_gap);
            } else {
                assert_eq!(found, ["a.md"]);
                let reason = CoverageReason::RuleUnavailable;
                assert_eq!(coverage.failed_regions, [(path("docs"), reason)].into());
            }
        }
        // A pattern that is not UTF-8 cannot be evaluated. The other lines still count.
        let directory = workspace();
        directory.write("docs/.gitignore", b"\xff\nb.md\n");
        directory.write("old/.gitignore", b"# \xd6\xd0\n");
        directory.write("docs/a.md", "");
        directory.write("docs/b.md", "");
        let (found, coverage) = scan(&handle(&directory));
        assert_eq!(found, ["docs/a.md"]);
        assert_eq!(coverage.failed_regions.len(), 1);
    }

    fn make_pipe(path: &Path) {
        let status = Command::new("mkfifo").arg(path).status().unwrap();
        assert!(status.success());
    }

    /// Runs work that must not wait for a pipe. Releases the thread before the test fails.
    fn without_blocking<T: Send + 'static>(
        pipe: &Path,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> T {
        let (sender, result) = std::sync::mpsc::channel();
        std::thread::spawn(move || sender.send(work()));
        if let Ok(value) = result.recv_timeout(Duration::from_secs(5)) {
            return value;
        }
        // Opening a pipe for both directions never waits, and ends the wait of the reader. The
        // thread may open the pipe again, so nobody waits for its end.
        let _ = fs::File::options().read(true).write(true).open(pipe);
        panic!("the scan waited for {}", pipe.display());
    }

    fn handle_at(root: &Path) -> WorkspaceHandle {
        let rules = ScanRules::new(root, &EffectiveConfig::default()).unwrap();
        WorkspaceHandle::new(Arc::new(RealFs), anchor(root), rules)
    }

    #[test]
    fn rule_files_above_the_repository_are_never_opened() {
        for is_repository in [true, false] {
            let outer = TempDir::new();
            let pipe = outer.path().join(".gitignore");
            make_pipe(&pipe);
            outer.write("inner/.mdctrl/meta.toml", "");
            outer.write("inner/.gitignore", "b.md\n");
            outer.write("inner/a.md", "");
            outer.write("inner/b.md", "");
            if is_repository {
                outer.write("inner/.git/HEAD", "ref: refs/heads/main\n");
            }
            let root = outer.path().join("inner");
            let found = without_blocking(&pipe, move || listed(&handle_at(&root)));
            assert_eq!(found, ["a.md"]);
        }
    }

    #[test]
    fn a_pipe_among_the_rules_of_a_repository_is_a_gap() {
        for name in [".gitignore", ".git/info/exclude"] {
            let outer = TempDir::new();
            outer.write(".git/HEAD", "ref: refs/heads/main\n");
            fs::create_dir(outer.path().join(".git/info")).unwrap();
            let pipe = outer.path().join(name);
            make_pipe(&pipe);
            outer.write("inner/.mdctrl/meta.toml", "");
            outer.write("inner/a.md", "");
            let root = outer.path().join("inner");
            let (found, coverage) = without_blocking(&pipe, move || scan(&handle_at(&root)));
            assert_eq!(found, ["a.md"]);
            assert!(coverage.has_other_gap, "{name}");
        }
    }

    /// A copied worktree names the same Git directory as the original.
    #[test]
    fn worktrees_with_shared_rules_apply_them_to_their_own_directory() {
        let directory = workspace();
        let outer = TempDir::new();
        outer.write("main/.git/info/exclude", "/draft.md\n");
        outer.write("main/.git/worktrees/tree/commondir", "../..\n");
        let place = outer.path().join("main/.git/worktrees/tree");
        for tree in ["one", "two"] {
            let pointer = format!("gitdir: {}\n", place.display());
            directory.write(&format!("{tree}/.git"), pointer);
            for name in ["a.md", "draft.md", "sub/draft.md"] {
                directory.write(&format!("{tree}/{name}"), "");
            }
        }
        let expected = [
            "one/a.md",
            "one/sub/draft.md",
            "two/a.md",
            "two/sub/draft.md",
        ];
        assert_eq!(listed(&handle(&directory)), expected);
    }

    #[test]
    fn a_worktree_uses_the_rules_of_its_repository() {
        let outer = TempDir::new();
        outer.write("main/.git/info/exclude", "draft.md\n");
        outer.write("main/.git/worktrees/tree/commondir", "../..\n");
        // Git writes an absolute path, or a relative one with `worktree.useRelativePaths`.
        let absolute = outer.path().join("main/.git/worktrees/tree");
        for place in [absolute.to_str().unwrap(), "../main/.git/worktrees/tree"] {
            outer.write("tree/.git", format!("gitdir: {place}\n"));
            outer.write("tree/.mdctrl/meta.toml", "");
            outer.write("tree/.gitignore", "*.tmp.md\n!keep.tmp.md\n");
            for name in ["a.md", "b.tmp.md", "keep.tmp.md", "draft.md"] {
                outer.write(&format!("tree/{name}"), "");
            }
            let found = listed(&handle_at(&outer.path().join("tree")));
            assert_eq!(found, ["a.md", "keep.tmp.md"], "{place}");
        }
        let common = outer.path().join("main/.git/worktrees/tree/commondir");
        fs::remove_file(&common).unwrap();
        make_pipe(&common);
        let root = outer.path().join("tree");
        let (found, coverage) = without_blocking(&common, move || scan(&handle_at(&root)));
        assert_eq!(found, ["a.md", "draft.md", "keep.tmp.md"]);
        assert!(coverage.has_other_gap);
    }

    #[test]
    fn a_nested_repository_has_its_own_rules() {
        let directory = workspace();
        directory.write(".git/HEAD", "ref: refs/heads/main\n");
        directory.write(".gitignore", "x.md\n");
        directory.write("sub/.git/info/exclude", "y.md\n");
        for name in ["x.md", "y.md", "sub/x.md", "sub/y.md", "sub/deep/x.md"] {
            directory.write(name, "");
        }
        let visible = ["sub/deep/x.md", "sub/x.md", "y.md"];
        assert_eq!(listed(&handle(&directory)), visible);
    }

    #[test]
    fn a_huge_rule_file_is_a_gap_and_not_read() {
        let directory = workspace();
        directory.write("a.md", "");
        directory.write("docs/b.md", "");
        let rules = directory.write("docs/.gitignore", "b.md\n");
        // Sparse, so it needs no space on the disk.
        let size = 3 * 1024 * 1024;
        fs::File::options()
            .write(true)
            .open(rules)
            .unwrap()
            .set_len(size)
            .unwrap();
        let (found, coverage) = scan(&handle(&directory));
        assert_eq!(found, ["a.md", "docs/b.md"]);
        let reason = CoverageReason::RuleUnavailable;
        assert_eq!(coverage.failed_regions, [(path("docs"), reason)].into());
    }

    #[test]
    fn a_linked_git_ignore_has_no_effect_as_in_git() {
        let outside = TempDir::new();
        let target = outside.write("ignore", "a.md\n");
        let directory = workspace();
        directory.write("a.md", "");
        symlink(target, directory.path().join(".gitignore")).unwrap();
        assert_eq!(listed(&handle(&directory)), ["a.md"]);
    }

    #[test]
    fn a_file_without_access_is_unreadable_but_listed() {
        let directory = workspace();
        let file = directory.write("a.md", "a");
        set_mode(&file, 0);
        if fs::read(&file).is_ok() {
            return;
        }
        let workspace = handle(&directory);
        assert_eq!(listed(&workspace), ["a.md"]);
        assert_eq!(
            read(&workspace, "a.md"),
            ReadOutcome::Unreadable(UnreadableReason::PermissionDenied)
        );
    }
}

/// W-22, W-08: a link may lead to any file inside the boundary, and to nothing else.
#[cfg(unix)]
#[test]
fn only_plain_files_inside_the_workspace_are_resources() {
    use std::os::unix::fs::symlink;
    let directory = workspace();
    let outside = TempDir::new();
    let secret = outside.write("secret.png", "s");
    directory.write("img/a.png", "a");
    directory.write("img/ignored.png", "i");
    directory.write(".gitignore", "ignored.png\n");
    directory.write("nested/.mdctrl/meta.toml", "");
    directory.write("nested/b.png", "b");
    let root = directory.path();
    fs::hard_link(root.join(".gitignore"), root.join("alias.png")).unwrap();
    symlink(&secret, root.join("out.png")).unwrap();
    symlink(root.join("img/a.png"), root.join("in.png")).unwrap();
    symlink(root.join("img"), root.join("dir")).unwrap();
    let found = |workspace: &WorkspaceHandle| {
        let names = [
            "img/a.png",
            "img/ignored.png",
            "img",
            "img/none.png",
            "img/a.png/x",
            "nested/b.png",
            "alias.png",
            "out.png",
            "in.png",
            "dir/a.png",
        ];
        let is_file = |name: &&str| workspace.has_file(&path(name));
        names.into_iter().filter(is_file).collect::<Vec<_>>()
    };
    assert_eq!(found(&handle(&directory)), ["img/a.png", "img/ignored.png"]);
    assert_eq!(
        found(&following(&directory)),
        ["img/a.png", "img/ignored.png", "in.png", "dir/a.png"]
    );
}
