use super::*;
use std::sync::atomic::AtomicUsize;
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "explorer-duplicates-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        Self(fs::canonicalize(p).unwrap())
    }
    fn write(&self, name: &str, body: &[u8]) -> PathBuf {
        let p = self.0.join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, body).unwrap();
        p
    }
    fn scan(&self, mode: Mode, scope: Scope, recursive: bool) -> Report {
        scan(
            &self.0,
            Options {
                mode,
                scope,
                recursive,
            },
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn name_checksum_and_combined_modes_are_independent() {
    let f = Fixture::new();
    let a = f.write("a/same.txt", b"abc");
    let b = f.write("b/same.txt", b"different");
    let c = f.write("c/renamed.txt", b"abc");
    let d = f.write("d/same.txt", b"abc");
    for (mode, expected) in [
        (Mode::Name, vec![a.clone(), b, d.clone()]),
        (Mode::Checksum, vec![a.clone(), c, d.clone()]),
        (Mode::Both, vec![a, d]),
    ] {
        let report = f.scan(mode, Scope::Files, true);
        assert_eq!(report.groups.len(), 1);
        assert_eq!(report.groups[0].paths, expected);
        if mode != Mode::Name {
            assert_eq!(
                report.groups[0].checksum.as_deref(),
                Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
            );
        }
    }
}
#[test]
fn folder_checksums_include_names_contents_and_empty_directories() {
    let f = Fixture::new();
    for name in ["left", "right", "renamed"] {
        f.write(&format!("{name}/nested/data"), b"same");
        fs::create_dir(f.0.join(name).join("empty")).unwrap();
    }
    f.write("different-name/nested/other", b"same");
    fs::create_dir(f.0.join("different-name/empty")).unwrap();
    f.write("different-content/nested/data", b"nope");
    fs::create_dir(f.0.join("different-content/empty")).unwrap();
    f.write("missing-empty/nested/data", b"same");
    let report = f.scan(Mode::Checksum, Scope::Folders, false);
    assert_eq!(report.groups.len(), 1);
    assert_eq!(
        report.groups[0].paths,
        vec![f.0.join("left"), f.0.join("renamed"), f.0.join("right")]
    );
    // Candidate recursion adds matching inner folders as separate groups.
    let report = f.scan(Mode::Checksum, Scope::Folders, true);
    assert!(
        report
            .groups
            .iter()
            .any(|g| g.paths.contains(&f.0.join("left/nested")))
    );
    assert!(
        report
            .groups
            .iter()
            .any(|g| g.paths.contains(&f.0.join("left/empty")))
    );
}
#[test]
fn recursion_switch_controls_candidates_and_names_use_exact_case() {
    let f = Fixture::new();
    f.write("a/name.txt", b"same");
    f.write("b/name.txt", b"same");
    f.write("c/NAME.txt", b"same");
    assert!(f.scan(Mode::Name, Scope::Files, false).groups.is_empty());
    let report = f.scan(Mode::Name, Scope::Files, true);
    assert_eq!(report.groups.len(), 1);
    assert_eq!(report.groups[0].paths.len(), 2);
    assert_eq!(
        f.scan(Mode::Checksum, Scope::Files, true).groups[0]
            .paths
            .len(),
        3
    );
}
#[test]
fn symlink_targets_are_hashed_without_following_cycles() {
    let f = Fixture::new();
    for name in ["a", "b", "c"] {
        fs::create_dir(f.0.join(name)).unwrap();
    }
    std::os::unix::fs::symlink("../..", f.0.join("a/link")).unwrap();
    std::os::unix::fs::symlink("../..", f.0.join("b/link")).unwrap();
    std::os::unix::fs::symlink("..", f.0.join("c/link")).unwrap();
    let report = f.scan(Mode::Checksum, Scope::Both, true);
    assert_eq!(report.groups.len(), 1);
    assert!(report.groups[0].folder);
    assert_eq!(report.groups[0].paths, vec![f.0.join("a"), f.0.join("b")]);
    assert!(f.scan(Mode::Name, Scope::Files, true).groups.is_empty());
}
#[test]
fn scan_cancels_before_inventory_and_during_streaming_hash() {
    let f = Fixture::new();
    f.write("big", &vec![42; 512 * 1024]);
    let cancel = AtomicBool::new(true);
    let report = scan(&f.0, Options::default(), &cancel, |_| {}).unwrap();
    assert!(report.stopped);
    assert!(report.groups.is_empty());
    assert_eq!(report.checked, 0);
    cancel.store(false, Ordering::Relaxed);
    let report = scan(&f.0, Options::default(), &cancel, |p| {
        if p.bytes > 0 {
            cancel.store(true, Ordering::Relaxed);
        }
    })
    .unwrap();
    assert!(report.stopped);
    assert!(
        report.groups.is_empty(),
        "An unfinished file must never get a checksum group"
    );
    assert_eq!(report.checked, 0);
}
#[test]
fn truncated_inventory_never_matches_incomplete_folders() {
    let f = Fixture::new();
    f.write("a/x", b"same");
    f.write("b/x", b"same");
    let report = scan_limit(
        &f.0,
        Options {
            mode: Mode::Checksum,
            scope: Scope::Folders,
            recursive: true,
        },
        &AtomicBool::new(false),
        &mut |_| {},
        2,
    )
    .unwrap();
    assert!(report.truncated);
    assert!(report.groups.is_empty());
}
#[test]
fn changed_files_and_ancestor_folders_are_excluded() {
    let f = Fixture::new();
    let a = f.write("a/x", b"same");
    let b = f.write("b/x", b"same");
    let mut changed = false;
    let report = scan(&f.0, Options::default(), &AtomicBool::new(false), |p| {
        if p.hashed > 0 && !changed {
            changed = true;
            fs::write(&a, b"changed").unwrap();
            fs::write(&b, b"changed").unwrap();
        }
    })
    .unwrap();
    assert!(changed);
    assert!(report.skipped > 0);
    assert!(report.groups.is_empty());
}
#[test]
fn file_and_folder_names_never_share_a_group() {
    let f = Fixture::new();
    f.write("a/same", b"");
    fs::create_dir_all(f.0.join("b/same")).unwrap();
    assert!(f.scan(Mode::Name, Scope::Both, true).groups.is_empty());
}

#[test]
fn stopping_during_a_file_keeps_completed_checksum_matches_only() {
    for mode in [Mode::Checksum, Mode::Both] {
        let f = Fixture::new();
        for parent in ["a", "b", "c"] {
            f.write(&format!("{parent}/same.bin"), &vec![7; 512 * 1024]);
        }
        let cancel = AtomicBool::new(false);
        let report = scan(
            &f.0,
            Options {
                mode,
                scope: Scope::Both,
                recursive: true,
            },
            &cancel,
            |p| {
                // Two full file hashes, then stop part way through the third file.
                if p.hashed == 2 && p.bytes > 2 * 512 * 1024 {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
        )
        .unwrap();
        assert!(report.stopped);
        assert_eq!(report.groups.len(), 1);
        assert!(
            !report.groups[0].folder,
            "Incomplete folder trees must not match"
        );
        assert_eq!(report.groups[0].paths.len(), 2);
        assert_eq!(report.checked, 2);
        assert_eq!(report.scanned, 6);
        assert!(report.groups[0].checksum.is_some());
    }
}
#[test]
fn stopping_name_inventory_returns_the_matches_already_discovered() {
    let f = Fixture::new();
    for index in 0..256 {
        fs::create_dir_all(f.0.join(format!("parent-{index}/match"))).unwrap();
    }
    let cancel = AtomicBool::new(false);
    let report = scan(
        &f.0,
        Options {
            mode: Mode::Name,
            scope: Scope::Folders,
            recursive: true,
        },
        &cancel,
        |p| {
            if p.visited >= 384 {
                cancel.store(true, Ordering::Relaxed);
            }
        },
    )
    .unwrap();
    assert!(report.stopped);
    assert_eq!(report.scanned, 384);
    assert_eq!(report.checked, 384);
    assert_eq!(report.groups.len(), 1);
    assert_eq!(report.groups[0].paths.len(), 128);
    assert!(report.groups[0].checksum.is_none());
}
#[test]
fn stopped_results_exclude_completed_files_that_changed() {
    let f = Fixture::new();
    let paths: Vec<_> = ["a", "b", "c"]
        .into_iter()
        .map(|name| f.write(name, b"same"))
        .collect();
    let cancel = AtomicBool::new(false);
    let report = scan(&f.0, Options::default(), &cancel, |p| {
        if p.hashed == 2 {
            for path in &paths {
                fs::write(path, b"changed").unwrap();
            }
            cancel.store(true, Ordering::Relaxed);
        }
    })
    .unwrap();
    assert!(report.stopped);
    assert!(report.skipped >= 2);
    assert!(report.groups.is_empty());
    assert_eq!(report.checked, 0);
}
