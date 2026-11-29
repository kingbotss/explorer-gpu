use crate::{
    batch,
    compare::{self, Difference},
    editor::{Document, Encoding},
    recovery::Store,
    search::Query,
    session::{FolderLayout, Session},
    watch::Watch,
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    time::{Duration, Instant},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "explorer-features-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
    fn write(&self, name: &str, body: &[u8]) -> PathBuf {
        let path = self.path(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, body).unwrap();
        path
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn structured_search_combines_quoted_content_extensions_sizes_and_dates() {
    let q=Query::parse("name:report content:\"invoice PAID\" ext:txt,json min:1KB max:2MB after:2020-02-29 before:2030-01-01").unwrap();
    assert_eq!(q.name, "report");
    assert_eq!(q.content.as_deref(), Some("invoice paid"));
    assert_eq!(q.extensions, ["txt", "json"]);
    assert_eq!(q.min, Some(1024));
    assert_eq!(q.max, Some(2 * 1024 * 1024));
    assert!(q.after.unwrap() < q.before.unwrap());
    for text in [
        "min:-1",
        "min:1.5MB",
        "min:10MB max:1KB",
        "after:2023-02-29",
        "before:2026-13-01",
        "content:\"missing quote",
        "after:2030-01-01 before:2020-01-01",
    ] {
        assert!(Query::parse(text).is_err(), "{text}");
    }
}
#[test]
fn content_search_handles_utf16_and_does_not_follow_links_or_binary_files() {
    let f = Fixture::new();
    f.write("nested/report.json", b"{\"paid\":true}");
    f.write(
        "nested/utf16.txt",
        &Encoding::Utf16Be.encode("INVOICE Paid\r\n").unwrap(),
    );
    f.write("binary.txt", b"invoice paid\0binary");
    f.write("wrong.csv", b"invoice paid");
    std::os::unix::fs::symlink("nested", f.path("link")).unwrap();
    let query = Query::parse("content:\"invoice paid\" ext:txt,json").unwrap();
    let result = crate::search::search(&f.0, &query, false, &AtomicBool::new(false)).unwrap();
    assert_eq!(result.entries.len(), 1);
    assert_eq!(result.entries[0].path, f.path("nested/utf16.txt"));
    let result = crate::search::search(
        &f.0,
        &Query::parse("report ext:json max:1KB").unwrap(),
        false,
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(result.entries.len(), 1);
}
#[test]
fn search_can_be_cancelled_and_filters_hidden_files() {
    let f = Fixture::new();
    f.write(".hidden.txt", b"word");
    f.write("visible.txt", b"word");
    let q = Query::parse("ext:txt").unwrap();
    assert_eq!(
        crate::search::search(&f.0, &q, false, &AtomicBool::new(false))
            .unwrap()
            .entries
            .len(),
        1
    );
    assert_eq!(
        crate::search::search(&f.0, &q, true, &AtomicBool::new(false))
            .unwrap()
            .entries
            .len(),
        2
    );
    assert!(
        crate::search::search(&f.0, &q, true, &AtomicBool::new(true))
            .unwrap()
            .entries
            .is_empty()
    );
}
#[test]
fn batch_preview_preserves_extensions_numbers_and_unicode() {
    let f = Fixture::new();
    let paths = vec![
        f.write("image-one.JPG", b"one"),
        f.write("image-two.png", b"two"),
    ];
    let rules = batch::Rules {
        pattern: "旅行 {name} {n:03}{ext}".into(),
        find: "image-".into(),
        replacement: String::new(),
        start: 7,
        scope: batch::MatchScope::First,
    };
    let plan = batch::plan(&paths, &rules).unwrap();
    assert_eq!(plan[0].to, f.path("旅行 one 007.JPG"));
    assert_eq!(plan[1].to, f.path("旅行 two 008.png"));
    assert!(plan[0].identity.matches(&paths[0]));
    assert!(paths.iter().all(|path| path.exists()));
}
#[test]
fn batch_preview_rejects_collisions_traversal_and_bad_tokens() {
    let f = Fixture::new();
    let paths = vec![f.write("a.txt", b"a"), f.write("b.txt", b"b")];
    for pattern in ["same.txt", "../{name}", "{unknown}", "{n:99}", "{name"] {
        let rules = batch::Rules {
            pattern: pattern.into(),
            ..Default::default()
        };
        assert!(batch::plan(&paths, &rules).is_err(), "{pattern}");
    }
    f.write("a copy.txt", b"existing");
    assert!(
        batch::plan(
            &paths,
            &batch::Rules {
                pattern: "{name} copy{ext}".into(),
                ..Default::default()
            }
        )
        .is_err()
    );
    assert!(
        batch::plan(&paths, &batch::Rules::default())
            .unwrap()
            .is_empty()
    );
}
#[test]
fn batch_numbers_cannot_overflow() {
    let f = Fixture::new();
    let paths = vec![f.write("a", b"a"), f.write("b", b"b")];
    assert!(
        batch::plan(
            &paths,
            &batch::Rules {
                pattern: "{n}".into(),
                start: usize::MAX,
                ..Default::default()
            }
        )
        .is_err()
    );
}
#[test]
fn comparison_checks_content_instead_of_just_size_and_timestamp() {
    let f = Fixture::new();
    let a = f.path("left");
    let b = f.path("right");
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    for root in [&a, &b] {
        fs::write(root.join("same"), b"same").unwrap();
        fs::create_dir(root.join("empty")).unwrap();
    }
    fs::write(a.join("changed"), b"ABCD").unwrap();
    fs::write(b.join("changed"), b"WXYZ").unwrap();
    fs::write(a.join("left"), b"a").unwrap();
    fs::write(b.join("right"), b"b").unwrap();
    let report = compare::scan(&a, &b, &AtomicBool::new(false)).unwrap();
    let status = |path: &str| {
        report
            .items
            .iter()
            .find(|item| item.relative == Path::new(path))
            .unwrap()
            .difference
    };
    assert_eq!(status("same"), Difference::Same);
    assert_eq!(status("changed"), Difference::Changed);
    assert_eq!(status("empty"), Difference::Same);
    assert_eq!(status("left"), Difference::LeftOnly);
    assert_eq!(status("right"), Difference::RightOnly);
    assert_eq!(fs::read(a.join("changed")).unwrap(), b"ABCD");
}
#[test]
fn comparison_reports_types_and_links_without_traversing_loops() {
    let f = Fixture::new();
    let a = f.path("left");
    let b = f.path("right");
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    fs::create_dir(a.join("type")).unwrap();
    fs::write(b.join("type"), b"file").unwrap();
    for root in [&a, &b] {
        std::os::unix::fs::symlink(".", root.join("loop")).unwrap();
    }
    let report = compare::scan(&a, &b, &AtomicBool::new(false)).unwrap();
    assert_eq!(report.items.len(), 2);
    assert!(
        report
            .items
            .iter()
            .any(|i| i.difference == Difference::TypeConflict)
    );
    assert!(
        report
            .items
            .iter()
            .any(|i| i.relative == Path::new("loop") && i.difference == Difference::Same)
    );
    assert_eq!(
        compare::scan(&a, &b, &AtomicBool::new(true))
            .err()
            .unwrap()
            .kind(),
        std::io::ErrorKind::Interrupted
    );
}
#[test]
fn folder_layouts_roundtrip_and_validate_column_widths() {
    let f = Fixture::new();
    let session = Session {
        split: true,
        layouts: vec![FolderLayout {
            path: f.path("folder 你好"),
            sort: 2,
            descending: true,
            grid: true,
            columns: [300, 180, 110, 90],
            presentation: crate::views::Presentation {
                view: crate::views::View::LargeIcons,
                group: crate::views::Group::Kind,
                order: vec![
                    crate::views::Column::Name,
                    crate::views::Column::Created,
                    crate::views::Column::Size,
                ],
                ..Default::default()
            },
        }],
        ..Default::default()
    };
    session.save(&f.path("settings")).unwrap();
    let loaded = Session::load(&f.path("settings"));
    assert!(loaded.split);
    assert_eq!(loaded.layouts, session.layouts);
}
#[test]
fn directory_watch_detects_external_create_and_rename_without_blocking() {
    let f = Fixture::new();
    let watch = Watch::new(&f.0).unwrap();
    assert!(!watch.changed());
    f.write("external.txt", b"new");
    let deadline = Instant::now() + Duration::from_secs(2);
    while !watch.changed() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    fs::rename(f.path("external.txt"), f.path("renamed.txt")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !watch.changed() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
}
#[test]
fn recovery_roundtrips_unicode_newlines_encoding_and_private_permissions() {
    let f = Fixture::new();
    let file = f.write(
        "original 你好.json",
        &Encoding::Utf16Le.encode("{\r\n}\r\n").unwrap(),
    );
    let mut document = Document::open(&file).unwrap();
    document.buffer.replace(None, "edited 🌍\n");
    let snapshot = document.snapshot();
    let store = Store::for_directory(f.path("Recovery"));
    store.save(&snapshot).unwrap();
    let records = store.list().unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].original, document.path);
    let recovered = store.read(&records[0].file).unwrap();
    assert_eq!(recovered.text, document.buffer.text.value);
    assert_eq!(recovered.encoding, Encoding::Utf16Le);
    assert_eq!(
        fs::metadata(&records[0].file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::read(&file).unwrap(),
        Encoding::Utf16Le.encode("{\r\n}\r\n").unwrap()
    );
}
#[test]
fn recovery_never_overwrites_external_edits_and_conflict_survives_another_snapshot() {
    let f = Fixture::new();
    let file = f.write("original.txt", b"old");
    let mut document = Document::open(&file).unwrap();
    document.buffer.replace(None, "unsaved");
    let snapshot = document.snapshot();
    fs::write(&file, b"external").unwrap();
    let mut recovered = Document::from_recovery(snapshot).unwrap();
    assert!(recovered.recovery_conflict());
    assert!(recovered.save().is_err());
    let mut again = Document::from_recovery(recovered.snapshot()).unwrap();
    assert!(again.save().is_err());
    again.save_as(&f.path("recovered.txt")).unwrap();
    assert_eq!(fs::read(file).unwrap(), b"external");
}
#[test]
fn recovery_can_restore_a_deleted_original_using_exclusive_create() {
    let f = Fixture::new();
    let file = f.write("original.txt", b"old");
    let mut document = Document::open(&file).unwrap();
    document.buffer.replace(None, "unsaved");
    let snapshot = document.snapshot();
    fs::remove_file(&file).unwrap();
    let mut recovered = Document::from_recovery(snapshot).unwrap();
    recovered.save().unwrap();
    assert_eq!(fs::read_to_string(file).unwrap(), "unsavedold");
}
#[test]
fn recovery_discard_blocks_stale_background_snapshots_but_allows_future_edits() {
    let f = Fixture::new();
    let file = f.write("source.txt", b"original");
    let mut document = Document::open(&file).unwrap();
    document.buffer.replace(None, "new");
    let mut snapshot = document.snapshot();
    let store = Store::for_directory(f.path("Recovery"));
    store.save(&snapshot).unwrap();
    store.remove(&snapshot.path).unwrap();
    store.save(&snapshot).unwrap();
    assert!(store.list().unwrap().is_empty());
    snapshot.stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
        + 1;
    store.save(&snapshot).unwrap();
    assert_eq!(store.list().unwrap().len(), 1);
}
#[test]
fn recovery_latest_snapshot_wins_and_unicode_headers_can_be_listed() {
    let f = Fixture::new();
    let file = f.write("source.txt", b"original");
    let mut document = Document::open(&file).unwrap();
    document.buffer.replace(None, &"🌍".repeat(10000));
    let old = document.snapshot();
    document.buffer.replace(Some(0..0), "newest");
    let new = document.snapshot();
    let store = Store::for_directory(f.path("Recovery"));
    store.save(&new).unwrap();
    store.save(&old).unwrap();
    let list = store.list().unwrap();
    assert_eq!(list.len(), 1);
    assert!(
        store
            .read(&list[0].file)
            .unwrap()
            .text
            .starts_with("newest")
    );
}
#[test]
fn recovery_listing_does_not_hide_snapshots_behind_incomplete_stage_folders() {
    let f = Fixture::new();
    let file = f.write("source.txt", b"original");
    let mut document = Document::open(&file).unwrap();
    document.buffer.replace(None, "edited ");
    let store = Store::for_directory(f.path("Recovery"));
    fs::create_dir_all(&store.root).unwrap();
    for i in 0..300 {
        fs::create_dir(store.root.join(format!(".interrupted-stage-{i:03}"))).unwrap();
    }
    store.save(&document.snapshot()).unwrap();
    assert_eq!(store.list().unwrap().len(), 1);
}
#[test]
fn content_search_records_one_based_line_and_column_for_editor_jump() {
    let f = Fixture::new();
    f.write(
        "notes.txt",
        b"first line\nsecond line with Invoice Paid here\nthird",
    );
    let query = Query::parse("content:\"invoice paid\" ext:txt").unwrap();
    let listing = crate::search::search(&f.0, &query, false, &AtomicBool::new(false)).unwrap();
    assert_eq!(listing.entries.len(), 1);
    assert_eq!(listing.entries[0].content_match, Some((2, 18)));
}
