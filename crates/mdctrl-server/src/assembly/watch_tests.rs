//! Changes that others make while the server runs.
//!
//! The first part uses the watcher of the operating system. The second part sends the signals
//! itself, or none, so that failures and losses are the same in every run.

use std::fs::{self, File};
use std::path::Path;
use std::time::{Duration, SystemTime};

use mdctrl_protocol::domain::document::DocumentState;
use mdctrl_protocol::domain::workspace::{
    ConfigLayerKind, ConfigWarningKind, ScanState, WorkspaceConfigChangedEvent, topics,
};
use mdctrl_protocol::{EventScope, codec};

use super::workspace_tests::{Fixture, init, is_command, path, run_until};
use crate::dispatch::CoreMessage;
use crate::util::testing::TempDir;
use crate::workspace::watch_testing::FakeWatcher;
use crate::workspace::{Host, WatchHost, WatchSignal};

/// Changes have to be visible after this long.
const LIMIT: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_secs(10);
const CHECK: Duration = Duration::from_secs(300);
const WINDOW: Duration = Duration::from_millis(250);

/// Goes on in small steps until the state is reached, at most for [`LIMIT`] without any work.
#[track_caller]
fn follow(fixture: &mut Fixture, mut is_reached: impl FnMut(&mut Fixture) -> bool) {
    let step = Duration::from_millis(10);
    let mut passed = Duration::ZERO;
    while !is_reached(fixture) {
        assert!(passed < LIMIT, "not visible after {passed:?}");
        match fixture.inbox.recv_timeout(step) {
            Ok(message) => fixture.handle(message),
            Err(_) => {
                fixture.clock.advance(step);
                passed += step;
                fixture.advance();
            }
        }
    }
}

/// Handles messages until so many of the given kind have arrived, which are left to the caller.
pub(super) fn hold(fixture: &mut Fixture, name: &str, count: usize) -> Vec<CoreMessage> {
    let mut held = Vec::new();
    while held.len() < count {
        let message = fixture.inbox.recv_timeout(Duration::from_secs(20)).unwrap();
        if is_command(&message, name) {
            held.push(message);
        } else {
            fixture.handle(message);
        }
    }
    held
}

/// Waits until every hint about changes up to now has arrived and was followed.
fn rest(fixture: &mut Fixture) {
    let step = Duration::from_millis(10);
    let mut quiet = 0;
    while quiet < 60 {
        quiet += 1;
        while let Ok(message) = fixture.inbox.recv_timeout(step) {
            fixture.handle(message);
            quiet = 0;
        }
        fixture.clock.advance(step);
        fixture.advance();
    }
    assert!(fixture.state.borrow().is_idle());
}

fn watched(directory: TempDir) -> Fixture {
    let mut fixture = Fixture::start_watched(directory, Host::default(), WatchHost::default());
    rest(&mut fixture);
    fixture.events.take();
    fixture
}

fn workspace_with(files: &[(&str, &str)]) -> TempDir {
    let directory = TempDir::new();
    init(&directory);
    for (name, text) in files {
        directory.write(name, text);
    }
    directory
}

/// Makes a file or directory look as if nothing had happened to it for long.
fn age(path: &Path) {
    let old = SystemTime::now() - Duration::from_secs(3600);
    File::open(path).unwrap().set_modified(old).unwrap();
}

#[cfg(target_os = "linux")]
mod system {
    use super::*;

    /// W-15.
    #[test]
    fn changes_of_files_become_visible() {
        let mut fixture = watched(workspace_with(&[("a.md", "# A"), ("b.md", "# B")]));
        let scans = fixture.state.borrow().last_scan_id();
        fixture.directory.write("c.md", "# C");
        fixture.directory.write(".c.md.swp", "x");
        fixture.directory.write("c.md.tmp", "x");
        follow(&mut fixture, |fixture| {
            fixture.names() == ["a.md", "b.md", "c.md"]
        });
        fixture.directory.write("a.md", "# Changed");
        follow(&mut fixture, |fixture| {
            fixture.find("a.md").title.as_deref() == Some("Changed")
        });
        fs::remove_file(fixture.path("b.md")).unwrap();
        follow(&mut fixture, |fixture| fixture.names() == ["a.md", "c.md"]);
        fs::rename(fixture.path("c.md"), fixture.path("d.md")).unwrap();
        follow(&mut fixture, |fixture| fixture.names() == ["a.md", "d.md"]);
        // Over another document.
        fs::rename(fixture.path("d.md"), fixture.path("a.md")).unwrap();
        follow(&mut fixture, |fixture| {
            fixture.names() == ["a.md"] && fixture.find("a.md").title.as_deref() == Some("C")
        });
        rest(&mut fixture);
        assert_eq!(fixture.state.borrow().last_scan_id(), scans);
        let mut changes = fixture.changes();
        // The two halves of a rename are independent.
        changes[3..5].sort();
        changes[5..].sort();
        assert_eq!(
            changes,
            [
                "c.md Created",
                "a.md Modified",
                "b.md Deleted",
                "c.md Deleted",
                "d.md Created",
                "a.md Modified",
                "d.md Deleted",
            ]
        );
    }

    type Save<'a> = &'a dyn Fn(&str);

    /// The way in which common editors replace a file is one change, and nothing is ever deleted.
    #[test]
    fn a_save_is_one_change_whatever_the_editor_does() {
        let mut fixture = watched(workspace_with(&[("a.md", "# 0")]));
        let root = fixture.directory.path().to_path_buf();
        let file = root.join("a.md");
        let saves: [(&str, Save<'_>); 6] = [
            // VS Code, nano.
            ("in place", &|text| fs::write(&file, text).unwrap()),
            // gedit, Kate, JetBrains, `sed -i`.
            ("replace", &|text| {
                let temporary = root.join("a.md___jb_tmp___");
                fs::write(&temporary, text).unwrap();
                fs::rename(&temporary, &file).unwrap();
            }),
            // Vim with `backupcopy=no`, which first tries whether it can create a file.
            ("vim", &|text| {
                fs::write(root.join("4913"), "").unwrap();
                fs::remove_file(root.join("4913")).unwrap();
                fs::write(root.join(".a.md.swp"), "x").unwrap();
                fs::rename(&file, root.join("a.md~")).unwrap();
                std::thread::sleep(Duration::from_millis(20));
                fs::write(&file, text).unwrap();
                fs::remove_file(root.join("a.md~")).unwrap();
                fs::remove_file(root.join(".a.md.swp")).unwrap();
            }),
            // Emacs keeps the backup and marks its lock with a link that leads nowhere.
            ("emacs", &|text| {
                let lock = root.join(".#a.md");
                std::os::unix::fs::symlink("user@host.1:1", &lock).unwrap();
                fs::write(root.join("#a.md#"), "x").unwrap();
                fs::rename(&file, root.join("a.md~")).unwrap();
                fs::write(&file, text).unwrap();
                fs::remove_file(root.join("#a.md#")).unwrap();
                fs::remove_file(&lock).unwrap();
            }),
            ("delete first", &|text| {
                fs::remove_file(&file).unwrap();
                fs::write(&file, text).unwrap();
            }),
            ("in pieces", &|text| {
                use std::io::Write;
                let mut file = File::create(&file).unwrap();
                for piece in text.as_bytes().chunks(2) {
                    file.write_all(piece).unwrap();
                    std::thread::sleep(Duration::from_millis(5));
                }
            }),
        ];
        for (name, save) in saves {
            save(&format!("# Saved {name}"));
            rest(&mut fixture);
            assert_eq!(fixture.changes(), ["a.md Modified"], "{name}");
            let title = fixture.find("a.md").title;
            assert_eq!(title, Some(format!("Saved {name}")));
            assert_eq!(fixture.names(), ["a.md"], "{name}");
        }
    }

    #[test]
    fn directories_are_followed_wherever_they_go() {
        let mut fixture = watched(workspace_with(&[("a.md", "")]));
        fixture.directory.write("x/y/b.md", "");
        follow(&mut fixture, |fixture| {
            fixture.names() == ["a.md", "x/y/b.md"]
        });
        rest(&mut fixture);
        fixture.directory.write("x/y/c.md", "");
        follow(&mut fixture, |fixture| fixture.names().len() == 3);
        // The watches move with the directories, but their paths do not.
        fs::rename(fixture.path("x"), fixture.path("z")).unwrap();
        follow(&mut fixture, |fixture| {
            fixture.names() == ["a.md", "z/y/b.md", "z/y/c.md"]
        });
        rest(&mut fixture);
        let scans = fixture.state.borrow().last_scan_id();
        fs::remove_file(fixture.path("z/y/b.md")).unwrap();
        follow(&mut fixture, |fixture| {
            fixture.names() == ["a.md", "z/y/c.md"]
        });
        assert_eq!(fixture.state.borrow().last_scan_id(), scans);
        fs::remove_dir_all(fixture.path("z")).unwrap();
        follow(&mut fixture, |fixture| fixture.names() == ["a.md"]);
        // The same name again.
        fixture.directory.write("z/y/d.md", "");
        rest(&mut fixture);
        fixture.directory.write("z/y/e.md", "");
        follow(&mut fixture, |fixture| {
            fixture.names() == ["a.md", "z/y/d.md", "z/y/e.md"]
        });
    }

    #[test]
    fn rules_apply_as_soon_as_they_change() {
        let mut fixture = watched(workspace_with(&[("a.md", ""), ("sub/b.md", "")]));
        fs::create_dir(fixture.path(".git")).unwrap();
        fixture.directory.write("sub/.gitignore", "b.md\n");
        follow(&mut fixture, |fixture| fixture.names() == ["a.md"]);
        fs::remove_file(fixture.path("sub/.gitignore")).unwrap();
        follow(&mut fixture, |fixture| fixture.names().len() == 2);
        // Another workspace.
        fixture.directory.write("sub/mdctrl.toml", "");
        follow(&mut fixture, |fixture| fixture.names() == ["a.md"]);
        fs::remove_file(fixture.path("sub/mdctrl.toml")).unwrap();
        follow(&mut fixture, |fixture| fixture.names().len() == 2);
        assert!(fixture.history_changes().iter().all(|change| {
            // None of the documents was deleted.
            !change.contains("Deleted")
        }));
    }

    /// W-18.
    #[test]
    fn another_case_is_another_document() {
        let mut fixture = watched(workspace_with(&[("A.md", "# A")]));
        fs::rename(fixture.path("A.md"), fixture.path("a.md")).unwrap();
        follow(&mut fixture, |fixture| fixture.names() == ["a.md"]);
        rest(&mut fixture);
        let mut changes = fixture.changes();
        changes.sort();
        assert_eq!(changes, ["A.md Deleted", "a.md Created"]);
    }

    /// W-19.
    #[test]
    fn a_root_that_is_moved_away_loses_nothing() {
        let mut fixture = watched(workspace_with(&[("a.md", "# A"), ("x/b.md", "# B")]));
        let root = fixture.directory.path().to_path_buf();
        let away = root.with_extension("away");
        fs::rename(&root, &away).unwrap();
        follow(&mut fixture, |fixture| {
            let documents = fixture.list().documents;
            (documents.iter()).all(|found| found.state == DocumentState::Unknown)
        });
        assert_eq!(fixture.names(), ["a.md", "x/b.md"]);
        assert_eq!(
            fixture.status().scan_summary.state,
            ScanState::Error,
            "the scan cannot succeed"
        );
        fs::write(away.join("a.md"), "# Changed").unwrap();
        fs::rename(&away, &root).unwrap();
        fixture.clock.advance(POLL);
        rest(&mut fixture);
        let documents = fixture.list().documents;
        assert!((documents.iter()).all(|found| found.state == DocumentState::Present));
        assert_eq!(documents[0].title.as_deref(), Some("Changed"));
        assert!(
            !fixture
                .changes()
                .iter()
                .any(|change| change.contains("Deleted"))
        );
        // Watched again, without another scan.
        let scans = fixture.state.borrow().last_scan_id();
        fixture.directory.write("x/b.md", "# Changed too");
        follow(&mut fixture, |fixture| {
            fixture.find("x/b.md").title.as_deref() == Some("Changed too")
        });
        assert_eq!(fixture.state.borrow().last_scan_id(), scans);
    }

    /// The part of W-23 with a watcher.
    #[test]
    fn a_rename_is_announced_once() {
        let mut fixture = watched(workspace_with(&[("a.md", ""), ("b.md", "")]));
        fs::rename(fixture.path("b.md"), fixture.path("c.md")).unwrap();
        rest(&mut fixture);
        let events = fixture.scan_events();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].documents, 2);
        // W-24: the list is not older than the event.
        assert!(fixture.list().scan_updated_at >= events[0].updated_at);
        // A new content changes nothing about the list.
        fixture.directory.write("a.md", "# New title");
        rest(&mut fixture);
        assert_eq!(fixture.changes(), ["a.md Modified"]);
        fixture.directory.write("a.md", "# Newer title");
        rest(&mut fixture);
        assert!(fixture.scan_events().is_empty());
    }

    #[test]
    fn both_configuration_files_are_watched() {
        let mut fixture = watched(workspace_with(&[("a.md", ""), ("b.md", "")]));
        let exclude = "[workspace]\nexclude = [\"b.md\"]\n";
        fixture.directory.write("mdctrl.toml", exclude);
        follow(&mut fixture, |fixture| fixture.names() == ["a.md"]);
        fs::write(fixture.path("local.new"), "[logging]\nlevel = \"warn\"\n").unwrap();
        fs::rename(
            fixture.path("local.new"),
            fixture.path(".mdctrl/config/local.toml"),
        )
        .unwrap();
        follow(&mut fixture, |fixture| {
            let summary = fixture.status().config_summary;
            summary.sections.contains(&"logging".to_owned())
        });
    }

    #[test]
    fn links_to_directories_are_followed_on_both_paths() {
        let directory = workspace_with(&[("real/a.md", "# A")]);
        directory.write("mdctrl.toml", "[workspace]\nfollow_symlinks = true\n");
        std::os::unix::fs::symlink("real", directory.path().join("link")).unwrap();
        let mut fixture = watched(directory);
        assert_eq!(fixture.names(), ["link/a.md", "real/a.md"]);
        fixture.directory.write("real/a.md", "# Changed");
        follow(&mut fixture, |fixture| {
            let documents = fixture.list().documents;
            (documents.iter()).all(|found| found.title.as_deref() == Some("Changed"))
        });
    }
}

struct Watched {
    fixture: Fixture,
    watcher: FakeWatcher,
}

impl Watched {
    fn start(directory: TempDir, watcher: FakeWatcher) -> Self {
        let fixture = Fixture::start_watched(directory, Host::default(), watcher.host());
        let mut watched = Self { fixture, watcher };
        watched.fixture.settle();
        watched.fixture.events.take();
        watched
    }

    /// Files and directories that are older than the start.
    fn with(files: &[(&str, &str)]) -> Self {
        let directory = workspace_with(files);
        for (name, _) in files {
            let path = directory.path().join(name);
            age(&path);
            age(path.parent().unwrap());
        }
        Self::start(directory, FakeWatcher::default())
    }

    fn send(&mut self, signal: WatchSignal) {
        self.watcher.send(signal);
        let message = self.fixture.inbox.recv_timeout(Duration::from_secs(20));
        self.fixture.handle(message.unwrap());
    }

    fn hint(&mut self, name: &str) {
        let path = self.fixture.path(name);
        self.send(WatchSignal::Changed(path));
    }

    /// Lets the time pass and starts what is due then.
    fn pass_unsettled(&mut self, time: Duration) {
        self.fixture.clock.advance(time);
        self.fixture.advance();
    }

    /// Lets the time pass and does what is due then.
    fn pass(&mut self, time: Duration) {
        self.pass_unsettled(time);
        self.fixture.settle();
    }

    fn scans(&self) -> u64 {
        self.fixture.state.borrow().last_scan_id()
    }

    fn title(&mut self, name: &str) -> Option<String> {
        self.fixture.find(name).title
    }

    /// Changes the text but neither the size nor the time.
    fn replace_unnoticed(&self, name: &str, text: &str) {
        let path = self.fixture.path(name);
        let before = fs::metadata(&path).unwrap();
        assert_eq!(before.len(), u64::try_from(text.len()).unwrap());
        fs::write(&path, text).unwrap();
        let file = File::options().write(true).open(&path).unwrap();
        file.set_modified(before.modified().unwrap()).unwrap();
    }

    fn config_events(&self) -> Vec<WorkspaceConfigChangedEvent> {
        let events = self.fixture.events.take().into_iter();
        let events = events.filter(|event| event.topic == topics::CONFIG_CHANGED);
        events
            .map(|event| {
                assert_eq!(event.scope, EventScope::Workspace);
                codec::decode_value(&event.payload).unwrap()
            })
            .collect()
    }
}

/// W-16, the watcher cannot be started.
#[test]
fn without_a_watcher_the_files_are_polled() {
    let directory = workspace_with(&[("a.md", "# A")]);
    age(&directory.path().join("a.md"));
    let watcher = FakeWatcher::default();
    watcher.refuse(Some("no more instances"));
    let mut watched = Watched::start(directory, watcher);
    assert_eq!((watched.scans(), watched.watcher.starts()), (1, 1));
    watched.fixture.directory.write("b.md", "# B");
    watched.pass(POLL);
    assert_eq!(watched.fixture.names(), ["a.md", "b.md"]);
    assert_eq!((watched.scans(), watched.watcher.starts()), (2, 1));

    // Polling cannot see this.
    watched.replace_unnoticed("a.md", "# Z");
    watched.pass(POLL);
    assert_eq!(watched.title("a.md").as_deref(), Some("A"));
    // The next watcher is not started before a minute has passed.
    watched.watcher.refuse(None);
    for _ in 0..3 {
        watched.pass(POLL);
    }
    assert_eq!(watched.watcher.starts(), 1);
    watched.pass(POLL);
    assert_eq!(watched.watcher.starts(), 2);
    assert!(watched.watcher.is_active());
    assert_eq!(watched.title("a.md").as_deref(), Some("Z"));

    // The pause is long again.
    let scans = watched.scans();
    watched.pass(CHECK - Duration::from_secs(1));
    assert_eq!(watched.scans(), scans);
    watched.pass(Duration::from_secs(1));
    assert_eq!(watched.scans(), scans + 1);
}

/// The first scan with a new watcher tells that earlier hints are missing, also when other rules end
/// it before its result is looked at.
#[test]
fn a_replaced_scan_still_tells_about_a_new_watcher() {
    let directory = workspace_with(&[("a.md", "# A"), ("b.md", "")]);
    age(&directory.path().join("a.md"));
    let watcher = FakeWatcher::default();
    watcher.refuse(Some("no more instances"));
    let mut watched = Watched::start(directory, watcher);
    watched.replace_unnoticed("a.md", "# Z");
    watched.watcher.refuse(None);
    watched.fixture.clock.advance(Duration::from_secs(60));
    watched.fixture.advance();
    let finished = hold(&mut watched.fixture, "workspace.scan_finished", 1);
    let exclude = "[workspace]\nexclude = [\"b.md\"]\n";
    watched.fixture.directory.write("mdctrl.toml", exclude);
    let path = watched.fixture.path("mdctrl.toml");
    watched.watcher.send(WatchSignal::Changed(path));
    run_until(&mut watched.fixture, "workspace.watch_hints");
    let scans = watched.scans();
    watched.fixture.clock.advance(WINDOW);
    watched.fixture.advance();
    run_until(&mut watched.fixture, "workspace.config_read");
    assert_eq!(watched.scans(), scans + 1);
    for message in finished {
        watched.fixture.handle(message);
    }
    watched.fixture.settle();
    assert_eq!(watched.fixture.names(), ["a.md"]);
    assert_eq!(watched.title("a.md").as_deref(), Some("Z"));
}

/// W-16, the watcher ends while the server runs.
#[test]
fn a_watcher_that_ends_is_replaced() {
    let mut watched = Watched::with(&[("a.md", "# A")]);
    let scans = watched.scans();
    watched.replace_unnoticed("a.md", "# Z");
    watched.fixture.directory.write("b.md", "# B");
    watched.send(WatchSignal::Failed("gone".to_owned()));
    watched.fixture.settle();
    // One scan at once, because hints may have been lost with the watcher.
    assert_eq!(watched.scans(), scans + 1);
    assert_eq!(watched.fixture.names(), ["a.md", "b.md"]);
    assert!(!watched.watcher.is_active());
    watched.fixture.directory.write("c.md", "# C");
    watched.pass(POLL);
    assert_eq!(watched.fixture.names().len(), 3);
    assert_eq!(watched.title("a.md").as_deref(), Some("A"));
    watched.pass(Duration::from_secs(60));
    assert!(watched.watcher.is_active());
    assert_eq!(watched.title("a.md").as_deref(), Some("Z"));
}

/// The limit of the system is reached in the middle of the walk.
#[test]
fn a_part_of_the_directories_is_not_enough() {
    let directory = workspace_with(&[("a/a.md", ""), ("b/b.md", ""), ("c/c.md", "")]);
    let watcher = FakeWatcher::default();
    watcher.limit(Some(3));
    let mut watched = Watched::start(directory, watcher);
    assert!(!watched.watcher.is_active());
    assert_eq!(watched.fixture.names().len(), 3);
    assert_eq!(
        watched.fixture.status().scan_summary.state,
        ScanState::Ready
    );
    watched.fixture.directory.write("c/d.md", "");
    watched.pass(POLL);
    assert_eq!(watched.fixture.names().len(), 4);
}

/// Others can change such files without an event.
#[test]
fn remote_files_are_watched_and_polled() {
    let watcher = FakeWatcher::default();
    let host = WatchHost {
        is_remote: |_| true,
        ..watcher.host()
    };
    let directory = workspace_with(&[("a.md", "")]);
    let mut fixture = Fixture::start_watched(directory, Host::default(), host);
    fixture.settle();
    assert!(watcher.is_active());
    fixture.directory.write("b.md", "");
    fixture.clock.advance(POLL);
    fixture.advance();
    fixture.settle();
    assert_eq!(fixture.names(), ["a.md", "b.md"]);
}

/// W-17.
#[test]
fn lost_events_lead_to_reading_everything() {
    let mut watched = Watched::with(&[("a.md", "# A"), ("b.md", "# B")]);
    watched.replace_unnoticed("b.md", "# Z");
    watched.pass(CHECK);
    assert_eq!(watched.title("b.md").as_deref(), Some("B"));
    watched.send(WatchSignal::Lost);
    watched.fixture.settle();
    assert_eq!(watched.title("b.md").as_deref(), Some("Z"));
    assert_eq!(watched.fixture.changes(), ["b.md Modified"]);
}

/// The lost events may have told that a directory is another one now, which has no watch yet.
#[test]
fn after_a_loss_no_watch_is_certain() {
    let mut watched = Watched::with(&[("a/b.md", "")]);
    let scans = watched.scans();
    watched.fixture.directory.write("a/c.md", "");
    watched.send(WatchSignal::Lost);
    watched.fixture.settle();
    assert_eq!(watched.fixture.names(), ["a/b.md", "a/c.md"]);
    assert_eq!(watched.scans(), scans + 2);
}

#[test]
fn events_may_be_lost_while_everything_is_read() {
    let mut watched = Watched::with(&[("a.md", "# A")]);
    let scans = watched.scans();
    watched.send(WatchSignal::Lost);
    assert!(watched.fixture.state.borrow().is_scanning());
    watched.fixture.settle();
    watched.replace_unnoticed("a.md", "# Z");
    // Reading may be the reason, so the next time comes later.
    watched.send(WatchSignal::Lost);
    watched.pass(Duration::from_secs(9));
    assert_eq!(watched.scans(), scans + 1);
    watched.pass(Duration::from_secs(1));
    assert_eq!(watched.scans(), scans + 2);
    assert_eq!(watched.title("a.md").as_deref(), Some("Z"));
}

/// Reading everything has to wait then, but looking at the directories does not.
#[test]
fn directories_are_found_while_reading_everything_has_to_wait() {
    let mut watched = Watched::with(&[("a.md", "# A")]);
    watched.send(WatchSignal::Lost);
    watched.fixture.settle();
    watched.replace_unnoticed("a.md", "# Z");
    watched.send(WatchSignal::Lost);
    watched.fixture.directory.write("new/b.md", "");
    watched.hint("new");
    watched.pass(WINDOW);
    assert_eq!(watched.fixture.names(), ["a.md", "new/b.md"]);
    assert_eq!(watched.title("a.md").as_deref(), Some("A"));
    watched.pass(POLL);
    assert_eq!(watched.title("a.md").as_deref(), Some("Z"));
}

/// Scans take at most half of the time, however often the directories change.
#[test]
fn a_change_during_a_long_walk_waits_as_long_as_the_walk() {
    let walk = Duration::from_secs(5);
    let mut watched = Watched::with(&[("a.md", "")]);
    // Old directories need no second look, which would be a scan as well.
    fs::create_dir(watched.fixture.path("x")).unwrap();
    age(&watched.fixture.path("x"));
    watched.hint("x");
    watched.fixture.clock.advance(WINDOW);
    watched.fixture.advance();
    let scans = watched.scans();
    let finished = hold(&mut watched.fixture, "workspace.scan_finished", 1);
    watched.fixture.clock.advance(walk);
    fs::create_dir(watched.fixture.path("y")).unwrap();
    age(&watched.fixture.path("y"));
    let path = watched.fixture.path("y");
    watched.watcher.send(WatchSignal::Changed(path));
    run_until(&mut watched.fixture, "workspace.watch_hints");
    watched.pass_unsettled(WINDOW);
    for message in finished {
        watched.fixture.handle(message);
    }
    watched.fixture.settle();
    watched.pass(walk - Duration::from_secs(1));
    assert_eq!(watched.scans(), scans);
    watched.pass(Duration::from_secs(2));
    assert_eq!(watched.scans(), scans + 1);
}

#[test]
fn only_directories_of_the_workspace_are_watched() {
    let directory = workspace_with(&[("a/b/c.md", ""), ("node_modules/x/y.md", "")]);
    directory.write(".gitignore", "out/\nnode_modules/\n.mdctrl/\n");
    fs::create_dir(directory.path().join(".git")).unwrap();
    directory.write("out/z.md", "");
    directory.write("nested/mdctrl.toml", "");
    let mut watched = Watched::start(directory, FakeWatcher::default());
    let root = watched.fixture.directory.path().to_path_buf();
    let expected = ["", ".mdctrl/config", "a", "a/b", "nested"];
    assert_eq!(watched.watcher.watched(&root), expected);
    // Something may have been written between the listing and the watch, so there is a second scan.
    assert_eq!(watched.scans(), 2);

    fs::remove_dir_all(root.join("a/b")).unwrap();
    watched.hint("a/b");
    watched.pass(WINDOW);
    assert_eq!(
        watched.watcher.watched(&root),
        ["", ".mdctrl/config", "a", "nested"]
    );
    assert_eq!(watched.scans(), 3);

    // Nobody looks at files below a directory that is left out.
    fs::create_dir_all(root.join("node_modules/new")).unwrap();
    watched
        .watcher
        .send(WatchSignal::Changed(root.join("node_modules/new")));
    let quiet = watched
        .fixture
        .inbox
        .recv_timeout(Duration::from_millis(200));
    assert!(quiet.is_err());
    // Links can lead to other files, but they are no reason to scan.
    watched.fixture.directory.write("notes.txt", "");
    watched.hint("notes.txt");
    watched.pass(WINDOW);
    assert_eq!(watched.scans(), 3);
}

#[test]
fn old_directories_need_no_second_scan() {
    let mut watched = Watched::with(&[("a/b.md", "")]);
    assert_eq!(watched.scans(), 1);
    watched.fixture.directory.write("a/b.md", "# New");
    watched.hint("a/b.md");
    watched.pass(Duration::from_millis(150));
    assert_eq!(watched.title("a/b.md").as_deref(), Some("New"));
    // A name that never existed is no document.
    watched.hint("a/c.md");
    watched.pass(Duration::from_millis(150));
    assert_eq!(watched.fixture.names(), ["a/b.md"]);
    assert_eq!(watched.scans(), 1);
    assert_eq!(watched.fixture.changes(), ["a/b.md Modified"]);
}

/// W-20.
#[test]
fn a_configuration_takes_effect_only_if_it_is_valid() {
    let mut watched = Watched::with(&[("a.md", ""), ("b.md", "")]);
    let summary = watched.fixture.status().config_summary;
    assert!(summary.warnings.is_empty(), "{summary:?}");
    let reload = |watched: &mut Watched, name: &str, text: &str| {
        watched.fixture.directory.write(name, text);
        watched.hint(name);
        watched.fixture.clock.advance(WINDOW);
        watched.fixture.advance();
        let read = watched.fixture.inbox.recv_timeout(Duration::from_secs(20));
        watched.fixture.handle(read.unwrap());
        watched.fixture.settle();
    };
    let shared = "[workspace]\nexclude = [\"b.md\"]\n[history.series]\nmax_changes = 3\n";
    reload(&mut watched, "mdctrl.toml", shared);
    let events = watched.config_events();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].layer, ConfigLayerKind::Shared);
    assert_eq!(events[0].sections, ["history", "workspace"]);
    assert_eq!(
        events[0].changed_paths,
        ["history.series.max_changes", "workspace.exclude"]
    );
    assert_eq!(watched.fixture.names(), ["a.md"]);

    for (name, text, key_path, layer) in [
        ("mdctrl.toml", "[workspace\n", "", ConfigLayerKind::Shared),
        (
            "mdctrl.toml",
            "[workspace]\nexclude = [\"[\"]\n",
            "workspace.exclude",
            ConfigLayerKind::Shared,
        ),
        (
            ".mdctrl/config/local.toml",
            "[logging]\nlevel = 1\n",
            "logging.level",
            ConfigLayerKind::Local,
        ),
    ] {
        reload(&mut watched, "mdctrl.toml", shared);
        watched.fixture.events.take();
        reload(&mut watched, name, text);
        assert!(watched.config_events().is_empty(), "{text}");
        assert_eq!(watched.fixture.names(), ["a.md"]);
        let warnings = watched.fixture.status().config_summary.warnings;
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert_eq!(warnings[0].kind, ConfigWarningKind::ReloadFailed);
        assert_eq!(warnings[0].layer, layer);
        assert_eq!(warnings[0].key_path, key_path);
        assert!(warnings[0].message.is_some());
    }

    // Repaired without another change.
    reload(&mut watched, ".mdctrl/config/local.toml", "");
    let summary = watched.fixture.status().config_summary;
    assert!(summary.warnings.is_empty(), "{summary:?}");
    assert!(watched.config_events().is_empty());
    // A comment changes nothing.
    reload(&mut watched, "mdctrl.toml", &format!("# Why\n{shared}"));
    assert!(watched.config_events().is_empty());

    // Without a hint, the next scan finds it.
    fs::remove_file(watched.fixture.path("mdctrl.toml")).unwrap();
    watched.pass(CHECK);
    // It may be about to come back.
    assert!(watched.config_events().is_empty());
    assert_eq!(watched.fixture.names(), ["a.md"]);
    watched.fixture.clock.advance(WINDOW);
    rest(&mut watched.fixture);
    assert_eq!(watched.fixture.names(), ["a.md", "b.md"]);
    let events = watched.config_events();
    assert_eq!(events[0].sections, ["history", "workspace"]);
    // Leaving a document out is not a deletion.
    assert_eq!(watched.fixture.changes(), Vec::<String>::new());
}

/// A file that is being read when it is excluded is no document.
#[test]
fn a_read_with_older_rules_does_not_count() {
    let directory = workspace_with(&[("a.md", ""), ("b.md", "")]);
    let watcher = FakeWatcher::default();
    let mut fixture = Fixture::start_watched(directory, Host::default(), watcher.host());
    let reads = hold(&mut fixture, "workspace.read_done", 2);
    let exclude = "[workspace]\nexclude = [\"b.md\"]\n";
    fixture.directory.write("mdctrl.toml", exclude);
    watcher.send(WatchSignal::Changed(fixture.path("mdctrl.toml")));
    run_until(&mut fixture, "workspace.watch_hints");
    let scans = fixture.state.borrow().last_scan_id();
    fixture.clock.advance(WINDOW);
    fixture.advance();
    while fixture.state.borrow().last_scan_id() == scans {
        let message = fixture.inbox.recv_timeout(Duration::from_secs(20));
        fixture.handle(message.unwrap());
    }
    run_until(&mut fixture, "workspace.scan_finished");
    for message in reads {
        fixture.handle(message);
    }
    fixture.settle();
    fixture.clock.advance(WINDOW);
    fixture.advance();
    assert_eq!(fixture.names(), ["a.md"]);
}

/// The rules change while the first scan is running.
#[test]
fn a_scan_starts_over_with_other_rules() {
    let directory = workspace_with(&[("a.md", ""), ("b.md", "")]);
    let watcher = FakeWatcher::default();
    let mut fixture = Fixture::start_watched(directory, Host::default(), watcher.host());
    let exclude = "[workspace]\nexclude = [\"b.md\"]\n";
    fixture.directory.write("mdctrl.toml", exclude);
    watcher.send(WatchSignal::Changed(fixture.path("mdctrl.toml")));
    fixture.settle();
    rest(&mut fixture);
    assert_eq!(fixture.names(), ["a.md"]);
    assert!(
        fixture
            .state
            .borrow()
            .document(&path("b.md"))
            .is_none_or(|found| found.document.state() != mdctrl_core::DocumentState::Present)
    );
}
