//! Worker regressions using isolated files; native Trash/ZIP APIs must not run.
#![allow(dead_code)]
#[path = "../src/jobs.rs"]
mod jobs;
mod native {
    pub fn trash(path: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
        // Emulate Trash entirely inside this test's isolated fixture.
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = path
            .ancestors()
            .find(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("explorer-job-test-"))
            })
            .expect("Trash tests must remain in their own fixture");
        let trash = root.join("fake-trash");
        std::fs::create_dir_all(&trash)?;
        let target = trash.join(format!(
            "{}-{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            path.file_name().unwrap().to_string_lossy()
        ));
        std::fs::rename(path, &target)?;
        Ok(target)
    }
    pub fn compress(_: &std::path::Path, _: &std::path::Path) -> std::io::Result<()> {
        panic!("This test does not use the native ZIP integration")
    }
}
use explorer::{
    fs::{Change, Entry},
    trash::{History, Item},
};
use jobs::{Job, JobEvent};
use std::{
    fs,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
};
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "explorer-job-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
struct Done {
    changes: Vec<Change>,
    errors: Vec<String>,
    summary: String,
    remaining_cut: Option<Vec<PathBuf>>,
}
fn run(job: Job, cancelled: bool) -> Done {
    let (tx, rx) = mpsc::channel();
    jobs::run(job, Arc::new(AtomicBool::new(cancelled)), tx);
    for event in rx {
        if let JobEvent::Done {
            changes,
            errors,
            summary,
            remaining_cut,
            ..
        } = event
        {
            return Done {
                changes,
                errors,
                summary,
                remaining_cut,
            };
        }
    }
    panic!("Missing completion event")
}
#[test]
fn partial_cut_keeps_only_unmoved_sources_for_retry() {
    let f = Fixture::new();
    fs::create_dir(f.path("destination")).unwrap();
    fs::write(f.path("good"), "contents").unwrap();
    let result = run(
        Job::Transfer {
            paths: vec![f.path("good"), f.path("missing")],
            destination: f.path("destination"),
            cut: true,
        },
        false,
    );
    assert_eq!(result.changes.len(), 1);
    assert_eq!(result.errors.len(), 1);
    assert_eq!(result.remaining_cut, Some(vec![f.path("missing")]));
    assert_eq!(
        fs::read_to_string(f.path("destination/good")).unwrap(),
        "contents"
    );
    assert!(!f.path("good").exists());
}
#[test]
fn cancelling_a_cut_keeps_all_pending_sources_and_same_folder_paste_is_retryable() {
    let f = Fixture::new();
    let source = f.path("source");
    fs::write(&source, "keep").unwrap();
    let result = run(
        Job::Transfer {
            paths: vec![source.clone()],
            destination: f.0.clone(),
            cut: true,
        },
        true,
    );
    assert_eq!(result.remaining_cut, Some(vec![source.clone()]));
    assert!(result.changes.is_empty());
    let result = run(
        Job::Transfer {
            paths: vec![source.clone()],
            destination: f.0.clone(),
            cut: true,
        },
        false,
    );
    assert_eq!(result.remaining_cut, Some(vec![source.clone()]));
    assert_eq!(fs::read_to_string(source).unwrap(), "keep");
}
#[test]
fn successful_cut_clears_pending_sources_but_copy_does_not_change_cut_state() {
    let f = Fixture::new();
    fs::create_dir(f.path("destination")).unwrap();
    fs::write(f.path("source"), "keep").unwrap();
    let copy = run(
        Job::Transfer {
            paths: vec![f.path("source")],
            destination: f.path("destination"),
            cut: false,
        },
        false,
    );
    assert!(copy.remaining_cut.is_none());
    let cut = run(
        Job::Transfer {
            paths: vec![f.path("source")],
            destination: f.path("destination"),
            cut: true,
        },
        false,
    );
    assert_eq!(cut.remaining_cut, Some(vec![]));
    assert!(cut.errors.is_empty());
}
#[test]
fn deleting_a_confirmed_trash_snapshot_preserves_later_arrivals() {
    let f = Fixture::new();
    let root = f.path("Trash");
    fs::create_dir(&root).unwrap();
    let mut items = vec![];
    for name in ["one", "two"] {
        let path = root.join(name);
        fs::write(&path, "delete").unwrap();
        items.push(Item::read(&path, std::slice::from_ref(&root), &History::default()).unwrap());
    }
    fs::write(root.join("later"), "keep").unwrap();
    let result = run(Job::DeleteTrash(items), false);
    assert!(result.errors.is_empty());
    assert!(
        result.changes.is_empty(),
        "Permanent deletion must not create undo records"
    );
    assert_eq!(result.summary, "2 items completed");
    assert_eq!(fs::read_to_string(root.join("later")).unwrap(), "keep");
    assert!(!root.join("one").exists());
    assert!(!root.join("two").exists());
}
#[test]
fn restore_to_selected_folder_uses_original_name_and_is_undoable() {
    let f = Fixture::new();
    let root = f.path("Trash");
    fs::create_dir(&root).unwrap();
    fs::create_dir(f.path("restore-here")).unwrap();
    let path = root.join("renamed-in-trash");
    fs::write(&path, "restore").unwrap();
    let mut history = History::default();
    history.remember(&f.path("original-name"), &path).unwrap();
    let item = Item::read(&path, std::slice::from_ref(&root), &history).unwrap();
    let result = run(
        Job::RestoreTrash {
            items: vec![item],
            destination: Some(f.path("restore-here")),
        },
        false,
    );
    assert!(result.errors.is_empty());
    assert_eq!(result.changes.len(), 1);
    assert_eq!(
        fs::read_to_string(f.path("restore-here/original-name")).unwrap(),
        "restore"
    );
    assert!(!path.exists());
    let _ = Entry::read(f.path("restore-here/original-name")).unwrap();
}

#[test]
fn controlled_transfer_waits_for_skip_and_apply_to_all_without_touching_files() {
    let f = Fixture::new();
    let source = f.path("source");
    let dest = f.path("dest");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&dest).unwrap();
    for name in ["a", "b"] {
        fs::write(source.join(name), b"source").unwrap();
        fs::write(dest.join(name), b"existing").unwrap();
    }
    let control = Arc::new(jobs::Control::new(Arc::new(AtomicBool::new(false)), true));
    let (tx, rx) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        jobs::run_controlled(
            Job::Transfer {
                paths: vec![source.join("a"), source.join("b")],
                destination: dest,
                cut: false,
            },
            control,
            tx,
        )
    });
    let mut conflicts = 0;
    loop {
        match rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap() {
            JobEvent::Conflict { reply, .. } => {
                conflicts += 1;
                reply
                    .send(jobs::ConflictChoice {
                        action: jobs::ConflictAction::Skip,
                        all: true,
                    })
                    .unwrap();
            }
            JobEvent::Done {
                changes, errors, ..
            } => {
                assert!(changes.is_empty());
                assert!(errors.is_empty());
                break;
            }
            _ => {}
        }
    }
    handle.join().unwrap();
    assert_eq!(conflicts, 1);
    assert_eq!(fs::read(f.path("dest/a")).unwrap(), b"existing");
}
#[test]
fn replacement_keeps_old_destination_in_fake_trash_and_records_undo_order() {
    let f = Fixture::new();
    fs::create_dir(f.path("source")).unwrap();
    fs::create_dir(f.path("dest")).unwrap();
    let source = f.path("source/a");
    fs::write(&source, b"new").unwrap();
    fs::write(f.path("dest/a"), b"old").unwrap();
    let dest = f.path("dest");
    let control = Arc::new(jobs::Control::new(Arc::new(AtomicBool::new(false)), true));
    let (tx, rx) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        jobs::run_controlled(
            Job::Transfer {
                paths: vec![source],
                destination: dest,
                cut: false,
            },
            control,
            tx,
        )
    });
    loop {
        match rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap() {
            JobEvent::Conflict { reply, .. } => reply
                .send(jobs::ConflictChoice {
                    action: jobs::ConflictAction::Replace,
                    all: false,
                })
                .unwrap(),
            JobEvent::Done {
                changes, errors, ..
            } => {
                assert!(errors.is_empty(), "{errors:?}");
                assert_eq!(changes.len(), 2);
                assert_eq!(fs::read(&changes[0].current).unwrap(), b"old");
                assert_eq!(changes[0].original, Some(f.path("dest/a")));
                assert_eq!(fs::read(&changes[1].current).unwrap(), b"new");
                break;
            }
            _ => {}
        }
    }
    handle.join().unwrap();
}
#[test]
fn pause_can_be_cancelled_without_starting_a_transfer() {
    let f = Fixture::new();
    let source = f.path("source");
    fs::write(&source, b"source").unwrap();
    let dest = f.path("dest");
    fs::create_dir(&dest).unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let control = Arc::new(jobs::Control::new(cancel.clone(), true));
    control.paused.store(true, Ordering::Relaxed);
    let worker_control = control.clone();
    let (tx, rx) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        jobs::run_controlled(
            Job::Transfer {
                paths: vec![source],
                destination: dest,
                cut: false,
            },
            worker_control,
            tx,
        )
    });
    assert!(
        rx.recv_timeout(std::time::Duration::from_millis(50))
            .is_err()
    );
    assert!(fs::read_dir(f.path("dest")).unwrap().next().is_none());
    cancel.store(true, Ordering::Relaxed);
    loop {
        if let JobEvent::Done { retry, errors, .. } =
            rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap()
        {
            assert!(retry.is_some());
            assert!(!errors.is_empty());
            break;
        }
    }
    handle.join().unwrap();
}
#[test]
fn batch_rename_uses_preview_identity_and_collects_a_single_undo_group() {
    let f = Fixture::new();
    let source = f.path("source.txt");
    fs::write(&source, b"source").unwrap();
    let plan = explorer::batch::plan(
        &[source.clone()],
        &explorer::batch::Rules {
            pattern: "renamed{ext}".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let done = run(Job::BatchRename(plan), false);
    assert!(done.errors.is_empty());
    assert_eq!(done.changes.len(), 1);
    assert_eq!(fs::read(f.path("renamed.txt")).unwrap(), b"source");
    let plan = explorer::batch::plan(
        &[f.path("renamed.txt")],
        &explorer::batch::Rules {
            pattern: "next{ext}".into(),
            ..Default::default()
        },
    )
    .unwrap();
    fs::remove_file(f.path("renamed.txt")).unwrap();
    fs::write(f.path("renamed.txt"), b"replaced").unwrap();
    let done = run(Job::BatchRename(plan), false);
    assert!(!done.errors.is_empty());
    assert!(!f.path("next.txt").exists());
}
#[test]
fn batch_rename_worker_applies_exact_scoped_preview_and_undo_restores_original() {
    use explorer::batch::{self, MatchScope};
    for (scope, expected) in [
        (MatchScope::First, "01200.txt"),
        (MatchScope::Last, "00012.txt"),
        (MatchScope::All, "012.txt"),
        (MatchScope::Prefix, "01200.txt"),
        (MatchScope::Suffix, "00012.txt"),
    ] {
        let f = Fixture::new();
        let source = f.path("0001200.txt");
        fs::write(&source, b"original").unwrap();
        let plan = batch::plan(
            &[source.clone()],
            &batch::Rules {
                find: "00".into(),
                scope,
                ..Default::default()
            },
        )
        .unwrap();
        let target = plan[0].to.clone();
        assert_eq!(target, f.path(expected));
        let done = run(Job::BatchRename(plan), false);
        assert!(done.errors.is_empty(), "{:?}", done.errors);
        assert_eq!(done.changes.len(), 1);
        assert!(!source.exists());
        assert_eq!(fs::read(&target).unwrap(), b"original");
        let undo = run(Job::Undo(done.changes), false);
        assert!(undo.errors.is_empty(), "{:?}", undo.errors);
        assert_eq!(fs::read(source).unwrap(), b"original");
        assert!(!target.exists());
    }
}

#[test]
fn destination_replaced_while_conflict_is_open_is_not_trashed() {
    let f = Fixture::new();
    fs::create_dir(f.path("source")).unwrap();
    fs::create_dir(f.path("dest")).unwrap();
    let source = f.path("source/a");
    fs::write(&source, b"source").unwrap();
    let target = f.path("dest/a");
    fs::write(&target, b"old").unwrap();
    let dest = f.path("dest");
    let control = Arc::new(jobs::Control::new(Arc::new(AtomicBool::new(false)), true));
    let (tx, rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        jobs::run_controlled(
            Job::Transfer {
                paths: vec![source],
                destination: dest,
                cut: false,
            },
            control,
            tx,
        )
    });
    loop {
        match rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap() {
            JobEvent::Conflict { reply, .. } => {
                fs::rename(&target, f.path("original-destination")).unwrap();
                fs::write(&target, b"replacement made elsewhere").unwrap();
                reply
                    .send(jobs::ConflictChoice {
                        action: jobs::ConflictAction::Replace,
                        all: false,
                    })
                    .unwrap();
            }
            JobEvent::Done { errors, retry, .. } => {
                assert!(!errors.is_empty());
                assert!(retry.is_some());
                assert_eq!(fs::read(&target).unwrap(), b"replacement made elsewhere");
                assert!(!f.path("fake-trash").exists());
                break;
            }
            _ => {}
        }
    }
    worker.join().unwrap();
}
