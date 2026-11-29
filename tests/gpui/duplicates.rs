use super::{Duplicates, Duration, Instant, Mode, Ordering, Scope};
use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};
use std::prelude::v1::test;
use std::sync::atomic::AtomicUsize;
static NEXT: AtomicUsize = AtomicUsize::new(0);
#[gpui::test]
fn duplicate_window_scans_recursively_and_copies_result_path(cx: &mut TestAppContext) {
    let root = std::env::temp_dir().join(format!(
        "explorer-duplicate-ui-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(root.join("nested")).unwrap();
    std::fs::write(root.join("one.txt"), b"abc").unwrap();
    std::fs::write(root.join("nested/two.txt"), b"abc").unwrap();
    let root = std::fs::canonicalize(root).unwrap();
    let window = cx.add_window(|window, cx| Duplicates::new(root.clone(), window, cx));
    let view = window.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*window, cx);
    visual.run_until_parked();
    let bounds = visual.debug_bounds("duplicates-scan").unwrap();
    visual.simulate_click(bounds.center(), Modifiers::default());
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let done = visual.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.poll(cx);
                view.rx.is_none()
            })
        });
        if done {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    visual.read(|cx| {
        let view = view.read(cx);
        assert_eq!(view.report.groups.len(), 1);
        assert_eq!(view.report.groups[0].paths.len(), 2);
        assert!(view.options.recursive);
    });
    let bounds = visual.debug_bounds("duplicate-copy-path").unwrap();
    visual.simulate_click(bounds.center(), Modifiers::default());
    let copied = visual
        .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .unwrap();
    assert!(copied.starts_with(root.to_str().unwrap()));
    visual.update(|window, _| window.remove_window());
    std::fs::remove_dir_all(root).unwrap();
}
#[gpui::test]
fn changing_duplicate_options_cancels_old_scan_and_clears_results(cx: &mut TestAppContext) {
    let window = cx.add_window(|window, cx| Duplicates::new(std::env::temp_dir(), window, cx));
    let view = window.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*window, cx);
    visual.run_until_parked();
    let cancel = visual.read(|cx| view.read(cx).cancel.clone());
    for selector in [
        "duplicates-name",
        "duplicates-folders",
        "duplicates-recursive",
    ] {
        let bounds = visual.debug_bounds(selector).unwrap();
        visual.simulate_mouse_down(bounds.center(), MouseButton::Left, Modifiers::default());
        visual.simulate_mouse_up(bounds.center(), MouseButton::Left, Modifiers::default());
    }
    visual.read(|cx| {
        let view = view.read(cx);
        assert_eq!(view.options.mode, Mode::Name);
        assert_eq!(view.options.scope, Scope::Folders);
        assert!(!view.options.recursive);
        assert!(view.groups.is_empty());
        assert!(view.rx.is_none());
    });
    assert!(cancel.load(Ordering::Relaxed));
    visual.update(|window, _| window.remove_window());
}

#[gpui::test]
fn duplicate_groups_show_member_details_sort_filter_and_copy_selected_path(
    cx: &mut TestAppContext,
) {
    let window = cx.add_window(|window, cx| Duplicates::new(std::env::temp_dir(), window, cx));
    let view = window.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*window, cx);
    let paths = |names: &[&str]| names.iter().map(std::path::PathBuf::from).collect();
    visual.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.apply_report(
                super::Report {
                    groups: vec![
                        super::Group {
                            folder: false,
                            name: None,
                            checksum: Some("a".repeat(64)),
                            paths: paths(&["/one/Alpha.txt", "/two/Alpha.txt"]),
                        },
                        super::Group {
                            folder: false,
                            name: None,
                            checksum: Some("b".repeat(64)),
                            paths: paths(&["/one/Zeta.txt", "/two/Zeta.txt", "/three/Zeta.txt"]),
                        },
                    ],
                    scanned: 5,
                    ..Default::default()
                },
                cx,
            )
        })
    });
    visual.run_until_parked();
    visual.read(|cx| assert_eq!(view.read(cx).groups, [1, 0]));
    let sort = visual.debug_bounds("duplicates-sort").unwrap();
    visual.simulate_click(sort.center(), Modifiers::default());
    visual.read(|cx| assert_eq!(view.read(cx).groups, [0, 1]));
    let group = visual.debug_bounds("duplicate-group-0").unwrap();
    visual.simulate_click(group.center(), Modifiers::default());
    let member = visual.debug_bounds("duplicate-path-1").unwrap();
    visual.simulate_click(member.center(), Modifiers::default());
    let copy = visual.debug_bounds("duplicate-copy-path").unwrap();
    visual.simulate_click(copy.center(), Modifiers::default());
    assert_eq!(
        visual.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
        Some("/two/Alpha.txt".into())
    );
    let checksum = visual.debug_bounds("duplicate-copy-checksum").unwrap();
    visual.simulate_click(checksum.center(), Modifiers::default());
    assert_eq!(
        visual.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
        Some("a".repeat(64))
    );
    visual.simulate_keystrokes("cmd-f");
    visual.simulate_input("Zeta");
    visual.read(|cx| {
        let view = view.read(cx);
        assert_eq!(view.groups, [1]);
        assert_eq!(view.selected_group, Some(1));
        assert_eq!(view.selected_path, Some(0));
    });
    visual.update(|window, _| window.remove_window());
}

#[gpui::test]
fn stop_and_escape_show_partial_results_from_the_current_scan(cx: &mut TestAppContext) {
    let window = cx.add_window(|window, cx| Duplicates::new(std::env::temp_dir(), window, cx));
    let view = window.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*window, cx);
    visual.simulate_resize(gpui::size(gpui::px(1020.), gpui::px(640.)));
    let (tx, rx) = super::mpsc::channel();
    let cancel = super::Arc::new(super::AtomicBool::new(false));
    visual.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.apply_report(
                super::Report {
                    groups: vec![super::Group {
                        folder: true,
                        name: None,
                        checksum: None,
                        paths: vec!["/one/folder".into(), "/two/folder".into()],
                    }],
                    ..Default::default()
                },
                cx,
            );
            view.rx = Some(rx);
            view.cancel = cancel.clone();
            cx.notify();
        })
    });
    visual.run_until_parked();
    let stop = visual.debug_bounds("duplicates-stop").unwrap();
    assert!(
        stop.bottom() < gpui::px(300.),
        "Stop must stay visible in the fixed controls"
    );
    visual.simulate_click(stop.center(), Modifiers::default());
    assert!(cancel.load(Ordering::Relaxed));
    visual.read(|cx| assert!(view.read(cx).stopping));
    tx.send(super::Event::Progress(super::Progress {
        visited: 500,
        ..Default::default()
    }))
    .unwrap();
    tx.send(super::Event::Done(Ok(super::Report {
        groups: vec![super::Group {
            folder: false,
            name: None,
            checksum: Some("c".repeat(64)),
            paths: vec!["/current/one.txt".into(), "/current/two.txt".into()],
        }],
        checked: 2,
        scanned: 500,
        ..Default::default()
    })))
    .unwrap();
    visual.update(|_, cx| view.update(cx, |view, cx| view.poll(cx)));
    visual.read(|cx| {
        let view = view.read(cx);
        assert!(view.rx.is_none());
        assert!(!view.stopping);
        assert_eq!(view.report.groups.len(), 1);
        assert!(view.notice.starts_with("Stopped"));
        assert!(view.notice.contains("PARTIAL"));
        assert!(view.report.stopped);
        assert!(
            !view.report.groups[0].folder,
            "Current matches must replace the previous report"
        );
        assert_eq!(
            view.selected().unwrap(),
            &std::path::PathBuf::from("/current/one.txt")
        );
    });
    let (tx, rx) = super::mpsc::channel();
    let escape_cancel = super::Arc::new(super::AtomicBool::new(false));
    visual.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.rx = Some(rx);
            view.cancel = escape_cancel.clone();
            view.focus.focus(window);
            cx.notify();
        })
    });
    visual.simulate_keystrokes("escape");
    assert!(escape_cancel.load(Ordering::Relaxed));
    drop(tx);
    visual.update(|_, cx| view.update(cx, |view, cx| view.poll(cx)));
    visual.read(|cx| {
        assert!(view.read(cx).rx.is_none());
        assert!(!view.read(cx).stopping);
    });
    visual.update(|window, _| window.remove_window());
}

#[gpui::test]
fn stopping_real_scan_publishes_completed_duplicates_in_the_results_view(cx: &mut TestAppContext) {
    let root = std::env::temp_dir().join(format!(
        "explorer-duplicate-stop-ui-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir(&root).unwrap();
    for name in ["one.bin", "two.bin", "three.bin"] {
        std::fs::write(root.join(name), vec![3; 128 * 1024]).unwrap();
    }
    let root = std::fs::canonicalize(root).unwrap();
    let window = cx.add_window(|window, cx| Duplicates::new(root.clone(), window, cx));
    let view = window.root(cx).unwrap();
    let mut visual = VisualTestContext::from_window(*window, cx);
    let cancel = super::Arc::new(super::AtomicBool::new(false));
    let (tx, rx) = super::mpsc::channel();
    let (ready_tx, ready_rx) = super::mpsc::channel();
    let (release_tx, release_rx) = super::mpsc::channel();
    let worker_cancel = cancel.clone();
    let worker_root = root.clone();
    let worker = std::thread::spawn(move || {
        let mut paused = false;
        let result = explorer::duplicates::scan(
            &worker_root,
            super::Options::default(),
            &worker_cancel,
            |p| {
                if p.hashed == 2 && !paused {
                    paused = true;
                    let _ = ready_tx.send(());
                    let _ = release_rx.recv_timeout(Duration::from_secs(3));
                }
            },
        );
        let _ = tx.send(super::Event::Done(result));
    });
    visual.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.cancel = cancel.clone();
            view.rx = Some(rx);
            cx.notify();
        })
    });
    ready_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    visual.run_until_parked();
    let stop = visual.debug_bounds("duplicates-stop").unwrap();
    visual.simulate_click(stop.center(), Modifiers::default());
    assert!(cancel.load(Ordering::Relaxed));
    release_tx.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let done = visual.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.poll(cx);
                view.rx.is_none()
            })
        });
        if done {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    worker.join().unwrap();
    visual.read(|cx| {
        let view = view.read(cx);
        assert!(view.report.stopped);
        assert_eq!(view.report.checked, 2);
        assert_eq!(view.report.groups.len(), 1);
        assert_eq!(view.report.groups[0].paths.len(), 2);
        assert_eq!(view.groups.len(), 1);
        assert_eq!(view.selected_group, Some(0));
        assert_eq!(view.selected_path, Some(0));
        assert!(view.notice.contains("PARTIAL"));
    });
    let copy = visual.debug_bounds("duplicate-copy-path").unwrap();
    visual.simulate_click(copy.center(), Modifiers::default());
    let copied = visual
        .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .unwrap();
    assert!(copied.starts_with(root.to_str().unwrap()));
    visual.update(|window, _| window.remove_window());
    std::fs::remove_dir_all(root).unwrap();
}
